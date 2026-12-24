use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rattler_conda_types::{MatchSpec, ParseStrictness};
use rattler_digest::Sha256Hash;
use schemars::JsonSchema;
use serde::Serialize;

use super::channels::read_environments;
use super::{CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, PROJECT_LOCK, Plan, content_digest};
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::exceptions::{Check, read_exceptions};
use crate::load_check::{
    DEFAULT_R_BATCH_SIZE, LoadCheckFailure, LoadCheckRequest, PrefixLoadReport, row_target,
    run_load_check,
};
use crate::lockfile::{extract_env_records, pypi_sha256, read_lockfile};
use crate::materialize::{
    DEFAULT_ENV_PREFIX, MaterializeRequest, TOOLS_ENV_PREFIX, materialize_prefix,
    refuse_existing_prefix,
};
use crate::output::Report;
use crate::solve::{InstalledEnv, pypi_names};

#[derive(Debug, Clone)]
pub struct CheckRequest {
    pub dir: InstallDir,
    pub base_lock: PathBuf,
    pub pkg_cache: PathBuf,
    pub exceptions: PathBuf,
    /// Empty folders that receive the environments. A named environment is at `env_prefix`, as in
    /// use, after `default`.
    pub env_prefix: PathBuf,
    pub tools_prefix: PathBuf,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CheckSummary {
    /// The sha256 of the content of the new generation, which `activate` compares.
    pub content: String,
    pub environments: Vec<EnvironmentCheck>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentCheck {
    pub environment: String,
    pub packages: Vec<String>,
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
/// moved. The code of these packages can forge the result: it finds a broken package, and it is no
/// security gate.
pub async fn check(request: CheckRequest) -> Result<CheckSummary> {
    for prefix in [&request.env_prefix, &request.tools_prefix] {
        refuse_existing_prefix(prefix)?;
    }
    let dir = &request.dir;
    let plan = Plan::read(dir)?;
    let generation = dir.generation();
    let content = content_digest(&generation)?;
    let base = read_lockfile(&request.base_lock)?;
    let exceptions = read_exceptions(&request.exceptions)?;

    let active = match plan.active(dir) {
        Some(active) => read_environments(&active, plan.platform)?,
        None => Vec::new(),
    };

    let mut environments = Vec::new();
    let mut failed = LoadCheckFailure {
        prefixes: Vec::new(),
        failures: Vec::new(),
    };
    for environment in read_environments(&generation, plan.platform)? {
        let name = environment.environment.clone();
        let is_tools = name == "tools";
        let lock = if is_tools || name == "default" {
            PathBuf::from(PROJECT_LOCK)
        } else {
            Path::new(ENVS_DIR).join(format!("{name}.lock"))
        };
        let base_name = if is_tools { "tools" } else { "default" };
        let (conda, pypi) = extract_env_records(&base, base_name, plan.platform)?;
        let base = InstalledEnv {
            environment: base_name.to_string(),
            platform: plan.platform,
            conda,
            pypi,
        };
        let packages = packages_to_check(&environment, &base);
        // The active generation passed its check with these packages.
        let is_active = active
            .iter()
            .any(|active| active.environment == name && has_same_archives(active, &environment));
        if packages.is_empty() || is_active {
            continue;
        }
        let (prefix, use_prefix) = if is_tools {
            (&request.tools_prefix, TOOLS_ENV_PREFIX)
        } else {
            (&request.env_prefix, DEFAULT_ENV_PREFIX)
        };
        materialize_prefix(MaterializeRequest {
            lock_path: generation.join(&lock),
            pkg_cache_dir: request.pkg_cache.clone(),
            custom_pkgs_dir: Some(generation.join(CUSTOM_PKGS_DIR).join(&name)),
            environment: name.clone(),
            prefix: Some(prefix.clone()),
            platform: Some(plan.platform),
        })
        .await?;
        let mut load = LoadCheckRequest::new(
            vec![prefix.clone()],
            Some(request.pkg_cache.clone()),
            DEFAULT_R_BATCH_SIZE,
            None,
        )?;
        load.packages = packages.clone();
        let (mut prefixes, failures) = match run_load_check(load).await {
            Ok(summary) => (summary.prefixes, Vec::new()),
            Err(PkgError::LoadCheck(failure)) => (failure.prefixes, failure.failures),
            Err(err) => return Err(err),
        };
        // This run made the content of the prefix, and the next environment can need the place.
        clear(prefix)?;

        // The rows are for the versions of the catalog, and a user cannot change them. Thus only
        // the package and the target count, and a row without a failure is no error.
        let rows: Vec<_> = exceptions
            .iter()
            .filter(|row| {
                row.check == Check::LoadCheck
                    && row.platform == plan.platform
                    && row.prefix == Path::new(use_prefix)
                    && packages.contains(&row.package)
            })
            .map(row_target)
            .collect();
        let (accepted, failures): (Vec<_>, Vec<_>) = failures
            .into_iter()
            .partition(|failure| rows.contains(&(failure.category, failure.target.clone())));
        for failure in &accepted {
            eprintln!(
                "warning: `{name}` has a known failure of the catalog: {}: {}",
                sanitize_single_line(&failure.target),
                sanitize_single_line(&failure.detail)
            );
        }
        if let Some(report) = prefixes.first_mut() {
            report.accepted = accepted;
        }
        if failures.is_empty() {
            environments.extend(prefixes.into_iter().map(|report| EnvironmentCheck {
                environment: name.clone(),
                packages: packages.iter().cloned().collect(),
                report,
            }));
        } else {
            failed.prefixes.extend(prefixes);
            failed
                .failures
                .extend(failures.into_iter().map(|mut failure| {
                    failure.detail = format!("in the environment `{name}`: {}", failure.detail);
                    failure
                }));
        }
    }
    if !failed.failures.is_empty() {
        return Err(PkgError::LoadCheck(failed));
    }
    Ok(CheckSummary {
        content,
        environments,
    })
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

/// Give the owner of `prefix` access to each folder of it again. The code of a package ran there and
/// can shut each one, also the prefix. A file keeps its mode: it can be a hard link into a cache.
fn open_folders(prefix: &Path) -> Result<()> {
    let mut next = vec![prefix.to_path_buf()];
    while let Some(dir) = next.pop() {
        let io_error = |source| PkgError::Io {
            path: dir.display().to_string(),
            source,
        };
        let mode = fs::symlink_metadata(&dir)
            .map_err(io_error)?
            .permissions()
            .mode();
        if mode & 0o700 != 0o700 {
            let mode = fs::Permissions::from_mode(mode & 0o7777 | 0o700);
            fs::set_permissions(&dir, mode).map_err(io_error)?;
        }
        for entry in fs::read_dir(&dir).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            // The type of a link is not the one of its target.
            if entry.file_type().map_err(io_error)?.is_dir() {
                next.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Delete the content of a prefix. The folder is a mount point, thus it stays.
fn clear(prefix: &Path) -> Result<()> {
    open_folders(prefix)?;
    let io_error = |source| PkgError::Io {
        path: prefix.display().to_string(),
        source,
    };
    for entry in fs::read_dir(prefix).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        if entry.file_type().map_err(io_error)?.is_dir() {
            fs::remove_dir_all(entry.path()).map_err(io_error)?;
        } else {
            fs::remove_file(entry.path()).map_err(io_error)?;
        }
    }
    Ok(())
}
