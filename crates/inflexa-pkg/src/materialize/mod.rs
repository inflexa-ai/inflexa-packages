pub mod conda;
pub mod pypi;
pub(crate) mod wheel_identity;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::ops::Bound;
use std::path::{Path, PathBuf};

use rattler::install::{InstallDriver, PythonInfo, Transaction};
use rattler_conda_types::package::PathType;
use rattler_conda_types::prefix::Prefix;
use rattler_conda_types::{PackageName, PrefixRecord, RepoDataRecord, Subdir};
use schemars::JsonSchema;
use serde::Serialize;
use uv_install_wheel::InstallState;
use walkdir::WalkDir;

use crate::config::{is_forbidden_tools_r_package, is_supported_platform};
use crate::error::{PkgError, Result, canonical_dir, format_error_chain};
use crate::lockfile::{normalize_lexical_path, read_lockfile, require_env_records};
use crate::materialize::conda::{
    CondaIndexExpectation, CondaPackageSource, CustomConda, cache_dir_name, conda_destinations,
    index_custom_conda_archives, link_cached_conda_package, preflight_cached_conda,
    preflight_custom_conda_archive, unpack_and_link_custom_conda, validate_conda_index_json,
};
use crate::materialize::pypi::{
    ResolvedWheel, WheelDestinations, build_python_layout, index_custom_wheels,
    install_resolved_wheel, resolve_pypi_wheels,
};
use crate::output::{ErrorReport, Report, serialize_path, variant_name};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
pub enum LinkMode {
    #[serde(rename = "reflink/hardlink")]
    ReflinkHardlink,
    #[serde(rename = "hardlink")]
    Hardlink,
    #[serde(rename = "symlink")]
    Symlink,
    #[serde(rename = "unpack")]
    Unpack,
    #[serde(rename = "none")]
    None,
}

