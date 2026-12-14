use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use rattler::install::PythonInfo;
use rattler_conda_types::{PrefixRecord, Subdir};
use rattler_digest::{Md5, Sha256, Sha256Hash, compute_file_digest};
use rattler_lock::{PackageHashes, PypiDistributionData, PypiPackageData, UrlOrPath};
use tempfile::Builder;
use uv_distribution_filename::WheelFilename;
use uv_distribution_types::RemoteSource;
use uv_install_wheel::{
    InstallState, Layout, LinkMode, WheelFile, install_wheel, read_record, uninstall_wheel,
    validate_and_heal_record,
};
use uv_normalize::PackageName as UvPackageName;
use uv_pep440::Version as UvVersion;
use uv_pep508::VerbatimUrl;
use uv_platform_tags::Tags;
use uv_pypi_types::{Metadata10, Scheme};
use zip::ZipArchive;

use crate::error::{PkgError, Result, format_error_chain, read_file_bounded};
use crate::lockfile::{
    DEFAULT_GLIBC_VERSION, DEFAULT_OSX_VERSION, build_uv_platform_tags,
    extract_virtual_version_from_strs, normalize_lexical_path, redact_url_or_path,
};
use crate::materialize::conda::{
    INSTALLER_DIRS, LinkStrategy, atomic_replace_path, create_symlink_replacing_existing,
    ensure_no_escaping_ancestors, is_reserved_name, is_valid_script_name, probe_link_strategy,
    reject_reserved_script, validate_relative_package_path, validate_symlink_target_within_root,
};

const INFLEXA_INSTALLER_TAG: &str = "inflexa-pkg";
const MAX_WHEEL_METADATA_BYTES: usize = 2 * 1024 * 1024;
const MAX_WHEEL_RECORD_BYTES: usize = 16 * 1024 * 1024;
const MAX_INSTALLER_BYTES: usize = 4 * 1024;
const MAX_WHEEL_TREE_DEPTH: usize = 64;

#[derive(Debug, Clone)]
pub(crate) struct ResolvedWheel {
    pub(crate) filename: WheelFilename,
    pub(crate) source: WheelSource,
    pub(crate) destinations: WheelDestinations,
}

/// The prefix-relative paths that `install_wheel` writes for one wheel.
#[derive(Debug, Clone)]
pub(crate) struct WheelDestinations {
    /// The `.dist-info` directory. `install_wheel` also writes `INSTALLER`, `RECORD`, and
    /// `REQUESTED` into it, so the wheel owns the whole directory.
    pub(crate) dist_info_dir: PathBuf,
    /// The `.data` directory below `site-packages`. `install_wheel` links the whole wheel there,
    /// moves the `.data` files out, and then removes the directory.
    pub(crate) data_dir: PathBuf,
    pub(crate) files: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub(crate) enum WheelSource {
    CachedDir { dir: PathBuf, wheel_file: PathBuf },
    CustomArchive { path: PathBuf, sha256: Sha256Hash },
}

pub(crate) fn index_custom_wheels(custom_dir: &Path) -> Result<Vec<(PathBuf, WheelFilename)>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(custom_dir).map_err(|source| PkgError::Io {
        path: custom_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: custom_dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        let is_whl = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("whl"));
        if is_whl && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();

    let mut wheels = Vec::with_capacity(paths.len());
    for path in paths {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                PkgError::Materialize(format!("invalid UTF-8 wheel filename `{}`", path.display()))
            })?;
        let parsed = WheelFilename::from_str(file_name).map_err(|err| {
            PkgError::Materialize(format!("invalid wheel filename `{file_name}`: {err}"))
        })?;
        wheels.push((path, parsed));
    }
    Ok(wheels)
}

pub(crate) fn resolve_pypi_wheels(
    locked_pypi: &[PypiPackageData],
    pkg_cache_dir: &Path,
    custom_wheels: &[(PathBuf, WheelFilename)],
    target_platform: Subdir,
    python_info: Option<&PythonInfo>,
    virtual_packages: &[String],
) -> Result<Vec<ResolvedWheel>> {
    if locked_pypi.is_empty() && custom_wheels.is_empty() {
        return Ok(Vec::new());
    }

    let py_info = python_info.ok_or_else(|| {
        PkgError::Materialize(
            "environment contains PyPI packages but no `python` conda package".to_string(),
        )
    })?;
    let target_tags = build_target_tags(target_platform, py_info, virtual_packages)?;
    let layout = build_python_layout(Path::new(""), py_info)?;

    let mut custom_by_filename: BTreeMap<String, (PathBuf, WheelFilename)> = BTreeMap::new();
    let mut custom_by_key: BTreeMap<(UvPackageName, UvVersion), Vec<(PathBuf, WheelFilename)>> =
        BTreeMap::new();
    for (path, wf) in custom_wheels {
        let normalized_name = wf.to_string();
        if let Some((prev_path, _)) =
            custom_by_filename.insert(normalized_name.clone(), (path.clone(), wf.clone()))
        {
            return Err(PkgError::Materialize(format!(
                "duplicate custom wheel `{normalized_name}`: `{}` and `{}`",
                prev_path.display(),
                path.display()
            )));
        }
        custom_by_key
            .entry((wf.name.clone(), wf.version.clone()))
            .or_default()
            .push((path.clone(), wf.clone()));
    }

    let cached_index_cell: OnceCell<CachedWheelIndex> = OnceCell::new();

    let mut locked_versions: BTreeMap<UvPackageName, UvVersion> = BTreeMap::new();
    let mut used_custom_archives: BTreeSet<PathBuf> = BTreeSet::new();
    let mut resolved = Vec::with_capacity(locked_pypi.len() + custom_wheels.len());

    for pkg in locked_pypi {
        let dist = match pkg {
            PypiPackageData::Distribution(dist) => dist,
            PypiPackageData::Source(source) => {
                return Err(PkgError::Lock(format!(
                    "unsupported PyPI source entry {:?}",
                    redact_url_or_path(source.location.inner())
                )));
            }
        };

        let name = UvPackageName::from_str(dist.name.as_ref()).map_err(|err| {
            PkgError::Lock(format!("invalid PyPI package name `{}`: {err}", dist.name))
        })?;
        let version = UvVersion::from_str(&dist.version.to_string()).map_err(|err| {
            PkgError::Lock(format!(
                "invalid PyPI package version `{} {}`: {err}",
                dist.name, dist.version
            ))
        })?;
        if locked_versions
            .insert(name.clone(), version.clone())
            .is_some()
        {
            return Err(PkgError::Lock(format!(
                "duplicate PyPI package `{name}` in lockfile"
            )));
        }

        let exact_wheel_filename = extract_locked_wheel_filename(dist)?;
        let choice = resolve_single_locked_pypi(
            &name,
            &version,
            exact_wheel_filename.as_ref(),
            dist.hash.as_ref(),
            pkg_cache_dir,
            &cached_index_cell,
            &custom_by_filename,
            &custom_by_key,
            &target_tags,
            &layout,
        )?;
        if let WheelSource::CustomArchive { ref path, .. } = choice.source {
            used_custom_archives.insert(path.clone());
        }
        resolved.push(choice);
    }

    let mut seen_unmatched_custom_names: BTreeMap<UvPackageName, PathBuf> = BTreeMap::new();
    for (path, wheel_filename) in custom_wheels {
        if used_custom_archives.contains(path) {
            continue;
        }
        if let Some(locked_ver) = locked_versions.get(&wheel_filename.name) {
            if locked_ver != &wheel_filename.version {
                return Err(PkgError::Materialize(format!(
                    "custom wheel `{}` conflicts with locked PyPI package `{} == {}`",
                    path.display(),
                    wheel_filename.name,
                    locked_ver
                )));
            }
            continue;
        }
        if let Some(prev_path) =
            seen_unmatched_custom_names.insert(wheel_filename.name.clone(), path.clone())
        {
            return Err(PkgError::Materialize(format!(
                "duplicate custom wheel for package `{}`: `{}` and `{}`",
                wheel_filename.name,
                prev_path.display(),
                path.display()
            )));
        }

        let (sha256, destinations) =
            preflight_custom_wheel(path, wheel_filename, None, &target_tags, &layout)?;
        resolved.push(ResolvedWheel {
            filename: wheel_filename.clone(),
            source: WheelSource::CustomArchive {
                path: path.clone(),
                sha256,
            },
            destinations,
        });
    }

    Ok(resolved)
}

fn build_target_tags(
    subdir: Subdir,
    python_info: &PythonInfo,
    virtual_packages: &[String],
) -> Result<Tags> {
    let py_major = u8::try_from(python_info.short_version.0).map_err(|_| {
        PkgError::Materialize(format!(
            "unsupported Python major version `{}`",
            python_info.short_version.0
        ))
    })?;
    let py_minor = u8::try_from(python_info.short_version.1).map_err(|_| {
        PkgError::Materialize(format!(
            "unsupported Python minor version `{}`",
            python_info.short_version.1
        ))
    })?;

    let glibc =
        extract_virtual_version_from_strs(virtual_packages, "__glibc", DEFAULT_GLIBC_VERSION);
    let osx = extract_virtual_version_from_strs(virtual_packages, "__osx", DEFAULT_OSX_VERSION);
    let (_platform, tags) = build_uv_platform_tags(subdir, (py_major, py_minor), glibc, osx)?;
    Ok(tags)
}

fn parse_wheel_tag_filename(
    name: &UvPackageName,
    version: &UvVersion,
    tag: &str,
) -> Option<WheelFilename> {
    WheelFilename::from_str(&format!(
        "{}-{}-{tag}.whl",
        name.as_dist_info_name(),
        version
    ))
    .ok()
}

fn wheel_tags_compatible(
    name: &UvPackageName,
    version: &UvVersion,
    tags: &[String],
    target_tags: &Tags,
) -> bool {
    tags.iter().any(|tag| {
        parse_wheel_tag_filename(name, version, tag).is_some_and(|wf| wf.is_compatible(target_tags))
    })
}

