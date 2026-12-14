mod conda;
mod pypi;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use rattler::install::{InstallDriver, PythonInfo, Transaction, unlink_package};
use rattler_conda_types::package::PathType;
use rattler_conda_types::prefix::Prefix;
use rattler_conda_types::{PackageName, PrefixRecord, RepoDataRecord, Subdir};
use uv_install_wheel::InstallState;

use crate::config::{is_forbidden_tools_r_package, is_supported_platform};
use crate::error::{PkgError, Result, format_error_chain};
use crate::lockfile::{normalize_lexical_path, read_lockfile, require_env_records};
use crate::materialize::conda::{
    CondaPackageSource, cache_dir_name, conda_destinations, index_custom_conda_archives,
    link_cached_conda_package, preflight_cached_conda, preflight_custom_conda_archive,
    unpack_and_link_custom_conda, validate_existing_prefix_records,
};
use crate::materialize::pypi::{
    ResolvedWheel, WheelDestinations, build_python_layout, index_custom_wheels,
    install_resolved_wheel, resolve_pypi_wheels, uninstall_managed_wheels,
};

pub use crate::materialize::conda::LinkStrategy;

pub const DEFAULT_ENV_PREFIX: &str = "/opt/env";
pub const TOOLS_ENV_PREFIX: &str = "/opt/tools";
const INSTALL_IO_CONCURRENCY_LIMIT: usize = 100;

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
    pub did_unpack_custom: bool,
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
            None if self.did_unpack_custom => "unpack",
            None => "unchanged",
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
    let env_records = require_env_records(&lock, &request.environment, target_platform)?;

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
            &env_records.conda,
            &env_records.pypi,
            &custom_conda_map,
            &custom_wheels,
        )?;
    }

    // Resolve and validate every conda package before creating or mutating the prefix.
    let (desired_conda, conda_sources, custom_conda_count) = resolve_conda_packages(
        &env_records.conda,
        &request.pkg_cache_dir,
        &custom_conda_map,
        target_platform,
    )
    .await?;

    // Collect and validate existing `conda-meta` records and build the transaction before any
    // prefix mutation so corrupt metadata, path traversal, or missing Python fail cleanly.
    let conda_meta_dir = target_prefix_path.join("conda-meta");
    let installed = match fs::symlink_metadata(&conda_meta_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(PkgError::Materialize(format!(
                "refusing to read symlinked `conda-meta` directory `{}`",
                conda_meta_dir.display()
            )));
        }
        Ok(meta) if meta.file_type().is_dir() => {
            let records =
                PrefixRecord::collect_from_prefix(&target_prefix_path).map_err(|source| {
                    PkgError::Io {
                        path: conda_meta_dir.display().to_string(),
                        source,
                    }
                })?;
            validate_existing_prefix_records(&records, &target_prefix_path)?;
            records
        }
        Ok(_) => {
            return Err(PkgError::Materialize(format!(
                "refusing non-directory `conda-meta` path `{}`",
                conda_meta_dir.display()
            )));
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
        Err(source) => {
            return Err(PkgError::Io {
                path: conda_meta_dir.display().to_string(),
                source,
            });
        }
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

    let python_info = transaction.python_info.clone();
    let needs_python_info = !env_records.pypi.is_empty()
        || !custom_wheels.is_empty()
        || desired_conda
            .iter()
            .any(|record| record.package_record.noarch.is_python());
    if needs_python_info {
        if python_info.is_none() {
            return Err(PkgError::Materialize(
                "environment contains `noarch: python` or PyPI packages but no `python` conda package"
                    .to_string(),
            ));
        }
        validate_prefix_for_python_scripts(&target_prefix_path)?;
    }

    let resolved_wheels = resolve_pypi_wheels(
        &env_records.pypi,
        &request.pkg_cache_dir,
        &custom_wheels,
        target_platform,
        python_info.as_ref(),
        &env_records.virtual_packages,
    )?;
    refuse_shared_wheel_conda_paths(&resolved_wheels, &conda_sources, python_info.as_ref())?;

    // Remove previously materialized `inflexa-pkg` wheels before running the conda transaction so
    // obsolete wheel files and console scripts do not linger across re-materializations.
    if target_prefix_path.is_dir() {
        let removed_records: Vec<&PrefixRecord> = transaction.removed_packages().collect();
        uninstall_managed_wheels(&target_prefix_path, &installed, &removed_records)?;
    }

    let prefix = Prefix::create(&target_prefix_path).map_err(|source| PkgError::Io {
        path: target_prefix_path.display().to_string(),
        source,
    })?;

    let driver = InstallDriver::builder()
        .execute_link_scripts(false)
        .with_io_concurrency_limit(INSTALL_IO_CONCURRENCY_LIMIT)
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

    driver
        .remove_empty_directories(
            &transaction.operations,
            transaction.unchanged_packages(),
            &prefix,
        )
        .map_err(|err| {
            PkgError::Materialize(format!(
                "failed to remove obsolete directories before linking: {}",
                format_error_chain(&err)
            ))
        })?;

    let mut observed_strategy: Option<LinkStrategy> = None;
    let mut did_unpack_custom = false;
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
            CondaPackageSource::CustomArchive(custom) => {
                unpack_and_link_custom_conda(
                    new_record,
                    &custom,
                    &prefix,
                    &driver,
                    target_platform,
                    python_info.as_ref(),
                )
                .await?;
                did_unpack_custom = true;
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
            match install_resolved_wheel(wheel, &layout, prefix.path(), &install_state)? {
                Some(strategy) => {
                    if observed_strategy.is_none() {
                        observed_strategy = Some(strategy);
                    }
                }
                None => {
                    did_unpack_custom = true;
                }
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
        did_unpack_custom,
    })
}

