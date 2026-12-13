mod conda;
mod pypi;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rattler::install::{InstallDriver, PythonInfo, Transaction, unlink_package};
use rattler_conda_types::prefix::Prefix;
use rattler_conda_types::{PackageName, PrefixRecord, RepoDataRecord, Subdir};
use uv_install_wheel::InstallState;

use crate::config::{is_forbidden_tools_r_package, is_supported_platform};
use crate::error::{PkgError, Result, format_error_chain};
use crate::lockfile::{read_lockfile, require_env_records};
use crate::materialize::conda::{
    CondaPackageSource, cache_dir_name, index_custom_conda_archives, link_cached_conda_package,
    preflight_cached_conda, unpack_and_link_custom_conda,
};
use crate::materialize::pypi::{
    build_python_layout, index_custom_wheels, install_resolved_wheel, resolve_pypi_wheels,
    uninstall_managed_wheels,
};

pub use crate::materialize::conda::LinkStrategy;

pub const DEFAULT_ENV_PREFIX: &str = "/opt/env";
pub const TOOLS_ENV_PREFIX: &str = "/opt/tools";

#[derive(Debug, Clone)]
pub struct MaterializeRequest {
    pub lock_path: PathBuf,
    pub pkg_cache_dir: PathBuf,
    pub custom_pkgs_dir: Option<PathBuf>,
    pub environment: String,
    pub prefix: Option<PathBuf>,
    pub platform: Option<Subdir>,
}

#[derive(Debug, Clone)]
pub struct MaterializeSummary {
    pub environment: String,
    pub platform: Subdir,
    pub prefix: PathBuf,
    pub conda_packages: usize,
    pub custom_conda_packages: usize,
    pub pypi_packages: usize,
    pub link_strategy: Option<LinkStrategy>,
}

impl MaterializeSummary {
    pub fn format_report(&self) -> String {
        let mode = match self.link_strategy {
            Some(LinkStrategy::SameFilesystem {
                prefer_reflink: true,
            }) => "reflink/hardlink",
            Some(LinkStrategy::SameFilesystem {
                prefer_reflink: false,
            }) => "hardlink",
            Some(LinkStrategy::Symlink) => "symlink",
            None => "unpack",
        };
        format!(
            "materialized `{}` ({}) -> {} ({} conda, {} custom conda, {} pypi, mode: {mode})\n",
            self.environment,
            self.platform,
            self.prefix.display(),
            self.conda_packages,
            self.custom_conda_packages,
            self.pypi_packages
        )
    }
}

