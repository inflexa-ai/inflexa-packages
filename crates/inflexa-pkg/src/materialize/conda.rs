use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use filetime::FileTime;
use rattler::install::{
    AppleCodeSignBehavior, ExternalSymlinkPolicy, InstallDriver, InstallOptions, LinkMethod,
    PythonInfo, link_file, link_package, python_entry_point_template,
};
use rattler_conda_types::package::{
    AboutJson, IndexJson, LinkJson, NoArchLinks, PackageFile, PathType, PathsEntry, PathsJson,
};
use rattler_conda_types::prefix::Prefix;
use rattler_conda_types::prefix_record::{self, Link, LinkType};
use rattler_conda_types::utils::ensure_safe_path_component;
use rattler_conda_types::{PackageRecord, PrefixRecord, RepoDataRecord, Subdir};
use rattler_digest::{Sha256, compute_bytes_digest};
use tempfile::Builder;

use crate::error::{PkgError, Result, format_error_chain};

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
pub(crate) enum CondaPackageSource {
    CachedDir(Box<PreflightCondaPackage>),
    CustomArchive(PathBuf),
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
) -> Result<PreflightCondaPackage> {
    let canonical_dir = fs::canonicalize(package_dir).map_err(|source| PkgError::Io {
        path: package_dir.display().to_string(),
        source,
    })?;

    let index_json = IndexJson::from_package_directory(&canonical_dir).map_err(|err| {
        PkgError::Materialize(format!(
            "cached conda package `{cache_key}` is incomplete or invalid (`info/index.json`): {err}"
        ))
    })?;

    if index_json.name.as_normalized() != expected.name.as_normalized()
        || index_json.version != expected.version
        || index_json.build != expected.build
    {
        return Err(PkgError::Materialize(format!(
            "cached conda package `{cache_key}` metadata mismatch: found `{}-{}-{}`",
            index_json.name.as_normalized(),
            index_json.version,
            index_json.build
        )));
    }

    let paths_json = PathsJson::from_package_directory_with_deprecated_fallback(&canonical_dir)
        .map_err(|err| {
            PkgError::Materialize(format!(
                "cached conda package `{cache_key}` is incomplete or invalid (`info/paths.json`): {err}"
            ))
        })?;

    for entry in &paths_json.paths {
        validate_relative_package_path(&entry.relative_path, cache_key)?;
        if entry.path_type != PathType::Directory {
            let source_path = canonical_dir.join(&entry.relative_path);
            if fs::symlink_metadata(&source_path).is_err() {
                return Err(PkgError::Materialize(format!(
                    "cached conda package `{cache_key}` is incomplete: missing payload file `{}`",
                    entry.relative_path.display()
                )));
            }
        }
    }

    let link_json = if index_json.noarch.is_python() {
        match LinkJson::from_package_directory(&canonical_dir) {
            Ok(link_json) => Some(link_json),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                return Err(PkgError::Materialize(format!(
                    "cached conda package `{cache_key}` has invalid `info/link.json`: {err}"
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
            let options = InstallOptions {
                paths_json: Some(preflight.paths_json),
                index_json: Some(preflight.index_json),
                link_json: Some(preflight.link_json),
                allow_symbolic_links: Some(true),
                allow_hard_links: Some(true),
                allow_ref_links: Some(prefer_reflink),
                platform: Some(target_platform),
                python_info: python_info.cloned(),
                ..InstallOptions::default()
            };

            let paths = link_package(&package_dir, target_prefix, driver, options)
                .await
                .map_err(|err| {
                    PkgError::Materialize(format!(
                        "failed to link `{}`: {}",
                        record.identifier,
                        format_error_chain(&err)
                    ))
                })?;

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
    archive_path: &Path,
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

    let archive_for_extract = archive_path.to_path_buf();
    let staging_path = staging.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        rattler_package_streaming::fs::extract_conda(&archive_for_extract, &staging_path)
    })
    .await
    .map_err(|err| PkgError::Materialize(format!("custom package extract task failed: {err}")))?
    .map_err(|err| {
        PkgError::Materialize(format!(
            "failed to extract `{}`: {}",
            archive_path.display(),
            format_error_chain(&err)
        ))
    })?;

    let options = InstallOptions {
        allow_symbolic_links: Some(true),
        allow_hard_links: Some(true),
        allow_ref_links: None,
        platform: Some(target_platform),
        python_info: python_info.cloned(),
        ..InstallOptions::default()
    };

    let paths = link_package(staging.path(), target_prefix, driver, options)
        .await
        .map_err(|err| {
            PkgError::Materialize(format!(
                "failed to install custom package `{}`: {}",
                archive_path.display(),
                format_error_chain(&err)
            ))
        })?;

    let canonical_archive =
        fs::canonicalize(archive_path).unwrap_or_else(|_| archive_path.to_path_buf());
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

        if entry.prefix_placeholder.is_some()
            || entry.path_type == PathType::SoftLink
            || entry.no_link
        {
            let linked = link_file(
                &entry,
                dest_rel,
                &package_dir,
                target_prefix,
                target_prefix_str,
                !entry.no_link,
                false,
                false,
                target_platform,
                AppleCodeSignBehavior::default(),
                mod_time,
                ExternalSymlinkPolicy::Warn,
            )
            .map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to link `{}` from `{}`: {}",
                    entry.relative_path.display(),
                    record.identifier,
                    format_error_chain(&err)
                ))
            })?;

            if let Some(linked_file) = linked {
                let file_mode = match linked_file.method {
                    LinkMethod::Patched(mode) => Some(mode),
                    LinkMethod::Reflink
                    | LinkMethod::Hardlink
                    | LinkMethod::Softlink
                    | LinkMethod::Copy => None,
                };
                let sha256_in_prefix = if entry.path_type == PathType::SoftLink
                    || entry.path_type == PathType::Directory
                    || Some(linked_file.sha256) == entry.sha256
                {
                    None
                } else {
                    Some(linked_file.sha256)
                };
                installed_paths.push(prefix_record::PathsEntry {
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
                });
            }
            continue;
        }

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
            PathType::HardLink => {
                let source_path = package_dir.join(&entry.relative_path);
                let dest_path = target_prefix.path().join(&dest_rel);
                create_symlink_replacing_existing(&source_path, &dest_path)?;
                installed_paths.push(prefix_record::PathsEntry {
                    relative_path: dest_rel,
                    original_path: if is_clobber {
                        Some(computed_path)
                    } else {
                        None
                    },
                    path_type: prefix_record::PathType::SoftLink,
                    no_link: entry.no_link,
                    sha256: entry.sha256,
                    sha256_in_prefix: None,
                    size_in_bytes: entry.size_in_bytes,
                    file_mode: None,
                    prefix_placeholder: None,
                });
            }
            PathType::SoftLink => {
                // `PathType::SoftLink` always enters the `link_file` branch immediately above.
                unreachable!("PathType::SoftLink handled via rattler::install::link_file above");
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

fn write_unix_python_entry_point(
    target_prefix: &Prefix,
    target_prefix_str: &str,
    entry_point: &rattler_conda_types::package::EntryPoint,
    python_info: &PythonInfo,
) -> Result<prefix_record::PathsEntry> {
    validate_relative_package_path(Path::new(&entry_point.command), &entry_point.command)?;
    let relative_path = python_info.bin_dir.join(&entry_point.command);
    let full_path = target_prefix.path().join(&relative_path);
    if let Some(parent) = full_path.parent() {
        fs::create_dir_all(parent).map_err(|source| PkgError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }

    let script = python_entry_point_template(target_prefix_str, false, entry_point, python_info);
    let bytes = script.as_bytes();
    if fs::symlink_metadata(&full_path).is_ok() {
        fs::remove_file(&full_path).map_err(|source| PkgError::Io {
            path: full_path.display().to_string(),
            source,
        })?;
    }
    let mut file = fs::File::create(&full_path).map_err(|source| PkgError::Io {
        path: full_path.display().to_string(),
        source,
    })?;
    file.write_all(bytes).map_err(|source| PkgError::Io {
        path: full_path.display().to_string(),
        source,
    })?;
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&full_path, fs::Permissions::from_mode(0o755)).map_err(|source| {
            PkgError::Io {
                path: full_path.display().to_string(),
                source,
            }
        })?;
    }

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

pub(crate) fn create_symlink_replacing_existing(source: &Path, destination: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        match symlink(source, destination) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                fs::remove_file(destination).map_err(|source_err| PkgError::Io {
                    path: destination.display().to_string(),
                    source: source_err,
                })?;
                symlink(source, destination).map_err(|source_err| PkgError::Io {
                    path: destination.display().to_string(),
                    source: source_err,
                })
            }
            Err(source_err) => Err(PkgError::Io {
                path: destination.display().to_string(),
                source: source_err,
            }),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (source, destination);
        Err(PkgError::Materialize(
            "cross-filesystem symlink materialization requires a Unix platform".to_string(),
        ))
    }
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

pub(crate) fn validate_relative_package_path(path: &Path, context: &str) -> Result<()> {
    let mut saw_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => saw_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PkgError::Materialize(format!(
                    "package `{context}` contains invalid path `{}`",
                    path.display()
                )));
            }
        }
    }
    if !saw_normal {
        return Err(PkgError::Materialize(format!(
            "package `{context}` contains empty relative path"
        )));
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
