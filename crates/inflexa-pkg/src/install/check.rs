use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rattler_conda_types::{MatchSpec, ParseStrictness};
use rattler_digest::Sha256Hash;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::channels::{is_own, read_environments};
use super::table::{Packages, Table};
use super::{
    CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, PROJECT_FILE, PROJECT_LOCK, Plan, content_digest,
};
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::exceptions::{Check, Exception, read_exceptions};
use crate::load_check::{
    CheckFailure, DEFAULT_R_BATCH_SIZE, LoadCheckFailure, LoadCheckRequest, PrefixLoadReport,
    RBatches, one_line_cause, program_of_target, row_target, run_load_check,
};
use crate::lockfile::{extract_env_records, pypi_sha256, read_lockfile};
use crate::materialize::{
    DEFAULT_ENV_PREFIX, MaterializeRequest, TOOLS_ENV_PREFIX, materialize_prefix,
    refuse_existing_prefix,
};
use crate::output::{Report, serialize_redacted};
use crate::project::ProjectManifest;
use crate::solve::{InstalledEnv, pypi_names};

#[derive(Debug, Clone)]
pub struct CheckRequest {
    pub dir: InstallDir,
    pub base_lock: PathBuf,
    pub pkg_cache: PathBuf,
    pub exceptions: PathBuf,
    /// The environments whose prefix is complete. The check changes nothing in it.
    pub ready: Vec<String>,
    /// Empty folders that receive the other environments. A named environment is at `env_prefix`, as in
    /// use, after `default`.
    pub env_prefix: PathBuf,
    pub tools_prefix: PathBuf,
}

impl CheckRequest {
    fn is_ready(&self, environment: &str) -> bool {
        self.ready.iter().any(|ready| ready == environment)
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CheckSummary {
    /// The sha256 of the content of the new generation, which `activate` compares.
    pub content: String,
    pub environments: Vec<EnvironmentCheck>,
    /// The dependencies that do not load. They do not stop the install.
    pub warnings: Vec<LoadWarning>,
}

/// A dependency that does not load, and that no request names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoadWarning {
    pub environment: String,
    /// The packages that have the target.
    pub packages: Vec<String>,
    #[serde(serialize_with = "serialize_redacted")]
    pub target: String,
    /// One line, without a traceback.
    #[serde(serialize_with = "serialize_redacted")]
    pub cause: String,
}

impl std::fmt::Display for LoadWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "in `{}`, a dependency that no request names does not load: `{}`: {}: {}",
            self.environment,
            self.packages.join("`, `"),
            self.target,
            self.cause
        )
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentCheck {
    pub environment: String,
    pub packages: Vec<String>,
    /// The prefix was the ready environment of the base with a layer.
    pub ready: bool,
    pub report: PrefixLoadReport,
}

impl Report for CheckSummary {
    fn format_report(&self) -> String {
        self.environments
            .iter()
            .map(|check| {
                format!(
                    "checked `{}`: {}\n",
                    check.environment,
                    check.packages.join(", ")
                )
            })
            .collect()
    }
}

/// Load what is new in each environment, and each package that directly requires a package that
/// moved. A dependency that does not load gives a warning. The code of these packages can forge the
/// result: it finds a broken package, and it is no security gate.
pub async fn check(request: CheckRequest) -> Result<CheckSummary> {
    for (name, prefix) in [
        ("default", &request.env_prefix),
        ("tools", &request.tools_prefix),
    ] {
        if !request.is_ready(name) {
            refuse_existing_prefix(prefix)?;
        } else if !is_folder(prefix) {
            return Err(PkgError::Usage(format!(
                "`--ready {name}`: `{}` is not a folder",
                prefix.display()
            )));
        }
    }
    let dir = &request.dir;
    let plan = Plan::read(dir)?;
    let content = content_digest(&dir.generation())?;

    let mut environments = Vec::new();
    let mut warnings = Vec::new();
    let mut failed = LoadCheckFailure {
        prefixes: Vec::new(),
        failures: Vec::new(),
    };
    let result = check_environments(
        &request,
        &plan,
        &mut environments,
        &mut warnings,
        &mut failed,
    )
    .await;
    if !failed.failures.is_empty() {
        // The code of a broken package can also cause an error of the check after it.
        if let Err(err) = result {
            eprintln!("warning: the check stopped before its end: {err}");
        }
        return Err(PkgError::LoadCheck(failed));
    }
    result?;
    Ok(CheckSummary {
        content,
        environments,
        warnings,
    })
}

