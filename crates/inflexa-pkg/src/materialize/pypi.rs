use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use rattler::install::PythonInfo;
use rattler_lock::{PypiDistributionData, PypiPackageData};
use tempfile::Builder;
use uv_distribution_filename::WheelFilename;
use uv_install_wheel::{InstallState, Layout, LinkMode, install_wheel, uninstall_wheel};
use uv_normalize::PackageName as UvPackageName;
use uv_pep440::Version as UvVersion;
use uv_pypi_types::{Metadata10, Scheme};

use crate::error::{PkgError, Result, format_error_chain};
use crate::materialize::conda::{
    LinkStrategy, create_symlink_replacing_existing, probe_link_strategy,
};

const INFLEXA_INSTALLER_TAG: &str = "inflexa-pkg";

#[derive(Debug, Clone)]
pub(crate) struct ResolvedWheel {
    pub(crate) filename: WheelFilename,
    pub(crate) source: WheelSource,
}

#[derive(Debug, Clone)]
pub(crate) enum WheelSource {
    CachedDir { dir: PathBuf, wheel_file: PathBuf },
    CustomArchive(PathBuf),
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
) -> Result<Vec<ResolvedWheel>> {
    let mut custom_by_filename: BTreeMap<String, (PathBuf, WheelFilename)> = BTreeMap::new();
    let mut custom_by_key: BTreeMap<(UvPackageName, UvVersion), Vec<(PathBuf, WheelFilename)>> =
        BTreeMap::new();
    for (path, wf) in custom_wheels {
        custom_by_filename.insert(wf.to_string(), (path.clone(), wf.clone()));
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
                    source.location.inner().as_str()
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
        locked_versions.insert(name.clone(), version.clone());

        let exact_wheel_filename = extract_locked_wheel_filename(dist);
        let choice = resolve_single_locked_pypi(
            &name,
            &version,
            exact_wheel_filename.as_ref(),
            pkg_cache_dir,
            &cached_index_cell,
            &custom_by_filename,
            &custom_by_key,
        )?;
        if let WheelSource::CustomArchive(ref path) = choice.source {
            used_custom_archives.insert(path.clone());
        }
        resolved.push(choice);
    }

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
        resolved.push(ResolvedWheel {
            filename: wheel_filename.clone(),
            source: WheelSource::CustomArchive(path.clone()),
        });
    }

    Ok(resolved)
}

#[derive(Debug, Clone)]
struct CachedWheelEntry {
    dir: PathBuf,
    wheel_file: PathBuf,
    name: UvPackageName,
    version: UvVersion,
    filename: WheelFilename,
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
            if let Some(parsed) = inspect_unpacked_wheel_dir(&canonical)? {
                by_key
                    .entry((parsed.name.clone(), parsed.version.clone()))
                    .or_default()
                    .push(parsed);
            }
        }
    }

    Ok(by_key)
}

