//! The data that a package gets at its first use. A session has no network, thus the code of `--data` gets
//! it at the end of the build, and the archive of the package has it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rattler_conda_types::RepoDataRecord;
use rattler_digest::{Sha256, compute_bytes_digest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::channels::is_own;
use super::table::{Packages, Table};
use super::{PlannedBuild, Root, Source};
use crate::error::{PkgError, Result, read_file_bounded, sanitize_single_line};
use crate::extract::sha256_hex;
use crate::licenses::{Decision, Reason, Unclear};
use crate::load_check::{CheckCategory, CheckFailure, WorkerScratch, run_r};
use crate::repair::{Change, Repair};

/// The home folder that the code of `--data` has in the prefix, as in `data/get.sh` of
/// inflexa-r-recipes. A session copies its content into its own home folder.
const DATA_HOME: &str = "share/inflexa/home";
/// The limit of the build, thus code that passes there has the same time here.
const TIME_OF_CODE: Duration = Duration::from_secs(30 * 60);
const TIME_OF_SEARCH: Duration = Duration::from_secs(60);
/// The data can have more bytes than the memory that `/tmp` of the check has.
const SCRATCH: &str = "/var/tmp";
const MAX_FOUND_BYTES: usize = 1024 * 1024;

/// The codes of one package, in the order in which the build runs them.
fn codes<'a>(
    repairs: impl IntoIterator<Item = &'a Repair>,
    package: &str,
) -> impl Iterator<Item = &'a str> {
    let of_package = repairs.into_iter().filter(move |of| of.package == package);
    of_package.filter_map(|of| match &of.change {
        Change::Data(code) => Some(code.as_str()),
        Change::Library(_) | Change::Package(_) | Change::Script => None,
    })
}

/// What a person must confirm before a build gets data: one question for each code.
pub(super) fn questions<'a>(
    build: &'a PlannedBuild,
    repairs: &'a [Repair],
) -> impl Iterator<Item = Decision> {
    codes(repairs, &build.name).map(|code| {
        let PlannedBuild {
            name,
            version,
            source,
            ..
        } = build;
        let text = format!(
            "The R package `{name}` {version} gets data with the code below, and the data becomes a part of the project. The program does not know the license of the data. Read the terms of the place that the data comes from.\n\nThe source of the package: {source}\n\nThe code:\n{code}\n"
        );
        Decision::Unclear(Unclear {
            license: None,
            reason: Reason::Unknown,
            detail: "the check does not know the license of the data that `--data` gets".to_string(),
            license_sha256: sha256_hex(&compute_bytes_digest::<Sha256>(text.as_bytes())),
            text,
        })
    })
}

/// The project keeps the data and each repair of a package while a request needs the package.
pub(super) fn way_out(package: &str) -> String {
    format!(
        "first take each request for `{package}`, and each request that needs it, out of the project with `--remove`, in an install of its own"
    )
}

/// A channel has a package without its data, and the user must not lose the data in silence.
pub(super) fn refuse_lost<'a>(
    repairs: impl IntoIterator<Item = &'a Repair>,
    records: &[RepoDataRecord],
    generation: u64,
) -> Result<()> {
    let with_data: BTreeSet<&str> = repairs
        .into_iter()
        .filter(|of| of.is_data())
        .map(|of| of.package.as_str())
        .collect();
    let lost = records.iter().find(|record| {
        with_data.contains(record.package_record.name.as_normalized())
            && !is_own(&record.url, generation, "default")
    });
    let Some(RepoDataRecord {
        package_record,
        url,
        ..
    }) = lost
    else {
        return Ok(());
    };
    let name = package_record.name.as_normalized();
    Err(PkgError::Usage(format!(
        "the project has data for `{name}` from `--data`, and this install takes `{name}` {} without the data from `{}`. To keep the data, request the package from its source in the same install, with `--cran`, `--bioc`, or `--github`, and not with `--conda`. To go on without the data, {}",
        package_record.version,
        sanitize_single_line(url.as_str()),
        way_out(name),
    )))
}

/// The size of the data that the archive of a package has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SizeOfData {
    pub package: String,
    pub files: u64,
    pub bytes: u64,
}

/// A requested R package that can get data at its first use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GetsData {
    pub package: String,
    /// The name of the package in R.
    pub namespace: String,
    /// The arguments of the install that puts the data into the project. `<R code>` is for the caller.
    pub arguments: String,
}

impl GetsData {
    /// `None` when `namespace` is not the name of the request.
    fn new(root: &Root, namespace: String) -> Option<Self> {
        if format!("r-{}", namespace.to_ascii_lowercase()) != root.name {
            return None;
        }
        let request = match root.source {
            // The packages `r-*` of conda-forge are from CRAN.
            Source::Cran | Source::Conda => format!("--cran {namespace}"),
            Source::Bioc => format!("--bioc {namespace}"),
            Source::Github => "--github <the same repository>".to_string(),
        };
        Some(Self {
            arguments: format!("{request} --data '{}=<R code>'", root.name),
            package: root.name.clone(),
            namespace,
        })
    }

    /// The code of a package can forge the result of `check`, and a caller runs the arguments. Thus
    /// they come from the requests again.
    pub(super) fn confirmed_by(self, roots: &[Root]) -> Option<Self> {
        let root = roots.iter().find(|root| root.name == self.package)?;
        Self::new(root, self.namespace)
    }
}

impl std::fmt::Display for GetsData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = format!(
            "`{}` can get data from the network at its first use, and a session has no network. To put the data into the project, install it with `{}`. The code is the call that gets the data, and it must write below `~`: when the package takes a folder, name one there, such as `~/data`",
            self.package, self.arguments
        );
        f.write_str(&sanitize_single_line(&text))
    }
}