/// An environment of the new generation that the check loads.
pub(super) struct ToCheck {
    environment: InstalledEnv,
    base: InstalledEnv,
    requests: BTreeSet<String>,
    packages: Packages,
}

impl ToCheck {
    pub(super) fn name(&self) -> &str {
        &self.environment.environment
    }

    pub(super) fn is_tools(&self) -> bool {
        self.name() == "tools"
    }

    pub(super) fn is_named(&self) -> bool {
        !self.is_tools() && self.name() != "default"
    }

    pub(super) fn materialize(
        &self,
        dir: &InstallDir,
        plan: &Plan,
        pkg_cache: PathBuf,
        prefix: &Path,
    ) -> MaterializeRequest {
        let generation = dir.generation();
        let name = self.name();
        MaterializeRequest {
            lock_path: if self.is_named() {
                generation.join(ENVS_DIR).join(format!("{name}.lock"))
            } else {
                generation.join(PROJECT_LOCK)
            },
            pkg_cache_dir: pkg_cache,
            custom_pkgs_dir: Some(generation.join(CUSTOM_PKGS_DIR).join(name)),
            environment: name.to_string(),
            prefix: Some(prefix.to_path_buf()),
            platform: Some(plan.platform),
            base: None,
        }
    }
}

/// The environments of the new generation that have something to load.
pub(super) fn environments_to_check(
    dir: &InstallDir,
    plan: &Plan,
    base_lock: &Path,
) -> Result<Vec<ToCheck>> {
    let generation = dir.generation();
    let base = read_lockfile(base_lock)?;
    let project = ProjectManifest::from_file(&generation.join(PROJECT_FILE))?;
    let active = match plan.active(dir) {
        Some(active) => {
            let project = ProjectManifest::from_file(&active.join(PROJECT_FILE))?;
            let environments = read_environments(&active, plan.platform)?;
            environments
                .into_iter()
                .map(|environment| (requests_of(&project, &environment.environment), environment))
                .collect()
        }
        None => Vec::new(),
    };
    let mut to_check = Vec::new();
    for environment in read_environments(&generation, plan.platform)? {
        let name = &environment.environment;
        let base_name = if name == "tools" { "tools" } else { "default" };
        let (conda, pypi) = extract_env_records(&base, base_name, plan.platform)?;
        let base = InstalledEnv {
            environment: base_name.to_string(),
            platform: plan.platform,
            conda,
            pypi,
        };
        let packages = packages_to_check(&environment, &base);
        let requests = requests_of(&project, name);
        // The active generation passed its check with these packages. A new request can name one
        // that gave only a warning.
        let is_active = active.iter().any(|(active_requests, active)| {
            active.environment == *name
                && *active_requests == requests
                && has_same_archives(active, &environment)
        });
        if !packages.is_empty() && !is_active {
            to_check.push(ToCheck {
                environment,
                base,
                requests,
                packages,
            });
        }
    }
    Ok(to_check)
}

