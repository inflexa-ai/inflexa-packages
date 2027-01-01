use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use filetime::FileTime;
use rattler::install::{
    AppleCodeSignBehavior, ExternalSymlinkPolicy, InstallDriver, InstallOptions, LinkMethod,
    PythonInfo, link_file, link_package, python_entry_point_template,
};
use rattler_conda_types::package::{
    AboutJson, ArchiveIdentifier, CondaArchiveType, DistArchiveIdentifier, EntryPoint, Files,
    HasPrefix, IndexJson, LinkJson, NoArchLinks, NoLink, NoSoftlink, PackageFile, PathType,
    PathsEntry, PathsJson, PythonEntryPoints,
};
use rattler_conda_types::prefix::Prefix;
use rattler_conda_types::prefix_record::{self, Link, LinkType};
use rattler_conda_types::utils::ensure_safe_path_component;
use rattler_conda_types::{
    PackageName, PackageRecord, PrefixRecord, RepoDataRecord, Subdir, Version,
};
use rattler_digest::{Sha256, Sha256Hash, compute_bytes_digest, compute_file_digest};
use tempfile::{Builder, NamedTempFile};
use url::Url;
use uv_install_wheel::reserved_script_name;

use super::LinkMode;
use crate::archive::OpenArchive;
use crate::elf_audit::{ElfHeadError, read_at_most, read_elf_head};
use crate::error::{
    PkgError, Result, format_error_chain, read_string_bounded, sanitize_single_line,
};
use crate::lockfile::normalize_lexical_path;

pub const MAX_CONDA_INDEX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CONDA_PATHS_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CONDA_LINK_BYTES: usize = 4 * 1024 * 1024;

static ATOMIC_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkStrategy {
    SameFilesystem { prefer_reflink: bool },
    Symlink,
}

#[derive(Debug, Clone)]
pub struct CondaPackageDir {
    pub package_dir: PathBuf,
    pub index_json: IndexJson,
    pub paths_json: PathsJson,
    pub link_json: Option<LinkJson>,
}

#[derive(Debug, Clone, Copy)]
pub struct CondaReadOptions {
    pub require_paths_json: bool,
    pub verify_paths_sha256: bool,
    pub enforce_install_rules: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum CondaIndexExpectation<'a> {
    LockedRecord {
        expected: &'a PackageRecord,
        target_platform: Subdir,
    },
    TargetPlatform {
        expected_cache_key: Option<&'a str>,
        target_platform: Subdir,
    },
    BuiltRecipe {
        expected_name: &'a str,
        expected_version: &'a Version,
        expected_subdir: &'a str,
        expected_noarch: bool,
    },
}

pub(crate) type PreflightCondaPackage = CondaPackageDir;

