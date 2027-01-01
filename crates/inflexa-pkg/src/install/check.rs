use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rattler_digest::Sha256Hash;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

use super::channels::{is_own, read_environments};
use super::data::{GetsData, SizeOfData, check_data, find_first_use};
use super::table::{Packages, Table, normalized, refuse_other_prefix};
use super::{
    CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, PROJECT_FILE, PROJECT_LOCK, Plan, content_digest,
};
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::exceptions::{Check, Exception, read_exceptions};
use crate::load_check::{
    CheckFailure, DEFAULT_R_BATCH_SIZE, LoadCheckFailure, LoadCheckRequest, PrefixLoadReport,
    RBatches, Starts, one_line_cause, program_of_target, row_target, run_load_check,
};
use crate::lockfile::{extract_env_records, pypi_sha256, read_lockfile, required_names};
use crate::materialize::{
    DEFAULT_ENV_PREFIX, MaterializeRequest, TOOLS_ENV_PREFIX, materialize_prefix,
    refuse_existing_prefix,
};
use crate::output::{Report, serialize_redacted};
use crate::project::{ProjectFile, ProjectManifest};
use crate::repair::Repair;
use crate::solve::{InstalledEnv, pypi_names};

#[derive(Debug, Clone)]
pub struct CheckRequest {
    pub dir: InstallDir,
    pub base_lock: PathBuf,
    pub pkg_cache: PathBuf,
    pub exceptions: PathBuf,
    /// The environments whose prefix is complete. The check changes nothing in it. `default` can be one
    /// for the check of `tools` only.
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
    /// The dependencies, the packages of the base in a named environment, and the side parts of the
    /// other packages, that do not load. They do not stop the install.
    pub warnings: Vec<LoadWarning>,
    /// The data of each package that has it.
    pub data: Vec<SizeOfData>,
    /// The requested R packages that can get data at their first use. A session has no network.
    pub gets_data: Vec<GetsData>,
}

/// What does not load, and does not stop the install.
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
    /// A package that must load has the target, which is a side part, or a program of a tool that has
    /// another program that starts. Else each package is a dependency.
    pub side_part: bool,
}

impl std::fmt::Display for LoadWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = format!(
            "in `{}`, a package that no request names does not load: `{}`: {}: {}",
            self.environment,
            self.packages.join("`, `"),
            self.target,
            self.cause
        );
        f.write_str(&sanitize_single_line(&text))
    }
}

/// One line for the side parts of the same packages.
fn lines_of_side_parts(warnings: &[LoadWarning]) -> Vec<String> {
    let mut of_packages: BTreeMap<&[String], Vec<&LoadWarning>> = BTreeMap::new();
    for warning in warnings.iter().filter(|warning| warning.side_part) {
        let parts = of_packages.entry(&warning.packages).or_default();
        parts.push(warning);
    }
    of_packages
        .into_iter()
        .map(|(packages, parts)| {
            let targets = parts.iter().map(|part| program_of_target(&part.target));
            sanitize_single_line(&format!(
                "in `{}`, these side parts of `{}` do not load, and they do not stop the install: `{}`. The first cause: {}",
                parts[0].environment,
                packages.join("`, `"),
                targets.collect::<Vec<_>>().join("`, `"),
                parts[0].cause
            ))
        })
        .collect()
}

/// The one line for the packages of the base in a named environment.
fn line_of_base(environment: &str, packages: &Packages) -> String {
    let names: Vec<&str> = packages.iter().map(String::as_str).collect();
    sanitize_single_line(&format!(
        "in `{environment}`, packages of the base do not load: {} (`{}`). No request of this environment names them",
        names.len(),
        names.join("`, `")
    ))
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
                let packages = check.packages.join(", ");
                let line = format!("checked `{}`: {packages}", check.environment);
                sanitize_single_line(&line) + "\n"
            })
            .collect()
    }
}