async fn check_environments(
    request: &CheckRequest,
    plan: &Plan,
    environments: &mut Vec<EnvironmentCheck>,
    warnings: &mut Vec<LoadWarning>,
    failed: &mut LoadCheckFailure,
) -> Result<()> {
    let exceptions = read_exceptions(&request.exceptions)?;
    let to_check = environments_to_check(&request.dir, plan, &request.base_lock)?;
    let has_nothing = |ready: &&String| !to_check.iter().any(|of| of.name() == ready.as_str());
    if let Some(ready) = request.ready.iter().find(has_nothing) {
        return Err(PkgError::Usage(format!(
            "`--ready {ready}`: this install has nothing to check in this environment"
        )));
    }
    if request.is_ready("default") && to_check.iter().any(ToCheck::is_named) {
        return Err(PkgError::Usage(
            "`--ready default` leaves no empty prefix for the named environments".to_string(),
        ));
    }
    for of in &to_check {
        let name = of.name();
        let packages = &of.packages;
        let is_ready = request.is_ready(name);
        let (prefix, use_prefix) = if of.is_tools() {
            (&request.tools_prefix, TOOLS_ENV_PREFIX)
        } else {
            (&request.env_prefix, DEFAULT_ENV_PREFIX)
        };
        let rows: Vec<_> = exceptions
            .iter()
            .filter(|row| {
                row.check == Check::LoadCheck
                    && row.platform == plan.platform
                    && row.prefix == Path::new(use_prefix)
            })
            .collect();
        let must_load = |table: &Table| {
            packages_that_must_load(
                &of.environment,
                &of.base,
                &of.requests,
                packages,
                plan,
                table,
            )
        };
        let (loaded, cleared) = if is_ready {
            let loaded = load_in(prefix, None, of, must_load, &rows).await;
            (loaded, is_still_folder(prefix))
        } else {
            let pkg_cache = &request.pkg_cache;
            let materialize = of.materialize(&request.dir, plan, pkg_cache.clone(), prefix);
            let loaded = match materialize_prefix(materialize).await {
                Ok(_) => load_in(prefix, Some(pkg_cache), of, must_load, &rows).await,
                Err(err) => Err(err),
            };
            // This run made the content of the prefix, and the next environment can need the place.
            (loaded, clear(prefix))
        };
        if let (Err(_), Err(err)) = (&loaded, &cleared) {
            eprintln!("warning: {err}");
        }
        let loaded = loaded?;
        if loaded.failures.is_empty() {
            for warning in &loaded.warnings {
                eprintln!("warning: {warning}");
            }
            warnings.extend(loaded.warnings);
            environments.extend(loaded.report.map(|report| EnvironmentCheck {
                environment: name.to_string(),
                packages: packages.iter().cloned().collect(),
                ready: is_ready,
                report,
            }));
        } else {
            failed.prefixes.extend(loaded.report);
            let failures = loaded.failures.into_iter().map(|mut failure| {
                failure.detail = format!("in the environment `{name}`: {}", failure.detail);
                failure
            });
            failed.failures.extend(failures);
        }
        cleared?;
    }
    Ok(())
}

#[derive(Default)]
struct Loaded {
    report: Option<PrefixLoadReport>,
    failures: Vec<CheckFailure>,
    warnings: Vec<LoadWarning>,
}

/// Load the targets of the packages of `of` in `prefix`: first the ones that must load, then the ones
/// of the dependencies. A crash of a dependency ends the R process of its batch, and its code can
/// change the prefix. A ready prefix has no `pkg_cache`, because none of its links leads out of it.
async fn load_in(
    prefix: &Path,
    pkg_cache: Option<&PathBuf>,
    of: &ToCheck,
    must_load: impl FnOnce(&Table) -> Packages,
    rows: &[&Exception],
) -> Result<Loaded> {
    let environment = of.name();
    let packages = &of.packages;
    let expected = pkg_cache.is_none().then_some(&of.environment);
    let mut table = Table::read(prefix, pkg_cache.map(PathBuf::as_path), expected)?;
    let absent: Vec<_> = packages.difference(&table.packages).cloned().collect();
    if !absent.is_empty() {
        return Err(PkgError::Install(format!(
            "the check does not find the package `{}` in the environment `{environment}`",
            absent.join("`, `")
        )));
    }
    let must_load = must_load(&table);
    let mut loaded = Loaded::default();
    let mut found = std::mem::take(&mut table.unread);
    for is_required in [true, false] {
        // `is_still_folder` gives the error for the other case.
        if !loaded.failures.is_empty() || !is_folder(prefix) {
            break;
        }
        let mut load = LoadCheckRequest::new(
            vec![prefix.to_path_buf()],
            pkg_cache.cloned(),
            DEFAULT_R_BATCH_SIZE,
            None,
        )?;
        load.targets = Some(table.targets_of(packages, &must_load, is_required));
        let reports = match run_load_check(load).await {
            Ok(summary) => summary.prefixes,
            Err(PkgError::LoadCheck(failure)) => {
                found.extend(failure.failures);
                failure.prefixes
            }
            Err(err) => return Err(err),
        };
        let mut batches = RBatches::new();
        for report in &reports {
            batches.extend(report.r_batches.clone());
        }
        let mut accepted = Vec::new();
        for failure in found.drain(..) {
            let owners = table.owners_of(&failure, &batches);
            // The rows are for the versions of the catalog, and a user cannot change them. Thus only
            // the package and the target count, and a row without a failure is no error.
            let has_row = rows.iter().any(|row| {
                let (category, target) = row_target(row);
                category == failure.category
                    && program_of_target(&target) == program_of_target(&failure.target)
                    && owners.contains(&row.package)
            });
            if failure.is_of_check {
                loaded.failures.push(failure);
            } else if has_row {
                eprintln!(
                    "warning: `{environment}` has a known failure of the catalog: {}: {}",
                    sanitize_single_line(&failure.target),
                    sanitize_single_line(&failure.detail)
                );
                accepted.push(failure);
            } else if owners.is_empty() || !owners.is_disjoint(&must_load) {
                loaded.failures.push(failure);
            } else {
                loaded.warnings.push(LoadWarning {
                    environment: environment.to_string(),
                    packages: owners.into_iter().collect(),
                    target: sanitize_single_line(&failure.target),
                    cause: one_line_cause(&failure.detail),
                });
            }
        }
        loaded.report = merge(loaded.report.into_iter().chain(reports));
        if let Some(report) = &mut loaded.report {
            report.accepted.extend(accepted);
        }
    }
    Ok(loaded)
}