fn wheel_tags_match_locked(
    name: &UvPackageName,
    version: &UvVersion,
    tags: &[String],
    locked: &WheelFilename,
) -> bool {
    tags.iter().any(|tag| {
        parse_wheel_tag_filename(name, version, tag).is_some_and(|wf| {
            wf.python_tags()
                .iter()
                .any(|p| locked.python_tags().contains(p))
                && wf.abi_tags().iter().any(|a| locked.abi_tags().contains(a))
                && wf
                    .platform_tags()
                    .iter()
                    .any(|pl| locked.platform_tags().contains(pl))
        })
    })
}

#[derive(Debug, Clone)]
struct CachedWheelEntry {
    dir: PathBuf,
    wheel_file: PathBuf,
    dist_info_name: String,
    name: UvPackageName,
    version: UvVersion,
    filename: WheelFilename,
    tags: Vec<String>,
    dir_has_wheel_tags: bool,
}

type CachedWheelIndex = BTreeMap<(UvPackageName, UvVersion), Vec<CachedWheelEntry>>;

fn get_or_scan_cached_wheel_index<'a>(
    cell: &'a OnceCell<CachedWheelIndex>,
    pkg_cache_dir: &Path,
) -> Result<&'a CachedWheelIndex> {
    if let Some(index) = cell.get() {
        return Ok(index);
    }
    let index = scan_cached_wheel_dirs(pkg_cache_dir)?;
    Ok(cell.get_or_init(|| index))
}

fn scan_cached_wheel_dirs(pkg_cache_dir: &Path) -> Result<CachedWheelIndex> {
    let mut roots = vec![pkg_cache_dir.to_path_buf()];
    let wheels_subdir = pkg_cache_dir.join("wheels");
    if wheels_subdir.is_dir() {
        roots.push(wheels_subdir);
    }

    let mut seen_dirs = BTreeSet::new();
    let mut by_key: CachedWheelIndex = BTreeMap::new();
    for root in roots {
        let read_dir = fs::read_dir(&root).map_err(|source| PkgError::Io {
            path: root.display().to_string(),
            source,
        })?;
        let mut child_paths = Vec::new();
        for entry in read_dir {
            let entry = entry.map_err(|source| PkgError::Io {
                path: root.display().to_string(),
                source,
            })?;
            let path = entry.path();
            if path.is_dir() {
                child_paths.push(path);
            }
        }
        child_paths.sort();

        for dir in child_paths {
            // Skip unpacked conda package directories without listing their contents.
            if dir.join("info/index.json").is_file() {
                continue;
            }
            let Ok(canonical) = fs::canonicalize(&dir) else {
                continue;
            };
            if !seen_dirs.insert(canonical.clone()) {
                continue;
            }
            // Skip unrelated corrupt directories during fallback indexing so an unreferenced
            // broken directory in `pkg-cache/` does not abort resolution of valid packages.
            if let Ok(Some(parsed)) = inspect_unpacked_wheel_dir(&canonical) {
                by_key
                    .entry((parsed.name.clone(), parsed.version.clone()))
                    .or_default()
                    .push(parsed);
            }
        }
    }

    Ok(by_key)
}

fn find_single_dist_info_dir(dir: &Path) -> Result<Option<(PathBuf, String)>> {
    let mut dist_infos = Vec::new();
    for entry in fs::read_dir(dir).map_err(|source| PkgError::Io {
        path: dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|source| PkgError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if meta.file_type().is_dir()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".dist-info"))
        {
            dist_infos.push(path);
        }
    }

    if dist_infos.len() != 1 {
        return Ok(None);
    }
    let dist_info = dist_infos.remove(0);
    let dist_info_name = dist_info
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            PkgError::Materialize(format!(
                "wheel `{}` has non-UTF-8 `.dist-info` name",
                dir.display()
            ))
        })?
        .to_string();
    Ok(Some((dist_info, dist_info_name)))
}

fn inspect_unpacked_wheel_dir(dir: &Path) -> Result<Option<CachedWheelEntry>> {
    let Some((dist_info, dist_info_name)) = find_single_dist_info_dir(dir)? else {
        return Ok(None);
    };

    let wheel_file = dist_info.join("WHEEL");
    let metadata_file = dist_info.join("METADATA");
    let record_file = dist_info.join("RECORD");

    for required in [&wheel_file, &metadata_file, &record_file] {
        let Ok(meta) = fs::symlink_metadata(required) else {
            return Ok(None);
        };
        if !meta.file_type().is_file() {
            return Err(PkgError::Materialize(format!(
                "cached wheel metadata `{}` is not a regular file",
                required.display()
            )));
        }
    }

    let metadata_text = read_file_bounded(&metadata_file, MAX_WHEEL_METADATA_BYTES)?;
    let Metadata10 { name, version } = Metadata10::parse_pkg_info(metadata_text.as_bytes())
        .map_err(|err| {
            PkgError::Materialize(format!(
                "invalid wheel metadata in `{}`: {err}",
                metadata_file.display()
            ))
        })?;
    let version = UvVersion::from_str(&version).map_err(|err| {
        PkgError::Materialize(format!(
            "invalid wheel version in `{}`: {err}",
            metadata_file.display()
        ))
    })?;

    let wheel_text = read_file_bounded(&wheel_file, MAX_WHEEL_METADATA_BYTES)?;
    let parsed_wheel = WheelFile::parse(&wheel_text).map_err(|err| {
        PkgError::Materialize(format!(
            "invalid `WHEEL` file in `{}`: {err}",
            wheel_file.display()
        ))
    })?;
    let tags: Vec<String> = parsed_wheel
        .tags()
        .unwrap_or_default()
        .iter()
        .filter(|t| !t.is_empty())
        .cloned()
        .collect();
    if tags.is_empty() {
        return Err(PkgError::Materialize(format!(
            "cached wheel `{}` has no `Tag:` entries in `WHEEL`",
            wheel_file.display()
        )));
    }

    let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let (filename, dir_has_wheel_tags) = match WheelFilename::from_str(&format!("{dir_name}.whl")) {
        Ok(wf) => {
            if wf.name != name {
                return Err(PkgError::Materialize(format!(
                    "cached wheel `{}` metadata name `{name}` does not match directory `{dir_name}`",
                    dir.display()
                )));
            }
            if wf.version != version && wf.version.clone().without_local() != version {
                return Err(PkgError::Materialize(format!(
                    "cached wheel `{}` metadata version `{version}` does not match directory `{dir_name}`",
                    dir.display()
                )));
            }
            (wf, true)
        }
        Err(_) => {
            let derived = tags
                .iter()
                .find_map(|tag| parse_wheel_tag_filename(&name, &version, tag))
                .ok_or_else(|| {
                    PkgError::Materialize(format!(
                        "cached wheel `{}` has no valid wheel tag in `WHEEL`",
                        wheel_file.display()
                    ))
                })?;
            (derived, false)
        }
    };

    Ok(Some(CachedWheelEntry {
        dir: dir.to_path_buf(),
        wheel_file,
        dist_info_name,
        name,
        version,
        filename,
        tags,
        dir_has_wheel_tags,
    }))
}