#[derive(Debug, Clone)]
pub(crate) struct PreflightCustomConda {
    pub(crate) archive_path: PathBuf,
    pub(crate) sha256: Sha256Hash,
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

pub(crate) fn parse_conda_archive_cache_key(
    file_name: &str,
) -> Result<(&'static str, String, bool)> {
    let (ext, is_conda_format) = if file_name.ends_with(".conda") {
        (".conda", true)
    } else if file_name.ends_with(".tar.bz2") {
        (".tar.bz2", false)
    } else {
        return Err(PkgError::Lock(format!(
            "unsupported conda archive filename `{file_name}`"
        )));
    };
    let key = file_name.strip_suffix(ext).unwrap_or(file_name).to_string();
    ensure_safe_path_component(&key).map_err(|err| {
        PkgError::Materialize(format!(
            "unsafe conda archive filename `{file_name}`: {err}"
        ))
    })?;
    Ok((ext, key, is_conda_format))
}

/// Single workspace validator for `info/index.json` identity, cache key, subdir, and noarch
/// (`C301` Point 1, `C305` Point 1). Called by `materialize`, `extract`, and `verify-built-conda`.
pub fn validate_conda_index_json(
    index_json: &IndexJson,
    expectation: CondaIndexExpectation<'_>,
    context: &str,
    label: &str,
) -> Result<()> {
    match expectation {
        CondaIndexExpectation::LockedRecord {
            expected,
            target_platform,
        } => {
            if index_json.name.as_normalized() != expected.name.as_normalized()
                || index_json.version != expected.version
                || index_json.build != expected.build
            {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` metadata mismatch: found `{}-{}-{}`",
                    index_json.name.as_normalized(),
                    index_json.version,
                    index_json.build
                )));
            }
            if !expected.subdir.is_empty() {
                if index_json.subdir.as_deref() != Some(expected.subdir.as_str()) {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{context}` subdir mismatch: expected `{}`, found `{}`",
                        expected.subdir,
                        index_json.subdir.as_deref().unwrap_or("<missing>")
                    )));
                }
            } else if !matches!(
                index_json.subdir.as_deref(),
                Some(s) if s == target_platform.as_str() || s == "noarch"
            ) {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` subdir `{}` is incompatible with target platform `{target_platform}`",
                    index_json.subdir.as_deref().unwrap_or("<missing>")
                )));
            }
            if index_json.noarch != expected.noarch {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` noarch mismatch: expected `{:?}`, found `{:?}`",
                    expected.noarch, index_json.noarch
                )));
            }
            Ok(())
        }
        CondaIndexExpectation::TargetPlatform {
            expected_cache_key,
            target_platform,
        } => {
            if let Some(expected_key) = expected_cache_key {
                let actual_key = cache_dir_name_from_index(index_json)?;
                if actual_key != expected_key {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{context}` metadata `{actual_key}` does not match expected `{expected_key}`"
                    )));
                }
            }
            if !matches!(
                index_json.subdir.as_deref(),
                Some(s) if s == target_platform.as_str() || s == "noarch"
            ) {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` subdir `{}` is incompatible with target platform `{target_platform}`",
                    index_json.subdir.as_deref().unwrap_or("<missing>")
                )));
            }
            Ok(())
        }
        CondaIndexExpectation::BuiltRecipe {
            expected_name,
            expected_version,
            expected_subdir,
            expected_noarch,
        } => {
            let got_name = index_json.name.as_normalized().to_ascii_lowercase();
            if got_name != expected_name.to_ascii_lowercase() {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` index.json name {got_name:?} does not match planned {expected_name:?}"
                )));
            }
            let got_ver_norm = index_json
                .version
                .to_string()
                .trim()
                .to_ascii_lowercase()
                .replace('-', "_");
            let got_ver = Version::from_str(&got_ver_norm).map_err(|err| {
                PkgError::Materialize(format!(
                    "{label} `{context}` index.json invalid version `{}`: {err}",
                    index_json.version
                ))
            })?;
            if got_ver != *expected_version {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` index.json version `{}` does not match planned `{expected_version}`",
                    index_json.version
                )));
            }
            let got_sd = index_json.subdir.as_deref().unwrap_or("");
            if got_sd != expected_subdir {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` index.json subdir {got_sd:?} does not match planned {expected_subdir:?}"
                )));
            }
            let got_noarch = !index_json.noarch.is_none();
            if got_noarch != expected_noarch {
                return Err(PkgError::Materialize(format!(
                    "{label} `{context}` index.json noarch={got_noarch} does not match planned noarch={expected_noarch}"
                )));
            }
            Ok(())
        }
    }
}

pub(crate) fn preflight_cached_conda(
    package_dir: &Path,
    expected: &PackageRecord,
    cache_key: &str,
    target_platform: Subdir,
) -> Result<PreflightCondaPackage> {
    read_conda_package_dir(
        package_dir,
        cache_key,
        "cached conda package",
        CondaReadOptions {
            require_paths_json: false,
            verify_paths_sha256: false,
            enforce_install_rules: true,
        },
        CondaIndexExpectation::LockedRecord {
            expected,
            target_platform,
        },
    )
}

fn read_info<P: PackageFile>(
    archive: &mut OpenArchive,
    max_bytes: usize,
) -> std::result::Result<Option<P>, String> {
    let name = P::package_path().to_string_lossy();
    archive
        .info_file(&name, max_bytes)?
        .map(|content| P::from_slice(&content).map_err(|err| err.to_string()))
        .transpose()
}

pub(crate) fn preflight_custom_conda_archive(
    archive_path: &Path,
    expected: &PackageRecord,
    cache_key: &str,
) -> Result<PreflightCustomConda> {
    let mut archive = OpenArchive::open(archive_path).map_err(|source| PkgError::Io {
        path: archive_path.display().to_string(),
        source,
    })?;
    if let Some(expected_sha256) = expected.sha256
        && archive.sha256 != expected_sha256
    {
        return Err(PkgError::Materialize(format!(
            "custom conda package `{cache_key}` (`{}`) sha256 digest mismatch",
            archive_path.display()
        )));
    }
    if let Some(expected_md5) = expected.md5
        && archive.md5 != expected_md5
    {
        return Err(PkgError::Materialize(format!(
            "custom conda package `{cache_key}` (`{}`) md5 digest mismatch",
            archive_path.display()
        )));
    }

    let refused = |detail: String| {
        PkgError::Materialize(format!(
            "custom conda package `{cache_key}` (`{}`) {detail}",
            archive_path.display()
        ))
    };
    archive
        .check_conda()
        .map_err(|err| refused(format!("is not valid: {err}")))?;

    let paths: Vec<(PathBuf, PathType)> = if let Some(paths_json) =
        read_info::<PathsJson>(&mut archive, MAX_CONDA_PATHS_BYTES)
            .map_err(|err| refused(format!("has invalid `info/paths.json`: {err}")))?
    {
        paths_json
            .paths
            .into_iter()
            .map(|entry| (entry.relative_path, entry.path_type))
            .collect()
    } else if let Some(files) = read_info::<Files>(&mut archive, MAX_CONDA_PATHS_BYTES)
        .map_err(|err| refused(format!("has invalid `info/files`: {err}")))?
    {
        files
            .files
            .into_iter()
            .map(|path| (path, PathType::HardLink))
            .collect()
    } else {
        return Err(refused(
            "is missing `info/paths.json` and `info/files`".to_string(),
        ));
    };
    for (path, _) in &paths {
        validate_relative_package_path(path, cache_key)?;
        reject_reserved_bin_entry(path, &expected.name, expected.noarch.is_python(), cache_key)?;
    }

    let mut entry_point_commands = Vec::new();
    if expected.noarch.is_python()
        && let Some(link_json) = read_info::<LinkJson>(&mut archive, MAX_CONDA_LINK_BYTES)
            .map_err(|err| refused(format!("has invalid `info/link.json`: {err}")))?
    {
        for entry_point in noarch_python_entry_points(&link_json) {
            validate_entry_point_command(entry_point, cache_key)?;
            entry_point_commands.push(entry_point.command.clone());
        }
    }

    Ok(PreflightCustomConda {
        archive_path: archive_path.to_path_buf(),
        sha256: archive.sha256,
        entries: paths,
        is_noarch_python: expected.noarch.is_python(),
        entry_point_commands,
    })
}

/// The prefix-relative paths that a desired conda package writes, each with its path type: each
/// entry through the `noarch: python` remap of `rattler`, and `bin/<command>` for each
/// `noarch: python` entry point (`write_unix_python_entry_point`).
pub(crate) fn conda_destinations(
    source: &CondaPackageSource,
    python_info: Option<&PythonInfo>,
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
    // An environment with a `noarch: python` package has a Python, thus the filter is no fallback.
    let python_info = python_info.filter(|_| is_noarch_python);
    for (path, path_type) in paths {
        let target = match python_info {
            Some(python_info) => python_info.get_python_noarch_target_path(path),
            None => std::borrow::Cow::Borrowed(path),
        };
        destinations.push((normalize_lexical_path(&target), path_type));
    }
    if let Some(python_info) = python_info {
        destinations.extend(commands.into_iter().map(|command| {
            let script = python_info.bin_dir.join(command);
            (normalize_lexical_path(&script), PathType::HardLink)
        }));
    }
    destinations
}

fn noarch_python_entry_points(link_json: &LinkJson) -> &[EntryPoint] {
    match &link_json.noarch {
        NoArchLinks::Python(py_links) => &py_links.entry_points,
        NoArchLinks::Generic => &[],
    }
}

/// Read a regular non-symlink file under `info/` of an extracted conda package directory,
/// verifying `info/` and every intermediate subdirectory is a real non-symlink directory,
/// the leaf is a regular file, and its size stays within `max_bytes` (`C301` Point 1, `KF44`/`TF14`).
/// Returns `Ok(None)` only when `info/`, an intermediate subdirectory, or the leaf file is absent.
pub fn read_conda_info_file_bounded_opt(
    package_dir: &Path,
    rel_under_info: &Path,
    max_bytes: usize,
    context: &str,
) -> Result<Option<String>> {
    let canonical_dir = fs::canonicalize(package_dir).map_err(|source| PkgError::Io {
        path: package_dir.display().to_string(),
        source,
    })?;
    let info_dir = canonical_dir.join("info");
    match fs::symlink_metadata(&info_dir) {
        Ok(meta) => {
            if !meta.file_type().is_dir() {
                return Err(PkgError::Materialize(format!(
                    "package `{context}` metadata directory `info` is not a real directory"
                )));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(PkgError::Io {
                path: info_dir.display().to_string(),
                source,
            });
        }
    }

    let mut comps: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel_under_info.components() {
        match comp {
            Component::Normal(part) => comps.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PkgError::Materialize(format!(
                    "package `{context}` contains invalid metadata path `info/{}`",
                    rel_under_info.display()
                )));
            }
        }
    }
    let Some((leaf, parents)) = comps.split_last() else {
        return Err(PkgError::Materialize(format!(
            "package `{context}` contains empty metadata path under `info/`"
        )));
    };

    let mut cur = info_dir;
    for parent in parents {
        cur.push(parent);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if !meta.file_type().is_dir() {
                    return Err(PkgError::Materialize(format!(
                        "package `{context}` metadata directory `info/{}` is not a real directory",
                        rel_under_info
                            .parent()
                            .unwrap_or_else(|| Path::new(""))
                            .display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(PkgError::Io {
                    path: cur.display().to_string(),
                    source,
                });
            }
        }
    }

    cur.push(leaf);
    let meta = match fs::symlink_metadata(&cur) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(PkgError::Io {
                path: cur.display().to_string(),
                source,
            });
        }
    };
    if !meta.file_type().is_file() {
        return Err(PkgError::Materialize(format!(
            "package `{context}` metadata file `info/{}` is not a regular file",
            rel_under_info.display()
        )));
    }
    let text = read_string_bounded(&cur, max_bytes, || {
        PkgError::Materialize(format!(
            "package `{context}` metadata file `{}` exceeds maximum size of {max_bytes} bytes",
            sanitize_single_line(&cur.display().to_string())
        ))
    })?;
    Ok(Some(text))
}

/// Read a required regular non-symlink file under `info/` of an extracted conda package directory.
pub fn read_conda_info_file_bounded(
    package_dir: &Path,
    rel_under_info: &Path,
    max_bytes: usize,
    context: &str,
) -> Result<String> {
    read_conda_info_file_bounded_opt(package_dir, rel_under_info, max_bytes, context)?.ok_or_else(
        || {
            PkgError::Materialize(format!(
                "package `{context}` is missing `info/{}`",
                rel_under_info.display()
            ))
        },
    )
}

/// Single workspace reader for extracted `.conda` / `.tar.bz2` package directories (`C301` Point 1,
/// `C305` Point 1, `KF44`/`TF14`). Enforces non-symlink `info/` directory, regular-file bounded
/// metadata reads, `index.json` identity/subdir/noarch validation, safe relative paths,
/// non-escaping ancestors, regular-file hardlinks, and optional `paths.json` SHA-256 verification.
pub fn read_conda_package_dir(
    package_dir: &Path,
    context: &str,
    label: &str,
    options: CondaReadOptions,
    expectation: CondaIndexExpectation<'_>,
) -> Result<CondaPackageDir> {
    let canonical_dir = fs::canonicalize(package_dir).map_err(|source| PkgError::Io {
        path: package_dir.display().to_string(),
        source,
    })?;

    let index_text = read_conda_info_file_bounded(
        &canonical_dir,
        Path::new("index.json"),
        MAX_CONDA_INDEX_BYTES,
        context,
    )?;
    let index_json = <IndexJson as PackageFile>::from_str(&index_text).map_err(|err| {
        PkgError::Materialize(format!(
            "{label} `{context}` is incomplete or invalid (`info/index.json`): {err}"
        ))
    })?;
    validate_conda_index_json(&index_json, expectation, context, label)?;

    let paths_json = if options.require_paths_json {
        let paths_text = read_conda_info_file_bounded(
            &canonical_dir,
            Path::new("paths.json"),
            MAX_CONDA_PATHS_BYTES,
            context,
        )?;
        <PathsJson as PackageFile>::from_str(&paths_text).map_err(|err| {
            PkgError::Materialize(format!(
                "{label} `{context}` is incomplete or invalid (`info/paths.json`): {err}"
            ))
        })?
    } else if let Some(paths_text) = read_conda_info_file_bounded_opt(
        &canonical_dir,
        Path::new("paths.json"),
        MAX_CONDA_PATHS_BYTES,
        context,
    )? {
        <PathsJson as PackageFile>::from_str(&paths_text).map_err(|err| {
            PkgError::Materialize(format!(
                "{label} `{context}` is incomplete or invalid (`info/paths.json`): {err}"
            ))
        })?
    } else {
        let files_text = read_conda_info_file_bounded(
            &canonical_dir,
            Path::new("files"),
            MAX_CONDA_PATHS_BYTES,
            context,
        )?;
        let files = <Files as PackageFile>::from_str(&files_text).map_err(|err| {
            PkgError::Materialize(format!(
                "{label} `{context}` is incomplete or invalid (`info/files`): {err}"
            ))
        })?;
        let has_prefix = match read_conda_info_file_bounded_opt(
            &canonical_dir,
            Path::new("has_prefix"),
            MAX_CONDA_PATHS_BYTES,
            context,
        )? {
            Some(text) => Some(<HasPrefix as PackageFile>::from_str(&text).map_err(|err| {
                PkgError::Materialize(format!(
                    "{label} `{context}` has invalid `info/has_prefix`: {err}"
                ))
            })?),
            None => None,
        };
        let no_link = match read_conda_info_file_bounded_opt(
            &canonical_dir,
            Path::new("no_link"),
            MAX_CONDA_PATHS_BYTES,
            context,
        )? {
            Some(text) => Some(<NoLink as PackageFile>::from_str(&text).map_err(|err| {
                PkgError::Materialize(format!(
                    "{label} `{context}` has invalid `info/no_link`: {err}"
                ))
            })?),
            None => None,
        };
        let no_softlink = match read_conda_info_file_bounded_opt(
            &canonical_dir,
            Path::new("no_softlink"),
            MAX_CONDA_PATHS_BYTES,
            context,
        )? {
            Some(text) => Some(<NoSoftlink as PackageFile>::from_str(&text).map_err(|err| {
                PkgError::Materialize(format!(
                    "{label} `{context}` has invalid `info/no_softlink`: {err}"
                ))
            })?),
            None => None,
        };
        PathsJson::from_deprecated(files, has_prefix, no_link, no_softlink, |rel| {
            validate_relative_package_path(rel, context)?;
            ensure_no_escaping_ancestors(&canonical_dir, rel, context)?;
            let full = canonical_dir.join(rel);
            let meta = fs::symlink_metadata(&full).map_err(|_| {
                PkgError::Materialize(format!(
                    "{label} `{context}` is incomplete: missing payload file `{}`",
                    rel.display()
                ))
            })?;
            if meta.file_type().is_symlink() {
                Ok(PathType::SoftLink)
            } else if meta.file_type().is_dir() {
                Ok(PathType::Directory)
            } else {
                Ok(PathType::HardLink)
            }
        })?
    };

    for entry in &paths_json.paths {
        validate_relative_package_path(&entry.relative_path, context)?;
        if options.enforce_install_rules {
            reject_reserved_bin_entry(
                &entry.relative_path,
                &index_json.name,
                index_json.noarch.is_python(),
                context,
            )?;
        }
        ensure_no_escaping_ancestors(&canonical_dir, &entry.relative_path, context)?;
        let source_path = canonical_dir.join(&entry.relative_path);
        match entry.path_type {
            PathType::HardLink => {
                let meta = fs::symlink_metadata(&source_path).map_err(|_| {
                    PkgError::Materialize(format!(
                        "{label} `{context}` is incomplete: missing payload file `{}`",
                        entry.relative_path.display()
                    ))
                })?;
                if !meta.file_type().is_file() {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{context}` entry `{}` declared as regular file is not a regular file",
                        entry.relative_path.display()
                    )));
                }
                if options.verify_paths_sha256 {
                    let expected_hash = entry.sha256.ok_or_else(|| {
                        PkgError::Materialize(format!(
                            "{label} `{context}` entry `{}` is missing sha256 in `info/paths.json`",
                            entry.relative_path.display()
                        ))
                    })?;
                    let actual_hash =
                        compute_file_digest::<Sha256>(&source_path).map_err(|source| {
                            PkgError::Io {
                                path: source_path.display().to_string(),
                                source,
                            }
                        })?;
                    if actual_hash != expected_hash {
                        return Err(PkgError::Materialize(format!(
                            "{label} `{context}` entry `{}` sha256 mismatch against `info/paths.json`",
                            entry.relative_path.display()
                        )));
                    }
                }
            }
            PathType::SoftLink => {
                let meta = fs::symlink_metadata(&source_path).map_err(|_| {
                    PkgError::Materialize(format!(
                        "{label} `{context}` is incomplete: missing softlink `{}`",
                        entry.relative_path.display()
                    ))
                })?;
                if !meta.file_type().is_symlink() {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{context}` entry `{}` declared as softlink is not a symlink",
                        entry.relative_path.display()
                    )));
                }
                if options.enforce_install_rules {
                    let link_target =
                        fs::read_link(&source_path).map_err(|source| PkgError::Io {
                            path: source_path.display().to_string(),
                            source,
                        })?;
                    validate_symlink_target_within_root(
                        &entry.relative_path,
                        &link_target,
                        context,
                    )?;
                }
            }
            PathType::Directory => {
                if let Ok(meta) = fs::symlink_metadata(&source_path)
                    && !meta.file_type().is_dir()
                {
                    return Err(PkgError::Materialize(format!(
                        "{label} `{context}` directory entry `{}` is not a real directory",
                        entry.relative_path.display()
                    )));
                }
            }
        }
    }

    let link_json = if options.enforce_install_rules && index_json.noarch.is_python() {
        match read_conda_info_file_bounded_opt(
            &canonical_dir,
            Path::new("link.json"),
            MAX_CONDA_LINK_BYTES,
            context,
        )? {
            Some(link_text) => {
                let link_json = <LinkJson as PackageFile>::from_str(&link_text).map_err(|err| {
                    PkgError::Materialize(format!(
                        "{label} `{context}` has invalid `info/link.json`: {err}"
                    ))
                })?;
                for entry_point in noarch_python_entry_points(&link_json) {
                    validate_entry_point_command(entry_point, context)?;
                }
                Some(link_json)
            }
            None => None,
        }
    } else {
        None
    };

    Ok(CondaPackageDir {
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
    needs_no_other_mount: bool,
) -> Result<(LinkMode, u64)> {
    let mut preflight = preflight;
    let folders = make_empty_folders(
        target_prefix,
        &preflight.index_json,
        &mut preflight.paths_json,
        python_info,
    )?;
    let sample_file = preflight.package_dir.join(IndexJson::package_path());
    let strategy = probe_link_strategy(&sample_file, target_prefix.path())?;
    let mode = if needs_no_other_mount && strategy == LinkStrategy::Symlink {
        LinkMode::Copy
    } else {
        strategy.into()
    };
    let package_dir = preflight.package_dir.clone();
    let mut copied_executable_bytes = 0u64;

    if mode == LinkMode::Symlink {
        let (mut paths, copied) = link_conda_cross_fs(
            record,
            preflight,
            target_prefix,
            driver,
            target_platform,
            python_info,
        )?;
        copied_executable_bytes = copied;
        paths.extend(folders);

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
    } else {
        let link_json = preflight.link_json;
        let is_noarch_python = preflight.index_json.noarch.is_python();
        let options = InstallOptions {
            paths_json: Some(preflight.paths_json),
            index_json: Some(preflight.index_json),
            link_json: empty_python_link_json_override(is_noarch_python),
            allow_symbolic_links: Some(true),
            allow_hard_links: Some(mode != LinkMode::Copy),
            allow_ref_links: Some(mode == LinkMode::ReflinkHardlink),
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

        paths.extend(folders);

        let link_type = if mode == LinkMode::Copy {
            LinkType::Copy
        } else {
            LinkType::HardLink
        };
        write_prefix_record(
            target_prefix,
            record,
            paths,
            Some(package_dir.clone()),
            Link {
                source: package_dir,
                link_type: Some(link_type),
            },
        )?;
    }

    Ok((mode, copied_executable_bytes))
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

    let archive_path = custom.archive_path.clone();
    let expected_sha256 = custom.sha256;
    let staging_path = staging.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        let archive = OpenArchive::open(&archive_path).map_err(|source| PkgError::Io {
            path: archive_path.display().to_string(),
            source,
        })?;
        if archive.sha256 != expected_sha256 {
            return Err(PkgError::Materialize(format!(
                "custom conda archive `{}` changed sha256 digest between preflight and extraction",
                archive_path.display()
            )));
        }
        archive.unpack_conda(&staging_path).map_err(|err| {
            PkgError::Materialize(format!(
                "failed to extract `{}`: {err}",
                archive_path.display()
            ))
        })
    })
    .await
    .map_err(|err| PkgError::Materialize(format!("custom package extract task failed: {err}")))??;

    let key = cache_dir_name(&record.package_record)?;
    let validated = read_conda_package_dir(
        staging.path(),
        &key,
        "custom conda package",
        CondaReadOptions {
            require_paths_json: false,
            verify_paths_sha256: false,
            enforce_install_rules: true,
        },
        CondaIndexExpectation::LockedRecord {
            expected: &record.package_record,
            target_platform,
        },
    )?;
    let link_json = validated.link_json;
    let is_noarch_python = validated.index_json.noarch.is_python();
    let mut paths_json = validated.paths_json;
    let folders = make_empty_folders(
        target_prefix,
        &validated.index_json,
        &mut paths_json,
        python_info,
    )?;

    let options = InstallOptions {
        paths_json: Some(paths_json),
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
    paths.extend(folders);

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

/// Make the empty folders of a package, and take their entries out of `paths_json`: `link_package` of
/// `rattler` copies each entry that is no link as a file, which fails for a folder.
fn make_empty_folders(
    target_prefix: &Prefix,
    index_json: &IndexJson,
    paths_json: &mut PathsJson,
    python_info: Option<&PythonInfo>,
) -> Result<Vec<prefix_record::PathsEntry>> {
    let python_info = python_info.filter(|_| index_json.noarch.is_python());
    let is_folder = |entry: &mut PathsEntry| entry.path_type == PathType::Directory;
    let folders = paths_json.paths.extract_if(.., is_folder);
    folders
        .map(|entry| {
            let relative_path = match python_info {
                Some(python_info) => python_info
                    .get_python_noarch_target_path(&entry.relative_path)
                    .into_owned(),
                None => entry.relative_path,
            };
            let folder = target_prefix.path().join(&relative_path);
            fs::create_dir_all(&folder).map_err(|source| PkgError::Io {
                path: folder.display().to_string(),
                source,
            })?;
            Ok(prefix_record::PathsEntry {
                relative_path,
                original_path: None,
                path_type: prefix_record::PathType::Directory,
                no_link: entry.no_link,
                sha256: entry.sha256,
                sha256_in_prefix: None,
                size_in_bytes: entry.size_in_bytes,
                file_mode: None,
                prefix_placeholder: None,
            })
        })
        .collect()
}

fn link_conda_cross_fs(
    record: &RepoDataRecord,
    preflight: PreflightCondaPackage,
    target_prefix: &Prefix,
    driver: &InstallDriver,
    target_platform: Subdir,
    python_info: Option<&PythonInfo>,
) -> Result<(Vec<prefix_record::PathsEntry>, u64)> {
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
    let mut copied_executable_bytes = 0u64;

    for (entry, computed_path) in computed_paths {
        let clobber_dest = clobber_paths.get(&computed_path).cloned();
        let is_clobber = clobber_dest.is_some();
        let dest_rel = clobber_dest.unwrap_or_else(|| computed_path.clone());

        match entry.path_type {
            PathType::Directory => {
                return Err(PkgError::Materialize(format!(
                    "`make_empty_folders` left the folder `{}`",
                    entry.relative_path.display()
                )));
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
                let (path_type, copied) = place_cache_file(&source_path, &dest_path)?;
                copied_executable_bytes = copied_executable_bytes.saturating_add(copied);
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
    Ok((installed_paths, copied_executable_bytes))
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

// Symlink mode places a cache file as a copy when its meaning depends on its real path, else as a
// symlink. Gives the conda path type and the bytes copied by this rule.
pub(crate) fn place_cache_file(
    source: &Path,
    destination: &Path,
) -> Result<(prefix_record::PathType, u64)> {
    let source_err = |err| PkgError::Io {
        path: source.display().to_string(),
        source: err,
    };
    let mut file = fs::File::open(source).map_err(source_err)?;
    let meta = file.metadata().map_err(source_err)?;
    if !depends_on_real_path(source, &mut file, &meta).map_err(source_err)? {
        create_symlink_replacing_existing(source, destination)?;
        return Ok((prefix_record::PathType::SoftLink, 0));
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
    Ok((prefix_record::PathType::HardLink, meta.len()))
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

// Two readers take the canonical path of a file, and then search its cache package and not the flat
// prefix. `ld.so` takes `$ORIGIN` of a program from it (#33). `ld` puts the sysroot in front of the
// paths of a script only when the script is in the sysroot.
#[cfg(unix)]
fn depends_on_real_path(
    source: &Path,
    file: &mut fs::File,
    meta: &fs::Metadata,
) -> std::io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    let head = read_at_most(file, 8)?;
    if head.starts_with(b"#!") {
        return Ok(meta.permissions().mode() & 0o111 != 0);
    }
    if is_ld_script(source, &head) {
        return Ok(true);
    }
    match read_elf_head(file, meta.len()) {
        Ok(head) => Ok(head.is_some_and(|head| head.can_be_proc_self_exe())),
        Err(ElfHeadError::Malformed(_)) => Ok(false),
        Err(ElfHeadError::Io(_, err)) => Err(err),
    }
}

// `ld` reads a library that is neither ELF nor an archive as a script.
#[cfg(unix)]
fn is_ld_script(source: &Path, head: &[u8]) -> bool {
    source
        .extension()
        .is_some_and(|ext| ext == "so" || ext == "a")
        && !head.is_empty()
        && ![&b"\x7fELF"[..], b"!<arch>\n", b"!<thin>\n"]
            .iter()
            .any(|magic| head.starts_with(magic))
}

#[cfg(not(unix))]
fn depends_on_real_path(
    _source: &Path,
    _file: &mut fs::File,
    _meta: &fs::Metadata,
) -> std::io::Result<bool> {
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
    write_record(target_prefix.path(), &prefix_record)
}

pub(super) fn write_record(prefix: &Path, record: &PrefixRecord) -> Result<()> {
    let path = prefix.join("conda-meta").join(record.file_name());
    record
        .write_to_path(&path, true)
        .map_err(|source| PkgError::Io {
            path: path.display().to_string(),
            source,
        })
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

/// A conda archive of `--custom-pkgs`.
pub(crate) struct CustomConda {
    pub(crate) archive_path: PathBuf,
    pub(crate) index_json: IndexJson,
    sha256: Sha256Hash,
}

impl CustomConda {
    pub(crate) fn record(&self) -> Result<RepoDataRecord> {
        let failed = |detail: String| {
            PkgError::Materialize(format!(
                "failed to inspect custom conda archive `{}`: {detail}",
                self.archive_path.display()
            ))
        };
        let index = &self.index_json;
        let archive_type = CondaArchiveType::try_from(self.archive_path.as_path())
            .ok_or_else(|| failed("it is not a conda archive".to_string()))?;
        let identifier = DistArchiveIdentifier::new(
            ArchiveIdentifier {
                name: index.name.as_source().to_string(),
                version: index.version.to_string(),
                build_string: index.build.to_string(),
            },
            archive_type,
        );
        let path = fs::canonicalize(&self.archive_path).map_err(|err| failed(err.to_string()))?;
        let size = fs::metadata(&path)
            .map_err(|err| failed(err.to_string()))?
            .len();
        let url = Url::from_file_path(&path)
            .map_err(|()| failed("its path is not absolute".to_string()))?;
        let package_record =
            PackageRecord::from_index_json(index.clone(), Some(size), Some(self.sha256), None)
                .map_err(|err| failed(format_error_chain(&err)))?;
        Ok(RepoDataRecord {
            package_record,
            identifier,
            url,
            channel: None,
        })
    }
}

pub(crate) fn index_custom_conda_archives(
    custom_dir: &Path,
) -> Result<BTreeMap<String, CustomConda>> {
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
        if CondaArchiveType::try_from(path.as_path()).is_some() && path.is_file() {
            entries.push(path);
        }
    }
    entries.sort();

    let mut by_key: BTreeMap<String, CustomConda> = BTreeMap::new();
    for archive_path in entries {
        let mut archive = OpenArchive::open(&archive_path).map_err(|source| PkgError::Io {
            path: archive_path.display().to_string(),
            source,
        })?;
        let index_json = read_info::<IndexJson>(&mut archive, MAX_CONDA_INDEX_BYTES)
            .and_then(|index| index.ok_or_else(|| "the file is absent".to_string()))
            .map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to read `info/index.json` from custom package `{}`: {err}",
                    archive_path.display()
                ))
            })?;
        let key = cache_dir_name_from_index(&index_json)?;
        let custom = CustomConda {
            archive_path,
            index_json,
            sha256: archive.sha256,
        };
        if by_key.insert(key.clone(), custom).is_some() {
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

    #[test]
    fn conda_reader_enforces_bounded_reads_symlinks_traversal_and_index_expectations() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pkg = tmp.path().join("demo-1.0.0-h0_0");
        fs::create_dir_all(pkg.join("info/recipe")).expect("mkdir");
        fs::write(
            pkg.join("info/index.json"),
            r#"{"name":"demo","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"linux-64","depends":[]}"#,
        )
        .expect("write index");
        fs::write(
            pkg.join("info/paths.json"),
            r#"{"paths_version":1,"paths":[]}"#,
        )
        .expect("write paths");
        fs::write(pkg.join("info/recipe/recipe.yaml"), "exact12345").expect("write recipe");

        // Exact bounded-read limit passes; max_bytes + 1 fails with PkgError::Materialize (exit 1, KF60).
        let exact =
            read_conda_info_file_bounded_opt(&pkg, Path::new("recipe/recipe.yaml"), 10, "demo")
                .expect("exact limit")
                .expect("present");
        assert_eq!(exact, "exact12345");
        let over =
            read_conda_info_file_bounded_opt(&pkg, Path::new("recipe/recipe.yaml"), 9, "demo")
                .expect_err("oversize must fail");
        assert_eq!(over.code(), crate::error::EXIT_ERROR);
        assert!(
            matches!(over, PkgError::Materialize(_))
                && over.to_string().contains("exceeds maximum size"),
            "KF60: expected Materialize oversize error, got: {over:?}"
        );

        // Traversal and empty `rel_under_info` fail closed (KF59).
        for bad in ["../outside", "/etc/passwd", "recipe/../../outside", ""] {
            let err = read_conda_info_file_bounded_opt(&pkg, Path::new(bad), 1024, "demo")
                .expect_err("bad rel_under_info must fail");
            assert!(
                matches!(err, PkgError::Materialize(_)),
                "bad path {bad:?} gave: {err:?}"
            );
        }

        // Symlinked `info/paths.json`, `info/files`, `info/link.json`, and `info/recipe/` fail closed (KF59).
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, r#"{"paths_version":1,"paths":[]}"#).expect("write outside");
        let outside_dir = tmp.path().join("outside-dir");
        fs::create_dir_all(&outside_dir).expect("mkdir outside-dir");
        fs::write(outside_dir.join("recipe.yaml"), "ok").expect("write");

        let sym_paths_pkg = tmp.path().join("sym-paths");
        fs::create_dir_all(sym_paths_pkg.join("info")).expect("mkdir");
        fs::copy(
            pkg.join("info/index.json"),
            sym_paths_pkg.join("info/index.json"),
        )
        .expect("cp");
        std::os::unix::fs::symlink(&outside, sym_paths_pkg.join("info/paths.json")).expect("sym");
        let err_sp = read_conda_package_dir(
            &sym_paths_pkg,
            "demo-1.0.0-h0_0",
            "conda",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::TargetPlatform {
                expected_cache_key: Some("demo-1.0.0-h0_0"),
                target_platform: Subdir::Linux64,
            },
        )
        .expect_err("symlinked paths.json must fail");
        assert!(
            err_sp.to_string().contains("not a regular file"),
            "{err_sp}"
        );

        let sym_files_pkg = tmp.path().join("sym-files");
        fs::create_dir_all(sym_files_pkg.join("info")).expect("mkdir");
        fs::copy(
            pkg.join("info/index.json"),
            sym_files_pkg.join("info/index.json"),
        )
        .expect("cp");
        std::os::unix::fs::symlink(&outside, sym_files_pkg.join("info/files")).expect("sym");
        let err_sf = read_conda_package_dir(
            &sym_files_pkg,
            "demo-1.0.0-h0_0",
            "conda",
            CondaReadOptions {
                require_paths_json: false,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::TargetPlatform {
                expected_cache_key: Some("demo-1.0.0-h0_0"),
                target_platform: Subdir::Linux64,
            },
        )
        .expect_err("symlinked info/files must fail");
        assert!(
            err_sf.to_string().contains("not a regular file"),
            "{err_sf}"
        );

        let sym_link_pkg = tmp.path().join("sym-link");
        fs::create_dir_all(sym_link_pkg.join("info")).expect("mkdir");
        fs::write(
            sym_link_pkg.join("info/index.json"),
            r#"{"name":"demo","version":"1.0.0","build":"py_0","build_number":0,"subdir":"noarch","noarch":"python","depends":[]}"#,
        )
        .expect("idx");
        fs::write(
            sym_link_pkg.join("info/paths.json"),
            r#"{"paths_version":1,"paths":[]}"#,
        )
        .expect("paths");
        std::os::unix::fs::symlink(&outside, sym_link_pkg.join("info/link.json")).expect("sym");
        let err_sl = read_conda_package_dir(
            &sym_link_pkg,
            "demo-1.0.0-py_0",
            "conda",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: true,
            },
            CondaIndexExpectation::TargetPlatform {
                expected_cache_key: Some("demo-1.0.0-py_0"),
                target_platform: Subdir::Linux64,
            },
        )
        .expect_err("symlinked info/link.json must fail");
        assert!(
            err_sl.to_string().contains("not a regular file"),
            "{err_sl}"
        );

        let sym_rdir_pkg = tmp.path().join("sym-rdir");
        fs::create_dir_all(sym_rdir_pkg.join("info")).expect("mkdir");
        std::os::unix::fs::symlink(&outside_dir, sym_rdir_pkg.join("info/recipe")).expect("sym");
        let err_sr = read_conda_info_file_bounded_opt(
            &sym_rdir_pkg,
            Path::new("recipe/recipe.yaml"),
            1024,
            "demo",
        )
        .expect_err("symlinked info/recipe dir must fail");
        assert!(
            err_sr.to_string().contains("not a real directory"),
            "{err_sr}"
        );

        // `validate_conda_index_json` covers BuiltRecipe + TargetPlatform + LockedRecord (C305 Point 1).
        let v1 = Version::from_str("1.0.0").expect("v1");
        let v2 = Version::from_str("2.0.0").expect("v2");
        read_conda_package_dir(
            &pkg,
            "demo",
            "built conda archive",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: true,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::BuiltRecipe {
                expected_name: "demo",
                expected_version: &v1,
                expected_subdir: "linux-64",
                expected_noarch: false,
            },
        )
        .expect("matching BuiltRecipe passes");

        let err_ver = read_conda_package_dir(
            &pkg,
            "demo",
            "built conda archive",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: true,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::BuiltRecipe {
                expected_name: "demo",
                expected_version: &v2,
                expected_subdir: "linux-64",
                expected_noarch: false,
            },
        )
        .expect_err("version mismatch fails");
        assert!(err_ver.to_string().contains("version"), "{err_ver}");

        let err_key = read_conda_package_dir(
            &pkg,
            "other-1.0.0-h0_0",
            "conda archive",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::TargetPlatform {
                expected_cache_key: Some("other-1.0.0-h0_0"),
                target_platform: Subdir::Linux64,
            },
        )
        .expect_err("cache key mismatch fails");
        assert!(
            err_key.to_string().contains("does not match expected"),
            "{err_key}"
        );

        let err_sd = read_conda_package_dir(
            &pkg,
            "demo-1.0.0-h0_0",
            "conda archive",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::TargetPlatform {
                expected_cache_key: Some("demo-1.0.0-h0_0"),
                target_platform: Subdir::LinuxAarch64,
            },
        )
        .expect_err("incompatible subdir fails");
        assert!(
            err_sd
                .to_string()
                .contains("incompatible with target platform"),
            "{err_sd}"
        );

        // KF68: cover `CondaIndexExpectation::LockedRecord` (matching + build, subdir, noarch mismatches).
        let locked_ok = PackageRecord::new(
            PackageName::from_str("demo").expect("name"),
            Version::from_str("1.0.0").expect("v1"),
            rattler_conda_types::package::BuildString::new_unchecked("h0_0"),
        );
        let mut locked_linux = locked_ok.clone();
        locked_linux.subdir = "linux-64".to_string();
        read_conda_package_dir(
            &pkg,
            "demo-1.0.0-h0_0",
            "cached conda package",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::LockedRecord {
                expected: &locked_linux,
                target_platform: Subdir::Linux64,
            },
        )
        .expect("matching LockedRecord passes");

        let mut locked_bad_build = locked_linux.clone();
        locked_bad_build.build = rattler_conda_types::package::BuildString::new_unchecked("h9_9");
        let err_lb = read_conda_package_dir(
            &pkg,
            "demo-1.0.0-h9_9",
            "cached conda package",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::LockedRecord {
                expected: &locked_bad_build,
                target_platform: Subdir::Linux64,
            },
        )
        .expect_err("LockedRecord build mismatch fails");
        assert!(err_lb.to_string().contains("metadata mismatch"), "{err_lb}");

        let mut locked_bad_sd = locked_linux.clone();
        locked_bad_sd.subdir = "linux-aarch64".to_string();
        let err_lsd = read_conda_package_dir(
            &pkg,
            "demo-1.0.0-h0_0",
            "cached conda package",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::LockedRecord {
                expected: &locked_bad_sd,
                target_platform: Subdir::LinuxAarch64,
            },
        )
        .expect_err("LockedRecord subdir mismatch fails");
        assert!(err_lsd.to_string().contains("subdir mismatch"), "{err_lsd}");

        let mut locked_bad_noarch = locked_linux;
        locked_bad_noarch.noarch = rattler_conda_types::NoArchType::python();
        let err_lna = read_conda_package_dir(
            &pkg,
            "demo-1.0.0-h0_0",
            "cached conda package",
            CondaReadOptions {
                require_paths_json: true,
                verify_paths_sha256: false,
                enforce_install_rules: false,
            },
            CondaIndexExpectation::LockedRecord {
                expected: &locked_bad_noarch,
                target_platform: Subdir::Linux64,
            },
        )
        .expect_err("LockedRecord noarch mismatch fails");
        assert!(err_lna.to_string().contains("noarch mismatch"), "{err_lna}");

        // `parse_conda_archive_cache_key` checks extensions and path safety.
        assert_eq!(
            parse_conda_archive_cache_key("demo-1.0.0-h0_0.conda").expect("conda"),
            (".conda", "demo-1.0.0-h0_0".to_string(), true)
        );
        assert_eq!(
            parse_conda_archive_cache_key("demo-1.0.0-h0_0.tar.bz2").expect("tbz2"),
            (".tar.bz2", "demo-1.0.0-h0_0".to_string(), false)
        );
        assert!(
            parse_conda_archive_cache_key("../evil.conda")
                .expect_err("traversal fails")
                .to_string()
                .contains("unsafe conda archive filename")
        );
        assert!(
            parse_conda_archive_cache_key("bad.zip")
                .expect_err("bad ext fails")
                .to_string()
                .contains("unsupported conda archive filename")
        );
    }
}