/// One report of the runs in one prefix.
fn merge(reports: impl Iterator<Item = PrefixLoadReport>) -> Option<PrefixLoadReport> {
    reports.reduce(|mut all, report| {
        all.python_modules_checked += report.python_modules_checked;
        all.r_namespaces_checked += report.r_namespaces_checked;
        all.r_batches_run += report.r_batches_run;
        all.cli_binaries_checked += report.cli_binaries_checked;
        all.accepted.extend(report.accepted);
        all
    })
}

/// The names of the requests for one environment, also of the earlier installs.
fn requests_of(project: &ProjectManifest, environment: &str) -> BTreeSet<String> {
    let (conda, pypi) = match environment {
        "default" => (&project.default_conda[..], &project.default_pypi[..]),
        "tools" => (&project.tools_conda[..], &[][..]),
        name => project
            .envs
            .get(name)
            .map_or((&[][..], &[][..]), |of| (&of.conda[..], &of.pypi[..])),
    };
    let conda = conda.iter().filter_map(|spec| spec.name.as_exact());
    let conda = conda.map(|name| name.as_normalized().to_string());
    let pypi = pypi.iter().map(|requirement| requirement.name.to_string());
    conda.chain(pypi).collect()
}

/// The packages whose failure stops the install: a request with its content, a package that we built,
/// and a package of the base, because that one worked before the install.
fn packages_that_must_load(
    environment: &InstalledEnv,
    base: &InstalledEnv,
    requests: &BTreeSet<String>,
    packages: &Packages,
    plan: &Plan,
    table: &Table,
) -> Packages {
    let is_of_channel = |url: &str| {
        plan.r2_channel
            .as_ref()
            .is_some_and(|of| url.starts_with(of))
    };
    let built = environment.conda.iter().filter(|record| {
        is_own(&record.url, plan.generation, &environment.environment)
            || is_of_channel(record.url.as_str())
    });
    let built = built.map(|record| record.package_record.name.as_normalized().to_string());
    let base = packages_of(base);
    let known: HashSet<&String> = base
        .iter()
        .flat_map(|package| &package.names)
        .chain(requests)
        .collect();
    let all = packages_of(environment);
    let is_known = |package: &&Package| package.names.iter().any(|name| known.contains(name));
    let named = all.iter().filter(is_known).map(|of| of.name.clone());
    let mut must_load: Packages = built.chain(named).collect();

    let mut by_name: HashMap<&String, &Package> = HashMap::new();
    for package in &all {
        by_name.extend(package.names.iter().map(|name| (name, package)));
    }
    for request in requests {
        let content = table.with_name(request);
        // `jupyter_core` of the base has the name of the request `jupyter`, and is not its content.
        let is_content = !content.is_disjoint(packages);
        must_load.extend(content);
        if is_content {
            continue;
        }
        // `tensorflow-gpu` requires `tensorflow`, which requires `tensorflow-base` with the module.
        let mut seen = Packages::new();
        let mut next = vec![request];
        while let Some(name) = next.pop() {
            let Some(package) = by_name.get(name) else {
                continue;
            };
            if seen.insert(package.name.clone()) && !table.is_loadable(&package.name) {
                next.extend(&package.requires);
            }
        }
        must_load.extend(seen);
    }
    must_load
}

/// The URL of a package that the project built names its generation, thus only the bytes count.
fn has_same_archives(a: &InstalledEnv, b: &InstalledEnv) -> bool {
    let archives = |environment: &InstalledEnv| -> Option<BTreeSet<Sha256Hash>> {
        let packages = packages_of(environment);
        packages.iter().map(|package| package.sha256).collect()
    };
    let archives_of_a = archives(a);
    archives_of_a.is_some() && archives_of_a == archives(b)
}