fn preflight_cached_wheel(
    entry: &CachedWheelEntry,
    target_tags: &Tags,
    layout: &Layout,
) -> Result<WheelDestinations> {
    let label = format!("{} {}", entry.name, entry.version);
    if !wheel_tags_compatible(&entry.name, &entry.version, &entry.tags, target_tags)
        || (entry.dir_has_wheel_tags && !entry.filename.is_compatible(target_tags))
    {
        return Err(PkgError::Materialize(format!(
            "cached wheel `{}` (`{}`) is not compatible with target platform/Python ABI",
            label,
            entry.dir.display()
        )));
    }

    let record_path = entry
        .wheel_file
        .parent()
        .ok_or_else(|| {
            PkgError::Materialize(format!(
                "cached wheel `{}` has invalid `.dist-info` path",
                entry.dir.display()
            ))
        })?
        .join("RECORD");
    let record_text = read_file_bounded(&record_path, MAX_WHEEL_RECORD_BYTES)?;
    let records = read_record(&mut record_text.as_bytes()).map_err(|err| {
        PkgError::Materialize(format!(
            "cached wheel `{}` has invalid `RECORD` (`{}`): {err}",
            label,
            record_path.display()
        ))
    })?;

    for rec in &records {
        if rec.path.ends_with('/') || rec.path.ends_with('\\') {
            return Err(PkgError::Materialize(format!(
                "cached wheel `{label}` `RECORD` contains directory entry `{}`",
                rec.path
            )));
        }
        let rel_path = validate_wheel_record_entry_path(&rec.path, &entry.dist_info_name, &label)?;
        ensure_no_escaping_ancestors(&entry.dir, &rel_path, &label)?;
        let full = entry.dir.join(&rel_path);
        let meta = fs::symlink_metadata(&full).map_err(|_| {
            PkgError::Materialize(format!(
                "cached wheel `{}` (`{}`) is incomplete: missing payload file `{}`",
                label,
                entry.dir.display(),
                rel_path.display()
            ))
        })?;
        if meta.file_type().is_dir() {
            return Err(PkgError::Materialize(format!(
                "cached wheel `{label}` `RECORD` lists directory `{}`",
                rel_path.display()
            )));
        }
        if meta.file_type().is_symlink() {
            let link_target = fs::read_link(&full).map_err(|source| PkgError::Io {
                path: full.display().to_string(),
                source,
            })?;
            validate_symlink_target_within_root(&rel_path, &link_target, &label)?;
        }
    }

    let mut scripts = Vec::new();
    if let Some(dist_info_dir) = entry.wheel_file.parent() {
        let ep_path = dist_info_dir.join("entry_points.txt");
        match fs::symlink_metadata(&ep_path) {
            Ok(meta) if meta.file_type().is_file() => {
                let ep_text = read_file_bounded(&ep_path, MAX_WHEEL_METADATA_BYTES)?;
                scripts = validate_entry_points_txt(&ep_text, &label)?;
            }
            Ok(_) => {
                return Err(PkgError::Materialize(format!(
                    "cached wheel `{label}` `entry_points.txt` is not a regular file"
                )));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(source) => {
                return Err(PkgError::Io {
                    path: ep_path.display().to_string(),
                    source,
                });
            }
        }
    }

    validate_wheel_data_dir_entries(&entry.dir, &entry.dist_info_name, &label)?;
    let mut files = Vec::new();
    validate_cached_wheel_tree(
        &entry.dir,
        &entry.dir,
        &entry.dist_info_name,
        &label,
        0,
        &mut files,
    )?;
    Ok(wheel_destinations(
        layout,
        &entry.dist_info_name,
        &entry.name,
        files,
        scripts,
    ))
}

/// Map each file of an unpacked wheel to the path that `install_wheel` writes, by the PEP 427
/// `.data` categories of `uv_install_wheel` `install_data`.
fn wheel_destinations(
    layout: &Layout,
    dist_info_name: &str,
    dist_name: &UvPackageName,
    files: Vec<PathBuf>,
    mut scripts: Vec<String>,
) -> WheelDestinations {
    // The versioned pip launcher rule of `uv_install_wheel` `EntryPoints::parse` (script.rs:88).
    scripts.retain(|name| {
        !name
            .split_once('.')
            .is_some_and(|(left, right)| left == "pip3" && right.parse::<u8>().is_ok())
    });
    if scripts.iter().any(|name| name == "pip3") {
        scripts.push(format!("pip3.{}", layout.python_version.1));
    }
    let scheme = &layout.scheme;
    // Each caller found `dist_info_name` by its `.dist-info` suffix.
    let stem = dist_info_name
        .strip_suffix(".dist-info")
        .unwrap_or(dist_info_name);
    let data_dir_name = format!("{stem}.data");
    let mut destinations = Vec::with_capacity(files.len() + scripts.len());
    for file in files {
        let mut components = file.components();
        let in_data_dir = components
            .next()
            .is_some_and(|first| first.as_os_str() == data_dir_name.as_str());
        let category = components.next().and_then(|c| c.as_os_str().to_str());
        let rest = components.as_path();
        let target = match (in_data_dir, category) {
            (true, Some("data")) => scheme.data.join(rest),
            (true, Some("scripts")) => {
                let name = rest.to_string_lossy();
                let match_name = name
                    .strip_suffix(".exe")
                    .or_else(|| name.strip_suffix("-script.py"))
                    .or_else(|| name.strip_suffix(".pya"))
                    .unwrap_or(&name);
                // `install_data` skips a script that an entry point writes.
                if scripts.iter().any(|script| script == match_name) {
                    continue;
                }
                scheme.scripts.join(rest)
            }
            (true, Some("headers")) => scheme.include.join(dist_name.as_str()).join(rest),
            (true, Some("purelib")) => scheme.purelib.join(rest),
            (true, Some("platlib")) => scheme.platlib.join(rest),
            _ => scheme.purelib.join(&file),
        };
        destinations.push(normalize_lexical_path(&target));
    }
    for script in &scripts {
        destinations.push(normalize_lexical_path(&scheme.scripts.join(script)));
    }
    WheelDestinations {
        dist_info_dir: normalize_lexical_path(&scheme.purelib.join(dist_info_name)),
        data_dir: normalize_lexical_path(&scheme.purelib.join(data_dir_name)),
        files: destinations,
    }
}

fn validate_cached_wheel_tree(
    wheel_root: &Path,
    current: &Path,
    dist_info_name: &str,
    context: &str,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    if depth > MAX_WHEEL_TREE_DEPTH {
        return Err(PkgError::Materialize(format!(
            "cached wheel `{context}` exceeds maximum directory depth at `{}`",
            current.display()
        )));
    }
    let data_dir_name = dist_info_name
        .strip_suffix(".dist-info")
        .map(|stem| format!("{stem}.data"));

    for entry in fs::read_dir(current).map_err(|source| PkgError::Io {
        path: current.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: current.display().to_string(),
            source,
        })?;
        let path = entry.path();
        let rel = path.strip_prefix(wheel_root).map_err(|_| {
            PkgError::Materialize(format!(
                "cached wheel `{context}` entry `{}` is outside wheel root",
                path.display()
            ))
        })?;
        let meta = fs::symlink_metadata(&path).map_err(|source| PkgError::Io {
            path: path.display().to_string(),
            source,
        })?;

        let in_metadata_or_data = rel.components().next().is_some_and(|first| {
            let Component::Normal(part) = first else {
                return false;
            };
            part == dist_info_name
                || data_dir_name
                    .as_deref()
                    .is_some_and(|data_name| part == data_name)
        });

        if meta.file_type().is_symlink() {
            if in_metadata_or_data {
                return Err(PkgError::Materialize(format!(
                    "cached wheel `{context}` contains forbidden symlink `{}` in metadata/data",
                    rel.display()
                )));
            }
            let target = fs::read_link(&path).map_err(|source| PkgError::Io {
                path: path.display().to_string(),
                source,
            })?;
            validate_symlink_target_within_root(rel, &target, context)?;
            files.push(rel.to_path_buf());
        } else if meta.file_type().is_dir() {
            validate_cached_wheel_tree(
                wheel_root,
                &path,
                dist_info_name,
                context,
                depth + 1,
                files,
            )?;
        } else if meta.file_type().is_file() {
            files.push(rel.to_path_buf());
        } else {
            return Err(PkgError::Materialize(format!(
                "cached wheel `{context}` contains non-regular file `{}`",
                rel.display()
            )));
        }
    }
    Ok(())
}