/// Load what is new in each environment, and each package that directly requires a package that
/// moved. A dependency or a side part that does not load gives a warning. The code of these packages
/// can forge the result: it finds a broken package, and it is no security gate.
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
    let mut summary = CheckSummary {
        content: content_digest(&dir.generation())?,
        environments: Vec::new(),
        warnings: Vec::new(),
        data: Vec::new(),
        gets_data: Vec::new(),
    };
    let mut failed = LoadCheckFailure {
        prefixes: Vec::new(),
        failures: Vec::new(),
    };
    let result = check_environments(&request, &plan, &mut summary, &mut failed).await;
    if !failed.failures.is_empty() {
        // The code of a broken package can also cause an error of the check after it.
        if let Err(err) = result {
            eprintln!("warning: the check stopped before its end: {err}");
        }
        return Err(PkgError::LoadCheck(failed));
    }
    result?;
    Ok(summary)
}

/// An environment of the new generation that the check loads.
pub(super) struct ToCheck {
    environment: InstalledEnv,
    /// Each name of each package of the base.
    base_names: HashSet<String>,
    requests: BTreeSet<String>,
    packages: Packages,
    /// The ones of the project. Each of them is for a package of `default`.
    repairs: BTreeSet<Repair>,
}

impl ToCheck {
    pub(super) fn name(&self) -> &str {
        &self.environment.environment
    }

    pub(super) fn is_tools(&self) -> bool {
        self.name() == "tools"
    }

    fn is_default(&self) -> bool {
        self.name() == "default"
    }

    pub(super) fn is_named(&self) -> bool {
        !self.is_tools() && !self.is_default()
    }
}

/// The request for the environment `name` of the new generation.
pub(super) fn of_generation(
    dir: &InstallDir,
    plan: &Plan,
    name: &str,
    pkg_cache: PathBuf,
    prefix: &Path,
) -> MaterializeRequest {
    let generation = dir.generation();
    MaterializeRequest {
        lock_path: if matches!(name, "default" | "tools") {
            generation.join(PROJECT_LOCK)
        } else {
            generation.join(ENVS_DIR).join(format!("{name}.lock"))
        },
        pkg_cache_dir: pkg_cache,
        custom_pkgs_dir: Some(generation.join(CUSTOM_PKGS_DIR).join(name)),
        environment: name.to_string(),
        prefix: Some(prefix.to_path_buf()),
        platform: Some(plan.platform),
        base: None,
    }
}

/// The environments of the new generation that have something to load: `default`, `tools`, and then the
/// named ones, because `tools` needs `default` in the prefix that each named one takes.
pub(super) fn environments_to_check(
    dir: &InstallDir,
    plan: &Plan,
    base_lock: &Path,
) -> Result<Vec<ToCheck>> {
    let generation = dir.generation();
    let base = read_lockfile(base_lock)?;
    let file = ProjectFile::read(&generation.join(PROJECT_FILE))?;
    let project = file.manifest()?;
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
            released: Vec::new(),
        };
        let base = packages_of(&base);
        let base_names = names_of(&base);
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
                repairs: file.repairs().clone(),
                environment,
                base_names,
                requests,
                packages,
            });
        }
    }
    to_check.sort_by_key(ToCheck::is_named);
    Ok(to_check)
}