fn failure(prefix: &Path, package: &str, detail: String, is_of_check: bool) -> CheckFailure {
    CheckFailure {
        prefix: prefix.to_path_buf(),
        category: CheckCategory::R,
        target: package.to_string(),
        detail,
        is_of_check,
    }
}

/// Run each code of `repairs` again, on a copy of the data as a session has it. The container has no
/// network, thus the install stops when a session cannot use the data. Each install that changes the
/// environment does this, because another package can have the same file, or a dependency can change.
pub(super) async fn check_data(
    prefix: &Path,
    table: &Table,
    repairs: &BTreeSet<Repair>,
) -> (Vec<SizeOfData>, Vec<CheckFailure>) {
    let packages: BTreeSet<&String> = repairs
        .iter()
        .filter(|of| of.is_data())
        .map(|of| &of.package)
        .collect();
    let mut sizes = Vec::new();
    let mut failures = Vec::new();
    if packages.is_empty() {
        return (sizes, failures);
    }
    for package in &packages {
        let files = table.files_below(Path::new(DATA_HOME));
        let files = files.filter(|(_, of)| of.contains(*package));
        let files: Vec<&PathBuf> = files.map(|(file, _)| file).collect();
        let bytes = files.iter().filter_map(|file| {
            let meta = prefix.join(file).symlink_metadata();
            meta.ok().map(|meta| meta.len())
        });
        sizes.push(SizeOfData {
            package: package.to_string(),
            files: files.len() as u64,
            bytes: bytes.sum(),
        });
        if files.is_empty() {
            let detail = "its archive has no data: the script of its build ended before the code of `--data`";
            failures.push(failure(prefix, package, detail.to_string(), false));
        }
    }
    if !failures.is_empty() {
        return (sizes, failures);
    }
    let scratch = match home_of_session(prefix).await {
        Ok(scratch) => scratch,
        Err(detail) => {
            let packages = packages.iter().map(|package| {
                failure(
                    prefix,
                    package,
                    format!("the copy of its data: {detail}"),
                    true,
                )
            });
            return (sizes, packages.collect());
        }
    };
    for package in &packages {
        // Two packages with one cache write one index.
        let others = packages.iter().filter(|other| *other != package);
        let others: Vec<String> = others.map(|other| format!("`{other}`")).collect();
        let shared = match others.len() {
            0 => String::new(),
            count => format!(
                " {} {} data too, and a session has one content for each file: if they use one cache, give their codes to one of the packages.",
                others.join(" and "),
                if count == 1 { "has" } else { "have" }
            ),
        };
        for code in codes(repairs, package) {
            let run = run_r(prefix, code, &scratch, TIME_OF_CODE).await;
            failures.extend(run.err().map(|detail| {
                let detail = format!(
                    "the code of its `--data` does not work in a session, which has the data and no network. The code must write each file that it needs below `~`.{shared} When the project has this code from an earlier install, other code does not replace it: {}. The output: {detail}",
                    way_out(package)
                );
                failure(prefix, package, detail, false)
            }));
        }
    }
    (sizes, failures)
}

/// The home folder that a session has at its start, from the command of ARCHITECTURE.md.
async fn home_of_session(prefix: &Path) -> std::result::Result<WorkerScratch, String> {
    let scratch = WorkerScratch::new_in(Path::new(SCRATCH))?;
    let output = Command::new("/bin/cp")
        .args(["-Rn", "--"])
        .arg(prefix.join(DATA_HOME).join("."))
        .arg(&scratch.home)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|err| format!("`/bin/cp` does not start: {err}"))?;
    if output.status.success() {
        return Ok(scratch);
    }
    let text = String::from_utf8_lossy(&output.stderr);
    Err(sanitize_single_line(text.trim_end()))
}

/// The requested packages of `packages` whose functions name a cache folder and a download. This is a
/// hint, thus a failure of the search does not stop the install.
pub(super) async fn find_first_use(
    prefix: &Path,
    table: &Table,
    packages: &Packages,
    roots: &[Root],
    repairs: &BTreeSet<Repair>,
) -> Vec<GetsData> {
    let mut namespaces = Vec::new();
    for root in roots {
        let package = &root.name;
        let has_data = codes(repairs, package).next().is_some();
        if packages.contains(package) && !has_data {
            let of_package = table.namespaces_of(package).into_iter();
            namespaces.extend(of_package.map(|namespace| (namespace, root)));
        }
    }
    if namespaces.is_empty() {
        return Vec::new();
    }
    let found = match search(prefix, namespaces.iter().map(|(of, _)| of.as_str())).await {
        Ok(found) => found,
        Err(detail) => {
            eprintln!(
                "warning: the search for packages that get data did not end: {}",
                sanitize_single_line(&detail)
            );
            return Vec::new();
        }
    };
    namespaces.retain(|(namespace, _)| found.contains(namespace));
    let found = namespaces.into_iter();
    found
        .filter_map(|(namespace, root)| GetsData::new(root, namespace))
        .collect()
}

async fn search<'a>(
    prefix: &Path,
    namespaces: impl Iterator<Item = &'a str>,
) -> std::result::Result<BTreeSet<String>, String> {
    let scratch = WorkerScratch::new_in(&std::env::temp_dir())?;
    // The check loads only valid names of R, thus none of them ends the text.
    let names: Vec<String> = namespaces.map(|name| format!("\"{name}\"")).collect();
    let script = format!(
        "packages <- c({})\n{}",
        names.join(", "),
        include_str!("data.R")
    );
    run_r(prefix, &script, &scratch, TIME_OF_SEARCH).await?;
    let found = read_file_bounded(&scratch.cwd.join("found"), MAX_FOUND_BYTES);
    let found = found.map_err(|err| err.to_string())?;
    Ok(found.lines().map(str::to_string).collect())
}