fn preflight_custom_wheel(
    archive_path: &Path,
    wheel_filename: &WheelFilename,
    expected_hash: Option<&PackageHashes>,
    target_tags: &Tags,
    layout: &Layout,
) -> Result<(Sha256Hash, WheelDestinations)> {
    let label = wheel_filename.to_string();
    if !wheel_filename.is_compatible(target_tags) {
        return Err(PkgError::Materialize(format!(
            "custom wheel `{}` (`{label}`) is not compatible with target platform/Python ABI",
            archive_path.display()
        )));
    }

    let actual_sha256 =
        compute_file_digest::<Sha256>(archive_path).map_err(|source| PkgError::Io {
            path: archive_path.display().to_string(),
            source,
        })?;
    if let Some(hashes) = expected_hash {
        if let Some(expected_sha256) = hashes.sha256()
            && &actual_sha256 != expected_sha256
        {
            return Err(PkgError::Materialize(format!(
                "custom wheel `{label}` (`{}`) sha256 digest mismatch",
                archive_path.display()
            )));
        }
        if let Some(expected_md5) = hashes.md5() {
            let actual_md5 =
                compute_file_digest::<Md5>(archive_path).map_err(|source| PkgError::Io {
                    path: archive_path.display().to_string(),
                    source,
                })?;
            if &actual_md5 != expected_md5 {
                return Err(PkgError::Materialize(format!(
                    "custom wheel `{label}` (`{}`) md5 digest mismatch",
                    archive_path.display()
                )));
            }
        }
    }

    let file = fs::File::open(archive_path).map_err(|source| PkgError::Io {
        path: archive_path.display().to_string(),
        source,
    })?;
    let mut archive = ZipArchive::new(file).map_err(|err| {
        PkgError::Materialize(format!(
            "custom wheel `{}` is not a valid zip archive: {err}",
            archive_path.display()
        ))
    })?;

    let mut seen_files: HashSet<String> = HashSet::new();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut dist_info_dirs: BTreeSet<String> = BTreeSet::new();
    let mut metadata_idx: Option<usize> = None;
    let mut wheel_idx: Option<usize> = None;
    let mut record_idx: Option<usize> = None;
    let mut entry_points_idx: Option<usize> = None;

    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|err| {
            PkgError::Materialize(format!(
                "failed to read entry #{idx} in custom wheel `{}`: {err}",
                archive_path.display()
            ))
        })?;
        let raw_name = entry
            .name()
            .map_err(|err| {
                PkgError::Materialize(format!(
                    "custom wheel `{}` entry #{idx} has invalid filename: {err}",
                    archive_path.display()
                ))
            })?
            .into_owned();
        if entry.is_dir() {
            let trimmed = raw_name.trim_end_matches('/');
            if !trimmed.is_empty() {
                let rel_dir = Path::new(trimmed);
                validate_relative_package_path(rel_dir, &label)?;
                let mut comps = rel_dir.components().filter_map(|c| match c {
                    Component::Normal(part) => part.to_str(),
                    Component::CurDir
                    | Component::ParentDir
                    | Component::RootDir
                    | Component::Prefix(_) => None,
                });
                if let Some(first) = comps.next() {
                    if first.ends_with(".dist-info") {
                        dist_info_dirs.insert(first.to_string());
                    } else if first.ends_with(".data")
                        && let Some(category) = comps.next()
                    {
                        validate_wheel_data_zip_entry(
                            category,
                            &mut comps,
                            &raw_name,
                            archive_path,
                            &label,
                        )?;
                    }
                }
            }
            continue;
        }
        let rel_path = Path::new(&raw_name);
        validate_relative_package_path(rel_path, &label)?;

        let normalized = normalize_lexical_path(rel_path);
        if !seen_files.insert(normalized.to_string_lossy().into_owned()) {
            return Err(PkgError::Materialize(format!(
                "custom wheel `{}` contains duplicate archive entry `{raw_name}`",
                archive_path.display()
            )));
        }
        files.push(normalized);

        let mut comps = rel_path.components().filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => None,
        });
        if let Some(first) = comps.next() {
            if first.ends_with(".dist-info") {
                dist_info_dirs.insert(first.to_string());
                if let (Some(second), None) = (comps.next(), comps.next()) {
                    match second {
                        "METADATA" => metadata_idx = Some(idx),
                        "WHEEL" => wheel_idx = Some(idx),
                        "RECORD" => record_idx = Some(idx),
                        "entry_points.txt" => entry_points_idx = Some(idx),
                        _ => {}
                    }
                }
            } else if first.ends_with(".data") {
                let Some(category) = comps.next() else {
                    return Err(PkgError::Materialize(format!(
                        "custom wheel `{}` contains non-directory `.data` entry `{raw_name}`",
                        archive_path.display()
                    )));
                };
                let mut rest = comps.peekable();
                if rest.peek().is_none() {
                    validate_wheel_data_category(category, &raw_name, archive_path)?;
                    return Err(PkgError::Materialize(format!(
                        "custom wheel `{}` contains non-directory `.data/{category}` entry `{raw_name}`",
                        archive_path.display()
                    )));
                }
                validate_wheel_data_zip_entry(
                    category,
                    &mut rest,
                    &raw_name,
                    archive_path,
                    &label,
                )?;
            }
        }
    }

    let mut dist_info_iter = dist_info_dirs.iter();
    let (Some(dist_info_name), None) = (dist_info_iter.next(), dist_info_iter.next()) else {
        return Err(PkgError::Materialize(format!(
            "custom wheel `{}` must contain exactly one `.dist-info` directory (found {})",
            archive_path.display(),
            dist_info_dirs.len()
        )));
    };
    let metadata_idx = metadata_idx.ok_or_else(|| {
        PkgError::Materialize(format!(
            "custom wheel `{}` is missing `.dist-info/METADATA`",
            archive_path.display()
        ))
    })?;
    let wheel_idx = wheel_idx.ok_or_else(|| {
        PkgError::Materialize(format!(
            "custom wheel `{}` is missing `.dist-info/WHEEL`",
            archive_path.display()
        ))
    })?;
    let record_idx = record_idx.ok_or_else(|| {
        PkgError::Materialize(format!(
            "custom wheel `{}` is missing `.dist-info/RECORD`",
            archive_path.display()
        ))
    })?;

    let metadata_text = read_zip_entry_bounded(
        &mut archive,
        metadata_idx,
        MAX_WHEEL_METADATA_BYTES,
        archive_path,
    )?;
    let Metadata10 { name, version } = Metadata10::parse_pkg_info(metadata_text.as_bytes())
        .map_err(|err| {
            PkgError::Materialize(format!(
                "invalid `METADATA` in custom wheel `{}`: {err}",
                archive_path.display()
            ))
        })?;
    let version = UvVersion::from_str(&version).map_err(|err| {
        PkgError::Materialize(format!(
            "invalid version in custom wheel `{}`: {err}",
            archive_path.display()
        ))
    })?;
    if name != wheel_filename.name {
        return Err(PkgError::Materialize(format!(
            "custom wheel `{}` metadata name `{name}` does not match filename `{}`",
            archive_path.display(),
            wheel_filename.name
        )));
    }
    if version != wheel_filename.version
        && version != wheel_filename.version.clone().without_local()
    {
        return Err(PkgError::Materialize(format!(
            "custom wheel `{}` metadata version `{version}` does not match filename `{}`",
            archive_path.display(),
            wheel_filename.version
        )));
    }

    let wheel_text = read_zip_entry_bounded(
        &mut archive,
        wheel_idx,
        MAX_WHEEL_METADATA_BYTES,
        archive_path,
    )?;
    let parsed_wheel = WheelFile::parse(&wheel_text).map_err(|err| {
        PkgError::Materialize(format!(
            "invalid `WHEEL` file in custom wheel `{}`: {err}",
            archive_path.display()
        ))
    })?;
    let tags: Vec<String> = parsed_wheel
        .tags()
        .unwrap_or_default()
        .iter()
        .filter(|t| !t.is_empty())
        .cloned()
        .collect();
    if !wheel_tags_compatible(&name, &version, &tags, target_tags) {
        return Err(PkgError::Materialize(format!(
            "custom wheel `{}` `WHEEL` tags are not compatible with target platform/Python ABI",
            archive_path.display()
        )));
    }

    let record_text = read_zip_entry_bounded(
        &mut archive,
        record_idx,
        MAX_WHEEL_RECORD_BYTES,
        archive_path,
    )?;
    let _records = read_record(&mut record_text.as_bytes()).map_err(|err| {
        PkgError::Materialize(format!(
            "invalid `RECORD` in custom wheel `{}`: {err}",
            archive_path.display()
        ))
    })?;

    let scripts = match entry_points_idx {
        Some(ep_idx) => {
            let ep_text = read_zip_entry_bounded(
                &mut archive,
                ep_idx,
                MAX_WHEEL_METADATA_BYTES,
                archive_path,
            )?;
            validate_entry_points_txt(&ep_text, &label)?
        }
        None => Vec::new(),
    };

    let destinations = wheel_destinations(layout, dist_info_name, &name, files, scripts);
    Ok((actual_sha256, destinations))
}