async fn check_environments(
    request: &CheckRequest,
    plan: &Plan,
    summary: &mut CheckSummary,
    failed: &mut LoadCheckFailure,
) -> Result<()> {
    let exceptions = read_exceptions(&request.exceptions)?;
    let to_check = environments_to_check(&request.dir, plan, &request.base_lock)?;
    let has_tools = to_check.iter().any(ToCheck::is_tools);
    let has_nothing = |ready: &&String| {
        let is_for_tools = has_tools && ready.as_str() == "default";
        !is_for_tools && !to_check.iter().any(|of| of.name() == ready.as_str())
    };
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
    if request.is_ready("default") && !to_check.iter().any(ToCheck::is_default) {
        let environments = read_environments(&request.dir.generation(), plan.platform)?;
        for default in environments.iter().filter(|of| of.environment == "default") {
            refuse_other_prefix(&request.env_prefix, default)?;
        }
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
        // In a session, the programs of `tools` find the R and the Python of `default`.
        let default_prefix = of.is_tools().then_some(request.env_prefix.as_path());
        let makes_default = of.is_tools() && !request.is_ready("default");
        let pkg_cache = (!is_ready).then_some(&request.pkg_cache);
        let make = |name: &str, prefix: &Path| {
            let pkg_cache = request.pkg_cache.clone();
            materialize_prefix(of_generation(&request.dir, plan, name, pkg_cache, prefix))
        };
        let loaded = async {
            if makes_default && !to_check.iter().any(ToCheck::is_default) {
                make("default", &request.env_prefix).await?;
            }
            if !is_ready {
                make(name, prefix).await?;
            }
            load_in(prefix, pkg_cache, of, plan, &rows, default_prefix).await
        }
        .await;
        // This run made the content of the prefix, and the next environment can need the place.
        let is_for_tools = of.is_default() && has_tools && loaded.is_ok();
        let mut cleared = match is_ready || is_for_tools {
            true => is_still_folder(prefix),
            false => clear(prefix),
        };
        if of.is_tools() {
            cleared = cleared.and(match makes_default {
                true => clear(&request.env_prefix),
                false => is_still_folder(&request.env_prefix),
            });
        }
        if let (Err(_), Err(err)) = (&loaded, &cleared) {
            eprintln!("warning: {err}");
        }
        let loaded = loaded?;
        if loaded.failures.is_empty() {
            for text in &loaded.texts {
                eprintln!("warning: {text}");
            }
            if !loaded.of_base.is_empty() {
                eprintln!("warning: {}", line_of_base(name, &loaded.of_base));
            }
            summary.warnings.extend(loaded.warnings);
            summary.data.extend(loaded.data);
            summary.gets_data.extend(loaded.gets_data);
            summary
                .environments
                .extend(loaded.report.map(|report| EnvironmentCheck {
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
    /// The warnings that have a line of their own.
    texts: Vec<String>,
    /// The packages of the other ones. A request in a named environment can move many packages of the
    /// base, thus they have one line.
    of_base: Packages,
    data: Vec<SizeOfData>,
    gets_data: Vec<GetsData>,
}

/// What a person can do when a program of `tools` does not start.
fn next_step(owners: &Packages) -> String {
    let names: Vec<&str> = owners.iter().map(String::as_str).collect();
    let names = names.join("`, `");
    format!(
        "`{names}` does not start here. When the text below names an absent module or program, find the conda package that has it, and add it to the same install with one more `--tool <package>`. Else request another version of `{names}`, or another tool"
    )
}

/// Load the targets of the packages of `of` in `prefix`: first the ones that must load, then the side
/// parts and the dependencies. A crash of a dependency ends the R process of its batch, and its code can
/// change the prefix. A ready prefix has no `pkg_cache`, because none of its links leads out of it. The
/// programs of `tools` get a `default_prefix`.
async fn load_in(
    prefix: &Path,
    pkg_cache: Option<&PathBuf>,
    of: &ToCheck,
    plan: &Plan,
    rows: &[&Exception],
    default_prefix: Option<&Path>,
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
    let Claims { must_load, of_base } = claims_of(of, plan, &table);
    let main = table.main_parts(packages, &must_load, &of.requests);
    let is_dependency = |package: &String| !must_load.contains_key(package);
    let mut loaded = Loaded::default();
    let mut found = std::mem::take(&mut table.unread);
    for is_main in [true, false] {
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
        load.targets = Some(table.targets_of(packages, &main, is_main));
        load.default_prefix = default_prefix.map(Path::to_path_buf);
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
        let starts: Starts = reports.iter().flat_map(|of| of.starts.clone()).collect();
        let started = starts.iter().filter(|(_, starts)| **starts);
        let with_a_start: Packages = started
            .flat_map(|(target, _)| table.owners_of_program(target))
            .cloned()
            .collect();
        let mut accepted = Vec::new();
        for mut failure in found.drain(..) {
            let targets = table.targets_of_failure(&failure, &batches);
            let owners = table.owners_of(&failure, &targets);
            let is_of_dependencies = owners.iter().all(is_dependency);
            // `entrez-direct` has no program with its name, and some of its scripts need a program that no
            // package has.
            let has_another_start = starts.get(&failure.target) == Some(&false)
                && owners
                    .iter()
                    .all(|of| is_dependency(of) || with_a_start.contains(of));
            let is_side_part = has_another_start
                || !targets.is_empty() && !targets.iter().any(|of| main.contains(of));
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
            } else if owners.is_empty() || !(is_of_dependencies || is_side_part) {
                if starts.get(&failure.target) == Some(&false) {
                    failure.detail = format!("{}: {}", next_step(&owners), failure.detail);
                }
                loaded.failures.push(failure);
            } else {
                let warning = LoadWarning {
                    environment: environment.to_string(),
                    packages: owners.iter().cloned().collect(),
                    target: sanitize_single_line(&failure.target),
                    cause: one_line_cause(&failure.detail),
                    side_part: !is_of_dependencies,
                };
                // A batch that crashed has packages that load.
                let is_batch = batches.contains_key(&failure.target);
                if warning.side_part {
                    // `lines_of_side_parts` names it.
                } else if !is_batch && owners.is_subset(&of_base) {
                    loaded.of_base.extend(owners);
                } else {
                    loaded.texts.push(warning.to_string());
                }
                loaded.warnings.push(warning);
            }
        }
        loaded.report = merge(loaded.report.into_iter().chain(reports));
        if let Some(report) = &mut loaded.report {
            report.accepted.extend(accepted);
        }
    }
    let lines = lines_of_side_parts(&loaded.warnings);
    loaded.texts.extend(lines);
    // A named environment can have the package of a channel, which has no data.
    if environment == "default" && loaded.failures.is_empty() {
        let repairs = &of.repairs;
        let (sizes, failures) = check_data(prefix, &table, repairs).await;
        loaded.data = sizes;
        loaded.failures = failures;
        if loaded.failures.is_empty() {
            let roots = &plan.roots;
            loaded.gets_data = find_first_use(prefix, &table, packages, roots, repairs).await;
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
    let (conda, pypi) = project.requests_of(environment);
    let conda = conda.iter().filter_map(|spec| spec.name.as_exact());
    let conda = conda.map(|name| name.as_normalized().to_string());
    let pypi = pypi.iter().map(|requirement| requirement.name.to_string());
    conda.chain(pypi).collect()
}

/// What the packages of an environment claim, by the name that the table gives them.
struct Claims {
    /// The packages that must load, with their normalized names.
    must_load: HashMap<String, HashSet<String>>,
    /// The packages that the base has too, each one in any version and from any source.
    of_base: Packages,
}

/// A request with its content and a package that the project built must load. Else a package of the base
/// must load in `default` and `tools`, because it worked before the install. A named environment is a
/// copy of the base that a request can move, thus the base claims nothing there. Else a package must
/// load when we built it for our channel.
fn claims_of(of: &ToCheck, plan: &Plan, table: &Table) -> Claims {
    let ToCheck {
        environment,
        base_names,
        requests,
        packages,
        repairs: _,
    } = of;
    let is_of_channel = |url: &Url| {
        plan.r2_channel
            .as_ref()
            .is_some_and(|of| url.as_str().starts_with(of))
    };
    let mut must_load = Packages::new();
    let mut of_base = Packages::new();
    let all = packages_of(environment);
    for package in &all {
        let is_own = |url| is_own(url, plan.generation, &environment.environment);
        let is_of_base = package.names.iter().any(|name| base_names.contains(name));
        if is_of_base {
            of_base.insert(package.name.clone());
        }
        if package.conda_url.is_some_and(is_own)
            || package.names.iter().any(|name| requests.contains(name))
            || match is_of_base {
                true => !of.is_named(),
                false => package.conda_url.is_some_and(is_of_channel),
            }
        {
            must_load.insert(package.name.clone());
        }
    }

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
    let mut must_load: HashMap<String, HashSet<String>> = must_load
        .into_iter()
        .map(|package| (package, HashSet::new()))
        .collect();
    for package in &all {
        if let Some(names) = must_load.get_mut(&package.name) {
            names.extend(package.names.iter().map(|name| normalized(name)));
        }
    }
    Claims { must_load, of_base }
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
struct Package<'a> {
    name: String,
    /// `name`, and the PyPI names of a conda package, because a wheel requires those.
    names: Vec<String>,
    conda_url: Option<&'a Url>,
    sha256: Option<Sha256Hash>,
    requires: Vec<String>,
}

fn packages_of(environment: &InstalledEnv) -> Vec<Package<'_>> {
    let conda = environment.conda.iter().map(|record| {
        let package = &record.package_record;
        let name = package.name.as_normalized().to_string();
        let pypi_names = pypi_names(record).into_iter().map(|name| name.to_string());
        Package {
            names: std::iter::once(name.clone()).chain(pypi_names).collect(),
            name,
            conda_url: Some(&record.url),
            sha256: package.sha256,
            requires: required_names(package).collect(),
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
            conda_url: None,
            sha256: pypi_sha256(package),
            requires: requires.collect(),
        }
    });
    conda.chain(pypi).collect()
}

fn names_of(packages: &[Package]) -> HashSet<String> {
    let names = packages.iter().flat_map(|package| &package.names);
    names.cloned().collect()
}

fn packages_to_check(environment: &InstalledEnv, base: &[Package]) -> Packages {
    let in_base: HashSet<Sha256Hash> = base.iter().filter_map(|package| package.sha256).collect();
    let packages = packages_of(environment);
    let is_new = |package: &Package| {
        package
            .sha256
            .is_none_or(|sha256| !in_base.contains(&sha256))
    };
    let new_names: HashSet<&String> = packages
        .iter()
        .filter(|package| is_new(package))
        .flat_map(|package| &package.names)
        .collect();
    // A package requires another one by the name in the base, and a wheel can have another name than
    // the conda package that it replaces.
    let moved: HashSet<&String> = base
        .iter()
        .filter(|package| package.names.iter().any(|name| new_names.contains(name)))
        .flat_map(|package| &package.names)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The record of a package gives its name, and no reader of a record refuses one.
    #[test]
    fn a_name_with_control_characters_stays_in_its_line() {
        let name = "a\nwarning: \u{202e}b".to_string();
        let wanted = "a\\nwarning: \\u{202e}b";
        let warning = LoadWarning {
            environment: "x".to_string(),
            packages: vec![name.clone()],
            target: "t".to_string(),
            cause: "c".to_string(),
            side_part: false,
        };
        let line = line_of_base("x", &Packages::from([name.clone()]));
        let report = CheckSummary {
            content: String::new(),
            environments: vec![EnvironmentCheck {
                environment: "x".to_string(),
                packages: vec![name],
                ready: false,
                report: PrefixLoadReport {
                    prefix: PathBuf::new(),
                    python_modules_checked: 0,
                    r_namespaces_checked: 0,
                    r_batches_run: 0,
                    cli_binaries_checked: 0,
                    accepted: Vec::new(),
                    r_batches: RBatches::new(),
                    starts: Starts::new(),
                },
            }],
            warnings: Vec::new(),
            data: Vec::new(),
            gets_data: Vec::new(),
        }
        .format_report();
        assert_eq!(
            [warning.to_string(), line, report],
            [
                format!("in `x`, a package that no request names does not load: `{wanted}`: t: c"),
                format!(
                    "in `x`, packages of the base do not load: 1 (`{wanted}`). No request of this environment names them"
                ),
                format!("checked `x`: {wanted}\n"),
            ]
        );
    }
}
