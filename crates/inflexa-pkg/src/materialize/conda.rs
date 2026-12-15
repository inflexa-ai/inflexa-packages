use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use filetime::FileTime;
use rattler::install::{
    AppleCodeSignBehavior, ExternalSymlinkPolicy, InstallDriver, InstallOptions, LinkMethod,
    PythonInfo, link_file, link_package, python_entry_point_template,
};
use rattler_conda_types::package::{
    AboutJson, EntryPoint, Files, IndexJson, LinkJson, NoArchLinks, PackageFile, PathType,
    PathsEntry, PathsJson, PythonEntryPoints,
};
use rattler_conda_types::prefix::Prefix;
use rattler_conda_types::prefix_record::{self, Link, LinkType};
use rattler_conda_types::utils::ensure_safe_path_component;
use rattler_conda_types::{PackageName, PackageRecord, PrefixRecord, RepoDataRecord, Subdir};
use rattler_digest::{Md5, Md5Hash, Sha256, Sha256Hash, compute_bytes_digest, compute_file_digest};
use rattler_package_streaming::ExtractError;
use tempfile::{Builder, NamedTempFile};
use uv_install_wheel::reserved_script_name;

use crate::elf_audit::{ElfHeadError, read_at_most, read_elf_head};
use crate::error::{PkgError, Result, format_error_chain};
use crate::lockfile::normalize_lexical_path;

static ATOMIC_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkStrategy {
    SameFilesystem { prefer_reflink: bool },
    Symlink,
}