fn validate_wheel_data_zip_entry<'a>(
    category: &str,
    rest: &mut impl Iterator<Item = &'a str>,
    raw_name: &str,
    archive_path: &Path,
    label: &str,
) -> Result<()> {
    validate_wheel_data_category(category, raw_name, archive_path)?;
    match category {
        "data" => {
            if let Some(next) = rest.next() {
                if is_reserved_name(next, &INSTALLER_DIRS) {
                    return Err(PkgError::Materialize(format!(
                        "custom wheel `{}` contains forbidden `.data/data/{next}` entry `{raw_name}`",
                        archive_path.display()
                    )));
                }
                if is_reserved_name(next, &["bin"])
                    && let Some(script) = rest.next()
                {
                    reject_reserved_script(script, label)?;
                }
            }
        }
        "scripts" => {
            if let Some(script) = rest.next() {
                reject_reserved_script(script, label)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_wheel_data_category(
    category: &str,
    entry_name: &str,
    archive_path: &Path,
) -> Result<()> {
    if !matches!(
        category,
        "data" | "scripts" | "headers" | "purelib" | "platlib"
    ) {
        return Err(PkgError::Materialize(format!(
            "wheel `{}` contains unknown `.data` category `{category}` in `{entry_name}`",
            archive_path.display()
        )));
    }
    Ok(())
}

fn is_entry_point_ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_valid_entry_point_target(value: &str) -> bool {
    let value = value.trim_end();
    let Some((raw_module, rest)) = value.split_once(':') else {
        return false;
    };
    let module = raw_module.trim_end();
    if module.is_empty() || !module.chars().all(is_entry_point_ident_char) {
        return false;
    }
    let rest = rest.trim_start();
    let func_end = rest
        .find(|c: char| !is_entry_point_ident_char(c))
        .unwrap_or(rest.len());
    if func_end == 0 {
        return false;
    }
    let tail = rest[func_end..].trim_start();
    if tail.is_empty() {
        return true;
    }
    let Some(inner) = tail.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    let inner = inner.trim_start();
    !inner.is_empty()
        && !inner.starts_with(',')
        && !inner.contains(",,")
        && !inner.contains('[')
        && !inner.contains(']')
}

/// Validate `entry_points.txt` and return the console and gui script names.
fn validate_entry_points_txt(text: &str, context: &str) -> Result<Vec<String>> {
    // Use the installer's INI parser (`astral_ini`) with case-sensitive `=` parsing so
    // `[DEFAULT]` inheritance and continuations resolve identically in preflight and install.
    let ini = astral_ini::Options::default()
        .case_sensitive(true)
        .delimiters(astral_ini::Delimiters::Equals)
        .parse(text)
        .map_err(|err| {
            PkgError::Materialize(format!(
                "wheel `{context}` has invalid `entry_points.txt`: {err}"
            ))
        })?;
    let mut scripts = Vec::new();
    for section in ["console_scripts", "gui_scripts"] {
        for (script_name, target) in ini
            .section(section)
            .into_iter()
            .flat_map(astral_ini::Section::iter)
        {
            if !is_valid_script_name(script_name) {
                return Err(PkgError::Materialize(format!(
                    "wheel `{context}` has invalid script name `{script_name}` in `entry_points.txt`"
                )));
            }
            reject_reserved_script(script_name, context)?;
            if !is_valid_entry_point_target(target) {
                return Err(PkgError::Materialize(format!(
                    "wheel `{context}` has invalid entry point target `{target}` for `{script_name}`"
                )));
            }
            scripts.push(script_name.to_string());
        }
    }
    Ok(scripts)
}

fn read_zip_entry_bounded(
    archive: &mut ZipArchive<fs::File>,
    idx: usize,
    max_bytes: usize,
    archive_path: &Path,
) -> Result<String> {
    let entry = archive.by_index(idx).map_err(|err| {
        PkgError::Materialize(format!(
            "failed to open entry #{idx} in custom wheel `{}`: {err}",
            archive_path.display()
        ))
    })?;
    let entry_name = entry
        .name()
        .map_err(|err| {
            PkgError::Materialize(format!(
                "custom wheel `{}` entry #{idx} has invalid filename: {err}",
                archive_path.display()
            ))
        })?
        .into_owned();
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    entry
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|source| PkgError::Io {
            path: format!("{}:{entry_name}", archive_path.display()),
            source,
        })?;
    if buf.len() > max_bytes {
        return Err(PkgError::Materialize(format!(
            "custom wheel `{}` entry `{entry_name}` exceeds maximum size of {max_bytes} bytes",
            archive_path.display()
        )));
    }
    String::from_utf8(buf).map_err(|err| {
        PkgError::Materialize(format!(
            "custom wheel `{}` entry `{entry_name}` is not valid UTF-8: {err}",
            archive_path.display()
        ))
    })
}

fn validate_wheel_record_entry_path(
    raw: &str,
    dist_info_name: &str,
    context: &str,
) -> Result<PathBuf> {
    let rel = Path::new(raw);
    validate_relative_package_path(rel, context)?;
    if let Some(stem) = dist_info_name.strip_suffix(".dist-info") {
        let data_dir_name = format!("{stem}.data");
        let mut comps = rel.components().filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => None,
        });
        if comps.next() == Some(data_dir_name.as_str())
            && comps.next() == Some("data")
            && comps
                .next()
                .is_some_and(|name| is_reserved_name(name, &INSTALLER_DIRS))
        {
            return Err(PkgError::Materialize(format!(
                "wheel `{context}` RECORD targets reserved directory via `{raw}`"
            )));
        }
    }
    Ok(rel.to_path_buf())
}

fn validate_wheel_data_dir_entries(
    wheel_dir: &Path,
    dist_info_name: &str,
    context: &str,
) -> Result<()> {
    let Some(stem) = dist_info_name.strip_suffix(".dist-info") else {
        return Ok(());
    };
    let data_dir = wheel_dir.join(format!("{stem}.data"));
    let meta = match fs::symlink_metadata(&data_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(PkgError::Io {
                path: data_dir.display().to_string(),
                source,
            });
        }
    };
    if !meta.file_type().is_dir() {
        return Err(PkgError::Materialize(format!(
            "wheel `{context}` `.data` path `{}` is not a real directory",
            data_dir.display()
        )));
    }
    for entry in fs::read_dir(&data_dir).map_err(|source| PkgError::Io {
        path: data_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: data_dir.display().to_string(),
            source,
        })?;
        let name = entry.file_name();
        let Some(category) = name.to_str() else {
            return Err(PkgError::Materialize(format!(
                "wheel `{context}` has non-UTF-8 `.data` category `{}`",
                entry.path().display()
            )));
        };
        validate_wheel_data_category(category, category, &data_dir)?;
        let category_path = entry.path();
        let category_meta =
            fs::symlink_metadata(&category_path).map_err(|source| PkgError::Io {
                path: category_path.display().to_string(),
                source,
            })?;
        if !category_meta.file_type().is_dir() {
            return Err(PkgError::Materialize(format!(
                "wheel `{context}` `.data/{category}` path `{}` is not a real directory",
                category_path.display()
            )));
        }
        match category {
            "scripts" => validate_reserved_scripts_in_dir(&category_path, context)?,
            "data" => {
                for data_entry in fs::read_dir(&category_path).map_err(|source| PkgError::Io {
                    path: category_path.display().to_string(),
                    source,
                })? {
                    let data_entry = data_entry.map_err(|source| PkgError::Io {
                        path: category_path.display().to_string(),
                        source,
                    })?;
                    let data_name = data_entry.file_name();
                    if is_reserved_name(&data_name, &INSTALLER_DIRS) {
                        return Err(PkgError::Materialize(format!(
                            "wheel `{context}` contains forbidden `.data/data/{}` directory",
                            data_name.to_string_lossy()
                        )));
                    }
                    if is_reserved_name(&data_name, &["bin"])
                        && fs::symlink_metadata(data_entry.path())
                            .is_ok_and(|meta| meta.file_type().is_dir())
                    {
                        validate_reserved_scripts_in_dir(&data_entry.path(), context)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_reserved_scripts_in_dir(dir: &Path, context: &str) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(|source| PkgError::Io {
        path: dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        if let Some(script_name) = entry.file_name().to_str() {
            reject_reserved_script(script_name, context)?;
        }
    }
    Ok(())
}

fn extract_locked_wheel_filename(dist: &PypiDistributionData) -> Result<Option<WheelFilename>> {
    let filename = match dist.location.inner() {
        UrlOrPath::Url(url) => {
            let verbatim = VerbatimUrl::parse_url(url.as_str()).map_err(|err| {
                PkgError::Lock(format!(
                    "invalid PyPI URL {:?} for `{} {}`: {err}",
                    redact_url_or_path(dist.location.inner()),
                    dist.name,
                    dist.version
                ))
            })?;
            verbatim
                .raw()
                .filename()
                .map_err(|err| {
                    PkgError::Lock(format!(
                        "invalid PyPI filename in {:?} for `{} {}`: {err}",
                        redact_url_or_path(dist.location.inner()),
                        dist.name,
                        dist.version
                    ))
                })?
                .into_owned()
        }
        UrlOrPath::Path(path) => path
            .file_name()
            .ok_or_else(|| {
                PkgError::Lock(format!(
                    "PyPI path {:?} for `{} {}` has no filename",
                    path.as_str(),
                    dist.name,
                    dist.version
                ))
            })?
            .to_string(),
    };

    if Path::new(&filename)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("whl"))
    {
        let parsed = WheelFilename::from_str(&filename).map_err(|err| {
            PkgError::Lock(format!(
                "invalid locked PyPI wheel filename `{filename}` for `{} {}`: {err}",
                dist.name, dist.version
            ))
        })?;
        Ok(Some(parsed))
    } else {
        Ok(None)
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "resolves one locked PyPI package across exact cache, custom archives, and compatible fallback scans"
)]
fn resolve_single_locked_pypi(
    name: &UvPackageName,
    version: &UvVersion,
    exact_wheel: Option<&WheelFilename>,
    locked_hash: Option<&PackageHashes>,
    pkg_cache_dir: &Path,
    cached_index_cell: &OnceCell<CachedWheelIndex>,
    custom_by_filename: &BTreeMap<String, (PathBuf, WheelFilename)>,
    custom_by_key: &BTreeMap<(UvPackageName, UvVersion), Vec<(PathBuf, WheelFilename)>>,
    target_tags: &Tags,
    layout: &Layout,
) -> Result<ResolvedWheel> {
    if let Some(wf) = exact_wheel {
        let exact_name = wf.to_string();
        let exact_stem = wf.stem();

        for candidate_root in [
            pkg_cache_dir.join(&exact_stem),
            pkg_cache_dir.join("wheels").join(&exact_stem),
        ] {
            if candidate_root.is_dir() {
                let canonical =
                    fs::canonicalize(&candidate_root).map_err(|source| PkgError::Io {
                        path: candidate_root.display().to_string(),
                        source,
                    })?;
                let found = inspect_unpacked_wheel_dir(&canonical)?.ok_or_else(|| {
                    PkgError::Materialize(format!(
                        "cached wheel directory `{}` is incomplete (missing `.dist-info` metadata/WHEEL/RECORD)",
                        canonical.display()
                    ))
                })?;
                if &found.name != name || &found.version != version {
                    return Err(PkgError::Materialize(format!(
                        "cached wheel `{}` metadata mismatch: expected `{name} {version}`, found `{} {}`",
                        found.dir.display(),
                        found.name,
                        found.version
                    )));
                }
                if !wheel_tags_match_locked(&found.name, &found.version, &found.tags, wf) {
                    return Err(PkgError::Materialize(format!(
                        "cached wheel `{}` `WHEEL` tags do not match locked wheel `{exact_name}`",
                        found.dir.display()
                    )));
                }
                let destinations = preflight_cached_wheel(&found, target_tags, layout)?;
                return Ok(ResolvedWheel {
                    filename: wf.clone(),
                    source: WheelSource::CachedDir {
                        dir: found.dir,
                        wheel_file: found.wheel_file,
                    },
                    destinations,
                });
            }
        }

        if let Some((path, custom_wf)) = custom_by_filename.get(&exact_name) {
            let (sha256, destinations) =
                preflight_custom_wheel(path, custom_wf, locked_hash, target_tags, layout)?;
            return Ok(ResolvedWheel {
                filename: custom_wf.clone(),
                source: WheelSource::CustomArchive {
                    path: path.clone(),
                    sha256,
                },
                destinations,
            });
        }
    }

    // Direct-probe `<name>-<version>/` (and `<dist_name>-<version>/`) before scanning `pkg-cache/`.
    let mut direct_candidates: Vec<(String, CachedWheelEntry)> = Vec::new();
    let mut probed_canonical = BTreeSet::new();
    let dir_names = [
        format!("{name}-{version}"),
        format!("{}-{version}", name.as_dist_info_name()),
    ];
    for dir_name in &dir_names {
        for candidate_root in [
            pkg_cache_dir.join(dir_name),
            pkg_cache_dir.join("wheels").join(dir_name),
        ] {
            if !candidate_root.is_dir() {
                continue;
            }
            let canonical = fs::canonicalize(&candidate_root).map_err(|source| PkgError::Io {
                path: candidate_root.display().to_string(),
                source,
            })?;
            if !probed_canonical.insert(canonical.clone()) {
                continue;
            }
            if let Some(found) = inspect_unpacked_wheel_dir(&canonical)?
                && &found.name == name
                && &found.version == version
            {
                direct_candidates.push((canonical.display().to_string(), found));
            }
        }
    }

    let key = (name.clone(), version.clone());
    let mut compatible_cached: Vec<(String, CachedWheelEntry)> = Vec::new();
    let mut saw_incompatible = false;
    let mut seen_cached_dirs = BTreeSet::new();

    for (label, entry) in direct_candidates {
        seen_cached_dirs.insert(entry.dir.clone());
        if cached_candidate_is_compatible(&entry, exact_wheel, target_tags) {
            compatible_cached.push((label, entry));
        } else {
            saw_incompatible = true;
        }
    }

    if compatible_cached.is_empty() {
        let cached_index = get_or_scan_cached_wheel_index(cached_index_cell, pkg_cache_dir)?;
        if let Some(entries) = cached_index.get(&key) {
            for entry in entries {
                if !seen_cached_dirs.insert(entry.dir.clone()) {
                    continue;
                }
                if cached_candidate_is_compatible(entry, exact_wheel, target_tags) {
                    compatible_cached.push((entry.dir.display().to_string(), entry.clone()));
                } else {
                    saw_incompatible = true;
                }
            }
        }
    }

    let mut candidates: Vec<(String, ResolvedWheel)> = Vec::new();
    for (label, entry) in compatible_cached {
        let destinations = preflight_cached_wheel(&entry, target_tags, layout)?;
        candidates.push((
            label,
            ResolvedWheel {
                filename: entry.filename,
                source: WheelSource::CachedDir {
                    dir: entry.dir,
                    wheel_file: entry.wheel_file,
                },
                destinations,
            },
        ));
    }

    // Disallow falling back from a hash-pinned locked `.whl` to a differently-named custom `.whl`.
    let allow_custom_fallback = !(exact_wheel.is_some() && locked_hash.is_some());
    if allow_custom_fallback && let Some(custom_entries) = custom_by_key.get(&key) {
        for (path, custom_wf) in custom_entries {
            let tag_ok = custom_wf.is_compatible(target_tags)
                && exact_wheel.is_none_or(|locked| {
                    custom_wf
                        .python_tags()
                        .iter()
                        .any(|p| locked.python_tags().contains(p))
                        && custom_wf
                            .abi_tags()
                            .iter()
                            .any(|a| locked.abi_tags().contains(a))
                        && custom_wf
                            .platform_tags()
                            .iter()
                            .any(|pl| locked.platform_tags().contains(pl))
                });
            if !tag_ok {
                saw_incompatible = true;
                continue;
            }
            let (sha256, destinations) =
                preflight_custom_wheel(path, custom_wf, None, target_tags, layout)?;
            candidates.push((
                path.display().to_string(),
                ResolvedWheel {
                    filename: custom_wf.clone(),
                    source: WheelSource::CustomArchive {
                        path: path.clone(),
                        sha256,
                    },
                    destinations,
                },
            ));
        }
    }

    match candidates.len() {
        0 => {
            if saw_incompatible {
                Err(PkgError::Materialize(format!(
                    "no compatible wheel for PyPI package `{name} {version}` matched target platform/Python ABI in `pkg-cache` (`{}`) or `custom-pkgs`",
                    pkg_cache_dir.display()
                )))
            } else {
                Err(PkgError::Materialize(format!(
                    "PyPI package `{name} {version}` is absent from `pkg-cache` (`{}`) and `custom-pkgs` (offline mode never downloads)",
                    pkg_cache_dir.display()
                )))
            }
        }
        1 => Ok(candidates.remove(0).1),
        _ => {
            let labels: Vec<&str> = candidates.iter().map(|(label, _)| label.as_str()).collect();
            Err(PkgError::Materialize(format!(
                "ambiguous prebuilt wheels for PyPI package `{name} {version}`: {}",
                labels.join(", ")
            )))
        }
    }
}

fn cached_candidate_is_compatible(
    entry: &CachedWheelEntry,
    exact_wheel: Option<&WheelFilename>,
    target_tags: &Tags,
) -> bool {
    if !wheel_tags_compatible(&entry.name, &entry.version, &entry.tags, target_tags) {
        return false;
    }
    if entry.dir_has_wheel_tags && !entry.filename.is_compatible(target_tags) {
        return false;
    }
    if let Some(locked) = exact_wheel
        && !wheel_tags_match_locked(&entry.name, &entry.version, &entry.tags, locked)
    {
        return false;
    }
    true
}

pub(crate) fn build_python_layout(prefix: &Path, python_info: &PythonInfo) -> Result<Layout> {
    let major = u8::try_from(python_info.short_version.0).map_err(|_| {
        PkgError::Materialize(format!(
            "unsupported Python major version `{}`",
            python_info.short_version.0
        ))
    })?;
    let minor = u8::try_from(python_info.short_version.1).map_err(|_| {
        PkgError::Materialize(format!(
            "unsupported Python minor version `{}`",
            python_info.short_version.1
        ))
    })?;

    let site_packages = prefix.join(&python_info.site_packages_path);
    let scripts = prefix.join(&python_info.bin_dir);
    let include = prefix.join(format!("include/python{major}.{minor}"));

    Ok(Layout {
        sys_executable: prefix.join(python_info.path()),
        python_version: (major, minor),
        os_name: "posix".to_string(),
        scheme: Scheme {
            purelib: site_packages.clone(),
            platlib: site_packages,
            scripts,
            data: prefix.to_path_buf(),
            include,
        },
    })
}

pub(crate) fn uninstall_managed_wheels(
    prefix: &Path,
    conda_records: &[PrefixRecord],
    removed_records: &[&PrefixRecord],
) -> Result<()> {
    let lib_dir = prefix.join("lib");
    let lib_meta = match fs::symlink_metadata(&lib_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(PkgError::Io {
                path: lib_dir.display().to_string(),
                source,
            });
        }
    };
    if lib_meta.file_type().is_symlink() {
        return Err(PkgError::Materialize(format!(
            "refusing to traverse symlinked prefix `lib` directory `{}`",
            lib_dir.display()
        )));
    }
    if !lib_meta.file_type().is_dir() {
        return Ok(());
    }

    let canonical_prefix = fs::canonicalize(prefix).map_err(|source| PkgError::Io {
        path: prefix.display().to_string(),
        source,
    })?;

    let mut py_dirs = Vec::new();
    for entry in fs::read_dir(&lib_dir).map_err(|source| PkgError::Io {
        path: lib_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: lib_dir.display().to_string(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some((major, minor)) = parse_python_lib_dir(name_str) {
            let py_path = entry.path();
            let py_meta = fs::symlink_metadata(&py_path).map_err(|source| PkgError::Io {
                path: py_path.display().to_string(),
                source,
            })?;
            if py_meta.file_type().is_symlink() {
                return Err(PkgError::Materialize(format!(
                    "refusing to traverse symlinked Python directory `{}`",
                    py_path.display()
                )));
            }
            if py_meta.file_type().is_dir() {
                py_dirs.push((py_path, major, minor));
            }
        }
    }
    py_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut pending_uninstalls: Vec<(PathBuf, String, Layout)> = Vec::new();
    // Prefix-relative path of each conda-owned file: the owning record and whether the
    // transaction removes that record.
    let mut conda_owned: HashMap<PathBuf, (&PrefixRecord, bool)> = HashMap::new();
    for record in conda_records {
        let removed = removed_records
            .iter()
            .any(|removed| removed.repodata_record.identifier == record.repodata_record.identifier);
        for path in &record.paths_data.paths {
            conda_owned.insert(
                normalize_lexical_path(&path.relative_path),
                (record, removed),
            );
        }
    }
    for (py_dir, major, minor) in py_dirs {
        let site_packages = py_dir.join("site-packages");
        let sp_meta = match fs::symlink_metadata(&site_packages) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(PkgError::Io {
                    path: site_packages.display().to_string(),
                    source,
                });
            }
        };
        if sp_meta.file_type().is_symlink() {
            return Err(PkgError::Materialize(format!(
                "refusing to traverse symlinked `site-packages` directory `{}`",
                site_packages.display()
            )));
        }
        if !sp_meta.file_type().is_dir() {
            continue;
        }

        let layout = Layout {
            sys_executable: prefix.join(format!("bin/python{major}.{minor}")),
            python_version: (major, minor),
            os_name: "posix".to_string(),
            scheme: Scheme {
                purelib: site_packages.clone(),
                platlib: site_packages.clone(),
                scripts: prefix.join("bin"),
                data: prefix.to_path_buf(),
                include: prefix.join(format!("include/python{major}.{minor}")),
            },
        };

        let mut dist_infos = Vec::new();
        for entry in fs::read_dir(&site_packages).map_err(|source| PkgError::Io {
            path: site_packages.display().to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| PkgError::Io {
                path: site_packages.display().to_string(),
                source,
            })?;
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".dist-info"))
            {
                let meta = fs::symlink_metadata(&path).map_err(|source| PkgError::Io {
                    path: path.display().to_string(),
                    source,
                })?;
                if meta.file_type().is_symlink() {
                    return Err(PkgError::Materialize(format!(
                        "refusing to traverse symlinked `.dist-info` directory `{}`",
                        path.display()
                    )));
                }
                if meta.file_type().is_dir() {
                    dist_infos.push(path);
                }
            }
        }
        dist_infos.sort();

        for dist_info in dist_infos {
            let installer_path = dist_info.join("INSTALLER");
            let installer_meta = match fs::symlink_metadata(&installer_path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(PkgError::Io {
                        path: installer_path.display().to_string(),
                        source,
                    });
                }
            };
            if installer_meta.file_type().is_symlink() {
                return Err(PkgError::Materialize(format!(
                    "refusing to read symlinked `INSTALLER` file `{}`",
                    installer_path.display()
                )));
            }
            if !installer_meta.file_type().is_file() {
                continue;
            }
            let installer_raw = read_file_bounded(&installer_path, MAX_INSTALLER_BYTES)?;
            if installer_raw.trim() != INFLEXA_INSTALLER_TAG {
                continue;
            }

            let dist_label = dist_info
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string();

            // A conda package can ship a `.dist-info` that carries the `inflexa-pkg` marker, for
            // example a snapshot of an earlier prefix. Its `RECORD` lists conda-owned files, and
            // an unchanged conda package is not linked again, so deleting them breaks the prefix.
            let dist_info_rel = dist_info.strip_prefix(prefix).map_err(|_| {
                PkgError::Materialize(format!(
                    "`.dist-info` directory `{}` is outside target prefix",
                    dist_info.display()
                ))
            })?;
            let dist_info_rel = normalize_lexical_path(dist_info_rel);
            let owner = conda_owned
                .get(&dist_info_rel.join("INSTALLER"))
                .or_else(|| conda_owned.get(&dist_info_rel.join("RECORD")));
            if let Some((record, owner_removed)) = owner {
                if *owner_removed {
                    // The conda transaction unlinks the package and its `.dist-info` files.
                    continue;
                }
                return Err(PkgError::Materialize(format!(
                    "refusing to uninstall `{dist_label}`: conda package `{}` owns its `INSTALLER` or `RECORD` file",
                    record.repodata_record.identifier
                )));
            }

            validate_installed_wheel_record(
                &dist_info,
                &dist_label,
                &site_packages,
                prefix,
                &canonical_prefix,
                &conda_owned,
            )?;

            pending_uninstalls.push((dist_info, dist_label, layout.clone()));
        }
    }

    for (dist_info, dist_label, layout) in pending_uninstalls {
        uninstall_wheel(&dist_info, &dist_label, &layout).map_err(|err| {
            PkgError::Materialize(format!(
                "failed to uninstall previous wheel `{dist_label}`: {}",
                format_error_chain(&err)
            ))
        })?;
    }

    Ok(())
}