fn resolve_target_prefix(environment: &str, explicit_prefix: Option<PathBuf>) -> Result<PathBuf> {
    let raw = match explicit_prefix {
        Some(prefix) => {
            if prefix.as_os_str().is_empty() {
                return Err(PkgError::Usage("`--prefix` must not be empty".to_string()));
            }
            prefix
        }
        None => match environment {
            "default" => PathBuf::from(DEFAULT_ENV_PREFIX),
            "tools" => PathBuf::from(TOOLS_ENV_PREFIX),
            other => {
                return Err(PkgError::Usage(format!(
                    "`--prefix` is required when materializing environment `{other}` (only `default` -> `{DEFAULT_ENV_PREFIX}` and `tools` -> `{TOOLS_ENV_PREFIX}` have default prefixes)"
                )));
            }
        },
    };

    let raw_str = raw
        .to_str()
        .ok_or_else(|| PkgError::Usage("`--prefix` must be valid UTF-8".to_string()))?;
    if raw_str.chars().any(char::is_control) {
        return Err(PkgError::Usage(
            "`--prefix` must not contain control characters".to_string(),
        ));
    }

    let absolute = if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir()
            .map_err(|source| PkgError::Io {
                path: ".".to_string(),
                source,
            })?
            .join(raw)
    };
    let normalized = normalize_lexical_path(&absolute);
    if normalized.as_os_str().is_empty() {
        return Err(PkgError::Usage(
            "`--prefix` resolved to an empty path".to_string(),
        ));
    }
    Ok(normalized)
}