#[derive(Debug, Clone)]
pub(crate) struct PreflightCondaPackage {
    pub(crate) package_dir: PathBuf,
    pub(crate) index_json: IndexJson,
    pub(crate) paths_json: PathsJson,
    pub(crate) link_json: Option<LinkJson>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreflightCustomConda {
    pub(crate) archive_path: PathBuf,
    pub(crate) sha256: Sha256Hash,
    pub(crate) md5: Option<Md5Hash>,
    pub(crate) entries: Vec<(PathBuf, PathType)>,
    pub(crate) is_noarch_python: bool,
    pub(crate) entry_point_commands: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum CondaPackageSource {
    CachedDir(Box<PreflightCondaPackage>),
    CustomArchive(PreflightCustomConda),
}

pub(crate) fn cache_dir_name(record: &PackageRecord) -> Result<String> {
    let dir_name = format!(
        "{}-{}-{}",
        record.name.as_normalized(),
        record.version,
        record.build
    );
    ensure_safe_path_component(&dir_name).map_err(|err| {
        PkgError::Lock(format!(
            "unsafe package identifier `{dir_name}` in lockfile: {err}"
        ))
    })?;
    Ok(dir_name)
}

pub(crate) fn cache_dir_name_from_index(index: &IndexJson) -> Result<String> {
    let dir_name = format!(
        "{}-{}-{}",
        index.name.as_normalized(),
        index.version,
        index.build
    );
    ensure_safe_path_component(&dir_name).map_err(|err| {
        PkgError::Materialize(format!(
            "unsafe package identifier `{dir_name}` in custom package metadata: {err}"
        ))
    })?;
    Ok(dir_name)
}

pub(crate) fn preflight_cached_conda(
    package_dir: &Path,
    expected: &PackageRecord,
    cache_key: &str,
    target_platform: Subdir,
) -> Result<PreflightCondaPackage> {
    validate_conda_package_dir(
        package_dir,
        expected,
        cache_key,
        target_platform,
        "cached conda package",
    )
}

pub(crate) fn preflight_custom_conda_archive(
    archive_path: &Path,
    expected: &PackageRecord,
    cache_key: &str,
) -> Result<PreflightCustomConda> {
    let actual_sha256 =
        compute_file_digest::<Sha256>(archive_path).map_err(|source| PkgError::Io {
            path: archive_path.display().to_string(),
            source,
        })?;
    if let Some(expected_sha256) = expected.sha256
        && actual_sha256 != expected_sha256
    {
        return Err(PkgError::Materialize(format!(
            "custom conda package `{cache_key}` (`{}`) sha256 digest mismatch",
            archive_path.display()
        )));
    }

    let actual_md5 = if let Some(expected_md5) = expected.md5 {
        let computed = compute_file_digest::<Md5>(archive_path).map_err(|source| PkgError::Io {
            path: archive_path.display().to_string(),
            source,
        })?;
        if computed != expected_md5 {
            return Err(PkgError::Materialize(format!(
                "custom conda package `{cache_key}` (`{}`) md5 digest mismatch",
                archive_path.display()
            )));
        }
        Some(computed)
    } else {
        None
    };

    let mut entries = Vec::new();
    match rattler_package_streaming::seek::read_package_file::<PathsJson>(archive_path) {
        Ok(paths_json) => {
            for entry in &paths_json.paths {
                validate_relative_package_path(&entry.relative_path, cache_key)?;
                reject_reserved_bin_entry(
                    &entry.relative_path,
                    &expected.name,
                    expected.noarch.is_python(),
                    cache_key,
                )?;
                entries.push((entry.relative_path.clone(), entry.path_type));
            }
        }
        Err(ExtractError::MissingComponent) => {
            match rattler_package_streaming::seek::read_package_file::<Files>(archive_path) {
                Ok(files) => {
                    for path in &files.files {
                        validate_relative_package_path(path, cache_key)?;
                        reject_reserved_bin_entry(
                            path,
                            &expected.name,
                            expected.noarch.is_python(),
                            cache_key,
                        )?;
                        entries.push((PathBuf::from(path), PathType::HardLink));
                    }
                }
                Err(ExtractError::MissingComponent) => {
                    return Err(PkgError::Materialize(format!(
                        "custom conda package `{cache_key}` (`{}`) is missing `info/paths.json` and `info/files`",
                        archive_path.display()
                    )));
                }
                Err(err) => {
                    return Err(PkgError::Materialize(format!(
                        "custom conda package `{cache_key}` (`{}`) has invalid `info/files`: {}",
                        archive_path.display(),
                        format_error_chain(&err)
                    )));
                }
            }
        }
        Err(err) => {
            return Err(PkgError::Materialize(format!(
                "custom conda package `{cache_key}` (`{}`) has invalid `info/paths.json`: {}",
                archive_path.display(),
                format_error_chain(&err)
            )));
        }
    }

    let mut entry_point_commands = Vec::new();
    if expected.noarch.is_python() {
        match rattler_package_streaming::seek::read_package_file::<LinkJson>(archive_path) {
            Ok(link_json) => {
                for entry_point in noarch_python_entry_points(&link_json) {
                    validate_entry_point_command(entry_point, cache_key)?;
                    entry_point_commands.push(entry_point.command.clone());
                }
            }
            Err(ExtractError::MissingComponent) => {}
            Err(err) => {
                return Err(PkgError::Materialize(format!(
                    "custom conda package `{cache_key}` (`{}`) has invalid `info/link.json`: {}",
                    archive_path.display(),
                    format_error_chain(&err)
                )));
            }
        }
    }

    Ok(PreflightCustomConda {
        archive_path: archive_path.to_path_buf(),
        sha256: actual_sha256,
        md5: actual_md5,
        entries,
        is_noarch_python: expected.noarch.is_python(),
        entry_point_commands,
    })
}

/// The prefix-relative paths that a desired conda package writes, each with its path type: each
/// entry through the `noarch: python` remap of `rattler`, and `bin/<command>` for each
/// `noarch: python` entry point (`write_unix_python_entry_point`).
pub(crate) fn conda_destinations(
    source: &CondaPackageSource,
    python_info: &PythonInfo,
) -> Vec<(PathBuf, PathType)> {
    let (paths, is_noarch_python, commands): (Vec<(&Path, PathType)>, bool, Vec<&str>) =
        match source {
            CondaPackageSource::CachedDir(preflight) => (
                preflight
                    .paths_json
                    .paths
                    .iter()
                    .map(|entry| (entry.relative_path.as_path(), entry.path_type))
                    .collect(),
                preflight.index_json.noarch.is_python(),
                preflight
                    .link_json
                    .iter()
                    .flat_map(noarch_python_entry_points)
                    .map(|entry_point| entry_point.command.as_str())
                    .collect(),
            ),
            CondaPackageSource::CustomArchive(custom) => (
                custom
                    .entries
                    .iter()
                    .map(|(path, path_type)| (path.as_path(), *path_type))
                    .collect(),
                custom.is_noarch_python,
                custom
                    .entry_point_commands
                    .iter()
                    .map(String::as_str)
                    .collect(),
            ),
        };
    let mut destinations = Vec::with_capacity(paths.len() + commands.len());
    for (path, path_type) in paths {
        let target = if is_noarch_python {
            python_info.get_python_noarch_target_path(path)
        } else {
            std::borrow::Cow::Borrowed(path)
        };
        destinations.push((normalize_lexical_path(&target), path_type));
    }
    for command in commands {
        destinations.push((
            normalize_lexical_path(&python_info.bin_dir.join(command)),
            PathType::HardLink,
        ));
    }
    destinations
}

fn noarch_python_entry_points(link_json: &LinkJson) -> &[EntryPoint] {
    match &link_json.noarch {
        NoArchLinks::Python(py_links) => &py_links.entry_points,
        NoArchLinks::Generic => &[],
    }
}

fn validate_conda_package_dir(
    package_dir: &Path,
    expected: &PackageRecord,
    cache_key: &str,
    target_platform: Subdir,
    label: &str,
) -> Result<PreflightCondaPackage> {
    let canonical_dir = fs::canonicalize(package_dir).map_err(|source| PkgError::Io {
        path: package_dir.display().to_string(),
        source,
    })?;

    let index_json = IndexJson::from_package_directory(&canonical_dir).map_err(|err| {
        PkgError::Materialize(format!(
            "{label} `{cache_key}` is incomplete or invalid (`info/index.json`): {err}"
        ))
    })?;

    if index_json.name.as_normalized() != expected.name.as_normalized()
        || index_json.version != expected.version
        || index_json.build != expected.build
    {
        return Err(PkgError::Materialize(format!(
            "{label} `{cache_key}` metadata mismatch: found `{}-{}-{}`",
            index_json.name.as_normalized(),
            index_json.version,
            index_json.build
        )));
    }
    if !expected.subdir.is_empty() {
        if index_json.subdir.as_deref() != Some(expected.subdir.as_str()) {
            return Err(PkgError::Materialize(format!(
                "{label} `{cache_key}` subdir mismatch: expected `{}`, found `{}`",
                expected.subdir,
                index_json.subdir.as_deref().unwrap_or("<missing>")
            )));
        }
    } else if !matches!(
        index_json.subdir.as_deref(),
        Some(s) if s == target_platform.as_str() || s == "noarch"
    ) {
        return Err(PkgError::Materialize(format!(
            "{label} `{cache_key}` subdir `{}` is incompatible with target platform `{target_platform}`",
            index_json.subdir.as_deref().unwrap_or("<missing>")
        )));
    }
    if index_json.noarch != expected.noarch {
        return Err(PkgError::Materialize(format!(
            "{label} `{cache_key}` noarch mismatch: expected `{:?}`, found `{:?}`",
            expected.noarch, index_json.noarch
        )));
    }

    let paths_json = PathsJson::from_package_directory_with_deprecated_fallback(&canonical_dir)
        .map_err(|err| {
            PkgError::Materialize(format!(
                "{label} `{cache_key}` is incomplete or invalid (`info/paths.json`): {err}"
            ))
        })?;

    for entry in &paths_json.paths {
        validate_relative_package_path(&entry.relative_path, cache_key)?;
        reject_reserved_bin_entry(
            &entry.relative_path,
            &index_json.name,
            index_json.noarch.is_python(),
            cache_key,
        )?;
        ensure_no_escaping_ancestors(&canonical_dir, &entry.relative_path, cache_key)?;
        let source_path = canonical_dir.join(&entry.relative_path);
        match entry.path_type {
            PathType::HardLink => {
                let meta = fs::symlink_metadata(&source_path).map_err(|_| {
                    PkgError::Materialize(format!(
                        "{label} `{cache_key}` is incomplete: missing payload file `{}`",
                        entry.relative_path.display()
                    ))
                })?;
                if !meta.file_type().is_file() {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{cache_key}` entry `{}` declared as regular file is not a regular file",
                        entry.relative_path.display()
                    )));
                }
            }
            PathType::SoftLink => {
                let meta = fs::symlink_metadata(&source_path).map_err(|_| {
                    PkgError::Materialize(format!(
                        "{label} `{cache_key}` is incomplete: missing softlink `{}`",
                        entry.relative_path.display()
                    ))
                })?;
                if !meta.file_type().is_symlink() {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{cache_key}` entry `{}` declared as softlink is not a symlink",
                        entry.relative_path.display()
                    )));
                }
                let link_target = fs::read_link(&source_path).map_err(|source| PkgError::Io {
                    path: source_path.display().to_string(),
                    source,
                })?;
                validate_symlink_target_within_root(&entry.relative_path, &link_target, cache_key)?;
            }
            PathType::Directory => {
                if let Ok(meta) = fs::symlink_metadata(&source_path)
                    && !meta.file_type().is_dir()
                {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{cache_key}` directory entry `{}` is not a real directory",
                        entry.relative_path.display()
                    )));
                }
            }
        }
    }

    let link_json = if index_json.noarch.is_python() {
        match LinkJson::from_package_directory(&canonical_dir) {
            Ok(link_json) => {
                for entry_point in noarch_python_entry_points(&link_json) {
                    validate_entry_point_command(entry_point, cache_key)?;
                }
                Some(link_json)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                return Err(PkgError::Materialize(format!(
                    "{label} `{cache_key}` has invalid `info/link.json`: {err}"
                )));
            }
        }
    } else {
        None
    };

    Ok(PreflightCondaPackage {
        package_dir: canonical_dir,
        index_json,
        paths_json,
        link_json,
    })
}

pub(crate) fn probe_link_strategy(
    sample_file: &Path,
    target_prefix: &Path,
) -> Result<LinkStrategy> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let sample_meta = fs::metadata(sample_file).map_err(|source| PkgError::Io {
            path: sample_file.display().to_string(),
            source,
        })?;
        let target_meta = fs::metadata(target_prefix).map_err(|source| PkgError::Io {
            path: target_prefix.display().to_string(),
            source,
        })?;
        if sample_meta.dev() != target_meta.dev() {
            return Ok(LinkStrategy::Symlink);
        }
    }

    let probe_dir = Builder::new()
        .prefix(".inflexa-linkprobe-")
        .tempdir_in(target_prefix)
        .map_err(|source| PkgError::Io {
            path: target_prefix.display().to_string(),
            source,
        })?;
    let probe_dst = probe_dir.path().join("probe");

    if reflink_copy::reflink(sample_file, &probe_dst).is_ok() {
        return Ok(LinkStrategy::SameFilesystem {
            prefer_reflink: true,
        });
    }

    match fs::hard_link(sample_file, &probe_dst) {
        Ok(()) => Ok(LinkStrategy::SameFilesystem {
            prefer_reflink: false,
        }),
        Err(err) if is_cross_fs_or_readonly_link_err(&err) => Ok(LinkStrategy::Symlink),
        Err(source) => Err(PkgError::Io {
            path: probe_dst.display().to_string(),
            source,
        }),
    }
}

fn is_cross_fs_or_readonly_link_err(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::CrossesDevices
            | ErrorKind::ReadOnlyFilesystem
            | ErrorKind::PermissionDenied
            | ErrorKind::Unsupported
    )
}

pub(crate) async fn link_cached_conda_package(
    record: &RepoDataRecord,
    preflight: PreflightCondaPackage,
    target_prefix: &Prefix,
    driver: &InstallDriver,
    target_platform: Subdir,
    python_info: Option<&PythonInfo>,
) -> Result<LinkStrategy> {
    let sample_file = preflight.package_dir.join(IndexJson::package_path());
    let strategy = probe_link_strategy(&sample_file, target_prefix.path())?;
    let package_dir = preflight.package_dir.clone();

    match strategy {
        LinkStrategy::SameFilesystem { prefer_reflink } => {
            let link_json = preflight.link_json;
            let is_noarch_python = preflight.index_json.noarch.is_python();
            let options = InstallOptions {
                paths_json: Some(preflight.paths_json),
                index_json: Some(preflight.index_json),
                link_json: empty_python_link_json_override(is_noarch_python),
                allow_symbolic_links: Some(true),
                allow_hard_links: Some(true),
                allow_ref_links: Some(prefer_reflink),
                platform: Some(target_platform),
                python_info: python_info.cloned(),
                external_symlink_policy: ExternalSymlinkPolicy::Deny,
                ..InstallOptions::default()
            };

            let mut paths = link_package(&package_dir, target_prefix, driver, options)
                .await
                .map_err(|err| {
                    PkgError::Materialize(format!(
                        "failed to link `{}`: {}",
                        record.identifier,
                        format_error_chain(&err)
                    ))
                })?;

            if is_noarch_python
                && let Some(link_json) = link_json
                && let Some(py_info) = python_info
            {
                append_atomic_python_entry_points(target_prefix, &link_json, py_info, &mut paths)?;
            }

            write_prefix_record(
                target_prefix,
                record,
                paths,
                Some(package_dir.clone()),
                Link {
                    source: package_dir,
                    link_type: Some(LinkType::HardLink),
                },
            )?;
        }
        LinkStrategy::Symlink => {
            let paths = link_conda_cross_fs(
                record,
                preflight,
                target_prefix,
                driver,
                target_platform,
                python_info,
            )?;

            write_prefix_record(
                target_prefix,
                record,
                paths,
                Some(package_dir.clone()),
                Link {
                    source: package_dir,
                    link_type: Some(LinkType::SoftLink),
                },
            )?;
        }
    }

    Ok(strategy)
}

pub(crate) async fn unpack_and_link_custom_conda(
    record: &RepoDataRecord,
    custom: &PreflightCustomConda,
    target_prefix: &Prefix,
    driver: &InstallDriver,
    target_platform: Subdir,
    python_info: Option<&PythonInfo>,
) -> Result<()> {
    // Stage extraction inside the target prefix so hardlinks/reflinks stay on one filesystem
    // and installed files remain owned inside the prefix once the staging directory drops.
    let staging = Builder::new()
        .prefix(".inflexa-conda-unpack-")
        .tempdir_in(target_prefix.path())
        .map_err(|source| PkgError::Io {
            path: target_prefix.path().display().to_string(),
            source,
        })?;

    let archive_for_extract = custom.archive_path.clone();
    let staging_path = staging.path().to_path_buf();
    let extract_result = tokio::task::spawn_blocking(move || {
        rattler_package_streaming::fs::extract_conda(&archive_for_extract, &staging_path)
    })
    .await
    .map_err(|err| PkgError::Materialize(format!("custom package extract task failed: {err}")))?
    .map_err(|err| {
        PkgError::Materialize(format!(
            "failed to extract `{}`: {}",
            custom.archive_path.display(),
            format_error_chain(&err)
        ))
    })?;

    if extract_result.sha256 != custom.sha256 {
        return Err(PkgError::Materialize(format!(
            "custom conda archive `{}` changed sha256 digest between preflight and extraction",
            custom.archive_path.display()
        )));
    }
    if let Some(expected_md5) = custom.md5
        && extract_result.md5 != expected_md5
    {
        return Err(PkgError::Materialize(format!(
            "custom conda archive `{}` changed md5 digest between preflight and extraction",
            custom.archive_path.display()
        )));
    }

    let key = cache_dir_name(&record.package_record)?;
    let validated = validate_conda_package_dir(
        staging.path(),
        &record.package_record,
        &key,
        target_platform,
        "custom conda package",
    )?;
    let link_json = validated.link_json;
    let is_noarch_python = validated.index_json.noarch.is_python();

    let options = InstallOptions {
        paths_json: Some(validated.paths_json),
        index_json: Some(validated.index_json),
        link_json: empty_python_link_json_override(is_noarch_python),
        allow_symbolic_links: Some(true),
        allow_hard_links: Some(true),
        allow_ref_links: None,
        platform: Some(target_platform),
        python_info: python_info.cloned(),
        external_symlink_policy: ExternalSymlinkPolicy::Deny,
        ..InstallOptions::default()
    };

    let mut paths = link_package(staging.path(), target_prefix, driver, options)
        .await
        .map_err(|err| {
            PkgError::Materialize(format!(
                "failed to install custom package `{}`: {}",
                custom.archive_path.display(),
                format_error_chain(&err)
            ))
        })?;

    if is_noarch_python
        && let Some(link_json) = link_json
        && let Some(py_info) = python_info
    {
        append_atomic_python_entry_points(target_prefix, &link_json, py_info, &mut paths)?;
    }

    let canonical_archive =
        fs::canonicalize(&custom.archive_path).unwrap_or_else(|_| custom.archive_path.clone());
    write_prefix_record(
        target_prefix,
        record,
        paths,
        None,
        Link {
            source: canonical_archive,
            link_type: Some(LinkType::Copy),
        },
    )?;

    Ok(())
}

fn link_conda_cross_fs(
    record: &RepoDataRecord,
    preflight: PreflightCondaPackage,
    target_prefix: &Prefix,
    driver: &InstallDriver,
    target_platform: Subdir,
    python_info: Option<&PythonInfo>,
) -> Result<Vec<prefix_record::PathsEntry>> {
    let target_prefix_str = target_prefix.path().to_str().ok_or_else(|| {
        PkgError::Materialize("target prefix path is not valid UTF-8".to_string())
    })?;

    let PreflightCondaPackage {
        package_dir,
        index_json,
        paths_json,
        link_json,
    } = preflight;

    let noarch_python_info = if index_json.noarch.is_python() {
        Some(python_info.ok_or_else(|| {
            PkgError::Materialize(format!(
                "cannot install `noarch: python` package `{}` without a `python` package in the environment",
                record.identifier
            ))
        })?)
    } else {
        None
    };

    let computed_paths: Vec<(PathsEntry, PathBuf)> = paths_json
        .paths
        .into_iter()
        .map(|entry| {
            let dest = match noarch_python_info {
                Some(py_info) => py_info
                    .get_python_noarch_target_path(&entry.relative_path)
                    .into_owned(),
                None => entry.relative_path.clone(),
            };
            (entry, dest)
        })
        .collect();

    let clobber_paths = driver
        .clobber_registry()
        .register_paths(&index_json, &computed_paths);

    let mut dirs_to_create = HashSet::new();
    for (_, computed_path) in &computed_paths {
        collect_parent_dirs(computed_path, &mut dirs_to_create);
        if let Some(clobber_path) = clobber_paths.get(computed_path) {
            collect_parent_dirs(clobber_path, &mut dirs_to_create);
        }
    }
    let mut sorted_dirs: Vec<PathBuf> = dirs_to_create.into_iter().collect();
    sorted_dirs.sort();
    for dir in sorted_dirs {
        let full = target_prefix.path().join(dir);
        fs::create_dir_all(&full).map_err(|source| PkgError::Io {
            path: full.display().to_string(),
            source,
        })?;
    }

    let mod_time = package_modification_time(&package_dir);
    let mut installed_paths = Vec::with_capacity(computed_paths.len());

    for (entry, computed_path) in computed_paths {
        let clobber_dest = clobber_paths.get(&computed_path).cloned();
        let is_clobber = clobber_dest.is_some();
        let dest_rel = clobber_dest.unwrap_or_else(|| computed_path.clone());

        match entry.path_type {
            PathType::Directory => {
                let full_dir = target_prefix.path().join(&dest_rel);
                fs::create_dir_all(&full_dir).map_err(|source| PkgError::Io {
                    path: full_dir.display().to_string(),
                    source,
                })?;
                installed_paths.push(prefix_record::PathsEntry {
                    relative_path: dest_rel,
                    original_path: if is_clobber {
                        Some(computed_path)
                    } else {
                        None
                    },
                    path_type: prefix_record::PathType::Directory,
                    no_link: entry.no_link,
                    sha256: entry.sha256,
                    sha256_in_prefix: None,
                    size_in_bytes: entry.size_in_bytes,
                    file_mode: None,
                    prefix_placeholder: None,
                });
            }
            PathType::SoftLink => {
                if let Some(installed) = link_entry_via_rattler(
                    record,
                    entry,
                    computed_path,
                    dest_rel,
                    is_clobber,
                    &package_dir,
                    target_prefix,
                    target_prefix_str,
                    target_platform,
                    mod_time,
                )? {
                    installed_paths.push(installed);
                }
            }
            PathType::HardLink if entry.prefix_placeholder.is_some() || entry.no_link => {
                if let Some(installed) = link_entry_via_rattler(
                    record,
                    entry,
                    computed_path,
                    dest_rel,
                    is_clobber,
                    &package_dir,
                    target_prefix,
                    target_prefix_str,
                    target_platform,
                    mod_time,
                )? {
                    installed_paths.push(installed);
                }
            }
            PathType::HardLink => {
                let source_path = package_dir.join(&entry.relative_path);
                let dest_path = target_prefix.path().join(&dest_rel);
                let path_type = place_cache_file(&source_path, &dest_path)?;
                installed_paths.push(prefix_record::PathsEntry {
                    relative_path: dest_rel,
                    original_path: if is_clobber {
                        Some(computed_path)
                    } else {
                        None
                    },
                    path_type,
                    no_link: entry.no_link,
                    sha256: entry.sha256,
                    sha256_in_prefix: None,
                    size_in_bytes: entry.size_in_bytes,
                    file_mode: None,
                    prefix_placeholder: None,
                });
            }
        }
    }

    if let Some(link_json) = link_json {
        match link_json.noarch {
            NoArchLinks::Python(py_links) => {
                if let Some(py_info) = noarch_python_info {
                    for entry_point in &py_links.entry_points {
                        let ep_entry = write_unix_python_entry_point(
                            target_prefix,
                            target_prefix_str,
                            entry_point,
                            py_info,
                        )?;
                        installed_paths.push(ep_entry);
                    }
                }
            }
            NoArchLinks::Generic => {}
        }
    }

    installed_paths.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(installed_paths)
}

#[allow(
    clippy::too_many_arguments,
    reason = "maps rattler::install::link_file parameters for SoftLink, no_link, and prefix_placeholder entries"
)]
fn link_entry_via_rattler(
    record: &RepoDataRecord,
    entry: PathsEntry,
    computed_path: PathBuf,
    dest_rel: PathBuf,
    is_clobber: bool,
    package_dir: &Path,
    target_prefix: &Prefix,
    target_prefix_str: &str,
    target_platform: Subdir,
    mod_time: FileTime,
) -> Result<Option<prefix_record::PathsEntry>> {
    let linked = link_file(
        &entry,
        dest_rel,
        package_dir,
        target_prefix,
        target_prefix_str,
        !entry.no_link,
        false,
        false,
        target_platform,
        AppleCodeSignBehavior::default(),
        mod_time,
        ExternalSymlinkPolicy::Deny,
    )
    .map_err(|err| {
        PkgError::Materialize(format!(
            "failed to link `{}` from `{}`: {}",
            entry.relative_path.display(),
            record.identifier,
            format_error_chain(&err)
        ))
    })?;

    let Some(linked_file) = linked else {
        return Ok(None);
    };

    let file_mode = match linked_file.method {
        LinkMethod::Patched(mode) => Some(mode),
        LinkMethod::Reflink | LinkMethod::Hardlink | LinkMethod::Softlink | LinkMethod::Copy => {
            None
        }
    };
    let sha256_in_prefix = if entry.path_type == PathType::SoftLink
        || entry.path_type == PathType::Directory
        || Some(linked_file.sha256) == entry.sha256
    {
        None
    } else {
        Some(linked_file.sha256)
    };
    Ok(Some(prefix_record::PathsEntry {
        relative_path: linked_file.relative_path,
        original_path: if is_clobber {
            Some(computed_path)
        } else {
            None
        },
        path_type: entry.path_type.into(),
        no_link: entry.no_link,
        sha256: entry.sha256,
        sha256_in_prefix,
        size_in_bytes: Some(linked_file.file_size),
        file_mode,
        prefix_placeholder: entry.prefix_placeholder.map(|p| p.placeholder),
    }))
}

pub(crate) fn is_valid_script_name(name: &str) -> bool {
    !name.is_empty()
        && !name.chars().any(char::is_control)
        && !name.contains('/')
        && !name.contains('\\')
        && name != "."
        && name != ".."
}

pub(crate) fn reject_reserved_script(script_name: &str, context: &str) -> Result<()> {
    let lower = script_name.to_ascii_lowercase();
    let normalized = lower.strip_suffix(".exe").unwrap_or(&lower);
    if let Some(reserved) = reserved_script_name(normalized) {
        return Err(PkgError::Materialize(format!(
            "package `{context}` script `{script_name}` conflicts with reserved Python script `{reserved}`"
        )));
    }
    Ok(())
}

/// A file that lands directly in `bin/` with a reserved Python script name replaces the
/// interpreter. `noarch: python` entries below `python-scripts/` link into `bin/`.
fn reject_reserved_bin_entry(
    relative_path: &Path,
    package_name: &PackageName,
    is_noarch_python: bool,
    context: &str,
) -> Result<()> {
    if package_name.as_normalized() == "python" {
        return Ok(());
    }
    // `paths.json` may spell the entry `./bin/<name>`; `Path::components` keeps a leading `.`.
    let relative_path = normalize_lexical_path(relative_path);
    let target = if is_noarch_python && let Ok(rest) = relative_path.strip_prefix("python-scripts")
    {
        Path::new("bin").join(rest)
    } else {
        relative_path
    };
    let mut components = target.components();
    match (components.next(), components.next(), components.next()) {
        (Some(Component::Normal(dir)), Some(Component::Normal(script)), None)
            if is_reserved_name(dir, &["bin"]) =>
        {
            reject_reserved_script(&script.to_string_lossy(), context)
        }
        _ => Ok(()),
    }
}

fn validate_entry_point_command(entry_point: &EntryPoint, context: &str) -> Result<()> {
    if !is_valid_script_name(&entry_point.command) {
        return Err(PkgError::Materialize(format!(
            "package `{context}` has invalid entry point command `{}`",
            entry_point.command
        )));
    }
    reject_reserved_script(&entry_point.command, context)
}

/// `rattler::install::link_package` calls `.flatten()` on `InstallOptions::link_json`, so
/// `Some(None)` still reads `info/link.json` from disk. An empty `PythonEntryPoints` override
/// disables rattler's `File::create` entry-point writer, which truncates hardlinked
/// `pkg-cache/` files in place. Entry points are then written atomically.
fn empty_python_link_json_override(is_noarch_python: bool) -> Option<Option<LinkJson>> {
    if is_noarch_python {
        Some(Some(LinkJson {
            noarch: NoArchLinks::Python(PythonEntryPoints {
                entry_points: Vec::new(),
            }),
            package_metadata_version: 1,
        }))
    } else {
        Some(None)
    }
}

fn append_atomic_python_entry_points(
    target_prefix: &Prefix,
    link_json: &LinkJson,
    python_info: &PythonInfo,
    paths: &mut Vec<prefix_record::PathsEntry>,
) -> Result<()> {
    let target_prefix_str = target_prefix.path().to_str().ok_or_else(|| {
        PkgError::Materialize("target prefix path is not valid UTF-8".to_string())
    })?;
    match &link_json.noarch {
        NoArchLinks::Python(py_links) => {
            for entry_point in &py_links.entry_points {
                let ep_entry = write_unix_python_entry_point(
                    target_prefix,
                    target_prefix_str,
                    entry_point,
                    python_info,
                )?;
                paths.push(ep_entry);
            }
            paths.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        }
        NoArchLinks::Generic => {}
    }
    Ok(())
}

fn write_unix_python_entry_point(
    target_prefix: &Prefix,
    target_prefix_str: &str,
    entry_point: &EntryPoint,
    python_info: &PythonInfo,
) -> Result<prefix_record::PathsEntry> {
    let relative_path = python_info.bin_dir.join(&entry_point.command);
    let full_path = target_prefix.path().join(&relative_path);
    let parent = full_path.parent().ok_or_else(|| {
        PkgError::Materialize(format!(
            "entry point `{}` has no parent directory",
            full_path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| PkgError::Io {
        path: parent.display().to_string(),
        source,
    })?;

    let script = python_entry_point_template(target_prefix_str, false, entry_point, python_info);
    let bytes = script.as_bytes();
    let io_err = |source| PkgError::Io {
        path: full_path.display().to_string(),
        source,
    };

    let mut tmp = NamedTempFile::new_in(parent).map_err(io_err)?;
    tmp.write_all(bytes).map_err(io_err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))
            .map_err(io_err)?;
    }
    tmp.persist(&full_path).map_err(|err| io_err(err.error))?;

    let size_in_bytes = u64::try_from(bytes.len()).map_err(|_| {
        PkgError::Materialize(format!(
            "entry point `{}` exceeds maximum file size",
            entry_point.command
        ))
    })?;
    let sha256 = compute_bytes_digest::<Sha256>(bytes);

    Ok(prefix_record::PathsEntry {
        relative_path,
        original_path: None,
        path_type: prefix_record::PathType::UnixPythonEntryPoint,
        no_link: false,
        sha256: Some(sha256),
        sha256_in_prefix: None,
        size_in_bytes: Some(size_in_bytes),
        prefix_placeholder: None,
        file_mode: None,
    })
}

pub(crate) fn atomic_replace_path<F>(destination: &Path, create_at: F) -> std::io::Result<()>
where
    F: Fn(&Path) -> std::io::Result<()>,
{
    match create_at(destination) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            let parent = destination.parent().unwrap_or_else(|| Path::new("."));
            let pid = std::process::id();
            loop {
                let seq = ATOMIC_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let tmp_path = parent.join(format!(".inflexa-linktmp-{pid}-{seq}"));
                match create_at(&tmp_path) {
                    Ok(()) => {
                        if let Err(rename_err) = fs::rename(&tmp_path, destination) {
                            // Best-effort cleanup of the temporary path so we return the primary rename error.
                            let _cleanup = fs::remove_file(&tmp_path);
                            return Err(rename_err);
                        }
                        return Ok(());
                    }
                    Err(tmp_err) if tmp_err.kind() == ErrorKind::AlreadyExists => continue,
                    Err(tmp_err) => return Err(tmp_err),
                }
            }
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn create_symlink_replacing_existing(source: &Path, destination: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        atomic_replace_path(destination, |dst| symlink(source, dst)).map_err(|source_err| {
            PkgError::Io {
                path: destination.display().to_string(),
                source: source_err,
            }
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (source, destination);
        Err(PkgError::Materialize(
            "cross-filesystem symlink materialization requires a Unix platform".to_string(),
        ))
    }
}

// Symlink mode places a cache file as a copy when it executes, else as a symlink. `ld.so` takes
// `$ORIGIN` of a program from its canonical path, thus a symlinked program searches its cache
// package, not the flat prefix (#33). Gives the conda path type of the result.
pub(crate) fn place_cache_file(
    source: &Path,
    destination: &Path,
) -> Result<prefix_record::PathType> {
    let source_err = |err| PkgError::Io {
        path: source.display().to_string(),
        source: err,
    };
    let mut file = fs::File::open(source).map_err(source_err)?;
    let meta = file.metadata().map_err(source_err)?;
    if !executes(&mut file, &meta).map_err(source_err)? {
        create_symlink_replacing_existing(source, destination)?;
        return Ok(prefix_record::PathType::SoftLink);
    }
    atomic_replace_path(destination, |dst| {
        copy_to_new_file(&file, meta.permissions(), dst)
    })
    .map_err(|err| {
        PkgError::Materialize(format!(
            "failed to copy `{}` to `{}`: {err}",
            source.display(),
            destination.display()
        ))
    })?;
    Ok(prefix_record::PathType::HardLink)
}

// A new file, never a write through an existing path: an existing destination is
// `AlreadyExists`, and `atomic_replace_path` then copies to a new temporary path.
fn copy_to_new_file(
    mut from: &fs::File,
    permissions: fs::Permissions,
    destination: &Path,
) -> std::io::Result<()> {
    from.seek(SeekFrom::Start(0))?;
    let mut to = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    std::io::copy(&mut from, &mut to)?;
    to.set_permissions(permissions)
}

#[cfg(unix)]
fn executes(file: &mut fs::File, meta: &fs::Metadata) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    if read_at_most(file, 2)? == b"#!" {
        return Ok(meta.permissions().mode() & 0o111 != 0);
    }
    match read_elf_head(file, meta.len()) {
        Ok(head) => Ok(head.is_some_and(|head| head.can_be_proc_self_exe())),
        Err(ElfHeadError::Malformed(_)) => Ok(false),
        Err(ElfHeadError::Io(_, err)) => Err(err),
    }
}

#[cfg(not(unix))]
fn executes(_file: &mut fs::File, _meta: &fs::Metadata) -> std::io::Result<bool> {
    Err(ErrorKind::Unsupported.into())
}

fn write_prefix_record(
    target_prefix: &Prefix,
    record: &RepoDataRecord,
    paths: Vec<prefix_record::PathsEntry>,
    extracted_package_dir: Option<PathBuf>,
    link: Link,
) -> Result<()> {
    let conda_meta_dir = target_prefix.path().join("conda-meta");
    fs::create_dir_all(&conda_meta_dir).map_err(|source| PkgError::Io {
        path: conda_meta_dir.display().to_string(),
        source,
    })?;

    let prefix_record = PrefixRecord {
        extracted_package_dir,
        link: Some(link),
        ..PrefixRecord::from_repodata_record(record.clone(), paths)
    };
    let meta_path = conda_meta_dir.join(prefix_record.file_name());
    prefix_record
        .write_to_path(&meta_path, true)
        .map_err(|source| PkgError::Io {
            path: meta_path.display().to_string(),
            source,
        })?;
    Ok(())
}

fn package_modification_time(package_dir: &Path) -> FileTime {
    if let Ok(info_time) = fs::symlink_metadata(package_dir.join(AboutJson::package_path()))
        .and_then(|meta| meta.modified())
    {
        FileTime::from_system_time(info_time + Duration::from_secs(1))
    } else {
        FileTime::now()
    }
}

fn collect_parent_dirs(path: &Path, out: &mut HashSet<PathBuf>) {
    let mut current = path.parent();
    while let Some(dir) = current {
        if !dir.as_os_str().is_empty() && out.insert(dir.to_path_buf()) {
            current = dir.parent();
        } else {
            break;
        }
    }
}

pub(crate) const INSTALLER_DIRS: [&str; 2] = ["conda-meta", "__clobbers__"];

/// A reserved name matches in each ASCII case, because a case-insensitive filesystem (APFS on
/// macOS) resolves `Conda-Meta/x` into `conda-meta/`. Package paths stay byte-exact.
pub(crate) fn is_reserved_name(name: impl AsRef<std::ffi::OsStr>, reserved: &[&str]) -> bool {
    let name = name.as_ref();
    reserved
        .iter()
        .any(|entry| name.eq_ignore_ascii_case(entry))
}

pub(crate) fn validate_relative_package_path(path: &Path, context: &str) -> Result<()> {
    let mut first_normal: Option<&std::ffi::OsStr> = None;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if first_normal.is_none() {
                    first_normal = Some(part);
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PkgError::Materialize(format!(
                    "package `{context}` contains invalid path `{}`",
                    path.display()
                )));
            }
        }
    }
    let Some(first) = first_normal else {
        return Err(PkgError::Materialize(format!(
            "package `{context}` contains empty relative path"
        )));
    };
    if is_reserved_name(first, &INSTALLER_DIRS) {
        return Err(PkgError::Materialize(format!(
            "package `{context}` path `{}` targets reserved installer directory",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn ensure_no_escaping_ancestors(
    root_canonical: &Path,
    rel_path: &Path,
    context: &str,
) -> Result<()> {
    let mut cur = root_canonical.to_path_buf();
    let Some(parent) = rel_path.parent() else {
        return Ok(());
    };
    for component in parent.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let resolved = fs::canonicalize(&cur).map_err(|_| {
                        PkgError::Materialize(format!(
                            "package `{context}` traverses broken ancestor symlink `{}`",
                            cur.display()
                        ))
                    })?;
                    if !resolved.starts_with(root_canonical) {
                        return Err(PkgError::Materialize(format!(
                            "package `{context}` traverses symlink `{}` escaping `{}`",
                            cur.display(),
                            root_canonical.display()
                        )));
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(source) => {
                return Err(PkgError::Io {
                    path: cur.display().to_string(),
                    source,
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_symlink_target_within_root(
    dest_rel: &Path,
    link_target: &Path,
    context: &str,
) -> Result<()> {
    if link_target.is_absolute() {
        return Err(PkgError::Materialize(format!(
            "package `{context}` symlink `{}` has absolute target `{}` escaping prefix",
            dest_rel.display(),
            link_target.display()
        )));
    }
    let mut depth: usize = 0;
    if let Some(parent) = dest_rel.parent() {
        for component in parent.components() {
            match component {
                Component::Normal(_) => depth += 1,
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(PkgError::Materialize(format!(
                        "package `{context}` symlink `{}` has invalid parent path",
                        dest_rel.display()
                    )));
                }
            }
        }
    }
    for component in link_target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return Err(PkgError::Materialize(format!(
                        "package `{context}` symlink `{}` target `{}` escapes prefix",
                        dest_rel.display(),
                        link_target.display()
                    )));
                }
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(PkgError::Materialize(format!(
                    "package `{context}` symlink `{}` has non-relative target `{}`",
                    dest_rel.display(),
                    link_target.display()
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn index_custom_conda_archives(
    custom_dir: &Path,
) -> Result<BTreeMap<String, (PathBuf, IndexJson)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(custom_dir).map_err(|source| PkgError::Io {
        path: custom_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: custom_dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        let is_conda = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("conda"));
        if is_conda && path.is_file() {
            entries.push(path);
        }
    }
    entries.sort();

    let mut by_key: BTreeMap<String, (PathBuf, IndexJson)> = BTreeMap::new();
    for archive_path in entries {
        let index_json: IndexJson =
            rattler_package_streaming::seek::read_package_file(&archive_path).map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to read `info/index.json` from custom package `{}`: {}",
                    archive_path.display(),
                    format_error_chain(&err)
                ))
            })?;
        let key = cache_dir_name_from_index(&index_json)?;
        if by_key
            .insert(key.clone(), (archive_path.clone(), index_json))
            .is_some()
        {
            return Err(PkgError::Materialize(format!(
                "duplicate custom conda package `{key}` in `{}`",
                custom_dir.display()
            )));
        }
    }
    Ok(by_key)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn an_unreadable_cache_file_fails_the_placement_and_names_the_cache_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("cache-tool");
        let destination = dir.path().join("prefix-tool");
        fs::write(&source, b"#!/bin/sh\n").expect("write cache file");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        if fs::File::open(&source).is_ok() {
            eprintln!("skip: the process reads a file with mode 000 (root)");
            return;
        }

        let err = place_cache_file(&source, &destination).expect_err("unreadable cache file");
        let PkgError::Io { path, source: io } = &err else {
            panic!("expected an I/O error that names the cache file, got {err:?}");
        };
        assert_eq!(path, &source.display().to_string());
        assert_eq!(io.kind(), ErrorKind::PermissionDenied);
        assert!(
            fs::symlink_metadata(&destination).is_err(),
            "nothing is placed"
        );
    }
}