fn validate_installed_wheel_record(
    dist_info: &Path,
    dist_label: &str,
    site_packages: &Path,
    prefix: &Path,
    canonical_prefix: &Path,
    conda_owned: &HashMap<PathBuf, (&PrefixRecord, bool)>,
) -> Result<()> {
    let record_path = dist_info.join("RECORD");
    let record_meta = fs::symlink_metadata(&record_path).map_err(|source| PkgError::Io {
        path: record_path.display().to_string(),
        source,
    })?;
    if !record_meta.file_type().is_file() {
        return Err(PkgError::Materialize(format!(
            "installed wheel `{dist_label}` `RECORD` is not a regular file"
        )));
    }
    let record_text = read_file_bounded(&record_path, MAX_WHEEL_RECORD_BYTES)?;
    let records = read_record(&mut record_text.as_bytes()).map_err(|err| {
        PkgError::Materialize(format!(
            "installed wheel `{dist_label}` has invalid `RECORD`: {err}"
        ))
    })?;

    let site_packages_rel = site_packages.strip_prefix(prefix).map_err(|_| {
        PkgError::Materialize(format!(
            "installed wheel `{dist_label}` `site-packages` is outside target prefix"
        ))
    })?;
    let max_parent_dirs = site_packages_rel.components().count();

    for rec in &records {
        if rec.path.ends_with('/') || rec.path.ends_with('\\') {
            return Err(PkgError::Materialize(format!(
                "installed wheel `{dist_label}` `RECORD` contains directory entry `{}`",
                rec.path
            )));
        }
        // Reject `..` after any normal path segment, more leading `..` than `site-packages`
        // depth, or entries with zero normal segments (`.`, `..`, `../..`).
        let mut saw_normal = false;
        let mut leading_parents = 0usize;
        for component in Path::new(&rec.path).components() {
            match component {
                Component::Normal(_) => saw_normal = true,
                Component::CurDir => {}
                Component::ParentDir if !saw_normal => {
                    leading_parents += 1;
                    if leading_parents > max_parent_dirs {
                        return Err(PkgError::Materialize(format!(
                            "installed wheel `{dist_label}` `RECORD` entry `{}` escapes target prefix",
                            rec.path
                        )));
                    }
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(PkgError::Materialize(format!(
                        "installed wheel `{dist_label}` `RECORD` entry `{}` has unsafe path components",
                        rec.path
                    )));
                }
            }
        }
        if !saw_normal {
            return Err(PkgError::Materialize(format!(
                "installed wheel `{dist_label}` `RECORD` entry `{}` targets a directory root",
                rec.path
            )));
        }
        let joined = site_packages.join(&rec.path);
        let normalized = normalize_lexical_path(&joined);
        let rel_to_prefix = normalized.strip_prefix(prefix).map_err(|_| {
            PkgError::Materialize(format!(
                "installed wheel `{dist_label}` `RECORD` entry `{}` escapes target prefix",
                rec.path
            ))
        })?;
        validate_relative_package_path(rel_to_prefix, dist_label)?;
        // A wheel that installed over a file of a conda package that stays must not delete it on
        // uninstall: the conda package is unchanged and is not linked again.
        if let Some((record, false)) = conda_owned.get(rel_to_prefix) {
            return Err(PkgError::Materialize(format!(
                "refusing to uninstall `{dist_label}`: its `RECORD` entry `{}` belongs to conda package `{}`",
                rec.path, record.repodata_record.identifier
            )));
        }
        // Reject entries resolving to `site-packages`, its ancestors, or top-level shared scheme
        // roots (`bin`, `lib`, `include`, `share`) so `uninstall_wheel`'s `remove_dir_all`
        // fallback cannot wipe shared prefix directories.
        if site_packages_rel.starts_with(rel_to_prefix) || is_top_level_scheme_root(rel_to_prefix) {
            return Err(PkgError::Materialize(format!(
                "installed wheel `{dist_label}` `RECORD` entry `{}` targets shared prefix directory `{}`",
                rec.path,
                rel_to_prefix.display()
            )));
        }
        ensure_no_escaping_ancestors(canonical_prefix, rel_to_prefix, dist_label)?;
        if let Ok(meta) = fs::symlink_metadata(&normalized)
            && meta.file_type().is_dir()
        {
            return Err(PkgError::Materialize(format!(
                "installed wheel `{dist_label}` `RECORD` entry `{}` targets a directory",
                rec.path
            )));
        }
    }

    Ok(())
}