pub async fn materialize_prefix(request: MaterializeRequest) -> Result<MaterializeSummary> {
    let target_prefix_path = resolve_target_prefix(&request.environment, request.prefix)?;
    let target_platform = resolve_target_platform(request.platform)?;

    if !request.pkg_cache_dir.is_dir() {
        return Err(PkgError::Materialize(format!(
            "package cache directory `{}` does not exist or is not a directory",
            request.pkg_cache_dir.display()
        )));
    }

    let lock = read_lockfile(&request.lock_path)?;
    let (locked_conda, locked_pypi) =
        require_env_records(&lock, &request.environment, target_platform)?;

    let (custom_conda_map, custom_wheels) = match request.custom_pkgs_dir.as_deref() {
        Some(dir) => {
            if !dir.is_dir() {
                return Err(PkgError::Materialize(format!(
                    "custom-pkgs directory `{}` does not exist or is not a directory",
                    dir.display()
                )));
            }
            (index_custom_conda_archives(dir)?, index_custom_wheels(dir)?)
        }
        None => (BTreeMap::new(), Vec::new()),
    };

    if request.environment == "tools" {
        validate_tools_environment(
            &locked_conda,
            &locked_pypi,
            &custom_conda_map,
            &custom_wheels,
        )?;
    }

    // Resolve and validate every conda and PyPI package before creating or mutating the prefix.
    let (desired_conda, conda_sources, custom_conda_count) =
        resolve_conda_packages(&locked_conda, &request.pkg_cache_dir, &custom_conda_map).await?;

    let resolved_wheels =
        resolve_pypi_wheels(&locked_pypi, &request.pkg_cache_dir, &custom_wheels)?;

    let needs_python_info = !resolved_wheels.is_empty()
        || desired_conda
            .iter()
            .any(|record| record.package_record.noarch.is_python());
    let python_info = compute_python_info(&desired_conda, target_platform)?;
    if needs_python_info && python_info.is_none() {
        return Err(PkgError::Materialize(
            "environment contains `noarch: python` or PyPI packages but no `python` conda package"
                .to_string(),
        ));
    }

    // Build the conda transaction before mutating an existing prefix so corrupt `conda-meta`
    // records or transaction errors fail before uninstalling wheels.
    let installed = if target_prefix_path.join("conda-meta").is_dir() {
        PrefixRecord::collect_from_prefix(&target_prefix_path).map_err(|source| PkgError::Io {
            path: target_prefix_path.join("conda-meta").display().to_string(),
            source,
        })?
    } else {
        Vec::new()
    };

    let transaction = Transaction::from_current_and_desired(
        installed.iter(),
        desired_conda.iter(),
        None,
        None,
        target_platform,
    )
    .map_err(|err| {
        PkgError::Materialize(format!(
            "failed to build install transaction: {}",
            format_error_chain(&err)
        ))
    })?
    .to_owned();

    // Remove previously materialized `inflexa-pkg` wheels before running the conda transaction so
    // obsolete wheel files and console scripts do not linger across re-materializations.
    if target_prefix_path.is_dir() {
        uninstall_managed_wheels(&target_prefix_path)?;
    }

    let prefix = Prefix::create(&target_prefix_path).map_err(|source| PkgError::Io {
        path: target_prefix_path.display().to_string(),
        source,
    })?;

    let driver = InstallDriver::builder()
        .execute_link_scripts(false)
        .with_prefix_records(
            transaction
                .unchanged_packages()
                .iter()
                .chain(transaction.removed_packages()),
        )
        .finish();

    for operation in &transaction.operations {
        if let Some(old_record) = operation.record_to_remove() {
            driver.clobber_registry().unregister_paths(old_record);
            unlink_package(&prefix, old_record).await.map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to unlink `{}`: {}",
                    old_record.repodata_record.identifier,
                    format_error_chain(&err)
                ))
            })?;
        }
    }

    let mut observed_strategy: Option<LinkStrategy> = None;
    let mut remaining_sources = conda_sources;

    for operation in &transaction.operations {
        let Some(new_record) = operation.record_to_install() else {
            continue;
        };
        let key = cache_dir_name(&new_record.package_record)?;
        let source = remaining_sources.remove(&key).ok_or_else(|| {
            PkgError::Materialize(format!(
                "internal error: missing preflight source for `{key}`"
            ))
        })?;
        match source {
            CondaPackageSource::CachedDir(preflight) => {
                let strategy = link_cached_conda_package(
                    new_record,
                    *preflight,
                    &prefix,
                    &driver,
                    target_platform,
                    python_info.as_ref(),
                )
                .await?;
                observed_strategy = Some(strategy);
            }
            CondaPackageSource::CustomArchive(archive_path) => {
                unpack_and_link_custom_conda(
                    new_record,
                    &archive_path,
                    &prefix,
                    &driver,
                    target_platform,
                    python_info.as_ref(),
                )
                .await?;
            }
        }
    }

    driver
        .post_process(&transaction, &prefix, None)
        .map_err(|err| {
            PkgError::Materialize(format!(
                "failed to post-process prefix: {}",
                format_error_chain(&err)
            ))
        })?;

    if !resolved_wheels.is_empty() {
        // Preflight guarantees `python_info` is `Some` whenever `resolved_wheels` is non-empty.
        let py_info = python_info.as_ref().expect(
            "python_info verified present above before mutating prefix when wheels are non-empty",
        );
        let layout = build_python_layout(prefix.path(), py_info)?;
        let install_state = InstallState::default();
        for wheel in &resolved_wheels {
            if let Some(strategy) =
                install_resolved_wheel(wheel, &layout, prefix.path(), &install_state)?
                && observed_strategy.is_none()
            {
                observed_strategy = Some(strategy);
            }
        }
    }

    Ok(MaterializeSummary {
        environment: request.environment,
        platform: target_platform,
        prefix: target_prefix_path,
        conda_packages: desired_conda.len().saturating_sub(custom_conda_count),
        custom_conda_packages: custom_conda_count,
        pypi_packages: resolved_wheels.len(),
        link_strategy: observed_strategy,
    })
}

fn resolve_target_prefix(environment: &str, explicit_prefix: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(prefix) = explicit_prefix {
        return Ok(prefix);
    }
    match environment {
        "default" => Ok(PathBuf::from(DEFAULT_ENV_PREFIX)),
        "tools" => Ok(PathBuf::from(TOOLS_ENV_PREFIX)),
        other => Err(PkgError::Usage(format!(
            "`--prefix` is required when materializing environment `{other}` (only `default` -> `{DEFAULT_ENV_PREFIX}` and `tools` -> `{TOOLS_ENV_PREFIX}` have default prefixes)"
        ))),
    }
}

fn resolve_target_platform(requested: Option<Subdir>) -> Result<Subdir> {
    let subdir = match requested {
        Some(subdir) => subdir,
        None => Subdir::current().ok_or_else(|| {
            PkgError::Usage(
                "could not determine host platform; pass `--platform` explicitly".to_string(),
            )
        })?,
    };
    if !is_supported_platform(subdir) {
        return Err(PkgError::Usage(format!(
            "unsupported platform `{subdir}`; supported platforms are linux-64, linux-aarch64, osx-64, osx-arm64"
        )));
    }
    Ok(subdir)
}