fn inspect_unpacked_wheel_dir(dir: &Path) -> Result<Option<CachedWheelEntry>> {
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
        if path.is_dir()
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
    let dist_info = &dist_infos[0];
    let wheel_file = dist_info.join("WHEEL");
    let metadata_file = dist_info.join("METADATA");
    let record_file = dist_info.join("RECORD");
    if !wheel_file.is_file() || !metadata_file.is_file() || !record_file.is_file() {
        return Ok(None);
    }

    let metadata_bytes = fs::read(&metadata_file).map_err(|source| PkgError::Io {
        path: metadata_file.display().to_string(),
        source,
    })?;
    let Metadata10 { name, version } =
        Metadata10::parse_pkg_info(&metadata_bytes).map_err(|err| {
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

    let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let filename = WheelFilename::from_str(&format!("{dir_name}.whl")).unwrap_or_else(|_| {
        // Fallback when a prebuilt sdist wheel is cached under `<name>-<version>/` rather than
        // `<wheel-stem>/`; `uv-install-wheel` validates `name` and `version` against METADATA and
        // reads `Root-Is-Purelib` from `WHEEL`.
        let fallback = format!("{}-{}-py3-none-any.whl", name.as_dist_info_name(), version);
        WheelFilename::from_str(&fallback)
            .expect("normalized package name and version form a valid wheel filename")
    });

    Ok(Some(CachedWheelEntry {
        dir: dir.to_path_buf(),
        wheel_file,
        name,
        version,
        filename,
    }))
}

fn extract_locked_wheel_filename(dist: &PypiDistributionData) -> Option<WheelFilename> {
    let raw = dist.location.as_str();
    let without_query = raw.split(['?', '#']).next().unwrap_or(raw);
    let last_segment = without_query.rsplit('/').next()?;
    let decoded = if last_segment.contains('%') {
        last_segment.replace("%2B", "+").replace("%2b", "+")
    } else {
        last_segment.to_string()
    };
    WheelFilename::from_str(&decoded).ok()
}

fn resolve_single_locked_pypi(
    name: &UvPackageName,
    version: &UvVersion,
    exact_wheel: Option<&WheelFilename>,
    pkg_cache_dir: &Path,
    cached_index_cell: &OnceCell<CachedWheelIndex>,
    custom_by_filename: &BTreeMap<String, (PathBuf, WheelFilename)>,
    custom_by_key: &BTreeMap<(UvPackageName, UvVersion), Vec<(PathBuf, WheelFilename)>>,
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
                if &found.name == name && &found.version == version {
                    return Ok(ResolvedWheel {
                        filename: wf.clone(),
                        source: WheelSource::CachedDir {
                            dir: found.dir,
                            wheel_file: found.wheel_file,
                        },
                    });
                }
                return Err(PkgError::Materialize(format!(
                    "cached wheel `{}` metadata mismatch: expected `{name} {version}`, found `{} {}`",
                    found.dir.display(),
                    found.name,
                    found.version
                )));
            }
        }

        if let Some((path, custom_wf)) = custom_by_filename.get(&exact_name) {
            return Ok(ResolvedWheel {
                filename: custom_wf.clone(),
                source: WheelSource::CustomArchive(path.clone()),
            });
        }
    }

    let key = (name.clone(), version.clone());
    let cached_index = get_or_scan_cached_wheel_index(cached_index_cell, pkg_cache_dir)?;

    let mut candidates: Vec<(String, ResolvedWheel)> = Vec::new();
    if let Some(entries) = cached_index.get(&key) {
        for entry in entries {
            let filename = exact_wheel
                .cloned()
                .unwrap_or_else(|| entry.filename.clone());
            candidates.push((
                entry.dir.display().to_string(),
                ResolvedWheel {
                    filename,
                    source: WheelSource::CachedDir {
                        dir: entry.dir.clone(),
                        wheel_file: entry.wheel_file.clone(),
                    },
                },
            ));
        }
    }
    if let Some(custom_entries) = custom_by_key.get(&key) {
        for (path, custom_wf) in custom_entries {
            candidates.push((
                path.display().to_string(),
                ResolvedWheel {
                    filename: custom_wf.clone(),
                    source: WheelSource::CustomArchive(path.clone()),
                },
            ));
        }
    }

    match candidates.len() {
        0 => Err(PkgError::Materialize(format!(
            "PyPI package `{name} {version}` is absent from `pkg-cache` (`{}`) and `custom-pkgs` (offline mode never downloads)",
            pkg_cache_dir.display()
        ))),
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

pub(crate) fn uninstall_managed_wheels(prefix: &Path) -> Result<()> {
    let lib_dir = prefix.join("lib");
    if !lib_dir.is_dir() {
        return Ok(());
    }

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
            py_dirs.push((entry.path(), major, minor));
        }
    }
    py_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (py_dir, major, minor) in py_dirs {
        let site_packages = py_dir.join("site-packages");
        if !site_packages.is_dir() {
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
            if path.is_dir()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".dist-info"))
            {
                dist_infos.push(path);
            }
        }
        dist_infos.sort();

        for dist_info in dist_infos {
            let installer_path = dist_info.join("INSTALLER");
            let Ok(installer_raw) = fs::read_to_string(&installer_path) else {
                continue;
            };
            if installer_raw.trim() != INFLEXA_INSTALLER_TAG {
                continue;
            }
            let dist_label = dist_info
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown");
            uninstall_wheel(&dist_info, dist_label, &layout).map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to uninstall previous wheel `{dist_label}`: {}",
                    format_error_chain(&err)
                ))
            })?;
        }
    }

    Ok(())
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
            if cached_wheel_needs_writable_metadata_staging(wheel_file) {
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
        WheelSource::CustomArchive(archive_path) => {
            let staging = Builder::new()
                .prefix(".inflexa-wheel-unpack-")
                .tempdir_in(prefix)
                .map_err(|source| PkgError::Io {
                    path: prefix.display().to_string(),
                    source,
                })?;

            let file = fs_err::File::open(archive_path).map_err(|source| PkgError::Io {
                path: archive_path.display().to_string(),
                source,
            })?;
            uv_extract::unzip(file, staging.path()).map_err(|err| {
                PkgError::Materialize(format!(
                    "failed to unpack custom wheel `{}`: {}",
                    archive_path.display(),
                    format_error_chain(&err)
                ))
            })?;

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
                    archive_path.display(),
                    format_error_chain(&err)
                ))
            })?;
            Ok(None)
        }
    }
}