fn validate_prefix_for_python_scripts(target_prefix: &Path) -> Result<()> {
    let prefix_str = target_prefix
        .to_str()
        .ok_or_else(|| PkgError::Usage("`--prefix` must be valid UTF-8".to_string()))?;
    if prefix_str
        .chars()
        .any(|ch| matches!(ch, '"' | '\'' | '$' | '`' | '\\'))
    {
        return Err(PkgError::Usage(
            "`--prefix` must not contain shell quote metacharacters (`\"`, `'`, `$`, `` ` ``, `\\`) when materializing Python entry points".to_string(),
        ));
    }
    Ok(())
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

// `uv` replaces each file that it writes, so a path that a conda package also writes would
// belong to two records. Refuse each overlap before the prefix exists.
fn refuse_shared_wheel_conda_paths(
    wheels: &[ResolvedWheel],
    conda_sources: &BTreeMap<String, CondaPackageSource>,
    python_info: Option<&PythonInfo>,
) -> Result<()> {
    let Some(python_info) = python_info else {
        return Ok(());
    };
    if wheels.is_empty() {
        return Ok(());
    }
    let mut owners: BTreeMap<PathBuf, (&str, PathType)> = BTreeMap::new();
    for (key, source) in conda_sources {
        for (path, path_type) in conda_destinations(source, python_info) {
            owners.insert(path, (key, path_type));
        }
    }
    let site_packages = normalize_lexical_path(&python_info.site_packages_path);
    for wheel in wheels {
        if let Some((conda_path, key, wheel_path)) =
            first_conda_overlap(&wheel.destinations, &owners, &site_packages)
        {
            return Err(PkgError::Materialize(format!(
                "PyPI wheel `{}` and conda package `{key}` both install `{}` (wheel path `{}`)",
                wheel.filename,
                conda_path.display(),
                wheel_path.display()
            )));
        }
    }
    Ok(())
}

/// The first conda path that a wheel would replace, remove, or write through, with its package
/// key and the wheel path:
/// - a conda path at or below a directory that the wheel owns (`.dist-info`, `.data`), or at or
///   below a wheel file
/// - a conda file or softlink above a wheel file: the wheel writes through the softlink, or
///   fails on the file after the prefix changed
/// - a conda `__pycache__/` path in a directory above a wheel file below `site-packages`:
///   `uninstall_wheel` removes `__pycache__` of each such directory on the next run
fn first_conda_overlap<'a>(
    wheel: &'a WheelDestinations,
    owners: &'a BTreeMap<PathBuf, (&'a str, PathType)>,
    site_packages: &Path,
) -> Option<(&'a Path, &'a str, &'a Path)> {
    // `Path` orders by component, so each path below `dir` follows `dir` at once.
    let at_or_below = |dir: &Path| {
        owners
            .range::<Path, _>((Bound::Included(dir), Bound::Unbounded))
            .take_while(move |(path, _)| path.starts_with(dir))
            .map(|(path, (key, _))| (path.as_path(), *key))
            .next()
    };
    for dir in [&wheel.dist_info_dir, &wheel.data_dir] {
        if let Some((path, key)) = at_or_below(dir) {
            return Some((path, key, dir));
        }
    }
    for file in &wheel.files {
        if let Some((path, key)) = at_or_below(file) {
            return Some((path, key, file));
        }
        for ancestor in file.ancestors().skip(1) {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            if let Some((path, (key, path_type))) = owners.get_key_value(ancestor)
                && *path_type != PathType::Directory
            {
                return Some((path, key, file));
            }
            if ancestor.starts_with(site_packages)
                && ancestor != site_packages
                && let Some((path, key)) = at_or_below(&ancestor.join("__pycache__"))
            {
                return Some((path, key, file));
            }
        }
    }
    None
}