fn is_top_level_scheme_root(rel_to_prefix: &Path) -> bool {
    let mut comps = rel_to_prefix.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(root)), None) => {
            is_reserved_name(root, &["bin", "lib", "include", "share"])
        }
        _ => false,
    }
}

fn parse_python_lib_dir(name: &str) -> Option<(u8, u8)> {
    let rest = name.strip_prefix("python")?;
    let (major_raw, minor_raw) = rest.split_once('.')?;
    let minor_digits: String = minor_raw
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if minor_digits.is_empty() {
        return None;
    }
    let major = major_raw.parse::<u8>().ok()?;
    let minor = minor_digits.parse::<u8>().ok()?;
    Some((major, minor))
}

pub(crate) fn install_resolved_wheel(
    wheel: &ResolvedWheel,
    layout: &Layout,
    prefix: &Path,
    state: &InstallState,
) -> Result<Option<LinkStrategy>> {
    fs::create_dir_all(&layout.scheme.purelib).map_err(|source| PkgError::Io {
        path: layout.scheme.purelib.display().to_string(),
        source,
    })?;

    match &wheel.source {
        WheelSource::CachedDir { dir, wheel_file } => {
            let strategy = probe_link_strategy(wheel_file, prefix)?;
            if let Some(dist_info_name) = wheel_file
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
            {
                unlink_existing_installed_record(&layout.scheme.purelib, dist_info_name)?;
            }
            if cached_wheel_needs_writable_metadata_staging(dir, wheel_file) {
                install_readonly_cached_wheel(
                    dir,
                    wheel_file,
                    &wheel.filename,
                    layout,
                    prefix,
                    strategy,
                    state,
                )?;
                return Ok(Some(strategy));
            }
            let link_mode = match strategy {
                LinkStrategy::SameFilesystem {
                    prefer_reflink: true,
                } => LinkMode::Clone,
                LinkStrategy::SameFilesystem {
                    prefer_reflink: false,
                } => LinkMode::Hardlink,
                LinkStrategy::Symlink => LinkMode::Symlink,
            };
            install_wheel::<(), ()>(
                layout,
                false,
                dir,
                &wheel.filename,
                None,
                None,
                None,
                Some(&format!("{INFLEXA_INSTALLER_TAG}\n")),
                true,
                link_mode,
                state,
            )
            .map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to link PyPI wheel `{}` from `{}`: {}",
                    wheel.filename,
                    dir.display(),
                    format_error_chain(&err)
                ))
            })?;
            Ok(Some(strategy))
        }
        WheelSource::CustomArchive { path, sha256 } => {
            let current_sha256 =
                compute_file_digest::<Sha256>(path).map_err(|source| PkgError::Io {
                    path: path.display().to_string(),
                    source,
                })?;
            if &current_sha256 != sha256 {
                return Err(PkgError::Materialize(format!(
                    "custom wheel `{}` changed sha256 digest between preflight and extraction",
                    path.display()
                )));
            }

            let staging = Builder::new()
                .prefix(".inflexa-wheel-unpack-")
                .tempdir_in(prefix)
                .map_err(|source| PkgError::Io {
                    path: prefix.display().to_string(),
                    source,
                })?;

            let file = fs_err::File::open(path).map_err(|source| PkgError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let (hashed_files, _) =
                uv_extract::unzip_and_hash(file, staging.path()).map_err(|err| {
                    PkgError::Materialize(format!(
                        "failed to unpack custom wheel `{}`: {}",
                        path.display(),
                        format_error_chain(&err)
                    ))
                })?;

            let _healed = validate_and_heal_record(
                staging.path(),
                hashed_files.iter().map(|f| (f.path(), f.size())),
                &wheel.filename,
            )
            .map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to validate `RECORD` for custom wheel `{}`: {}",
                    path.display(),
                    format_error_chain(&err)
                ))
            })?;

            let (_, dist_info_name) =
                find_single_dist_info_dir(staging.path())?.ok_or_else(|| {
                    PkgError::Materialize(format!(
                        "unpacked wheel `{}` must contain exactly one `.dist-info` directory",
                        staging.path().display()
                    ))
                })?;
            validate_wheel_data_dir_entries(
                staging.path(),
                &dist_info_name,
                &wheel.filename.to_string(),
            )?;
            unlink_existing_installed_record(&layout.scheme.purelib, &dist_info_name)?;

            install_wheel::<(), ()>(
                layout,
                false,
                staging.path(),
                &wheel.filename,
                None,
                None,
                None,
                Some(&format!("{INFLEXA_INSTALLER_TAG}\n")),
                true,
                LinkMode::Clone,
                state,
            )
            .map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to install custom wheel `{}`: {}",
                    path.display(),
                    format_error_chain(&err)
                ))
            })?;
            Ok(None)
        }
    }
}