/// `uv_install_wheel` copies `RECORD` preserving source mode bits and then rewrites it with
/// `File::create`, which fails with `EACCES` when a read-only cache stores `0o444` metadata files.
fn cached_wheel_needs_writable_metadata_staging(wheel_file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Some(dist_info_dir) = wheel_file.parent() else {
            return false;
        };
        let record_file = dist_info_dir.join("RECORD");
        let dir_ro = fs::metadata(dist_info_dir)
            .map(|m| m.permissions().mode() & 0o200 == 0)
            .unwrap_or(false);
        let record_ro = fs::metadata(&record_file)
            .map(|m| m.permissions().mode() & 0o200 == 0)
            .unwrap_or(false);
        dir_ro || record_ro
    }
    #[cfg(not(unix))]
    {
        let _ = wheel_file;
        false
    }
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

    copy_tree_writable(dist_info_dir, &staging.path().join(dist_info_name))?;
    if let Some(ref data_name) = data_dir_name {
        let src_data = wheel_dir.join(data_name);
        if src_data.is_dir() {
            copy_tree_writable(&src_data, &staging.path().join(data_name))?;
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
        LinkMode::Copy,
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
        link_wheel_payload_tree(&src, &dst, strategy)?;
    }

    Ok(())
}

fn copy_tree_writable(src: &Path, dst: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src).map_err(|source| PkgError::Io {
        path: src.display().to_string(),
        source,
    })?;
    if meta.is_dir() {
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
            copy_tree_writable(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        fs::copy(src, dst).map_err(|source| PkgError::Io {
            path: dst.display().to_string(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() | 0o200;
            fs::set_permissions(dst, fs::Permissions::from_mode(mode)).map_err(|source| {
                PkgError::Io {
                    path: dst.display().to_string(),
                    source,
                }
            })?;
        }
    }
    Ok(())
}

fn link_wheel_payload_tree(src: &Path, dst: &Path, strategy: LinkStrategy) -> Result<()> {
    let meta = fs::symlink_metadata(src).map_err(|source| PkgError::Io {
        path: src.display().to_string(),
        source,
    })?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|source| PkgError::Io {
            path: dst.display().to_string(),
            source,
        })?;
        for entry in fs::read_dir(src).map_err(|source| PkgError::Io {
            path: src.display().to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| PkgError::Io {
                path: src.display().to_string(),
                source,
            })?;
            link_wheel_payload_tree(&entry.path(), &dst.join(entry.file_name()), strategy)?;
        }
        return Ok(());
    }
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src).map_err(|source| PkgError::Io {
            path: src.display().to_string(),
            source,
        })?;
        return create_symlink_replacing_existing(&target, dst);
    }

    match strategy {
        LinkStrategy::Symlink => create_symlink_replacing_existing(src, dst),
        LinkStrategy::SameFilesystem { prefer_reflink } => {
            if prefer_reflink && try_reflink_replacing_existing(src, dst).is_ok() {
                return Ok(());
            }
            match fs::hard_link(src, dst) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                    fs::remove_file(dst).map_err(|source| PkgError::Io {
                        path: dst.display().to_string(),
                        source,
                    })?;
                    fs::hard_link(src, dst).map_err(|source| PkgError::Io {
                        path: dst.display().to_string(),
                        source,
                    })
                }
                Err(source) => Err(PkgError::Io {
                    path: dst.display().to_string(),
                    source,
                }),
            }
        }
    }
}

fn try_reflink_replacing_existing(src: &Path, dst: &Path) -> std::io::Result<()> {
    match reflink_copy::reflink(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            fs::remove_file(dst)?;
            reflink_copy::reflink(src, dst)
        }
        Err(err) => Err(err),
    }
}