/// One package of an environment, from conda or PyPI, by its normalized name.
struct Package {
    name: String,
    /// `name`, and the PyPI names of a conda package, because a wheel requires those.
    names: Vec<String>,
    sha256: Option<Sha256Hash>,
    requires: Vec<String>,
}

fn packages_of(environment: &InstalledEnv) -> Vec<Package> {
    let conda = environment.conda.iter().map(|record| {
        let package = &record.package_record;
        let requires = package.depends.iter().filter_map(|depend| {
            let spec = MatchSpec::from_str(depend, ParseStrictness::Lenient).ok()?;
            Some(spec.name.as_exact()?.as_normalized().to_string())
        });
        let name = package.name.as_normalized().to_string();
        let pypi_names = pypi_names(record).into_iter().map(|name| name.to_string());
        Package {
            names: std::iter::once(name.clone()).chain(pypi_names).collect(),
            name,
            sha256: package.sha256,
            requires: requires.collect(),
        }
    });
    let pypi = environment.pypi.iter().map(|package| {
        let requires = package.as_wheel().into_iter().flat_map(|dist| {
            // Also a requirement whose marker is false here: a check too many is the safe side.
            let requirements = dist.requires_dist.iter();
            requirements.map(|requirement| requirement.name.to_string())
        });
        Package {
            names: vec![package.name().to_string()],
            name: package.name().to_string(),
            sha256: pypi_sha256(package),
            requires: requires.collect(),
        }
    });
    conda.chain(pypi).collect()
}

fn packages_to_check(environment: &InstalledEnv, base: &InstalledEnv) -> BTreeSet<String> {
    let base = packages_of(base);
    let in_base: HashSet<Sha256Hash> = base.iter().filter_map(|package| package.sha256).collect();
    let names_of = |package: &'_ Package| package.names.clone();
    let base_names: HashSet<String> = base.iter().flat_map(names_of).collect();
    let packages = packages_of(environment);
    let is_new = |package: &Package| {
        package
            .sha256
            .is_none_or(|sha256| !in_base.contains(&sha256))
    };
    let moved: HashSet<String> = packages
        .iter()
        .filter(|package| {
            is_new(package) && package.names.iter().any(|name| base_names.contains(name))
        })
        .flat_map(names_of)
        .collect();
    packages
        .iter()
        .filter(|package| {
            let requires = &package.requires;
            is_new(package) || requires.iter().any(|name| moved.contains(name))
        })
        .map(|package| package.name.clone())
        .collect()
}

/// Give the owner of `dir` access to it again. The mode of a link is not the one of its target, thus
/// the caller makes sure that `dir` is a folder.
fn open_folder(dir: &Path) -> io::Result<()> {
    let mode = fs::symlink_metadata(dir)?.permissions().mode();
    if mode & 0o700 == 0o700 {
        return Ok(());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o7777 | 0o700))
}

/// Open each folder of `prefix`. A file keeps its mode: it can be a hard link into a cache.
fn open_folders(prefix: &Path) -> io::Result<()> {
    let mut next = vec![prefix.to_path_buf()];
    while let Some(dir) = next.pop() {
        open_folder(&dir)?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            // The type of a link is not the one of its target.
            if entry.file_type()?.is_dir() {
                next.push(entry.path());
            }
        }
    }
    Ok(())
}

fn remove_content(prefix: &Path) -> io::Result<()> {
    for entry in fs::read_dir(prefix)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// The code of a package can put a link in place of the prefix.
fn is_folder(prefix: &Path) -> bool {
    fs::symlink_metadata(prefix).is_ok_and(|meta| meta.is_dir())
}

fn is_still_folder(prefix: &Path) -> Result<()> {
    if is_folder(prefix) {
        return Ok(());
    }
    Err(PkgError::Install(format!(
        "`{}` is not a folder any more, thus the check changes nothing there",
        prefix.display()
    )))
}

/// Delete the content of a prefix. The folder is a mount point, thus it stays. The code of a package
/// ran there: it can shut each folder, also the prefix, and it can put a link in place of the prefix.
fn clear(prefix: &Path) -> Result<()> {
    let io_error = |source| PkgError::Io {
        path: prefix.display().to_string(),
        source,
    };
    is_still_folder(prefix)?;
    open_folder(prefix).map_err(io_error)?;
    match remove_content(prefix) {
        // Only this case needs the walk: its paths have a limit, and the ones of the removal do not.
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            open_folders(prefix).and_then(|()| remove_content(prefix))
        }
        result => result,
    }
    .map_err(io_error)
}