impl LinkMode {
    fn new(strategy: Option<LinkStrategy>, did_unpack_custom: bool) -> Self {
        match strategy {
            Some(LinkStrategy::SameFilesystem {
                prefer_reflink: true,
            }) => Self::ReflinkHardlink,
            Some(LinkStrategy::SameFilesystem {
                prefer_reflink: false,
            }) => Self::Hardlink,
            Some(LinkStrategy::Symlink) => Self::Symlink,
            None if did_unpack_custom => Self::Unpack,
            None => Self::None,
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct MaterializeSummary {
    pub environment: String,
    #[schemars(with = "String")]
    pub platform: Subdir,
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub prefix: PathBuf,
    pub conda_packages: usize,
    pub custom_conda_packages: usize,
    pub pypi_packages: usize,
    pub mode: LinkMode,
    pub copied_executable_bytes: u64,
    pub prefix_bytes: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum MaterializeResult {
    Materialized(MaterializeSummary),
    Error { error: ErrorReport },
}

impl MaterializeResult {
    pub fn from_run(run: Result<MaterializeSummary>) -> Self {
        match run {
            Ok(summary) => Self::Materialized(summary),
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

impl Report for MaterializeSummary {
    fn format_report(&self) -> String {
        let mode = variant_name(&self.mode);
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
    refuse_existing_prefix(&target_prefix_path)?;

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
    )?;

    let transaction = Transaction::from_current_and_desired(
        std::iter::empty::<&PrefixRecord>(),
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

    let prefix = Prefix::create(&target_prefix_path).map_err(|source| PkgError::Io {
        path: target_prefix_path.display().to_string(),
        source,
    })?;

    let driver = InstallDriver::builder()
        .execute_link_scripts(false)
        .with_io_concurrency_limit(INSTALL_IO_CONCURRENCY_LIMIT)
        .finish();

    let mut observed_strategy: Option<LinkStrategy> = None;
    let mut did_unpack_custom = false;
    let mut copied_executable_bytes = 0u64;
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
                let (strategy, copied) = link_cached_conda_package(
                    new_record,
                    *preflight,
                    &prefix,
                    &driver,
                    target_platform,
                    python_info.as_ref(),
                )
                .await?;
                observed_strategy = Some(strategy);
                copied_executable_bytes = copied_executable_bytes.saturating_add(copied);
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
                (Some(strategy), copied) => {
                    if observed_strategy.is_none() {
                        observed_strategy = Some(strategy);
                    }
                    copied_executable_bytes = copied_executable_bytes.saturating_add(copied);
                }
                (None, _) => {
                    did_unpack_custom = true;
                }
            }
        }
    }

    link_proj_data_for_r(prefix.path())?;

    let prefix_bytes = compute_prefix_bytes(prefix.path())?;

    Ok(MaterializeSummary {
        environment: request.environment,
        platform: target_platform,
        prefix: target_prefix_path,
        conda_packages: desired_conda.len().saturating_sub(custom_conda_count),
        custom_conda_packages: custom_conda_count,
        pypi_packages: resolved_wheels.len(),
        mode: LinkMode::new(observed_strategy, did_unpack_custom),
        copied_executable_bytes,
        prefix_bytes,
    })
}

// PROJ removes the last two parts of the path of `libproj.so` as text, and looks for `share/proj`
// there. R loads it as `lib/R/library/<package>/libs/../../../../libproj.so`, thus PROJ looks in
// `lib/R/share/proj`. Its built-in path does not work: the prefix replacement leaves NUL bytes in it.
// Without the data, `sf` and `terra` load, and then give a wrong distance with only a warning.
fn link_proj_data_for_r(prefix: &Path) -> Result<()> {
    let share = prefix.join("lib/R/share");
    if !prefix.join("share/proj").is_dir() || !share.is_dir() {
        return Ok(());
    }
    let real = canonical_dir(&share, "lib/R/share")?;
    if real != canonical_dir(prefix, "--prefix")?.join("lib/R/share") {
        return Err(PkgError::Materialize(format!(
            "`lib/R/share` is not a real directory of the prefix, it is `{}`",
            real.display()
        )));
    }
    let link = share.join("proj");
    match std::os::unix::fs::symlink("../../../share/proj", &link) {
        Err(source) if source.kind() != ErrorKind::AlreadyExists => Err(PkgError::Io {
            path: link.display().to_string(),
            source,
        }),
        _ => Ok(()),
    }
}

fn compute_prefix_bytes(prefix: &Path) -> Result<u64> {
    let mut total = 0u64;
    #[cfg(unix)]
    let mut seen: HashSet<(u64, u64)> = HashSet::new();

    for entry in WalkDir::new(prefix).follow_links(false) {
        let entry = entry.map_err(|err| {
            let path = err.path().unwrap_or(prefix).display().to_string();
            match err.into_io_error() {
                Some(source) => PkgError::Io { path, source },
                None => PkgError::Materialize(format!("failed walking prefix `{path}`")),
            }
        })?;
        let file_type = entry.file_type();
        if file_type.is_dir() {
            continue;
        }
        let meta = if file_type.is_file() {
            entry.metadata().map_err(|err| {
                let path = entry.path().display().to_string();
                match err.into_io_error() {
                    Some(source) => PkgError::Io { path, source },
                    None => PkgError::Materialize(format!("failed stating `{path}`")),
                }
            })?
        } else if file_type.is_symlink() {
            match fs::metadata(entry.path()) {
                Ok(target_meta) if target_meta.is_file() => target_meta,
                Ok(_) => continue,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(PkgError::Io {
                        path: entry.path().display().to_string(),
                        source,
                    });
                }
            }
        } else {
            continue;
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if !seen.insert((meta.dev(), meta.ino())) {
                continue;
            }
        }
        total = total.saturating_add(meta.len());
    }

    Ok(total)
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

// `materialize` only creates a prefix: each generation is built fresh (`ARCHITECTURE.md`), so it
// never reads or reconciles the files of an earlier run.
pub(crate) fn refuse_existing_prefix(target_prefix: &Path) -> Result<()> {
    let is_empty_dir = match fs::symlink_metadata(target_prefix) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(PkgError::Io {
                path: target_prefix.display().to_string(),
                source,
            });
        }
        Ok(meta) if meta.file_type().is_dir() => fs::read_dir(target_prefix)
            .map_err(|source| PkgError::Io {
                path: target_prefix.display().to_string(),
                source,
            })?
            .next()
            .is_none(),
        Ok(_) => false,
    };
    if is_empty_dir {
        return Ok(());
    }
    Err(PkgError::Usage(format!(
        "`--prefix` `{}` already exists and is not an empty directory; `materialize` only creates a new prefix",
        target_prefix.display()
    )))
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

pub(crate) fn resolve_target_platform(requested: Option<Subdir>) -> Result<Subdir> {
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
    custom_conda: &BTreeMap<String, CustomConda>,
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
    for custom in custom_conda.values() {
        let name = custom.index_json.name.as_normalized();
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
    for wheel in wheels {
        if let Some((conda_path, key, wheel_path)) =
            first_conda_overlap(&wheel.destinations, &owners)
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
fn first_conda_overlap<'a>(
    wheel: &'a WheelDestinations,
    owners: &'a BTreeMap<PathBuf, (&'a str, PathType)>,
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
        }
    }
    None
}

fn resolve_conda_packages(
    locked_conda: &[RepoDataRecord],
    pkg_cache_dir: &Path,
    custom_conda_map: &BTreeMap<String, CustomConda>,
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

        // A project can lock an archive that has the name, version, and build of a cached package,
        // but other bytes. The cache has no digest that shows it, thus the archive comes first.
        if let Some(CustomConda {
            archive_path,
            index_json,
            ..
        }) = custom_conda_map.get(&key)
        {
            validate_conda_index_json(
                index_json,
                CondaIndexExpectation::LockedRecord {
                    expected: &record.package_record,
                    target_platform,
                },
                &format!("{key} ({})", archive_path.display()),
                "custom conda package",
            )?;
            let preflight =
                preflight_custom_conda_archive(archive_path, &record.package_record, &key)?;
            used_custom_keys.insert(key.clone());
            custom_conda_count += 1;
            sources.insert(key, CondaPackageSource::CustomArchive(preflight));
            desired.push(record.clone());
            continue;
        }

        let cached_dir = pkg_cache_dir.join(&key);
        if cached_dir.is_dir() {
            let preflight =
                preflight_cached_conda(&cached_dir, &record.package_record, &key, target_platform)?;
            sources.insert(key, CondaPackageSource::CachedDir(Box::new(preflight)));
            desired.push(record.clone());
            continue;
        }

        return Err(PkgError::Materialize(format!(
            "conda package `{key}` is absent from `pkg-cache` (`{}`) and `custom-pkgs` (offline mode never downloads)",
            pkg_cache_dir.display()
        )));
    }

    let mut seen_unmatched_names: BTreeMap<PackageName, String> = BTreeMap::new();
    for (key, custom) in custom_conda_map {
        let CustomConda {
            archive_path,
            index_json,
            ..
        } = custom;
        if used_custom_keys.contains(key) {
            continue;
        }
        if let Some(locked_key) = locked_by_name.get(&index_json.name) {
            return Err(PkgError::Materialize(format!(
                "custom conda package `{key}` (`{}`) conflicts with locked package `{locked_key}`",
                archive_path.display()
            )));
        }
        if let Some(prev_key) = seen_unmatched_names.insert(index_json.name.clone(), key.clone()) {
            return Err(PkgError::Materialize(format!(
                "duplicate custom conda package `{}`: `{prev_key}` and `{key}`",
                index_json.name.as_normalized()
            )));
        }
        validate_conda_index_json(
            index_json,
            CondaIndexExpectation::TargetPlatform {
                expected_cache_key: None,
                target_platform,
            },
            &format!("{key} ({})", archive_path.display()),
            "custom conda package",
        )?;

        let record = custom.record()?;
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