async fn resolve_conda_packages(
    locked_conda: &[RepoDataRecord],
    pkg_cache_dir: &Path,
    custom_conda_map: &BTreeMap<String, (PathBuf, rattler_conda_types::package::IndexJson)>,
    target_platform: Subdir,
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
        if locked_by_name
            .insert(record.package_record.name.clone(), key.clone())
            .is_some()
        {
            return Err(PkgError::Lock(format!(
                "duplicate conda package `{}` in lockfile",
                record.package_record.name.as_normalized()
            )));
        }

        let cached_dir = pkg_cache_dir.join(&key);
        if cached_dir.is_dir() {
            let preflight =
                preflight_cached_conda(&cached_dir, &record.package_record, &key, target_platform)?;
            sources.insert(key, CondaPackageSource::CachedDir(Box::new(preflight)));
            desired.push(record.clone());
            continue;
        }

        if let Some((archive_path, index_json)) = custom_conda_map.get(&key) {
            if !record.package_record.subdir.is_empty() {
                if index_json.subdir.as_deref() != Some(record.package_record.subdir.as_str()) {
                    return Err(PkgError::Materialize(format!(
                        "custom conda package `{key}` (`{}`) subdir mismatch: expected `{}`, found `{}`",
                        archive_path.display(),
                        record.package_record.subdir,
                        index_json.subdir.as_deref().unwrap_or("<missing>")
                    )));
                }
            } else if !matches!(
                index_json.subdir.as_deref(),
                Some(s) if s == target_platform.as_str() || s == "noarch"
            ) {
                return Err(PkgError::Materialize(format!(
                    "custom conda package `{key}` (`{}`) subdir `{}` is incompatible with target platform `{target_platform}`",
                    archive_path.display(),
                    index_json.subdir.as_deref().unwrap_or("<missing>")
                )));
            }
            if index_json.noarch != record.package_record.noarch {
                return Err(PkgError::Materialize(format!(
                    "custom conda package `{key}` (`{}`) noarch mismatch: expected `{:?}`, found `{:?}`",
                    archive_path.display(),
                    record.package_record.noarch,
                    index_json.noarch
                )));
            }
            let preflight =
                preflight_custom_conda_archive(archive_path, &record.package_record, &key)?;
            used_custom_keys.insert(key.clone());
            custom_conda_count += 1;
            sources.insert(key, CondaPackageSource::CustomArchive(preflight));
            desired.push(record.clone());
            continue;
        }

        return Err(PkgError::Materialize(format!(
            "conda package `{key}` is absent from `pkg-cache` (`{}`) and `custom-pkgs` (offline mode never downloads)",
            pkg_cache_dir.display()
        )));
    }

    let mut seen_unmatched_names: BTreeMap<PackageName, String> = BTreeMap::new();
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
        if let Some(prev_key) = seen_unmatched_names.insert(index_json.name.clone(), key.clone()) {
            return Err(PkgError::Materialize(format!(
                "duplicate custom conda package `{}`: `{prev_key}` and `{key}`",
                index_json.name.as_normalized()
            )));
        }
        let subdir_ok = matches!(
            index_json.subdir.as_deref(),
            Some(s) if s == target_platform.as_str() || s == "noarch"
        );
        if !subdir_ok {
            return Err(PkgError::Materialize(format!(
                "custom conda package `{key}` (`{}`) has incompatible subdir `{}` for target platform `{target_platform}`",
                archive_path.display(),
                index_json.subdir.as_deref().unwrap_or("<missing>")
            )));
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
        let preflight = preflight_custom_conda_archive(archive_path, &record.package_record, key)?;
        custom_conda_count += 1;
        sources.insert(key.clone(), CondaPackageSource::CustomArchive(preflight));
        desired.push(record);
    }

    // `python_site_packages_path` becomes the `site-packages` destination for `noarch: python`
    // entries and wheels. conda-forge sets it to the native path from Python 3.13 on, so accept
    // that value and refuse any other, because a different value would redirect package files.
    for record in &desired {
        if record.package_record.name.as_normalized() != "python" {
            continue;
        }
        let Some(site_packages_path) = record.package_record.python_site_packages_path.as_deref()
        else {
            continue;
        };
        let native =
            PythonInfo::from_version(&record.package_record.version, None, target_platform)
                .map_err(|_| {
                    PkgError::Lock(format!(
                        "conda package `python` version `{}` has no numeric major.minor",
                        record.package_record.version
                    ))
                })?
                .site_packages_path;
        if Path::new(site_packages_path) != native.as_path() {
            return Err(PkgError::Lock(format!(
                "conda package `python` sets `python_site_packages_path` to `{site_packages_path}`, expected `{}`",
                native.display()
            )));
        }
    }

    Ok((desired, sources, custom_conda_count))
}