fn validate_tools_environment(
    locked_conda: &[RepoDataRecord],
    locked_pypi: &[rattler_lock::PypiPackageData],
    custom_conda: &BTreeMap<String, (PathBuf, rattler_conda_types::package::IndexJson)>,
    custom_wheels: &[(PathBuf, uv_distribution_filename::WheelFilename)],
) -> Result<()> {
    if !locked_pypi.is_empty() {
        let names: Vec<&str> = locked_pypi.iter().map(|pkg| pkg.name().as_ref()).collect();
        return Err(PkgError::Lock(format!(
            "environment `tools` must not contain PyPI packages: {}",
            names.join(", ")
        )));
    }
    if !custom_wheels.is_empty() {
        return Err(PkgError::Lock(
            "environment `tools` must not install custom PyPI wheels".to_string(),
        ));
    }
    for record in locked_conda {
        let name = record.package_record.name.as_normalized();
        if is_forbidden_tools_r_package(name) {
            return Err(PkgError::Lock(format!(
                "environment `tools` contains forbidden R package `{name}`; `tools` must contain zero R packages"
            )));
        }
    }
    for (_, index_json) in custom_conda.values() {
        let name = index_json.name.as_normalized();
        if is_forbidden_tools_r_package(name) {
            return Err(PkgError::Lock(format!(
                "custom package `{name}` is forbidden in `tools`; `tools` must contain zero R packages"
            )));
        }
    }
    Ok(())
}

async fn resolve_conda_packages(
    locked_conda: &[RepoDataRecord],
    pkg_cache_dir: &Path,
    custom_conda_map: &BTreeMap<String, (PathBuf, rattler_conda_types::package::IndexJson)>,
) -> Result<(
    Vec<RepoDataRecord>,
    BTreeMap<String, CondaPackageSource>,
    usize,
)> {
    let mut desired = Vec::with_capacity(locked_conda.len() + custom_conda_map.len());
    let mut sources: BTreeMap<String, CondaPackageSource> = BTreeMap::new();
    let mut locked_by_name: BTreeMap<PackageName, String> = BTreeMap::new();
    let mut used_custom_keys: BTreeSet<String> = BTreeSet::new();
    let mut custom_conda_count = 0usize;

    for record in locked_conda {
        let key = cache_dir_name(&record.package_record)?;
        locked_by_name.insert(record.package_record.name.clone(), key.clone());

        let cached_dir = pkg_cache_dir.join(&key);
        if cached_dir.is_dir() {
            let preflight = preflight_cached_conda(&cached_dir, &record.package_record, &key)?;
            sources.insert(key, CondaPackageSource::CachedDir(Box::new(preflight)));
            desired.push(record.clone());
            continue;
        }

        if let Some((archive_path, _)) = custom_conda_map.get(&key) {
            used_custom_keys.insert(key.clone());
            custom_conda_count += 1;
            sources.insert(key, CondaPackageSource::CustomArchive(archive_path.clone()));
            desired.push(record.clone());
            continue;
        }

        return Err(PkgError::Materialize(format!(
            "conda package `{key}` is absent from `pkg-cache` (`{}`) and `custom-pkgs` (offline mode never downloads)",
            pkg_cache_dir.display()
        )));
    }

    for (key, (archive_path, index_json)) in custom_conda_map {
        if used_custom_keys.contains(key) {
            continue;
        }
        if let Some(locked_key) = locked_by_name.get(&index_json.name) {
            if locked_key != key {
                return Err(PkgError::Materialize(format!(
                    "custom conda package `{key}` (`{}`) conflicts with locked package `{locked_key}`",
                    archive_path.display()
                )));
            }
            continue;
        }

        let record =
            rattler_package_streaming::fs::repodata_record_from_package_archive(archive_path)
                .await
                .map_err(|err| {
                    PkgError::Materialize(format!(
                        "failed to inspect custom conda archive `{}`: {}",
                        archive_path.display(),
                        format_error_chain(&err)
                    ))
                })?;
        custom_conda_count += 1;
        sources.insert(
            key.clone(),
            CondaPackageSource::CustomArchive(archive_path.clone()),
        );
        desired.push(record);
    }

    Ok((desired, sources, custom_conda_count))
}

fn compute_python_info(
    records: &[RepoDataRecord],
    target_platform: Subdir,
) -> Result<Option<PythonInfo>> {
    let Some(python_record) = records
        .iter()
        .find(|record| record.package_record.name.as_normalized() == "python")
    else {
        return Ok(None);
    };
    let info = PythonInfo::from_python_record(&python_record.package_record, target_platform)
        .map_err(|err| {
            PkgError::Materialize(format!(
                "failed to derive Python layout from `{}`: {err}",
                python_record.identifier
            ))
        })?;
    Ok(Some(info))
}