/// Remove any pre-existing `RECORD` file in `site-packages/<dist-info>/` before `install_wheel`
/// rewrites it with `File::create`, preventing in-place truncation of a hardlinked `pkg-cache/`
/// inode when a wheel collides with a conda-installed `.dist-info`.
fn unlink_existing_installed_record(site_packages: &Path, dist_info_name: &str) -> Result<()> {
    let record_path = site_packages.join(dist_info_name).join("RECORD");
    match fs::symlink_metadata(&record_path) {
        Ok(meta) if meta.file_type().is_file() || meta.file_type().is_symlink() => {
            fs::remove_file(&record_path).map_err(|source| PkgError::Io {
                path: record_path.display().to_string(),
                source,
            })?;
        }
        Ok(_) => {
            return Err(PkgError::Materialize(format!(
                "installed `RECORD` path `{}` is not a regular file",
                record_path.display()
            )));
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(source) => {
            return Err(PkgError::Io {
                path: record_path.display().to_string(),
                source,
            });
        }
    }
    Ok(())
}

/// `uv_install_wheel` copies `RECORD` preserving source mode bits and then rewrites it with
/// `File::create`, moves/removes `.data/` entries, and on APFS `LinkMode::Clone` preserves mode
/// bits on nested `.dist-info/` subdirectories; any `0o444`/`0o555` metadata or `.data/` entry
/// requires writable metadata staging.
fn cached_wheel_needs_writable_metadata_staging(wheel_dir: &Path, wheel_file: &Path) -> bool {
    #[cfg(unix)]
    {
        let Some(dist_info_dir) = wheel_file.parent() else {
            return false;
        };
        if tree_has_readonly_entry(dist_info_dir, 0) {
            return true;
        }
        if let Some(stem) = dist_info_dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".dist-info"))
        {
            let data_dir = wheel_dir.join(format!("{stem}.data"));
            if fs::symlink_metadata(&data_dir).is_ok_and(|m| m.file_type().is_dir())
                && tree_has_readonly_entry(&data_dir, 0)
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = (wheel_dir, wheel_file);
        false
    }
}

#[cfg(unix)]
fn tree_has_readonly_entry(path: &Path, depth: usize) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if depth > MAX_WHEEL_TREE_DEPTH {
        return true;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    if meta.permissions().mode() & 0o200 == 0 {
        return true;
    }
    if meta.file_type().is_dir()
        && let Ok(read_dir) = fs::read_dir(path)
    {
        for entry in read_dir.flatten() {
            if tree_has_readonly_entry(&entry.path(), depth + 1) {
                return true;
            }
        }
    }
    false
}

fn install_readonly_cached_wheel(
    wheel_dir: &Path,
    wheel_file: &Path,
    filename: &WheelFilename,
    layout: &Layout,
    prefix: &Path,
    strategy: LinkStrategy,
    state: &InstallState,
) -> Result<()> {
    let dist_info_dir = wheel_file.parent().ok_or_else(|| {
        PkgError::Materialize(format!(
            "cached wheel `{}` has invalid `.dist-info` path",
            wheel_dir.display()
        ))
    })?;
    let dist_info_name = dist_info_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            PkgError::Materialize(format!(
                "cached wheel `{}` has non-UTF-8 `.dist-info` name",
                wheel_dir.display()
            ))
        })?;
    let data_dir_name = dist_info_name
        .strip_suffix(".dist-info")
        .map(|stem| format!("{stem}.data"));

    let staging = Builder::new()
        .prefix(".inflexa-wheel-meta-")
        .tempdir_in(prefix)
        .map_err(|source| PkgError::Io {
            path: prefix.display().to_string(),
            source,
        })?;

    copy_tree_writable(dist_info_dir, &staging.path().join(dist_info_name), 0)?;
    if let Some(ref data_name) = data_dir_name {
        let src_data = wheel_dir.join(data_name);
        match fs::symlink_metadata(&src_data) {
            Ok(meta) if meta.file_type().is_dir() => {
                copy_tree_writable(&src_data, &staging.path().join(data_name), 0)?;
            }
            Ok(_) => {
                return Err(PkgError::Materialize(format!(
                    "cached wheel `{}` `.data` path `{}` is not a real directory",
                    wheel_dir.display(),
                    src_data.display()
                )));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(source) => {
                return Err(PkgError::Io {
                    path: src_data.display().to_string(),
                    source,
                });
            }
        }
    }

    install_wheel::<(), ()>(
        layout,
        false,
        staging.path(),
        filename,
        None,
        None,
        None,
        Some(&format!("{INFLEXA_INSTALLER_TAG}\n")),
        true,
        LinkMode::Clone,
        state,
    )
    .map_err(|err| {
        PkgError::Materialize(format!(
            "failed to install metadata for read-only cached PyPI wheel `{filename}` from `{}`: {}",
            wheel_dir.display(),
            format_error_chain(&err)
        ))
    })?;

    let mut top_entries = Vec::new();
    for entry in fs::read_dir(wheel_dir).map_err(|source| PkgError::Io {
        path: wheel_dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: wheel_dir.display().to_string(),
            source,
        })?;
        let name = entry.file_name();
        if name == dist_info_name
            || data_dir_name
                .as_deref()
                .is_some_and(|data_name| name == data_name)
        {
            continue;
        }
        top_entries.push((entry.path(), layout.scheme.purelib.join(name)));
    }
    top_entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (src, dst) in top_entries {
        link_wheel_payload_tree(&src, &dst, strategy, prefix, 0)?;
    }

    Ok(())
}

fn copy_tree_writable(src: &Path, dst: &Path, depth: usize) -> Result<()> {
    if depth > MAX_WHEEL_TREE_DEPTH {
        return Err(PkgError::Materialize(format!(
            "cached wheel metadata tree exceeds maximum recursion depth at `{}`",
            src.display()
        )));
    }
    let meta = fs::symlink_metadata(src).map_err(|source| PkgError::Io {
        path: src.display().to_string(),
        source,
    })?;
    if meta.file_type().is_symlink() {
        return Err(PkgError::Materialize(format!(
            "refusing to copy symlink `{}` inside cached wheel metadata",
            src.display()
        )));
    }
    if meta.file_type().is_dir() {
        fs::create_dir_all(dst).map_err(|source| PkgError::Io {
            path: dst.display().to_string(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dst, fs::Permissions::from_mode(0o755)).map_err(|source| {
                PkgError::Io {
                    path: dst.display().to_string(),
                    source,
                }
            })?;
        }
        for entry in fs::read_dir(src).map_err(|source| PkgError::Io {
            path: src.display().to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| PkgError::Io {
                path: src.display().to_string(),
                source,
            })?;
            copy_tree_writable(&entry.path(), &dst.join(entry.file_name()), depth + 1)?;
        }
    } else if meta.file_type().is_file() {
        fs::copy(src, dst).map_err(|source| PkgError::Io {
            path: dst.display().to_string(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = (meta.permissions().mode() & 0o755) | 0o200;
            fs::set_permissions(dst, fs::Permissions::from_mode(mode)).map_err(|source| {
                PkgError::Io {
                    path: dst.display().to_string(),
                    source,
                }
            })?;
        }
    } else {
        return Err(PkgError::Materialize(format!(
            "refusing to copy non-regular file `{}` inside cached wheel metadata",
            src.display()
        )));
    }
    Ok(())
}

fn link_wheel_payload_tree(
    src: &Path,
    dst: &Path,
    strategy: LinkStrategy,
    prefix: &Path,
    depth: usize,
) -> Result<()> {
    if depth > MAX_WHEEL_TREE_DEPTH {
        return Err(PkgError::Materialize(format!(
            "cached wheel payload tree exceeds maximum recursion depth at `{}`",
            src.display()
        )));
    }
    let meta = fs::symlink_metadata(src).map_err(|source| PkgError::Io {
        path: src.display().to_string(),
        source,
    })?;
    if meta.file_type().is_dir() {
        match fs::symlink_metadata(dst) {
            Ok(dst_meta) => {
                if !dst_meta.file_type().is_dir() {
                    return Err(PkgError::Materialize(format!(
                        "refusing to descend through non-directory target `{}`",
                        dst.display()
                    )));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir(dst).map_err(|source| PkgError::Io {
                    path: dst.display().to_string(),
                    source,
                })?;
            }
            Err(source) => {
                return Err(PkgError::Io {
                    path: dst.display().to_string(),
                    source,
                });
            }
        }
        for entry in fs::read_dir(src).map_err(|source| PkgError::Io {
            path: src.display().to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| PkgError::Io {
                path: src.display().to_string(),
                source,
            })?;
            link_wheel_payload_tree(
                &entry.path(),
                &dst.join(entry.file_name()),
                strategy,
                prefix,
                depth + 1,
            )?;
        }
        return Ok(());
    }
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src).map_err(|source| PkgError::Io {
            path: src.display().to_string(),
            source,
        })?;
        let dst_rel = dst.strip_prefix(prefix).map_err(|_| {
            PkgError::Materialize(format!(
                "wheel payload destination `{}` is outside target prefix",
                dst.display()
            ))
        })?;
        validate_symlink_target_within_root(dst_rel, &target, &src.display().to_string())?;
        return create_symlink_replacing_existing(&target, dst);
    }
    if !meta.file_type().is_file() {
        return Err(PkgError::Materialize(format!(
            "refusing to link non-regular file `{}` from cached wheel",
            src.display()
        )));
    }

    match strategy {
        LinkStrategy::Symlink => create_symlink_replacing_existing(src, dst),
        LinkStrategy::SameFilesystem { prefer_reflink } => {
            if prefer_reflink && atomic_replace_path(dst, |p| reflink_copy::reflink(src, p)).is_ok()
            {
                return Ok(());
            }
            atomic_replace_path(dst, |p| fs::hard_link(src, p)).map_err(|source| PkgError::Io {
                path: dst.display().to_string(),
                source,
            })
        }
    }
}
