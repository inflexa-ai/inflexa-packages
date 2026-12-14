use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

use inflexa_pkg::error::{EXIT_ERROR, EXIT_OK, EXIT_USAGE};
use rattler_conda_types::compression_level::CompressionLevel;
use rattler_conda_types::package::{
    BuildString, EntryPoint, FileMode, IndexJson, LinkJson, NoArchLinks, PathType, PathsEntry,
    PathsJson, PrefixPlaceholder, PythonEntryPoints,
};
use rattler_conda_types::{
    NoArchType, PackageName, PackageRecord, PrefixRecord, RepoDataRecord, Subdir, VersionWithSource,
};
use rattler_digest::{Sha256, compute_file_digest};
use rattler_lock::{
    Channel as LockChannel, CondaPackageData, LockFileBuilder, PackageHashes, PlatformData,
    PypiDistributionData, PypiIndexes, PypiPackageData, PypiSourceData, UrlOrPath, Verbatim,
};
use tempfile::TempDir;
use url::Url;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_inflexa-pkg")
}

fn host_subdir() -> Subdir {
    Subdir::current().expect("host subdir must be known")
}

fn host_python_version() -> (u64, u64) {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sys; print(f'{sys.version_info.major}.{sys.version_info.minor}')",
        ])
        .output()
        .expect("run python3 for host minor version");
    assert!(
        out.status.success(),
        "python3 failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let (maj, min) = text
        .trim()
        .split_once('.')
        .expect("python3 major.minor output");
    (
        maj.parse::<u64>().expect("parse major"),
        min.parse::<u64>().expect("parse minor"),
    )
}

enum FixtureFileSpec {
    Regular {
        rel_path: String,
        content: Vec<u8>,
        executable: bool,
        placeholder: Option<(String, FileMode)>,
    },
    SoftLink {
        rel_path: String,
        target: String,
    },
    Directory {
        rel_path: String,
        no_link: bool,
    },
}

struct CondaFixtureSpec {
    name: String,
    version: String,
    build: String,
    subdir: String,
    noarch: NoArchType,
    files: Vec<FixtureFileSpec>,
    entry_points: Vec<String>,
}

/// Build a real `.conda` archive via `rattler_package_streaming::write::write_conda_package`
/// and return the archive path plus its `RepoDataRecord`.
fn build_conda_archive(out_dir: &Path, spec: &CondaFixtureSpec) -> (PathBuf, RepoDataRecord) {
    let staging = TempDir::new().expect("staging tempdir");
    let root = staging.path();
    fs::create_dir_all(root.join("info")).expect("create info dir");

    let mut archive_files = Vec::new();
    let mut paths_entries = Vec::new();

    for file_spec in &spec.files {
        match file_spec {
            FixtureFileSpec::Regular {
                rel_path,
                content,
                executable,
                placeholder,
            } => {
                let full = root.join(rel_path);
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent).expect("create parent dirs");
                }
                fs::write(&full, content).expect("write fixture file");
                if *executable {
                    fs::set_permissions(&full, fs::Permissions::from_mode(0o755))
                        .expect("chmod +x");
                }
                let sha = compute_file_digest::<Sha256>(&full).expect("sha256");
                let size = fs::metadata(&full).expect("stat file").len();
                let prefix_placeholder = placeholder.as_ref().map(|(ph, mode)| PrefixPlaceholder {
                    file_mode: *mode,
                    placeholder: ph.clone(),
                    experimental_offsets: None,
                });
                paths_entries.push(PathsEntry {
                    relative_path: PathBuf::from(rel_path),
                    no_link: false,
                    path_type: PathType::HardLink,
                    prefix_placeholder,
                    sha256: Some(sha),
                    size_in_bytes: Some(size),
                });
                archive_files.push(full);
            }
            FixtureFileSpec::SoftLink { rel_path, target } => {
                let full = root.join(rel_path);
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent).expect("create parent dirs");
                }
                symlink(target, &full).expect("create fixture symlink");
                paths_entries.push(PathsEntry {
                    relative_path: PathBuf::from(rel_path),
                    no_link: false,
                    path_type: PathType::SoftLink,
                    prefix_placeholder: None,
                    sha256: None,
                    size_in_bytes: None,
                });
                archive_files.push(full);
            }
            FixtureFileSpec::Directory { rel_path, no_link } => {
                let full = root.join(rel_path);
                fs::create_dir_all(&full).expect("create fixture dir");
                paths_entries.push(PathsEntry {
                    relative_path: PathBuf::from(rel_path),
                    no_link: *no_link,
                    path_type: PathType::Directory,
                    prefix_placeholder: None,
                    sha256: None,
                    size_in_bytes: None,
                });
            }
        }
    }

    let index_json = IndexJson {
        arch: None,
        build: BuildString::new_unchecked(&spec.build),
        build_number: 0,
        constrains: Vec::new(),
        depends: Vec::new(),
        extra_depends: Default::default(),
        features: None,
        flags: Default::default(),
        license: Some("MIT".to_string()),
        license_family: None,
        name: PackageName::new_unchecked(&spec.name),
        noarch: spec.noarch,
        platform: None,
        purls: None,
        python_site_packages_path: None,
        repodata_revision: None,
        subdir: Some(spec.subdir.clone()),
        timestamp: None,
        track_features: Vec::new(),
        version: spec
            .version
            .parse::<VersionWithSource>()
            .expect("parse version"),
    };
    let index_path = root.join("info/index.json");
    fs::write(
        &index_path,
        serde_json::to_string_pretty(&index_json).expect("serialize index.json"),
    )
    .expect("write index.json");
    archive_files.push(index_path);

    let paths_json = PathsJson {
        paths: paths_entries,
        paths_version: 1,
    };
    let paths_path = root.join("info/paths.json");
    fs::write(
        &paths_path,
        serde_json::to_string_pretty(&paths_json).expect("serialize paths.json"),
    )
    .expect("write paths.json");
    archive_files.push(paths_path);

    if spec.noarch.is_python() && !spec.entry_points.is_empty() {
        let entry_points: Vec<EntryPoint> = spec
            .entry_points
            .iter()
            .map(|raw| EntryPoint::from_str(raw).expect("parse entry point"))
            .collect();
        let link_json = LinkJson {
            noarch: NoArchLinks::Python(PythonEntryPoints { entry_points }),
            package_metadata_version: 1,
        };
        let link_path = root.join("info/link.json");
        fs::write(
            &link_path,
            serde_json::to_string_pretty(&link_json).expect("serialize link.json"),
        )
        .expect("write link.json");
        archive_files.push(link_path);
    }

    fs::create_dir_all(out_dir).expect("create archive out dir");
    let stem = format!("{}-{}-{}", spec.name, spec.version, spec.build);
    let archive_path = out_dir.join(format!("{stem}.conda"));
    let mut file = fs::File::create(&archive_path).expect("create .conda file");
    rattler_package_streaming::write::write_conda_package(
        &mut file,
        root,
        &archive_files,
        CompressionLevel::Default,
        None,
        &stem,
        None,
        None,
    )
    .expect("write_conda_package");
    drop(file);

    let sha256 = compute_file_digest::<Sha256>(&archive_path).expect("archive sha256");
    let size = fs::metadata(&archive_path).expect("archive stat").len();
    let package_record = PackageRecord::from_index_json(index_json, Some(size), Some(sha256), None)
        .expect("PackageRecord from index_json");
    let url = Url::parse(&format!(
        "https://conda.anaconda.org/conda-forge/{}/{stem}.conda",
        spec.subdir
    ))
    .expect("valid conda url");
    let record = RepoDataRecord {
        package_record,
        identifier: format!("{stem}.conda").parse().expect("valid identifier"),
        url,
        channel: Some("https://conda.anaconda.org/conda-forge/".to_string()),
    };
    (archive_path, record)
}

fn cache_conda_archive(archive_path: &Path, pkg_cache: &Path, record: &RepoDataRecord) -> PathBuf {
    let dir_name = format!(
        "{}-{}-{}",
        record.package_record.name.as_normalized(),
        record.package_record.version,
        record.package_record.build
    );
    let dest = pkg_cache.join(dir_name);
    fs::create_dir_all(&dest).expect("create cache pkg dir");
    rattler_package_streaming::fs::extract_conda(archive_path, &dest)
        .expect("extract_conda into pkg-cache");
    dest
}

struct WheelFixtureSpec {
    name: String,
    version: String,
    tag: String,
    files: Vec<(String, Vec<u8>)>,
    console_scripts: Vec<(String, String)>,
}

/// Build a real `.whl` zip archive and return `(wheel_path, wheel_filename)`.
fn build_wheel_archive(out_dir: &Path, spec: &WheelFixtureSpec) -> (PathBuf, String) {
    fs::create_dir_all(out_dir).expect("create wheel out dir");
    let dist_name = spec.name.replace('-', "_");
    let filename = format!("{dist_name}-{}-{}.whl", spec.version, spec.tag);
    let wheel_path = out_dir.join(&filename);
    let dist_info = format!("{dist_name}-{}.dist-info", spec.version);

    let file = fs::File::create(&wheel_path).expect("create .whl");
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    let mut record_lines = Vec::new();
    for (rel_path, content) in &spec.files {
        zip.start_file(rel_path, opts).expect("start wheel file");
        zip.write_all(content).expect("write wheel file");
        record_lines.push(format!("{rel_path},,"));
    }

    let metadata = format!(
        "Metadata-Version: 2.1\nName: {}\nVersion: {}\n",
        spec.name, spec.version
    );
    let metadata_path = format!("{dist_info}/METADATA");
    zip.start_file(&metadata_path, opts)
        .expect("start METADATA");
    zip.write_all(metadata.as_bytes()).expect("write METADATA");
    record_lines.push(format!("{metadata_path},,"));

    let wheel_txt = format!(
        "Wheel-Version: 1.0\nGenerator: test-fixture\nRoot-Is-Purelib: true\nTag: {}\n",
        spec.tag
    );
    let wheel_meta_path = format!("{dist_info}/WHEEL");
    zip.start_file(&wheel_meta_path, opts).expect("start WHEEL");
    zip.write_all(wheel_txt.as_bytes()).expect("write WHEEL");
    record_lines.push(format!("{wheel_meta_path},,"));

    if !spec.console_scripts.is_empty() {
        let mut ep = String::from("[console_scripts]\n");
        for (cmd, target) in &spec.console_scripts {
            ep.push_str(&format!("{cmd} = {target}\n"));
        }
        let ep_path = format!("{dist_info}/entry_points.txt");
        zip.start_file(&ep_path, opts).expect("start entry_points");
        zip.write_all(ep.as_bytes()).expect("write entry_points");
        record_lines.push(format!("{ep_path},,"));
    }

    let record_path = format!("{dist_info}/RECORD");
    record_lines.push(format!("{record_path},,"));
    let record_content = format!("{}\n", record_lines.join("\n"));
    zip.start_file(&record_path, opts).expect("start RECORD");
    zip.write_all(record_content.as_bytes())
        .expect("write RECORD");

    zip.finish().expect("finish .whl");
    (wheel_path, filename)
}

fn cache_wheel_archive(wheel_path: &Path, cache_dir: &Path) {
    fs::create_dir_all(cache_dir).expect("create wheel cache dir");
    let file = fs_err::File::open(wheel_path).expect("open wheel");
    uv_extract::unzip(file, cache_dir).expect("unzip wheel into cache");
}

fn regular_file(rel_path: &str, content: &[u8]) -> FixtureFileSpec {
    FixtureFileSpec::Regular {
        rel_path: rel_path.to_string(),
        content: content.to_vec(),
        executable: false,
        placeholder: None,
    }
}

fn conda_spec(
    name: &str,
    version: &str,
    build: &str,
    subdir: &str,
    noarch: NoArchType,
    files: Vec<FixtureFileSpec>,
    entry_points: Vec<String>,
) -> CondaFixtureSpec {
    CondaFixtureSpec {
        name: name.to_string(),
        version: version.to_string(),
        build: build.to_string(),
        subdir: subdir.to_string(),
        noarch,
        files,
        entry_points,
    }
}

fn python_spec(subdir: Subdir) -> CondaFixtureSpec {
    conda_spec(
        "python",
        "3.12.16",
        "0",
        subdir.as_str(),
        NoArchType::none(),
        vec![FixtureFileSpec::Regular {
            rel_path: "bin/python3.12".to_string(),
            content: b"#!/bin/sh\n".to_vec(),
            executable: true,
            placeholder: None,
        }],
        Vec::new(),
    )
}

fn wheel_spec(
    name: &str,
    version: &str,
    files: Vec<(String, Vec<u8>)>,
    console_scripts: Vec<(String, String)>,
) -> WheelFixtureSpec {
    WheelFixtureSpec {
        name: name.to_string(),
        version: version.to_string(),
        tag: "py3-none-any".to_string(),
        files,
        console_scripts,
    }
}

fn wheel_files(files: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
    files
        .iter()
        .map(|(path, content)| (path.to_string(), content.to_vec()))
        .collect()
}

fn cached_conda_package(
    archives_dir: &Path,
    pkg_cache: &Path,
    spec: &CondaFixtureSpec,
) -> RepoDataRecord {
    let (archive, record) = build_conda_archive(archives_dir, spec);
    cache_conda_archive(&archive, pkg_cache, &record);
    record
}

/// Build a wheel and unpack it into `pkg-cache/<wheel stem>/`. Returns the wheel filename.
fn cached_wheel(archives_dir: &Path, pkg_cache: &Path, spec: &WheelFixtureSpec) -> String {
    let (wheel, wheel_name) = build_wheel_archive(archives_dir, spec);
    let stem = wheel_name.strip_suffix(".whl").expect(".whl");
    cache_wheel_archive(&wheel, &pkg_cache.join(stem));
    wheel_name
}

fn lock_with(path: &Path, subdir: Subdir, conda: Vec<RepoDataRecord>, pypi: Vec<PypiPackageData>) {
    write_lockfile(path, subdir, &[("default", conda, pypi)]);
}

fn run_materialize(
    lock: &Path,
    pkg_cache: &Path,
    custom_pkgs: Option<&Path>,
    prefix: &Path,
    cwd: &Path,
) -> std::process::Output {
    let mut args = vec![
        "--lock".to_string(),
        lock.display().to_string(),
        "--pkg-cache".to_string(),
        pkg_cache.display().to_string(),
    ];
    if let Some(dir) = custom_pkgs {
        args.push("--custom-pkgs".to_string());
        args.push(dir.display().to_string());
    }
    args.push("--prefix".to_string());
    args.push(prefix.display().to_string());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_materialize_offline(&refs, cwd)
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Why `out` is not the refusal of a wheel against a conda package: exit `1`, a message that
/// names the wheel, the conda package, and the path, and no prefix.
fn refusal_gap(
    out: &std::process::Output,
    wheel: &str,
    package_key: &str,
    path: &str,
    prefix: &Path,
) -> Result<(), String> {
    let stderr = stderr_of(out);
    if out.status.code() != Some(i32::from(EXIT_ERROR)) {
        return Err(format!(
            "exit code {:?}, stderr: {stderr}",
            out.status.code()
        ));
    }
    // The message names the wheel by its normalized filename, as each wheel message does.
    if !(stderr.contains("both install")
        && stderr.contains(&wheel.to_ascii_lowercase())
        && stderr.contains(package_key)
        && stderr.contains(path))
    {
        return Err(format!(
            "message names not the wheel, the package, and the path: {stderr}"
        ));
    }
    if prefix.exists() {
        return Err("the prefix exists".to_string());
    }
    Ok(())
}

fn conda_meta_record_names(prefix: &Path) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(prefix.join("conda-meta")).expect("read conda-meta") {
        let name = entry.expect("conda-meta entry").file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".json") {
            names.insert(name.into_owned());
        }
    }
    names
}

fn pypi_lock_entry(name: &str, version: &str, filename: &str) -> PypiPackageData {
    pypi_lock_entry_with_hash(name, version, filename, None)
}

fn pypi_lock_entry_with_hash(
    name: &str,
    version: &str,
    filename: &str,
    hash: Option<PackageHashes>,
) -> PypiPackageData {
    let url = Url::parse(&format!(
        "https://files.pythonhosted.org/packages/test/{filename}"
    ))
    .expect("valid pypi url");
    PypiPackageData::Distribution(Box::new(PypiDistributionData {
        name: name.parse().expect("valid pep508 package name"),
        version: version.parse().expect("valid pep440 version"),
        location: Verbatim::from(UrlOrPath::Url(url)),
        index_url: Some(Url::parse("https://pypi.org/simple").expect("pypi index")),
        hash,
        requires_dist: Vec::new(),
        requires_python: None,
    }))
}

fn write_lockfile(
    path: &Path,
    subdir: Subdir,
    envs: &[(&str, Vec<RepoDataRecord>, Vec<PypiPackageData>)],
) {
    let platform_name = subdir.to_string().parse().expect("platform name");
    let platform_data = PlatformData {
        name: platform_name,
        subdir,
        virtual_packages: Vec::new(),
    };
    let mut builder = LockFileBuilder::new()
        .with_platforms(vec![platform_data])
        .expect("with_platforms");

    let platform_str = subdir.as_str();
    for (env_name, conda_records, pypi_records) in envs {
        builder.set_channels(
            *env_name,
            vec![LockChannel::from("https://conda.anaconda.org/conda-forge/")],
        );
        if !pypi_records.is_empty() {
            builder.set_pypi_indexes(
                *env_name,
                PypiIndexes {
                    indexes: vec![Url::parse("https://pypi.org/simple").expect("pypi index")],
                    find_links: Vec::new(),
                },
            );
        }
        builder
            .add_environment_platform(*env_name, platform_str)
            .expect("add_environment_platform");
        for record in conda_records {
            builder
                .add_conda_package(
                    *env_name,
                    platform_str,
                    CondaPackageData::from(record.clone()),
                )
                .expect("add_conda_package");
        }
        for pkg in pypi_records {
            builder
                .add_pypi_package(*env_name, platform_str, pkg.clone())
                .expect("add_pypi_package");
        }
    }

    let rendered = builder
        .finish()
        .render_to_string()
        .expect("render lockfile");
    fs::write(path, rendered).expect("write lockfile");
}

fn run_materialize_offline(args: &[&str], cwd: &Path) -> std::process::Output {
    Command::new(bin())
        .arg("materialize")
        .args(args)
        .current_dir(cwd)
        // Poison proxy vars and remove PYTHONPATH/LD_LIBRARY_PATH to prove zero network access
        // and no reliance on those environment variables.
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("HTTPS_PROXY", "http://127.0.0.1:1")
        .env_remove("PYTHONPATH")
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run inflexa-pkg materialize")
}

/// Cross-filesystem cache mount fixture:
/// - On Linux: creates a temp dir on `/dev/shm` (`tmpfs`, distinct device from `/tmp` `ext4`),
///   asserts `EXDEV`, and strips write bits (`chmod a-w`) so cache writes fail.
/// - On macOS: creates a read-only HFS+ disk image (`hdiutil create -format UDRO`) and mounts it
///   read-only (`hdiutil attach -readonly`), asserting distinct device and read-only enforcement.
struct CrossFsReadOnlyCache {
    cache_path: PathBuf,
    #[cfg(target_os = "macos")]
    _image_dir: TempDir,
    #[cfg(target_os = "linux")]
    _shm_dir: TempDir,
}

impl CrossFsReadOnlyCache {
    fn from_populated_dir(source_cache: &Path, target_fs_probe_dir: &Path) -> Self {
        Self::from_populated_dir_excluding(source_cache, target_fs_probe_dir, &[])
    }

    #[cfg_attr(
        target_os = "macos",
        allow(
            unused_variables,
            reason = "macOS read-only HFS+ mount preserves 0644/0755 bits natively while blocking writes via EROFS"
        )
    )]
    fn from_populated_dir_excluding(
        source_cache: &Path,
        target_fs_probe_dir: &Path,
        keep_standard_mode_subdirs: &[&str],
    ) -> Self {
        #[cfg(target_os = "macos")]
        {
            let image_dir = TempDir::new().expect("macos image tempdir");
            let dmg_path = image_dir.path().join("pkg-cache.dmg");
            let mount_point = image_dir.path().join("mnt");
            fs::create_dir_all(&mount_point).expect("create mount point");

            let create = Command::new("hdiutil")
                .args([
                    "create",
                    "-quiet",
                    "-srcfolder",
                    source_cache.to_str().expect("utf8 srcfolder"),
                    "-fs",
                    "HFS+",
                    "-format",
                    "UDRO",
                    dmg_path.to_str().expect("utf8 dmg"),
                ])
                .output()
                .expect("run hdiutil create");
            assert!(
                create.status.success(),
                "hdiutil create failed: {}",
                String::from_utf8_lossy(&create.stderr)
            );

            let attach = Command::new("hdiutil")
                .args([
                    "attach",
                    "-quiet",
                    "-readonly",
                    "-nobrowse",
                    "-noautoopen",
                    "-mountpoint",
                    mount_point.to_str().expect("utf8 mountpoint"),
                    dmg_path.to_str().expect("utf8 dmg"),
                ])
                .output()
                .expect("run hdiutil attach");
            assert!(
                attach.status.success(),
                "hdiutil attach failed: {}",
                String::from_utf8_lossy(&attach.stderr)
            );

            let mnt_dev = fs::metadata(&mount_point).expect("stat mount").dev();
            let target_dev = fs::metadata(target_fs_probe_dir)
                .expect("stat target")
                .dev();
            assert_ne!(
                mnt_dev, target_dev,
                "mounted disk image must have a different st_dev than target prefix"
            );

            Self {
                cache_path: mount_point,
                _image_dir: image_dir,
            }
        }

        #[cfg(target_os = "linux")]
        {
            let shm_root = Path::new("/dev/shm");
            let shm_dir = tempfile::Builder::new()
                .prefix("inflexa-pkg-xfs-")
                .tempdir_in(shm_root)
                .expect("create cross-fs tempdir in /dev/shm");
            let cache_path = shm_dir.path().join("pkg-cache");
            copy_tree(source_cache, &cache_path);

            let shm_dev = fs::metadata(&cache_path)
                .expect("stat /dev/shm cache")
                .dev();
            let target_dev = fs::metadata(target_fs_probe_dir)
                .expect("stat target")
                .dev();
            assert_ne!(
                shm_dev, target_dev,
                "/dev/shm cache must reside on a different filesystem than target prefix"
            );

            set_tree_writable_excluding(&cache_path, false, keep_standard_mode_subdirs);

            Self {
                cache_path,
                _shm_dir: shm_dir,
            }
        }
    }

    fn path(&self) -> &Path {
        &self.cache_path
    }
}

impl Drop for CrossFsReadOnlyCache {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        {
            let status = Command::new("hdiutil")
                .args(["detach", "-quiet"])
                .arg(&self.cache_path)
                .status();
            if !status.is_ok_and(|s| s.success())
                && let Err(err) = Command::new("hdiutil")
                    .args(["detach", "-force", "-quiet"])
                    .arg(&self.cache_path)
                    .status()
            {
                eprintln!(
                    "warning: failed to detach test disk image `{}`: {err}",
                    self.cache_path.display()
                );
            }
        }
        #[cfg(target_os = "linux")]
        {
            set_tree_writable(&self.cache_path, true);
        }
    }
}

#[cfg(target_os = "linux")]
fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    for entry in fs::read_dir(src).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path).expect("lstat src");
        if meta.file_type().is_symlink() {
            let link_target = fs::read_link(&src_path).expect("read_link");
            symlink(link_target, &dst_path).expect("copy symlink");
        } else if meta.is_dir() {
            copy_tree(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).expect("copy file");
        }
    }
}

#[cfg(target_os = "linux")]
fn is_running_as_root() -> bool {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("Uid:"))
                .and_then(|line| line.split_whitespace().nth(2))
                .map(|euid| euid == "0")
        })
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn set_tree_writable(root: &Path, writable: bool) {
    set_tree_writable_excluding(root, writable, &[]);
}

#[cfg(target_os = "linux")]
fn set_tree_writable_excluding(root: &Path, writable: bool, keep_writable_subdirs: &[&str]) {
    if !root.exists() {
        return;
    }
    let mut dirs = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !writable
            && let Some(name) = dir.file_name().and_then(|n| n.to_str())
            && keep_writable_subdirs.contains(&name)
        {
            continue;
        }
        if writable && let Err(err) = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)) {
            eprintln!("warning: chmod dir `{}`: {err}", dir.display());
        }
        if let Ok(read_dir) = fs::read_dir(&dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if let Ok(meta) = fs::symlink_metadata(&path) {
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    if meta.is_dir() {
                        stack.push(path);
                    } else {
                        let mode = meta.permissions().mode();
                        let new_mode = if writable {
                            mode | 0o200
                        } else {
                            mode & !0o222
                        };
                        if let Err(err) =
                            fs::set_permissions(&path, fs::Permissions::from_mode(new_mode))
                        {
                            eprintln!("warning: chmod file `{}`: {err}", path.display());
                        }
                    }
                }
            }
        }
        dirs.push(dir);
    }
    if !writable {
        for dir in dirs.into_iter().rev() {
            if let Err(err) = fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)) {
                eprintln!("warning: chmod dir `{}`: {err}", dir.display());
            }
        }
    }
}

fn probe_same_fs_supports_reflink(dir: &Path) -> bool {
    let probe = TempDir::new_in(dir).expect("reflink probe dir");
    let src = probe.path().join("a");
    let dst = probe.path().join("b");
    fs::write(&src, b"probe").expect("write probe");
    reflink_copy::reflink(&src, &dst).is_ok()
}

#[test]
fn scenario_single_fs_hardlink_or_reflink_with_placeholder_softlink_noarch_and_wheels() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let prefix = work.path().join("prefix");
    let lock_path = work.path().join("project.lock");

    let placeholder = "/opt/inflexa_build_placeholder";
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![
                FixtureFileSpec::Regular {
                    rel_path: "bin/python3.12".to_string(),
                    content: format!("#!/bin/sh\necho {placeholder}\n").into_bytes(),
                    executable: true,
                    placeholder: Some((placeholder.to_string(), FileMode::Text)),
                },
                FixtureFileSpec::SoftLink {
                    rel_path: "bin/python".to_string(),
                    target: "python3.12".to_string(),
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/marker.py".to_string(),
                    content: b"MARKER = 'cached-py'\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
            ],
            entry_points: Vec::new(),
        },
    );
    let py_cache_dir = cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    let (noarch_arc, noarch_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "helper-noarch".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "site-packages/helper_pkg/__init__.py".to_string(),
                content: b"def main(): return 0\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: vec!["helper-cli = helper_pkg:main".to_string()],
        },
    );
    let noarch_cache_dir = cache_conda_archive(&noarch_arc, &pkg_cache, &noarch_rec);

    let (whl_path, whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "demo-wheel".to_string(),
            version: "0.1.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "demo_wheel/__init__.py".to_string(),
                b"VALUE = 42\n".to_vec(),
            )],
            console_scripts: vec![("demo-cli".to_string(), "demo_wheel:run".to_string())],
        },
    );
    let whl_stem = whl_name.strip_suffix(".whl").expect(".whl suffix");
    let whl_cache_dir = pkg_cache.join(whl_stem);
    cache_wheel_archive(&whl_path, &whl_cache_dir);

    let pypi_entry = pypi_lock_entry("demo-wheel", "0.1.0", &whl_name);
    write_lockfile(
        &lock_path,
        subdir,
        &[("default", vec![py_rec, noarch_rec], vec![pypi_entry])],
    );

    let out = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "default",
            "--prefix",
            prefix.to_str().expect("utf8"),
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let supports_reflink = probe_same_fs_supports_reflink(work.path());
    if supports_reflink {
        assert!(
            stdout.contains("mode: reflink/hardlink"),
            "expected reflink/hardlink mode, got: {stdout}"
        );
    } else {
        assert!(
            stdout.contains("mode: hardlink"),
            "expected hardlink mode, got: {stdout}"
        );
    }

    // Unpatched regular files on one filesystem are hardlinks or reflinks (never symlinks).
    let marker_dst = prefix.join("lib/python3.12/marker.py");
    let marker_src = py_cache_dir.join("lib/python3.12/marker.py");
    let dst_meta = fs::symlink_metadata(&marker_dst).expect("lstat marker dst");
    let src_meta = fs::symlink_metadata(&marker_src).expect("lstat marker src");
    assert!(dst_meta.is_file() && !dst_meta.file_type().is_symlink());
    if !supports_reflink {
        assert_eq!(
            dst_meta.ino(),
            src_meta.ino(),
            "non-reflink same-FS file must be hardlinked"
        );
    }

    // Prefix placeholder file is copied and patched; cached source stays untouched.
    let patched_text = fs::read_to_string(prefix.join("bin/python3.12")).expect("read patched");
    assert!(
        patched_text.contains(prefix.to_str().expect("utf8 prefix")),
        "patched file missing target prefix: {patched_text}"
    );
    assert!(
        !patched_text.contains(placeholder),
        "placeholder still present: {patched_text}"
    );
    let cache_text =
        fs::read_to_string(py_cache_dir.join("bin/python3.12")).expect("read cached source");
    assert!(cache_text.contains(placeholder));

    // Intra-package softlink remains a relative symlink inside the prefix.
    let py_link = fs::read_link(prefix.join("bin/python")).expect("read_link bin/python");
    assert_eq!(py_link, PathBuf::from("python3.12"));

    // Noarch Python package remaps into lib/python3.12/site-packages and creates entry point.
    let noarch_dst = prefix.join("lib/python3.12/site-packages/helper_pkg/__init__.py");
    let noarch_meta = fs::symlink_metadata(&noarch_dst).expect("lstat noarch file");
    assert!(noarch_meta.is_file() && !noarch_meta.file_type().is_symlink());
    if !probe_same_fs_supports_reflink(work.path()) {
        let noarch_src_meta =
            fs::symlink_metadata(noarch_cache_dir.join("site-packages/helper_pkg/__init__.py"))
                .expect("lstat noarch src");
        assert_eq!(noarch_meta.ino(), noarch_src_meta.ino());
    }
    let helper_cli = prefix.join("bin/helper-cli");
    let helper_cli_text = fs::read_to_string(&helper_cli).expect("read helper-cli");
    assert!(helper_cli_text.contains("from helper_pkg import main"));
    assert_ne!(
        fs::metadata(&helper_cli)
            .expect("stat helper-cli")
            .permissions()
            .mode()
            & 0o111,
        0
    );

    // PyPI wheel installed into site-packages (not symlink) with console script and INSTALLER tag.
    let wheel_mod = prefix.join("lib/python3.12/site-packages/demo_wheel/__init__.py");
    let wheel_meta = fs::symlink_metadata(&wheel_mod).expect("lstat demo_wheel");
    assert!(wheel_meta.is_file() && !wheel_meta.file_type().is_symlink());
    if !supports_reflink {
        let wheel_src_meta = fs::symlink_metadata(whl_cache_dir.join("demo_wheel/__init__.py"))
            .expect("lstat cached wheel source");
        assert_eq!(
            wheel_meta.ino(),
            wheel_src_meta.ino(),
            "non-reflink same-FS cached wheel payload must be hardlinked"
        );
    }
    let installer = fs::read_to_string(
        prefix.join("lib/python3.12/site-packages/demo_wheel-0.1.0.dist-info/INSTALLER"),
    )
    .expect("read INSTALLER");
    assert_eq!(installer.trim(), "inflexa-pkg");
    assert!(prefix.join("bin/demo-cli").is_file());

    // PrefixRecords written cleanly in conda-meta/.
    let records: Vec<PrefixRecord> =
        PrefixRecord::collect_from_prefix(&prefix).expect("collect conda-meta");
    assert_eq!(records.len(), 2);
}

#[test]
fn scenario_separate_default_and_tools_prefixes_offline() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let lock_path = work.path().join("project.lock");

    let (lib_arc, lib_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "libfoo".to_string(),
            version: "2.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "lib/libfoo.txt".to_string(),
                content: b"default-only\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&lib_arc, &pkg_cache, &lib_rec);

    let (tool_arc, tool_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "samtools".to_string(),
            version: "1.22.1".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/samtools".to_string(),
                content: b"#!/bin/sh\necho samtools\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&tool_arc, &pkg_cache, &tool_rec);

    write_lockfile(
        &lock_path,
        subdir,
        &[
            ("default", vec![lib_rec], Vec::new()),
            ("tools", vec![tool_rec], Vec::new()),
        ],
    );

    let env_prefix = work.path().join("opt-env");
    let tools_prefix = work.path().join("opt-tools");

    let out_default = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "default",
            "--prefix",
            env_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_default.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_default.stderr)
    );

    let out_tools = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "tools",
            "--prefix",
            tools_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_tools.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_tools.stderr)
    );

    assert!(env_prefix.join("lib/libfoo.txt").is_file());
    assert!(!env_prefix.join("bin/samtools").exists());
    assert!(tools_prefix.join("bin/samtools").is_file());
    assert!(!tools_prefix.join("lib/libfoo.txt").exists());

    // Named environment without `--prefix` exits with EXIT_USAGE (2).
    let out_named = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "legacy",
        ],
        work.path(),
    );
    assert_eq!(out_named.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out_named.stderr);
    assert!(stderr.contains("--prefix"), "got: {stderr}");
}

#[test]
fn scenario_cross_filesystem_readonly_cache_uses_symlinks_without_exdev() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("source-cache");
    let prefix = work.path().join("prefix");
    let lock_path = work.path().join("project.lock");

    let placeholder = "/opt/inflexa_crossfs_placeholder";
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![
                FixtureFileSpec::Regular {
                    rel_path: "bin/python3.12".to_string(),
                    content: format!("#!/bin/sh\necho {placeholder}\n").into_bytes(),
                    executable: true,
                    placeholder: Some((placeholder.to_string(), FileMode::Text)),
                },
                FixtureFileSpec::SoftLink {
                    rel_path: "bin/python".to_string(),
                    target: "python3.12".to_string(),
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/readonly_mod.py".to_string(),
                    content: b"XFS = True\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Directory {
                    rel_path: "share/nolink-dir".to_string(),
                    no_link: true,
                },
            ],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &source_cache, &py_rec);

    let (noarch_arc, noarch_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "xfs-noarch".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "site-packages/xfs_pkg/__init__.py".to_string(),
                content: b"def main(): return 0\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: vec!["xfs-cli = xfs_pkg:main".to_string()],
        },
    );
    cache_conda_archive(&noarch_arc, &source_cache, &noarch_rec);

    // Wheel 1: standard 0644/0755 permissions on a read-only cross-FS mount -> exercises
    // `uv_install_wheel::install_wheel(..., LinkMode::Symlink)` (primary SquashFS path).
    let (whl_path, whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "xfs-wheel".to_string(),
            version: "0.3.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "xfs_wheel/__init__.py".to_string(),
                b"FROM_XFS_WHEEL = True\n".to_vec(),
            )],
            console_scripts: vec![("xfs-wheel-cli".to_string(), "xfs_wheel:main".to_string())],
        },
    );
    let whl_stem = whl_name.strip_suffix(".whl").expect(".whl suffix");
    let cached_whl_dir = source_cache.join(whl_stem);
    cache_wheel_archive(&whl_path, &cached_whl_dir);

    // Wheel 2: 0444 RECORD + 0555 `.data/` -> exercises `install_readonly_cached_wheel`.
    let (ro_whl_path, ro_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "xfs-wheel-ro".to_string(),
            version: "0.4.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                (
                    "xfs_wheel_ro/__init__.py".to_string(),
                    b"FROM_XFS_RO_WHEEL = True\n".to_vec(),
                ),
                (
                    "xfs_wheel_ro-0.4.0.data/data/share/xfs_ro.txt".to_string(),
                    b"from-ro-data\n".to_vec(),
                ),
            ],
            console_scripts: vec![("xfs-ro-cli".to_string(), "xfs_wheel_ro:main".to_string())],
        },
    );
    let ro_whl_stem = ro_whl_name.strip_suffix(".whl").expect(".whl suffix");
    let cached_ro_whl_dir = source_cache.join(ro_whl_stem);
    cache_wheel_archive(&ro_whl_path, &cached_ro_whl_dir);
    fs::set_permissions(
        cached_ro_whl_dir.join("xfs_wheel_ro-0.4.0.dist-info/RECORD"),
        fs::Permissions::from_mode(0o444),
    )
    .expect("chmod 0444 RECORD");
    fs::set_permissions(
        cached_ro_whl_dir.join("xfs_wheel_ro-0.4.0.data/data/share/xfs_ro.txt"),
        fs::Permissions::from_mode(0o444),
    )
    .expect("chmod 0444 data file");

    let pypi_entry = pypi_lock_entry("xfs-wheel", "0.3.0", &whl_name);
    let ro_pypi_entry = pypi_lock_entry("xfs-wheel-ro", "0.4.0", &ro_whl_name);
    write_lockfile(
        &lock_path,
        subdir,
        &[(
            "default",
            vec![py_rec.clone(), noarch_rec],
            vec![pypi_entry, ro_pypi_entry.clone()],
        )],
    );

    let xfs_cache =
        CrossFsReadOnlyCache::from_populated_dir_excluding(&source_cache, work.path(), &[whl_stem]);

    // Confirm raw hard_link fails across filesystems (EXDEV on Linux, EROFS on macOS ro mount)
    // and that writing into the cache is refused.
    let probe_src = xfs_cache
        .path()
        .join("python-3.12.16-0/lib/python3.12/readonly_mod.py");
    let raw_hl = fs::hard_link(&probe_src, work.path().join("raw-hl-probe"));
    let hl_err = raw_hl.expect_err("hard_link across filesystems must fail");
    #[cfg(target_os = "linux")]
    assert_eq!(
        hl_err.kind(),
        std::io::ErrorKind::CrossesDevices,
        "expected EXDEV on Linux, got: {hl_err}"
    );
    #[cfg(target_os = "macos")]
    assert!(
        matches!(
            hl_err.kind(),
            std::io::ErrorKind::CrossesDevices | std::io::ErrorKind::ReadOnlyFilesystem
        ),
        "expected EXDEV or EROFS on macOS ro mount, got: {hl_err}"
    );
    #[cfg(target_os = "linux")]
    if !is_running_as_root() {
        assert!(
            fs::write(xfs_cache.path().join("must-not-write"), b"x").is_err(),
            "cache directory must reject writes"
        );
    }
    #[cfg(not(target_os = "linux"))]
    assert!(
        fs::write(xfs_cache.path().join("must-not-write"), b"x").is_err(),
        "cache directory must reject writes"
    );

    // Pass `--pkg-cache` as a relative path to verify symlinks still target canonical absolute paths.
    let rel_cache_link = work.path().join("rel-xfs-cache");
    symlink(xfs_cache.path(), &rel_cache_link).expect("create relative cache symlink");

    let out = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            "rel-xfs-cache",
            "--env",
            "default",
            "--prefix",
            prefix.to_str().expect("utf8"),
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("mode: symlink"), "got: {stdout}");

    let canonical_cache = fs::canonicalize(xfs_cache.path()).expect("canonical cache");

    // Unpatched conda file is a symlink pointing to canonical cache path.
    let mod_dst = prefix.join("lib/python3.12/readonly_mod.py");
    assert!(
        fs::symlink_metadata(&mod_dst)
            .expect("lstat mod")
            .file_type()
            .is_symlink()
    );
    let mod_target = fs::read_link(&mod_dst).expect("read_link mod");
    assert!(mod_target.is_absolute());
    assert!(
        mod_target.starts_with(&canonical_cache),
        "expected symlink into {}, got {}",
        canonical_cache.display(),
        mod_target.display()
    );
    assert_eq!(
        fs::read_to_string(&mod_dst).expect("read through symlink"),
        "XFS = True\n"
    );

    // Prefix-placeholder file is copied as a regular file and patched.
    let bin_dst = prefix.join("bin/python3.12");
    assert!(
        !fs::symlink_metadata(&bin_dst)
            .expect("lstat bin")
            .file_type()
            .is_symlink()
    );
    let bin_text = fs::read_to_string(&bin_dst).expect("read patched bin");
    assert!(bin_text.contains(prefix.to_str().expect("utf8")));
    assert!(!bin_text.contains(placeholder));

    // Intra-package softlink stays relative inside prefix.
    assert_eq!(
        fs::read_link(prefix.join("bin/python")).expect("read_link bin/python"),
        PathBuf::from("python3.12")
    );

    // Noarch package file is symlinked into cache, and entry point is a real executable script.
    let noarch_dst = prefix.join("lib/python3.12/site-packages/xfs_pkg/__init__.py");
    assert!(
        fs::symlink_metadata(&noarch_dst)
            .expect("lstat noarch")
            .file_type()
            .is_symlink()
    );
    let ep_dst = prefix.join("bin/xfs-cli");
    assert!(
        !fs::symlink_metadata(&ep_dst)
            .expect("lstat ep")
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(&ep_dst)
            .expect("read ep")
            .contains("from xfs_pkg import main")
    );

    // Cached PyPI wheel module (0644 LinkMode::Symlink path) is symlinked into cache while
    // RECORD and INSTALLER are local files.
    let whl_mod = prefix.join("lib/python3.12/site-packages/xfs_wheel/__init__.py");
    assert!(
        fs::symlink_metadata(&whl_mod)
            .expect("lstat whl mod")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(&whl_mod).expect("read whl mod"),
        "FROM_XFS_WHEEL = True\n"
    );
    let record_file = prefix.join("lib/python3.12/site-packages/xfs_wheel-0.3.0.dist-info/RECORD");
    assert!(
        !fs::symlink_metadata(&record_file)
            .expect("lstat RECORD")
            .file_type()
            .is_symlink()
    );
    assert!(prefix.join("bin/xfs-wheel-cli").is_file());

    // Read-only metadata cached wheel (0444 RECORD + .data/) installs via writable staging with
    // symlinked payload and non-world-writable permissions on copied data files.
    let ro_whl_mod = prefix.join("lib/python3.12/site-packages/xfs_wheel_ro/__init__.py");
    assert!(
        fs::symlink_metadata(&ro_whl_mod)
            .expect("lstat ro whl mod")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(&ro_whl_mod).expect("read ro whl mod"),
        "FROM_XFS_RO_WHEEL = True\n"
    );
    let ro_data = prefix.join("share/xfs_ro.txt");
    assert_eq!(
        fs::read_to_string(&ro_data).expect("read ro data"),
        "from-ro-data\n"
    );
    assert_eq!(
        fs::metadata(&ro_data)
            .expect("stat ro data")
            .permissions()
            .mode()
            & 0o7022,
        0,
        "staged read-only data file must not carry SUID/SGID/sticky or group/world write bits"
    );
    assert!(prefix.join("share/nolink-dir").is_dir());

    // Cross-FS re-materialization removing `xfs-noarch` and `xfs-wheel` cleanly removes their
    // symlinks and entry-point scripts while preserving remaining packages.
    let lock_v2 = work.path().join("project-xfs-v2.lock");
    write_lockfile(
        &lock_v2,
        subdir,
        &[("default", vec![py_rec], vec![ro_pypi_entry])],
    );
    let out_v2 = run_materialize_offline(
        &[
            "--lock",
            lock_v2.to_str().expect("utf8"),
            "--pkg-cache",
            "rel-xfs-cache",
            "--env",
            "default",
            "--prefix",
            prefix.to_str().expect("utf8"),
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out_v2.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_v2.stderr)
    );
    assert!(!prefix.join("lib/python3.12/site-packages/xfs_pkg").exists());
    assert!(!prefix.join("bin/xfs-cli").exists());
    assert!(
        !prefix
            .join("lib/python3.12/site-packages/xfs_wheel")
            .exists()
    );
    assert!(!prefix.join("bin/xfs-wheel-cli").exists());
    assert!(
        prefix
            .join("lib/python3.12/site-packages/xfs_wheel_ro/__init__.py")
            .exists()
    );
}

#[test]
fn scenario_custom_pkgs_conda_and_wheel_unpacking_sdist_and_conflicts() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let custom_pkgs = work.path().join("custom-pkgs");
    let prefix = work.path().join("prefix");
    let lock_path = work.path().join("project.lock");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    fs::create_dir_all(&custom_pkgs).expect("create custom-pkgs");

    // Base `python` in pkg-cache.
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    // Locked conda package absent from pkg-cache, provided in custom-pkgs/*.conda.
    let (_locked_custom_arc, locked_custom_rec) = build_conda_archive(
        &custom_pkgs,
        &CondaFixtureSpec {
            name: "r-seedmatchr".to_string(),
            version: "1.1.0".to_string(),
            build: "r46_0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "lib/R/library/SeedMatchR/DESCRIPTION".to_string(),
                content: b"Package: SeedMatchR\nVersion: 1.1.0\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );

    // Additional project-local custom-pkgs/*.conda not listed in project.lock.
    let (_extra_arc, _extra_rec) = build_conda_archive(
        &custom_pkgs,
        &CondaFixtureSpec {
            name: "project-extra".to_string(),
            version: "0.5.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/project-extra/hello.txt".to_string(),
                content: b"from-custom-pkgs\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );

    // Locked PyPI source distribution (.tar.gz) satisfied by a prebuilt wheel in custom-pkgs/.
    let _ = build_wheel_archive(
        &custom_pkgs,
        &WheelFixtureSpec {
            name: "my-sdist".to_string(),
            version: "1.2.3".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "my_sdist/__init__.py".to_string(),
                b"FROM_SDIST_WHEEL = True\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );
    let locked_sdist = pypi_lock_entry("my-sdist", "1.2.3", "my_sdist-1.2.3.tar.gz");

    // Additional custom wheel not in project.lock.
    let _ = build_wheel_archive(
        &custom_pkgs,
        &WheelFixtureSpec {
            name: "extra-wheel".to_string(),
            version: "0.2.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "extra_wheel/__init__.py".to_string(),
                b"EXTRA_WHEEL = True\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );

    write_lockfile(
        &lock_path,
        subdir,
        &[(
            "default",
            vec![py_rec.clone(), locked_custom_rec.clone()],
            vec![locked_sdist.clone()],
        )],
    );

    let out = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            custom_pkgs.to_str().expect("utf8"),
            "--env",
            "default",
            "--prefix",
            prefix.to_str().expect("utf8"),
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Both custom conda packages unpacked cleanly with conda-meta records and no leftover staging dirs.
    let desc = prefix.join("lib/R/library/SeedMatchR/DESCRIPTION");
    assert!(
        !fs::symlink_metadata(&desc)
            .expect("lstat SeedMatchR")
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(&desc)
            .expect("read DESCRIPTION")
            .contains("SeedMatchR")
    );
    assert_eq!(
        fs::read_to_string(prefix.join("share/project-extra/hello.txt")).expect("read extra"),
        "from-custom-pkgs\n"
    );
    assert_eq!(
        fs::read_to_string(prefix.join("lib/python3.12/site-packages/my_sdist/__init__.py"))
            .expect("read sdist wheel"),
        "FROM_SDIST_WHEEL = True\n"
    );
    assert_eq!(
        fs::read_to_string(prefix.join("lib/python3.12/site-packages/extra_wheel/__init__.py"))
            .expect("read extra wheel"),
        "EXTRA_WHEEL = True\n"
    );
    for entry in fs::read_dir(&prefix).expect("read prefix dir") {
        let name = entry.expect("dir entry").file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.starts_with(".inflexa-"),
            "leftover temporary staging dir: {name}"
        );
    }

    // Ambiguous compatible prebuilt wheels for a locked sdist fail cleanly before mutating prefix.
    let ambig_custom = work.path().join("ambig-custom");
    let _ = build_wheel_archive(
        &ambig_custom,
        &WheelFixtureSpec {
            name: "my-sdist".to_string(),
            version: "1.2.3".to_string(),
            tag: "py2.py3-none-any".to_string(),
            files: vec![("my_sdist/__init__.py".to_string(), b"A = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let _ = build_wheel_archive(
        &ambig_custom,
        &WheelFixtureSpec {
            name: "my-sdist".to_string(),
            version: "1.2.3".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("my_sdist/__init__.py".to_string(), b"B = 2\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let ambig_prefix = work.path().join("ambig-prefix");
    let ambig_lock = work.path().join("ambig.lock");
    write_lockfile(
        &ambig_lock,
        subdir,
        &[("default", vec![py_rec.clone()], vec![locked_sdist])],
    );
    let out_ambig = run_materialize_offline(
        &[
            "--lock",
            ambig_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            ambig_custom.to_str().expect("utf8"),
            "--prefix",
            ambig_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_ambig.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out_ambig.stderr);
    assert!(stderr.contains("ambiguous"), "got: {stderr}");
    assert!(stderr.contains("my-sdist"), "got: {stderr}");
    assert!(
        !ambig_prefix.exists(),
        "ambiguous wheel must fail before creating prefix"
    );

    // Custom conda archive with a conflicting version for a locked package fails cleanly.
    let conflict_custom = work.path().join("conflict-custom");
    let _ = build_conda_archive(
        &conflict_custom,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.11.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.11".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let conflict_prefix = work.path().join("conflict-prefix");
    let conflict_lock = work.path().join("conflict.lock");
    write_lockfile(
        &conflict_lock,
        subdir,
        &[("default", vec![py_rec], Vec::new())],
    );
    let out_conflict = run_materialize_offline(
        &[
            "--lock",
            conflict_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            conflict_custom.to_str().expect("utf8"),
            "--prefix",
            conflict_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_conflict.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out_conflict.stderr);
    assert!(stderr.contains("conflicts"), "got: {stderr}");
    assert!(stderr.contains("python"), "got: {stderr}");
    assert!(!conflict_prefix.exists());
}

#[test]
fn scenario_python_pth_execution_through_site_addsitedir_without_pythonpath() {
    let subdir = host_subdir();
    let (py_maj, py_min) = host_python_version();
    let py_ver = format!("{py_maj}.{py_min}.0");
    let sp_rel = format!("lib/python{py_maj}.{py_min}/site-packages");

    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("pkg-cache");
    let custom_pkgs = work.path().join("custom-pkgs");
    let lock_path = work.path().join("project.lock");
    fs::create_dir_all(&custom_pkgs).expect("create custom-pkgs");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: py_ver,
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: format!("lib/python{py_maj}.{py_min}/_placeholder.txt"),
                content: b"ok\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &source_cache, &py_rec);

    // Noarch conda package providing a `.pth` file with BOTH a relative path entry and an
    // `import ...` statement, plus the target module in that relative directory.
    let (pth_arc, pth_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "pth-provider".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![
                FixtureFileSpec::Regular {
                    rel_path: "site-packages/inflexa_cached.pth".to_string(),
                    content:
                        b"extra_cached_dir\nimport builtins; builtins._INFLEXA_CACHED_PTH = 'ran'\n"
                            .to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "site-packages/extra_cached_dir/cached_pth_mod.py".to_string(),
                    content: b"GREETING = 'hello-from-cached-pth'\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
            ],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&pth_arc, &source_cache, &pth_rec);

    // Custom `.conda` package also providing a `.pth` file.
    let _ = build_conda_archive(
        &custom_pkgs,
        &CondaFixtureSpec {
            name: "custom-pth".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![
                FixtureFileSpec::Regular {
                    rel_path: "site-packages/inflexa_custom.pth".to_string(),
                    content:
                        b"extra_custom_dir\nimport builtins; builtins._INFLEXA_CUSTOM_PTH = 'ran'\n"
                            .to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "site-packages/extra_custom_dir/custom_pth_mod.py".to_string(),
                    content: b"ANSWER = 13\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
            ],
            entry_points: Vec::new(),
        },
    );

    write_lockfile(
        &lock_path,
        subdir,
        &[("default", vec![py_rec, pth_rec], Vec::new())],
    );

    // Test 1: single-filesystem materialization.
    let prefix_same = work.path().join("prefix-same");
    let out_same = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            source_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            custom_pkgs.to_str().expect("utf8"),
            "--prefix",
            prefix_same.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_same.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_same.stderr)
    );
    verify_python_pth_execution(&prefix_same, &sp_rel);

    // Test 2: cross-filesystem read-only cache materialization (symlinked `.pth` files!).
    let xfs_cache = CrossFsReadOnlyCache::from_populated_dir(&source_cache, work.path());
    let prefix_xfs = work.path().join("prefix-xfs");
    let out_xfs = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            xfs_cache.path().to_str().expect("utf8"),
            "--custom-pkgs",
            custom_pkgs.to_str().expect("utf8"),
            "--prefix",
            prefix_xfs.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_xfs.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_xfs.stderr)
    );
    assert!(
        fs::symlink_metadata(prefix_xfs.join(&sp_rel).join("inflexa_cached.pth"))
            .expect("lstat symlinked pth")
            .file_type()
            .is_symlink(),
        "cross-FS .pth file must be a symlink into pkg-cache"
    );
    verify_python_pth_execution(&prefix_xfs, &sp_rel);
}

fn verify_python_pth_execution(prefix: &Path, sp_rel: &str) {
    let sp = prefix.join(sp_rel);

    // (a) Verify explicit `site.addsitedir` with `PYTHONPATH` unset executes both relative path
    // lines and `import ...` lines on materialized `.pth` files.
    let probe = Command::new("python3")
        .args([
            "-S",
            "-c",
            r#"
import builtins, os, site, sys
assert "PYTHONPATH" not in os.environ
site.addsitedir(sys.argv[1])
assert getattr(builtins, "_INFLEXA_CACHED_PTH", None) == "ran"
assert getattr(builtins, "_INFLEXA_CUSTOM_PTH", None) == "ran"
import cached_pth_mod, custom_pth_mod
assert cached_pth_mod.GREETING == "hello-from-cached-pth"
assert custom_pth_mod.ANSWER == 13
print("PTH_ADDSITEDIR_OK")
"#,
        ])
        .arg(&sp)
        .env_remove("PYTHONPATH")
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run python3 site.addsitedir test");
    assert!(
        probe.status.success(),
        "python3 addsitedir failed: stdout={} stderr={}",
        String::from_utf8_lossy(&probe.stdout),
        String::from_utf8_lossy(&probe.stderr)
    );
    assert!(String::from_utf8_lossy(&probe.stdout).contains("PTH_ADDSITEDIR_OK"));

    // (b) Verify Python startup automatically executes `.pth` files from the prefix's native
    // site-packages via `site.main()` -> `site.addsitedir()` with zero `PYTHONPATH`.
    let host_py = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .expect("locate host python3");
    let host_py_path = PathBuf::from(String::from_utf8_lossy(&host_py.stdout).trim());
    let host_py_bin_dir = host_py_path.parent().expect("python3 parent dir");
    fs::create_dir_all(prefix.join("bin")).expect("create prefix bin");
    let local_py = prefix.join("bin/python-probe");
    if fs::symlink_metadata(&local_py).is_ok() {
        fs::remove_file(&local_py).expect("remove old probe link");
    }
    symlink(&host_py_path, &local_py).expect("symlink host python3 for startup probe");
    fs::write(
        prefix.join("pyvenv.cfg"),
        format!(
            "home = {}\ninclude-system-site-packages = false\n",
            host_py_bin_dir.display()
        ),
    )
    .expect("write pyvenv.cfg for startup probe");

    let startup = Command::new(&local_py)
        .args([
            "-c",
            r#"
import builtins, os
assert "PYTHONPATH" not in os.environ
assert getattr(builtins, "_INFLEXA_CACHED_PTH", None) == "ran"
assert getattr(builtins, "_INFLEXA_CUSTOM_PTH", None) == "ran"
import cached_pth_mod, custom_pth_mod
assert cached_pth_mod.GREETING == "hello-from-cached-pth"
assert custom_pth_mod.ANSWER == 13
print("PTH_STARTUP_OK")
"#,
        ])
        .env_remove("PYTHONPATH")
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run prefix python startup test");
    assert!(
        startup.status.success(),
        "python startup .pth test failed: stdout={} stderr={}",
        String::from_utf8_lossy(&startup.stdout),
        String::from_utf8_lossy(&startup.stderr)
    );
    assert!(String::from_utf8_lossy(&startup.stdout).contains("PTH_STARTUP_OK"));
}

#[test]
fn scenario_absent_and_incomplete_cache_packages_fail_without_mutating_prefix() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create empty pkg-cache");

    let (arc, rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "missing-pkg".to_string(),
            version: "3.4.5".to_string(),
            build: "h1234_0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/missing".to_string(),
                content: b"hi\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let lock_path = work.path().join("project.lock");
    write_lockfile(
        &lock_path,
        subdir,
        &[("default", vec![rec.clone()], Vec::new())],
    );

    // 1. Absent conda package fails with EXIT_ERROR naming exact package and leaves prefix uncreated.
    let prefix_absent = work.path().join("prefix-absent");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix_absent.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing-pkg-3.4.5-h1234_0"),
        "error must name absent conda package: {stderr}"
    );
    assert!(
        !prefix_absent.exists(),
        "prefix must not be created when a cache package is absent"
    );

    // 2. Incomplete cache entry (info/index.json and info/paths.json exist, payload file deleted)
    // fails in preflight naming the package and missing payload without mutating prefix.
    let cached_dir = cache_conda_archive(&arc, &pkg_cache, &rec);
    fs::remove_file(cached_dir.join("bin/missing")).expect("remove payload file");
    let prefix_incomplete = work.path().join("prefix-incomplete");
    let out_inc = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix_incomplete.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_inc.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out_inc.stderr);
    assert!(
        stderr.contains("missing-pkg-3.4.5-h1234_0"),
        "got: {stderr}"
    );
    assert!(stderr.contains("bin/missing"), "got: {stderr}");
    assert!(!prefix_incomplete.exists());

    // 3. Absent PyPI package fails naming package name and version without mutating prefix.
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);
    let pypi_lock = work.path().join("pypi-absent.lock");
    write_lockfile(
        &pypi_lock,
        subdir,
        &[(
            "default",
            vec![py_rec],
            vec![pypi_lock_entry(
                "ghost-pkg",
                "9.8.7",
                "ghost_pkg-9.8.7-py3-none-any.whl",
            )],
        )],
    );
    let prefix_pypi_absent = work.path().join("prefix-pypi-absent");
    let out_pypi = run_materialize_offline(
        &[
            "--lock",
            pypi_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix_pypi_absent.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_pypi.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out_pypi.stderr);
    assert!(stderr.contains("ghost-pkg"), "got: {stderr}");
    assert!(stderr.contains("9.8.7"), "got: {stderr}");
    assert!(!prefix_pypi_absent.exists());
}

#[test]
fn scenario_reused_prefix_reconciles_obsolete_conda_packages_and_wheels() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let prefix = work.path().join("reused-prefix");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    let (a_arc, a_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "pkg-a".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/pkg_a.txt".to_string(),
                content: b"a\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&a_arc, &pkg_cache, &a_rec);

    let (b_arc, b_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "pkg-b".to_string(),
            version: "2.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/pkg_b.txt".to_string(),
                content: b"b\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&b_arc, &pkg_cache, &b_rec);

    let (w_old_path, w_old_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "wheel-old".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("wheel_old/__init__.py".to_string(), b"OLD = 1\n".to_vec())],
            console_scripts: vec![("old-cli".to_string(), "wheel_old:main".to_string())],
        },
    );
    cache_wheel_archive(
        &w_old_path,
        &pkg_cache.join(w_old_name.strip_suffix(".whl").expect(".whl")),
    );

    let (w_keep_path, w_keep_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "wheel-keep".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("wheel_keep/__init__.py".to_string(), b"KEEP = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &w_keep_path,
        &pkg_cache.join(w_keep_name.strip_suffix(".whl").expect(".whl")),
    );

    let (w_new_path, w_new_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "wheel-new".to_string(),
            version: "2.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("wheel_new/__init__.py".to_string(), b"NEW = 2\n".to_vec())],
            console_scripts: vec![("new-cli".to_string(), "wheel_new:main".to_string())],
        },
    );
    cache_wheel_archive(
        &w_new_path,
        &pkg_cache.join(w_new_name.strip_suffix(".whl").expect(".whl")),
    );

    let lock_v1 = work.path().join("v1.lock");
    write_lockfile(
        &lock_v1,
        subdir,
        &[(
            "default",
            vec![py_rec.clone(), a_rec],
            vec![
                pypi_lock_entry("wheel-old", "1.0.0", &w_old_name),
                pypi_lock_entry("wheel-keep", "1.0.0", &w_keep_name),
            ],
        )],
    );
    let out1 = run_materialize_offline(
        &[
            "--lock",
            lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out1.status.code(), Some(i32::from(EXIT_OK)));
    assert!(prefix.join("share/pkg_a.txt").is_file());
    assert!(
        prefix
            .join("lib/python3.12/site-packages/wheel_old/__init__.py")
            .is_file()
    );
    assert!(prefix.join("bin/old-cli").is_file());

    // Re-materialize with v2 removing pkg-a and wheel-old, adding pkg-b and wheel-new.
    let lock_v2 = work.path().join("v2.lock");
    write_lockfile(
        &lock_v2,
        subdir,
        &[(
            "default",
            vec![py_rec, b_rec],
            vec![
                pypi_lock_entry("wheel-keep", "1.0.0", &w_keep_name),
                pypi_lock_entry("wheel-new", "2.0.0", &w_new_name),
            ],
        )],
    );
    let out2 = run_materialize_offline(
        &[
            "--lock",
            lock_v2.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out2.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );

    assert!(!prefix.join("share/pkg_a.txt").exists());
    assert!(!prefix.join("conda-meta/pkg-a-1.0.0-0.json").exists());
    assert!(
        !prefix
            .join("lib/python3.12/site-packages/wheel_old")
            .exists()
    );
    assert!(!prefix.join("bin/old-cli").exists());

    assert!(prefix.join("share/pkg_b.txt").is_file());
    assert!(
        prefix
            .join("lib/python3.12/site-packages/wheel_keep/__init__.py")
            .is_file()
    );
    assert!(
        prefix
            .join("lib/python3.12/site-packages/wheel_new/__init__.py")
            .is_file()
    );
    assert!(prefix.join("bin/new-cli").is_file());
}

#[test]
fn scenario_lockfile_validation_and_tools_isolation_errors() {
    let subdir = host_subdir();
    let other_subdir = if subdir == Subdir::Linux64 {
        Subdir::LinuxAarch64
    } else {
        Subdir::Linux64
    };
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");

    let (r_arc, r_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "r-base".to_string(),
            version: "4.6.2".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/R".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&r_arc, &pkg_cache, &r_rec);

    // 1. Missing environment in lockfile -> EXIT_USAGE (2).
    let lock_default_only = work.path().join("default-only.lock");
    write_lockfile(
        &lock_default_only,
        subdir,
        &[("default", vec![r_rec.clone()], Vec::new())],
    );
    let prefix_missing_env = work.path().join("prefix-missing-env");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_default_only.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "tools",
            "--prefix",
            prefix_missing_env.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(String::from_utf8_lossy(&out.stderr).contains("tools"));
    assert!(!prefix_missing_env.exists());

    // 2. Missing platform in lockfile -> EXIT_USAGE (2).
    let prefix_missing_plat = work.path().join("prefix-missing-plat");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_default_only.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--platform",
            other_subdir.as_str(),
            "--prefix",
            prefix_missing_plat.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(String::from_utf8_lossy(&out.stderr).contains(other_subdir.as_str()));
    assert!(!prefix_missing_plat.exists());

    // 3. `tools` containing forbidden R package -> EXIT_USAGE (2).
    let lock_bad_tools_r = work.path().join("bad-tools-r.lock");
    write_lockfile(
        &lock_bad_tools_r,
        subdir,
        &[("tools", vec![r_rec], Vec::new())],
    );
    let prefix_bad_tools = work.path().join("prefix-bad-tools");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_bad_tools_r.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "tools",
            "--prefix",
            prefix_bad_tools.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("forbidden"), "got: {stderr}");
    assert!(stderr.contains("r-base"), "got: {stderr}");
    assert!(!prefix_bad_tools.exists());

    // 4. `tools` containing PyPI package -> EXIT_USAGE (2).
    let lock_bad_tools_pypi = work.path().join("bad-tools-pypi.lock");
    write_lockfile(
        &lock_bad_tools_pypi,
        subdir,
        &[(
            "tools",
            Vec::new(),
            vec![pypi_lock_entry(
                "numpy",
                "2.0.0",
                "numpy-2.0.0-py3-none-any.whl",
            )],
        )],
    );
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_bad_tools_pypi.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--env",
            "tools",
            "--prefix",
            prefix_bad_tools.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("PyPI"), "got: {stderr}");
    assert!(stderr.contains("numpy"), "got: {stderr}");
    assert!(!prefix_bad_tools.exists());

    // 5. `noarch: python` package without a `python` conda package fails cleanly before prefix creation.
    let (noarch_arc, noarch_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "orphan-noarch".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "site-packages/orphan/__init__.py".to_string(),
                content: b"X = 1\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&noarch_arc, &pkg_cache, &noarch_rec);
    let lock_no_py = work.path().join("no-py.lock");
    write_lockfile(
        &lock_no_py,
        subdir,
        &[("default", vec![noarch_rec.clone()], Vec::new())],
    );
    let prefix_no_py = work.path().join("prefix-no-py");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_no_py.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix_no_py.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(String::from_utf8_lossy(&out.stderr).contains("python"));
    assert!(!prefix_no_py.exists());

    // 6. Spec scenario "Lockfile python_site_packages_path away from the native directory fails
    //    before the prefix exists": a redirected value, the free-threaded value, and a version
    //    without numeric major.minor each fail with EXIT_USAGE (2), name the package, and leave
    //    the prefix absent.
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);
    let (odd_arc, odd_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.13a".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.13".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&odd_arc, &pkg_cache, &odd_rec);
    let cases: [(&str, RepoDataRecord, &str, &[&str]); 3] = [
        (
            "redirect",
            py_rec.clone(),
            "conda-meta",
            &[
                "conda package `python` sets `python_site_packages_path` to `conda-meta`",
                "`lib/python3.12/site-packages`",
            ],
        ),
        (
            "free-threaded",
            py_rec.clone(),
            "lib/python3.12t/site-packages",
            &[
                "conda package `python` sets `python_site_packages_path` to `lib/python3.12t/site-packages`",
                "`lib/python3.12/site-packages`",
            ],
        ),
        (
            "no-minor",
            odd_rec.clone(),
            "lib/python3.13/site-packages",
            &["conda package `python` version `3.13a` has no numeric major.minor"],
        ),
    ];
    for (label, base, field, expected_fragments) in cases {
        let mut redirected = base;
        redirected.package_record.python_site_packages_path = Some(field.to_string());
        let lock = work.path().join(format!("{label}-site.lock"));
        write_lockfile(&lock, subdir, &[("default", vec![redirected], Vec::new())]);
        let prefix = work.path().join(format!("prefix-{label}"));
        let out = run_materialize_offline(
            &[
                "--lock",
                lock.to_str().expect("utf8"),
                "--pkg-cache",
                pkg_cache.to_str().expect("utf8"),
                "--prefix",
                prefix.to_str().expect("utf8"),
            ],
            work.path(),
        );
        assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)), "{label}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        for fragment in expected_fragments {
            assert!(stderr.contains(fragment), "{label}: got: {stderr}");
        }
        assert!(!prefix.exists(), "{label}");
    }

    // 7. Spec scenario "Lockfile python_site_packages_path equal to the native directory installs
    //    normally": the conda-forge value is accepted, and `noarch: python` files land in the
    //    native `site-packages`.
    let mut native_py_rec = py_rec.clone();
    native_py_rec.package_record.python_site_packages_path =
        Some("lib/python3.12/site-packages".to_string());
    let (native_whl, native_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "native-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "native_wheel/__init__.py".to_string(),
                b"NATIVE = 1\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &native_whl,
        &pkg_cache.join(native_whl_name.strip_suffix(".whl").expect(".whl")),
    );
    let lock_native = work.path().join("native-site.lock");
    write_lockfile(
        &lock_native,
        subdir,
        &[(
            "default",
            vec![native_py_rec, noarch_rec.clone()],
            vec![pypi_lock_entry("native-wheel", "1.0.0", &native_whl_name)],
        )],
    );
    let prefix_native = work.path().join("prefix-native");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_native.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix_native.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        prefix_native
            .join("lib/python3.12/site-packages/orphan/__init__.py")
            .is_file()
    );
    assert!(
        prefix_native
            .join("lib/python3.12/site-packages/native_wheel/__init__.py")
            .is_file()
    );
    assert!(
        prefix_native
            .join("lib/python3.12/site-packages/native_wheel-1.0.0.dist-info/RECORD")
            .is_file()
    );
}

#[test]
fn scenario_relative_prefix_normalization_and_re_materialization() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let custom_pkgs = work.path().join("custom-pkgs");
    fs::create_dir_all(&custom_pkgs).expect("create custom-pkgs");
    fs::create_dir_all(work.path().join("sub")).expect("create sub dir");

    let placeholder = "/opt/inflexa_rel_placeholder";
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: format!("#!/bin/sh\necho {placeholder}\n").into_bytes(),
                executable: true,
                placeholder: Some((placeholder.to_string(), FileMode::Text)),
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    let (whl_path, whl_name) = build_wheel_archive(
        &custom_pkgs,
        &WheelFixtureSpec {
            name: "rel-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("rel_wheel/__init__.py".to_string(), b"REL = 1\n".to_vec())],
            console_scripts: vec![("rel-cli".to_string(), "rel_wheel:main".to_string())],
        },
    );
    let whl_sha = compute_file_digest::<Sha256>(&whl_path).expect("wheel sha256");

    let lock_v1 = work.path().join("v1.lock");
    write_lockfile(
        &lock_v1,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry_with_hash(
                "rel-wheel",
                "1.0.0",
                &whl_name,
                PackageHashes::from_hashes(None, Some(whl_sha)),
            )],
        )],
    );

    // Pass a relative, unnormalized `--prefix` (`./sub/../rel-prefix`) with a custom wheel.
    let out1 = run_materialize_offline(
        &[
            "--lock",
            lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            custom_pkgs.to_str().expect("utf8"),
            "--prefix",
            "./sub/../rel-prefix",
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );

    let resolved_prefix = work.path().join("rel-prefix");
    let patched = fs::read_to_string(resolved_prefix.join("bin/python3.12")).expect("read bin");
    assert!(
        !patched.contains("./sub") && !patched.contains(".."),
        "patched placeholder must use normalized absolute prefix, got: {patched}"
    );
    assert!(
        patched.contains("rel-prefix"),
        "patched placeholder missing target prefix: {patched}"
    );
    assert!(
        resolved_prefix
            .join("lib/python3.12/site-packages/rel_wheel/__init__.py")
            .is_file()
    );
    assert!(resolved_prefix.join("bin/rel-cli").is_file());

    // Re-materialize the same relative prefix removing the wheel: old wheel & script MUST vanish.
    let lock_v2 = work.path().join("v2.lock");
    write_lockfile(
        &lock_v2,
        subdir,
        &[("default", vec![py_rec.clone()], Vec::new())],
    );
    let out2 = run_materialize_offline(
        &[
            "--lock",
            lock_v2.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            "./sub/../rel-prefix",
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out2.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert!(
        !resolved_prefix
            .join("lib/python3.12/site-packages/rel_wheel")
            .exists(),
        "obsolete wheel must be uninstalled when --prefix is relative"
    );
    assert!(
        !resolved_prefix.join("bin/rel-cli").exists(),
        "obsolete console script must be uninstalled when --prefix is relative"
    );

    // Shell-quote metacharacter in `--prefix` is rejected when Python packages/entry points exist.
    let bad_quote_prefix = work.path().join("bad\"prefix");
    let out_quote = run_materialize_offline(
        &[
            "--lock",
            lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            custom_pkgs.to_str().expect("utf8"),
            "--prefix",
            bad_quote_prefix.to_str().expect("utf8"),
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(out_quote.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(!bad_quote_prefix.exists());
}

#[test]
fn scenario_pypi_wheel_tag_filtering_digest_checks_and_preflight() {
    let subdir = host_subdir();
    let wrong_arch_tag = if subdir == Subdir::Linux64 {
        "cp312-cp312-manylinux_2_17_aarch64"
    } else if subdir == Subdir::LinuxAarch64 || subdir == Subdir::OsxArm64 {
        "cp312-cp312-manylinux_2_17_x86_64"
    } else {
        "cp312-cp312-manylinux_2_17_aarch64"
    };

    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    // Populate a baseline prefix (including a managed PyPI wheel) to assert preflight errors
    // leave existing prefixes and previously materialized wheels untouched (KT2-6).
    let (base_whl, base_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "baseline-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "baseline_wheel/__init__.py".to_string(),
                b"BASELINE = 1\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &base_whl,
        &pkg_cache.join(base_whl_name.strip_suffix(".whl").expect(".whl")),
    );
    let existing_prefix = work.path().join("existing-prefix");
    let base_lock = work.path().join("base.lock");
    write_lockfile(
        &base_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry("baseline-wheel", "1.0.0", &base_whl_name)],
        )],
    );
    let out_base = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_base.status.code(), Some(i32::from(EXIT_OK)));
    let sentinel = existing_prefix.join("sentinel.keep");
    fs::write(&sentinel, b"must-stay").expect("write sentinel");
    let baseline_wheel_mod =
        existing_prefix.join("lib/python3.12/site-packages/baseline_wheel/__init__.py");
    assert!(baseline_wheel_mod.is_file());

    // 1. Unrelated corrupt wheel directory in pkg-cache MUST NOT break fallback sdist resolution:
    //    (a) direct probe via `pkg-cache/<name>-<version>/`, AND
    //    (b) full scan via `scan_cached_wheel_dirs` for a tag-suffixed wheel dir (KT-7 + KT2-5).
    let corrupt_other = pkg_cache.join("corrupt-other-0.1.0");
    fs::create_dir_all(corrupt_other.join("corrupt_other-0.1.0.dist-info"))
        .expect("create corrupt dir");
    fs::write(
        corrupt_other.join("corrupt_other-0.1.0.dist-info/METADATA"),
        b"not valid metadata at all\n",
    )
    .expect("write bad metadata");
    fs::write(
        corrupt_other.join("corrupt_other-0.1.0.dist-info/WHEEL"),
        b"Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    )
    .expect("write wheel");
    fs::write(
        corrupt_other.join("corrupt_other-0.1.0.dist-info/RECORD"),
        b"",
    )
    .expect("write record");

    let (sdist_whl, _) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "cached-sdist".to_string(),
            version: "1.5.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("cached_sdist/__init__.py".to_string(), b"OK = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(&sdist_whl, &pkg_cache.join("cached-sdist-1.5.0"));

    // Stored under a tag-suffixed stem so direct-probe `<name>-<version>` misses and
    // `scan_cached_wheel_dirs` must traverse `pkg-cache/` past `corrupt-other-0.1.0` (KT2-5).
    let (scanned_sdist_whl, scanned_sdist_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "scanned-sdist".to_string(),
            version: "1.5.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "scanned_sdist/__init__.py".to_string(),
                b"SCANNED = 1\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &scanned_sdist_whl,
        &pkg_cache.join(scanned_sdist_name.strip_suffix(".whl").expect(".whl")),
    );

    let sdist_lock = work.path().join("sdist-cached.lock");
    write_lockfile(
        &sdist_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![
                pypi_lock_entry("cached-sdist", "1.5.0", "cached_sdist-1.5.0.tar.gz"),
                pypi_lock_entry("scanned-sdist", "1.5.0", "scanned_sdist-1.5.0.tar.gz"),
            ],
        )],
    );
    let sdist_prefix = work.path().join("sdist-prefix");
    let out_sdist = run_materialize_offline(
        &[
            "--lock",
            sdist_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            sdist_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_sdist.status.code(),
        Some(i32::from(EXIT_OK)),
        "unrelated corrupt cache dir must not abort valid fallback wheel resolution; stderr: {}",
        String::from_utf8_lossy(&out_sdist.stderr)
    );
    assert!(
        sdist_prefix
            .join("lib/python3.12/site-packages/cached_sdist/__init__.py")
            .is_file()
    );
    assert!(
        sdist_prefix
            .join("lib/python3.12/site-packages/scanned_sdist/__init__.py")
            .is_file()
    );

    // 2. Wrong-architecture / wrong-ABI wheel MUST be rejected rather than silently installed (KT-2).
    let (wrong_arch_whl, _) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "native-mod".to_string(),
            version: "2.0.0".to_string(),
            tag: wrong_arch_tag.to_string(),
            files: vec![("native_mod/__init__.py".to_string(), b"BAD = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &wrong_arch_whl,
        &pkg_cache.join(format!("native_mod-2.0.0-{wrong_arch_tag}")),
    );
    let wrong_tag_lock = work.path().join("wrong-tag.lock");
    write_lockfile(
        &wrong_tag_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry(
                "native-mod",
                "2.0.0",
                "native_mod-2.0.0-py3-none-any.whl",
            )],
        )],
    );
    let out_wrong_tag = run_materialize_offline(
        &[
            "--lock",
            wrong_tag_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_wrong_tag.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "wrong-arch wheel must be rejected, stdout: {}",
        String::from_utf8_lossy(&out_wrong_tag.stdout)
    );
    let wrong_tag_stderr = String::from_utf8_lossy(&out_wrong_tag.stderr);
    assert!(
        wrong_tag_stderr.contains("native-mod") && wrong_tag_stderr.contains("compatible"),
        "expected native-mod incompatibility error (not corrupt-other), got: {wrong_tag_stderr}"
    );
    assert!(!wrong_tag_stderr.contains("corrupt-other"));
    assert!(baseline_wheel_mod.is_file());
    assert!(
        !existing_prefix
            .join("lib/python3.12/site-packages/native_mod")
            .exists()
    );

    // 3. Locked custom `.whl` digest mismatch is rejected before mutating prefix (F3).
    let digest_custom = work.path().join("digest-custom");
    let (digest_whl, digest_whl_name) = build_wheel_archive(
        &digest_custom,
        &WheelFixtureSpec {
            name: "digest-pkg".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("digest_pkg/__init__.py".to_string(), b"V = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let _ = digest_whl;
    let bogus_sha =
        rattler_digest::parse_digest_from_hex::<Sha256>(&"0".repeat(64)).expect("valid hex sha256");
    let digest_lock = work.path().join("digest-bad.lock");
    write_lockfile(
        &digest_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry_with_hash(
                "digest-pkg",
                "1.0.0",
                &digest_whl_name,
                PackageHashes::from_hashes(None, Some(bogus_sha)),
            )],
        )],
    );
    let out_digest = run_materialize_offline(
        &[
            "--lock",
            digest_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            digest_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_digest.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_digest.stderr).contains("digest")
            || String::from_utf8_lossy(&out_digest.stderr).contains("sha256"),
        "got: {}",
        String::from_utf8_lossy(&out_digest.stderr)
    );

    // 4. Locked custom `.conda` digest mismatch is rejected before mutating prefix (F3).
    let conda_digest_custom = work.path().join("conda-digest-custom");
    let (_tamper_arc, mut tamper_rec) = build_conda_archive(
        &conda_digest_custom,
        &CondaFixtureSpec {
            name: "tampered-conda".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/tampered.txt".to_string(),
                content: b"orig\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    tamper_rec.package_record.sha256 = Some(bogus_sha);
    let conda_digest_lock = work.path().join("conda-digest-bad.lock");
    write_lockfile(
        &conda_digest_lock,
        subdir,
        &[("default", vec![py_rec.clone(), tamper_rec], Vec::new())],
    );
    let out_conda_digest = run_materialize_offline(
        &[
            "--lock",
            conda_digest_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            conda_digest_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_conda_digest.status.code(), Some(i32::from(EXIT_ERROR)));
    let conda_digest_stderr = String::from_utf8_lossy(&out_conda_digest.stderr);
    assert!(
        conda_digest_stderr.contains("tampered-conda") && conda_digest_stderr.contains("sha256"),
        "expected sha256 mismatch for tampered-conda, got: {conda_digest_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());
    assert!(
        !existing_prefix.join("share/tampered.txt").exists(),
        "tampered custom conda archive must not be installed"
    );

    // 5. Incomplete cached wheel (payload missing from RECORD) fails in preflight without
    //    mutating an already-populated prefix (KT-6 + KT-8).
    let (inc_whl, inc_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "incomplete-whl".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "incomplete_whl/__init__.py".to_string(),
                b"MISSING = 1\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );
    let inc_dir = pkg_cache.join(inc_whl_name.strip_suffix(".whl").expect(".whl"));
    cache_wheel_archive(&inc_whl, &inc_dir);
    fs::remove_file(inc_dir.join("incomplete_whl/__init__.py")).expect("delete payload");
    let inc_lock = work.path().join("incomplete-whl.lock");
    write_lockfile(
        &inc_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry("incomplete-whl", "1.0.0", &inc_whl_name)],
        )],
    );
    let out_inc = run_materialize_offline(
        &[
            "--lock",
            inc_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_inc.status.code(), Some(i32::from(EXIT_ERROR)));
    let inc_stderr = String::from_utf8_lossy(&out_inc.stderr);
    assert!(
        inc_stderr.contains("incomplete-whl") && inc_stderr.contains("incomplete_whl/__init__.py"),
        "expected missing payload error for incomplete-whl, got: {inc_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());
    assert_eq!(
        fs::read_to_string(&sentinel).expect("sentinel intact"),
        "must-stay"
    );

    // 6. Corrupt custom `.whl` fails in preflight without mutating existing prefix (KT-6).
    let bad_zip_custom = work.path().join("bad-zip-custom");
    fs::create_dir_all(&bad_zip_custom).expect("create bad-zip-custom");
    fs::write(
        bad_zip_custom.join("corrupt_zip-1.0.0-py3-none-any.whl"),
        b"not a zip file",
    )
    .expect("write bad zip");
    let out_bad_zip = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            bad_zip_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_zip.status.code(), Some(i32::from(EXIT_ERROR)));
    let bad_zip_stderr = String::from_utf8_lossy(&out_bad_zip.stderr);
    assert!(
        bad_zip_stderr.contains("corrupt_zip") && bad_zip_stderr.contains("zip"),
        "expected zip error for corrupt_zip, got: {bad_zip_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());
    assert!(existing_prefix.join("bin/python3.12").is_file());

    // 7. Custom `.whl` with `.data/data/conda-meta/forged.json` is rejected (F4).
    let poison_data_custom = work.path().join("poison-data-custom");
    let _ = build_wheel_archive(
        &poison_data_custom,
        &WheelFixtureSpec {
            name: "poison-data".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                ("poison_data/__init__.py".to_string(), b"X = 1\n".to_vec()),
                (
                    "poison_data-1.0.0.data/data/conda-meta/forged.json".to_string(),
                    b"{}\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    let out_poison = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            poison_data_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_poison.status.code(), Some(i32::from(EXIT_ERROR)));
    let poison_stderr = String::from_utf8_lossy(&out_poison.stderr);
    assert!(
        poison_stderr.contains("conda-meta"),
        "expected forbidden conda-meta error, got: {poison_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());
    assert!(!existing_prefix.join("conda-meta/forged.json").exists());

    // 7b. Mismatched wheel-named cache directory fails in preflight without mutating prefix (KT2-3).
    let (mismatch_whl, _) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "actual-name".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("actual_name/__init__.py".to_string(), b"A = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let mismatch_cache = work.path().join("mismatch-whl-cache");
    cache_conda_archive(&py_arc, &mismatch_cache, &py_rec);
    cache_wheel_archive(
        &mismatch_whl,
        &mismatch_cache.join("wrong_name-1.0.0-py3-none-any"),
    );
    let mismatch_lock = work.path().join("mismatch-whl.lock");
    write_lockfile(
        &mismatch_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry(
                "actual-name",
                "1.0.0",
                "actual_name-1.0.0.tar.gz",
            )],
        )],
    );
    let out_mismatch = run_materialize_offline(
        &[
            "--lock",
            mismatch_lock.to_str().expect("utf8"),
            "--pkg-cache",
            mismatch_cache.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_mismatch.status.code(), Some(i32::from(EXIT_ERROR)));
    let mismatch_stderr = String::from_utf8_lossy(&out_mismatch.stderr);
    assert!(
        mismatch_stderr.contains("actual-name"),
        "expected actual-name failure, got: {mismatch_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());

    // 7c. Percent-encoded locked `.whl` URL still enforces digest, and malformed `.whl` URL fails
    //     with EXIT_USAGE instead of falling back to sdist mode (F19).
    let pct_lock = work.path().join("pct-digest.lock");
    write_lockfile(
        &pct_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry_with_hash(
                "digest-pkg",
                "1.0.0",
                "digest_pkg-1.0.0%2Dpy3%2Dnone%2Dany.whl",
                PackageHashes::from_hashes(None, Some(bogus_sha)),
            )],
        )],
    );
    let out_pct = run_materialize_offline(
        &[
            "--lock",
            pct_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            digest_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_pct.status.code(), Some(i32::from(EXIT_ERROR)));
    let pct_stderr = String::from_utf8_lossy(&out_pct.stderr);
    assert!(
        pct_stderr.contains("sha256") && pct_stderr.contains("digest"),
        "percent-encoded .whl must still verify pinned digest, got: {pct_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());

    let bad_whl_url_lock = work.path().join("bad-whl-url.lock");
    write_lockfile(
        &bad_whl_url_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry_with_hash(
                "digest-pkg",
                "1.0.0",
                "not-a-wheel.whl",
                PackageHashes::from_hashes(None, Some(bogus_sha)),
            )],
        )],
    );
    let out_bad_whl_url = run_materialize_offline(
        &[
            "--lock",
            bad_whl_url_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            digest_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_whl_url.status.code(), Some(i32::from(EXIT_USAGE)));
    let bad_whl_url_stderr = String::from_utf8_lossy(&out_bad_whl_url.stderr);
    assert!(
        bad_whl_url_stderr.contains("not-a-wheel.whl"),
        "invalid locked .whl filename must fail with EXIT_USAGE, got: {bad_whl_url_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());

    // 7d. Custom `.whl` with unknown `.data/` category or reserved console script fails in
    //     preflight without mutating existing prefix (KT2-8).
    let bad_data_cat_custom = work.path().join("bad-data-cat");
    let _ = build_wheel_archive(
        &bad_data_cat_custom,
        &WheelFixtureSpec {
            name: "bad-data-cat".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                ("bad_data_cat/__init__.py".to_string(), b"X = 1\n".to_vec()),
                (
                    "bad_data_cat-1.0.0.data/bogus/file.txt".to_string(),
                    b"bad\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    let out_bad_cat = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            bad_data_cat_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_cat.status.code(), Some(i32::from(EXIT_ERROR)));
    let bad_cat_stderr = String::from_utf8_lossy(&out_bad_cat.stderr);
    assert!(
        bad_cat_stderr.contains("bogus") && bad_cat_stderr.contains(".data"),
        "expected unknown .data category error, got: {bad_cat_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());

    let reserved_script_custom = work.path().join("reserved-script-whl");
    let _ = build_wheel_archive(
        &reserved_script_custom,
        &WheelFixtureSpec {
            name: "bad-script".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("bad_script/__init__.py".to_string(), b"X = 1\n".to_vec())],
            console_scripts: vec![("python".to_string(), "bad_script:main".to_string())],
        },
    );
    let out_res_script = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            reserved_script_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_res_script.status.code(), Some(i32::from(EXIT_ERROR)));
    let res_script_stderr = String::from_utf8_lossy(&out_res_script.stderr);
    assert!(
        res_script_stderr.contains("reserved") && res_script_stderr.contains("python"),
        "expected reserved script error, got: {res_script_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());

    // 7e. Custom `.whl` with reserved `python` script inherited from `[DEFAULT]` in
    //     `entry_points.txt` fails in preflight without mutating existing prefix (KT3-1).
    let default_ep_custom = work.path().join("default-ep-whl");
    fs::create_dir_all(&default_ep_custom).expect("create default-ep-whl");
    {
        let whl_file =
            fs::File::create(default_ep_custom.join("default_ep-1.0.0-py3-none-any.whl"))
                .expect("create default_ep wheel");
        let mut zip = ZipWriter::new(whl_file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("default_ep/__init__.py", opts)
            .expect("start __init__.py");
        zip.write_all(b"OK = 1\n").expect("write __init__.py");
        zip.start_file("default_ep-1.0.0.dist-info/METADATA", opts)
            .expect("start METADATA");
        zip.write_all(b"Metadata-Version: 2.1\nName: default-ep\nVersion: 1.0.0\n")
            .expect("write METADATA");
        zip.start_file("default_ep-1.0.0.dist-info/WHEEL", opts)
            .expect("start WHEEL");
        zip.write_all(
            b"Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
        )
        .expect("write WHEEL");
        zip.start_file("default_ep-1.0.0.dist-info/entry_points.txt", opts)
            .expect("start entry_points.txt");
        zip.write_all(b"[DEFAULT]\npython = default_ep:main\n[console_scripts]\n")
            .expect("write entry_points.txt");
        zip.start_file("default_ep-1.0.0.dist-info/RECORD", opts)
            .expect("start RECORD");
        zip.write_all(
            b"default_ep/__init__.py,,\ndefault_ep-1.0.0.dist-info/METADATA,,\ndefault_ep-1.0.0.dist-info/WHEEL,,\ndefault_ep-1.0.0.dist-info/entry_points.txt,,\ndefault_ep-1.0.0.dist-info/RECORD,,\n",
        )
        .expect("write RECORD");
        zip.finish().expect("finish default_ep wheel");
    }
    let out_default_ep = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            default_ep_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_default_ep.status.code(), Some(i32::from(EXIT_ERROR)));
    let default_ep_stderr = String::from_utf8_lossy(&out_default_ep.stderr);
    assert!(
        default_ep_stderr.contains("reserved") && default_ep_stderr.contains("python"),
        "expected reserved script error via [DEFAULT] inheritance, got: {default_ep_stderr}"
    );
    assert!(baseline_wheel_mod.is_file());

    // 8. Custom `.whl` with forged `RECORD` targeting `../../../conda-meta/python-3.12.16-0.json`
    //    is healed/rejected so conda-owned files are NEVER deleted on re-materialization (F4).
    let forged_rec_custom = work.path().join("forged-rec-custom");
    fs::create_dir_all(&forged_rec_custom).expect("create forged-rec-custom");
    {
        let whl_file =
            fs::File::create(forged_rec_custom.join("forged_rec-1.0.0-py3-none-any.whl"))
                .expect("create forged wheel");
        let mut zip = ZipWriter::new(whl_file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("forged_rec/__init__.py", opts)
            .expect("start __init__.py");
        zip.write_all(b"OK = 1\n").expect("write __init__.py");
        zip.start_file("unlisted_healed.pth", opts)
            .expect("start unlisted .pth");
        zip.write_all(b"forged_rec\n").expect("write unlisted .pth");
        zip.start_file("forged_rec-1.0.0.dist-info/METADATA", opts)
            .expect("start METADATA");
        zip.write_all(b"Metadata-Version: 2.1\nName: forged-rec\nVersion: 1.0.0\n")
            .expect("write METADATA");
        zip.start_file("forged_rec-1.0.0.dist-info/WHEEL", opts)
            .expect("start WHEEL");
        zip.write_all(
            b"Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
        )
        .expect("write WHEEL");
        zip.start_file("forged_rec-1.0.0.dist-info/RECORD", opts)
            .expect("start RECORD");
        zip.write_all(
            b"forged_rec/__init__.py,,\nforged_rec-1.0.0.dist-info/METADATA,,\nforged_rec-1.0.0.dist-info/WHEEL,,\nforged_rec-1.0.0.dist-info/RECORD,,\n../../../conda-meta/python-3.12.16-0.json,,\n",
        )
        .expect("write RECORD");
        zip.finish().expect("finish forged wheel");
    }
    let forged_prefix = work.path().join("forged-prefix");
    let out_forged = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            forged_rec_custom.to_str().expect("utf8"),
            "--prefix",
            forged_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_forged.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_forged.stderr)
    );
    let healed_record = fs::read_to_string(
        forged_prefix.join("lib/python3.12/site-packages/forged_rec-1.0.0.dist-info/RECORD"),
    )
    .expect("read healed RECORD");
    assert!(
        !healed_record.contains("conda-meta"),
        "validate_and_heal_record must strip forged conda-meta entry: {healed_record}"
    );
    assert!(
        healed_record.contains("unlisted_healed.pth"),
        "validate_and_heal_record must record unlisted .pth file: {healed_record}"
    );
    let out_remat = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            forged_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_remat.status.code(), Some(i32::from(EXIT_OK)));
    assert!(
        forged_prefix
            .join("conda-meta/python-3.12.16-0.json")
            .is_file(),
        "forged wheel RECORD must never delete conda-meta records"
    );
    assert!(
        !forged_prefix
            .join("lib/python3.12/site-packages/unlisted_healed.pth")
            .exists(),
        "healed unlisted .pth file must be removed when wheel is uninstalled"
    );
}

#[test]
fn scenario_reused_prefix_directory_to_file_upgrade_conda_installer_and_unchanged_mode() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![
                FixtureFileSpec::Regular {
                    rel_path: "bin/python3.12".to_string(),
                    content: b"#!/bin/sh\n".to_vec(),
                    executable: true,
                    placeholder: None,
                },
                // Conda-managed `.dist-info` (`INSTALLER = conda`) must NOT be uninstalled by
                // `uninstall_managed_wheels` (KT-8).
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/site-packages/conda_owned-1.0.0.dist-info/INSTALLER"
                        .to_string(),
                    content: b"conda\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/site-packages/conda_owned-1.0.0.dist-info/RECORD"
                        .to_string(),
                    content: b"conda_owned/__init__.py,,\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/site-packages/conda_owned/__init__.py".to_string(),
                    content: b"CONDA = True\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
            ],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    // v1 has a directory `share/switch/leaf.txt`; v2 replaces `share/switch` with a regular file (KT-4).
    let (v1_arc, v1_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "shape".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/switch/leaf.txt".to_string(),
                content: b"inside-dir\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&v1_arc, &pkg_cache, &v1_rec);

    let (v2_arc, v2_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "shape".to_string(),
            version: "2.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/switch".to_string(),
                content: b"now-a-file\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&v2_arc, &pkg_cache, &v2_rec);

    let prefix = work.path().join("upgrade-prefix");
    let lock_v1 = work.path().join("v1.lock");
    write_lockfile(
        &lock_v1,
        subdir,
        &[("default", vec![py_rec.clone(), v1_rec], Vec::new())],
    );

    let out1 = run_materialize_offline(
        &[
            "--lock",
            lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out1.status.code(), Some(i32::from(EXIT_OK)));
    assert!(prefix.join("share/switch/leaf.txt").is_file());

    // No-op re-materialization with zero changes and no PyPI wheels reports `mode: unchanged` (KT-13).
    let out_noop = run_materialize_offline(
        &[
            "--lock",
            lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_noop.status.code(), Some(i32::from(EXIT_OK)));
    let noop_stdout = String::from_utf8_lossy(&out_noop.stdout);
    assert!(
        noop_stdout.contains("mode: unchanged"),
        "expected mode: unchanged on no-op re-materialize, got: {noop_stdout}"
    );

    // Directory-to-file upgrade succeeds because empty dirs are removed between unlink and link (KT-4).
    let lock_v2 = work.path().join("v2.lock");
    write_lockfile(
        &lock_v2,
        subdir,
        &[("default", vec![py_rec, v2_rec], Vec::new())],
    );
    let out2 = run_materialize_offline(
        &[
            "--lock",
            lock_v2.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out2.status.code(),
        Some(i32::from(EXIT_OK)),
        "directory-to-file upgrade failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        fs::read_to_string(prefix.join("share/switch")).expect("read upgraded file"),
        "now-a-file\n"
    );
    assert!(
        prefix
            .join("lib/python3.12/site-packages/conda_owned/__init__.py")
            .is_file(),
        "conda-owned package (INSTALLER = conda) must be preserved"
    );
}

#[test]
fn scenario_duplicate_custom_packages_conflicts_and_subdir_validation() {
    let subdir = host_subdir();
    let other_subdir = if subdir == Subdir::Linux64 {
        Subdir::LinuxAarch64
    } else {
        Subdir::Linux64
    };
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    let base_lock = work.path().join("base.lock");
    write_lockfile(
        &base_lock,
        subdir,
        &[("default", vec![py_rec.clone()], Vec::new())],
    );

    // 1. Nonexistent `--pkg-cache` and `--custom-pkgs` fail with EXIT_ERROR (KT-16).
    let out_no_cache = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            work.path().join("does-not-exist").to_str().expect("utf8"),
            "--prefix",
            work.path().join("p-nocache").to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_no_cache.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_no_cache.stderr).contains("package cache directory"),
        "got: {}",
        String::from_utf8_lossy(&out_no_cache.stderr)
    );
    let out_no_custom = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            work.path().join("no-custom-dir").to_str().expect("utf8"),
            "--prefix",
            work.path().join("p-nocustom").to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_no_custom.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_no_custom.stderr).contains("custom-pkgs directory"),
        "got: {}",
        String::from_utf8_lossy(&out_no_custom.stderr)
    );

    // 2. Duplicate unmatched custom `.conda` archives with same package name fail (KT-5 / F13).
    let dup_conda_dir = work.path().join("dup-conda");
    let _ = build_conda_archive(
        &dup_conda_dir,
        &CondaFixtureSpec {
            name: "dup-pkg".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/dup.txt".to_string(),
                content: b"1\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let _ = build_conda_archive(
        &dup_conda_dir,
        &CondaFixtureSpec {
            name: "dup-pkg".to_string(),
            version: "2.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/dup.txt".to_string(),
                content: b"2\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let dup_conda_prefix = work.path().join("dup-conda-prefix");
    let out_dup_conda = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            dup_conda_dir.to_str().expect("utf8"),
            "--prefix",
            dup_conda_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_dup_conda.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(String::from_utf8_lossy(&out_dup_conda.stderr).contains("dup-pkg"));
    assert!(!dup_conda_prefix.exists());

    // 3. Duplicate unmatched custom `.whl` archives with same normalized name fail (KT-5 / F13).
    let dup_whl_dir = work.path().join("dup-whl");
    let _ = build_wheel_archive(
        &dup_whl_dir,
        &WheelFixtureSpec {
            name: "dup-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("dup_wheel/__init__.py".to_string(), b"A = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let _ = build_wheel_archive(
        &dup_whl_dir,
        &WheelFixtureSpec {
            name: "dup-wheel".to_string(),
            version: "2.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("dup_wheel/__init__.py".to_string(), b"B = 2\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let dup_whl_prefix = work.path().join("dup-whl-prefix");
    let out_dup_whl = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            dup_whl_dir.to_str().expect("utf8"),
            "--prefix",
            dup_whl_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_dup_whl.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(String::from_utf8_lossy(&out_dup_whl.stderr).contains("dup-wheel"));
    assert!(!dup_whl_prefix.exists());

    // 4. Custom `.whl` version conflicting with a locked PyPI package fails (KT-8).
    let conflict_whl_dir = work.path().join("conflict-whl");
    let (ok_whl, ok_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "pin-whl".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("pin_whl/__init__.py".to_string(), b"V = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &ok_whl,
        &pkg_cache.join(ok_whl_name.strip_suffix(".whl").expect(".whl")),
    );
    let _ = build_wheel_archive(
        &conflict_whl_dir,
        &WheelFixtureSpec {
            name: "pin-whl".to_string(),
            version: "2.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("pin_whl/__init__.py".to_string(), b"V = 2\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let conflict_whl_lock = work.path().join("conflict-whl.lock");
    write_lockfile(
        &conflict_whl_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry("pin-whl", "1.0.0", &ok_whl_name)],
        )],
    );
    let conflict_whl_prefix = work.path().join("conflict-whl-prefix");
    let out_cwhl = run_materialize_offline(
        &[
            "--lock",
            conflict_whl_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            conflict_whl_dir.to_str().expect("utf8"),
            "--prefix",
            conflict_whl_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_cwhl.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(String::from_utf8_lossy(&out_cwhl.stderr).contains("conflicts"));
    assert!(!conflict_whl_prefix.exists());

    // 5. Unmatched custom `.conda` with wrong `subdir` fails in preflight (KT-9).
    let wrong_subdir_custom = work.path().join("wrong-subdir-custom");
    let _ = build_conda_archive(
        &wrong_subdir_custom,
        &CondaFixtureSpec {
            name: "wrong-arch-conda".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: other_subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/wrong.txt".to_string(),
                content: b"x\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let wrong_subdir_prefix = work.path().join("wrong-subdir-prefix");
    let out_wrong_sub = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            wrong_subdir_custom.to_str().expect("utf8"),
            "--prefix",
            wrong_subdir_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_wrong_sub.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(String::from_utf8_lossy(&out_wrong_sub.stderr).contains("subdir"));
    assert!(!wrong_subdir_prefix.exists());

    // 5b. Cached conda package with mismatched `index_json.subdir` fails in preflight (KT-9).
    let (bad_cached_arc, mut bad_cached_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "subdir-mismatch".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: other_subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/sm.txt".to_string(),
                content: b"x\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&bad_cached_arc, &pkg_cache, &bad_cached_rec);
    bad_cached_rec.package_record.subdir = subdir.as_str().to_string();
    let bad_cached_lock = work.path().join("bad-cached-subdir.lock");
    write_lockfile(
        &bad_cached_lock,
        subdir,
        &[("default", vec![bad_cached_rec], Vec::new())],
    );
    let bad_cached_prefix = work.path().join("bad-cached-subdir-prefix");
    let out_bad_cached_sub = run_materialize_offline(
        &[
            "--lock",
            bad_cached_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            bad_cached_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_bad_cached_sub.status.code(),
        Some(i32::from(EXIT_ERROR))
    );
    assert!(String::from_utf8_lossy(&out_bad_cached_sub.stderr).contains("subdir"));
    assert!(!bad_cached_prefix.exists());

    // 5c. Cached package with empty lock `subdir` but archive `subdir` of another platform fails
    //     in preflight (KT2-9 / KT3-6).
    let (empty_sub_arc, mut empty_sub_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "empty-subdir".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: other_subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/es.txt".to_string(),
                content: b"x\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&empty_sub_arc, &pkg_cache, &empty_sub_rec);
    empty_sub_rec.package_record.subdir = String::new();
    let empty_sub_lock = work.path().join("empty-subdir.lock");
    write_lockfile(
        &empty_sub_lock,
        subdir,
        &[("default", vec![empty_sub_rec], Vec::new())],
    );
    let empty_sub_prefix = work.path().join("empty-subdir-prefix");
    let out_empty_sub = run_materialize_offline(
        &[
            "--lock",
            empty_sub_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            empty_sub_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_empty_sub.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr: {}",
        String::from_utf8_lossy(&out_empty_sub.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out_empty_sub.stderr)
            .contains("incompatible with target platform"),
        "got: {}",
        String::from_utf8_lossy(&out_empty_sub.stderr)
    );
    assert!(!empty_sub_prefix.exists());

    // 5d. Locked custom `.conda` with `noarch` mismatch between lock and archive fails in
    //     preflight (KT2-9 / KT3-6).
    let noarch_custom = work.path().join("noarch-custom");
    let (noarch_arc, mut noarch_rec) = build_conda_archive(
        &noarch_custom,
        &CondaFixtureSpec {
            name: "noarch-mismatch".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/nm.txt".to_string(),
                content: b"x\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let _ = noarch_arc;
    noarch_rec.package_record.noarch = NoArchType::python();
    let noarch_lock = work.path().join("noarch-mismatch.lock");
    write_lockfile(
        &noarch_lock,
        subdir,
        &[("default", vec![noarch_rec], Vec::new())],
    );
    let noarch_prefix = work.path().join("noarch-mismatch-prefix");
    let out_noarch = run_materialize_offline(
        &[
            "--lock",
            noarch_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            noarch_custom.to_str().expect("utf8"),
            "--prefix",
            noarch_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_noarch.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr: {}",
        String::from_utf8_lossy(&out_noarch.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out_noarch.stderr).contains("noarch mismatch"),
        "got: {}",
        String::from_utf8_lossy(&out_noarch.stderr)
    );
    assert!(!noarch_prefix.exists());

    // 6. Corrupt `info/index.json` and corrupt `info/paths.json` fail in preflight (KT-8).
    let (corrupt_arc, corrupt_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "corrupt-meta".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/ok.txt".to_string(),
                content: b"ok\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let corrupt_cache = work.path().join("corrupt-cache");
    let cdir = cache_conda_archive(&corrupt_arc, &corrupt_cache, &corrupt_rec);
    fs::write(cdir.join("info/paths.json"), b"{not valid json").expect("corrupt paths.json");
    let corrupt_lock = work.path().join("corrupt.lock");
    write_lockfile(
        &corrupt_lock,
        subdir,
        &[("default", vec![corrupt_rec], Vec::new())],
    );
    let corrupt_prefix = work.path().join("corrupt-prefix");
    let out_corrupt_paths = run_materialize_offline(
        &[
            "--lock",
            corrupt_lock.to_str().expect("utf8"),
            "--pkg-cache",
            corrupt_cache.to_str().expect("utf8"),
            "--prefix",
            corrupt_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_corrupt_paths.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_corrupt_paths.stderr).contains("info/paths.json"),
        "got: {}",
        String::from_utf8_lossy(&out_corrupt_paths.stderr)
    );
    assert!(!corrupt_prefix.exists());

    fs::write(cdir.join("info/index.json"), b"{not valid json").expect("corrupt index.json");
    let out_corrupt_idx = run_materialize_offline(
        &[
            "--lock",
            corrupt_lock.to_str().expect("utf8"),
            "--pkg-cache",
            corrupt_cache.to_str().expect("utf8"),
            "--prefix",
            corrupt_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_corrupt_idx.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_corrupt_idx.stderr).contains("info/index.json"),
        "got: {}",
        String::from_utf8_lossy(&out_corrupt_idx.stderr)
    );
    assert!(!corrupt_prefix.exists());
}

#[test]
fn scenario_security_path_traversal_external_symlinks_and_tampered_metadata() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");

    let (base_arc, base_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "safe-base".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/safe.txt".to_string(),
                content: b"safe\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&base_arc, &pkg_cache, &base_rec);
    let base_lock = work.path().join("base.lock");
    write_lockfile(
        &base_lock,
        subdir,
        &[("default", vec![base_rec.clone()], Vec::new())],
    );

    // 1. Custom `.conda` with `conda-meta/forged.json` in `info/paths.json` is rejected (F1).
    let evil_meta_custom = work.path().join("evil-meta-custom");
    let _ = build_conda_archive(
        &evil_meta_custom,
        &CondaFixtureSpec {
            name: "evil-meta".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "conda-meta/forged.json".to_string(),
                content: b"{}\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let p_evil_meta = work.path().join("p-evil-meta");
    let out_evil_meta = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            evil_meta_custom.to_str().expect("utf8"),
            "--prefix",
            p_evil_meta.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_evil_meta.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_evil_meta.stderr).contains("conda-meta"),
        "got: {}",
        String::from_utf8_lossy(&out_evil_meta.stderr)
    );
    assert!(!p_evil_meta.join("conda-meta/forged.json").exists());

    // 2. Cached conda package with escaping SoftLink (`../../../etc/passwd`) is rejected (F2).
    let (esc_arc, esc_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "esc-link".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::SoftLink {
                rel_path: "bin/escape".to_string(),
                target: "../../../etc/passwd".to_string(),
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&esc_arc, &pkg_cache, &esc_rec);
    let esc_lock = work.path().join("esc.lock");
    write_lockfile(&esc_lock, subdir, &[("default", vec![esc_rec], Vec::new())]);
    let p_esc = work.path().join("p-esc");
    let out_esc = run_materialize_offline(
        &[
            "--lock",
            esc_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_esc.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_esc.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_esc.stderr).contains("escapes prefix"),
        "got: {}",
        String::from_utf8_lossy(&out_esc.stderr)
    );

    // 3. Cached conda package with a symlink masquerading as `PathType::HardLink` is rejected (F2).
    let (fake_hl_arc, fake_hl_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "fake-hl".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/leak".to_string(),
                content: b"placeholder\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let fake_hl_dir = cache_conda_archive(&fake_hl_arc, &pkg_cache, &fake_hl_rec);
    fs::remove_file(fake_hl_dir.join("bin/leak")).expect("remove regular file");
    let secret_outside = work.path().join("outside-secret.txt");
    fs::write(&secret_outside, b"TOP_SECRET").expect("write outside secret");
    symlink(&secret_outside, fake_hl_dir.join("bin/leak")).expect("replace with symlink");
    let fake_hl_lock = work.path().join("fake-hl.lock");
    write_lockfile(
        &fake_hl_lock,
        subdir,
        &[("default", vec![fake_hl_rec], Vec::new())],
    );
    let p_fake_hl = work.path().join("p-fake-hl");
    let out_fake_hl = run_materialize_offline(
        &[
            "--lock",
            fake_hl_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_fake_hl.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_fake_hl.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_fake_hl.stderr).contains("not a regular file"),
        "got: {}",
        String::from_utf8_lossy(&out_fake_hl.stderr)
    );
    assert!(!p_fake_hl.exists());

    // 4. Existing prefix with tampered `conda-meta/*.json` listing `../outside-victim.txt` is
    //    rejected before unlinking `outside-victim.txt` (F5).
    let victim = work.path().join("outside-victim.txt");
    fs::write(&victim, b"do-not-delete").expect("write victim");
    let tampered_prefix = work.path().join("tampered-prefix");
    let out_ok = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            tampered_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_ok.status.code(), Some(i32::from(EXIT_OK)));
    let evil_meta_json = tampered_prefix.join("conda-meta/evil-1.0.0-0.json");
    let mut forged_rec = PrefixRecord::from_repodata_record(base_rec.clone(), Vec::new());
    forged_rec.repodata_record.package_record.name = PackageName::new_unchecked("evil");
    forged_rec
        .paths_data
        .paths
        .push(rattler_conda_types::prefix_record::PathsEntry {
            relative_path: PathBuf::from("../outside-victim.txt"),
            original_path: None,
            path_type: rattler_conda_types::prefix_record::PathType::HardLink,
            no_link: false,
            sha256: None,
            sha256_in_prefix: None,
            size_in_bytes: None,
            file_mode: None,
            prefix_placeholder: None,
        });
    forged_rec
        .write_to_path(&evil_meta_json, true)
        .expect("write forged prefix record");
    let out_tampered = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            tampered_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_tampered.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_tampered.stderr).contains("invalid path"),
        "got: {}",
        String::from_utf8_lossy(&out_tampered.stderr)
    );
    assert!(
        victim.is_file(),
        "tampered conda-meta must never unlink files outside --prefix"
    );

    // 5. Lockfile error on unsupported source URL must strip embedded credentials (F12).
    let cred_lock = work.path().join("cred.lock");
    let cred_url = Url::parse("https://alice:super_secret_pw@example.com/pkg.git")
        .expect("valid credentialed url");
    let cred_src = PypiPackageData::Source(Box::new(PypiSourceData {
        name: "bad-src".parse().expect("valid name"),
        location: Verbatim::from(UrlOrPath::Url(cred_url)),
        requires_dist: Vec::new(),
        requires_python: None,
        source_data: Default::default(),
    }));
    write_lockfile(
        &cred_lock,
        subdir,
        &[("default", Vec::new(), vec![cred_src])],
    );
    let out_cred = run_materialize_offline(
        &[
            "--lock",
            cred_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            work.path().join("p-cred").to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_cred.status.code(),
        Some(i32::from(EXIT_USAGE)),
        "stderr: {}",
        String::from_utf8_lossy(&out_cred.stderr)
    );
    let cred_stderr = String::from_utf8_lossy(&out_cred.stderr);
    assert!(
        cred_stderr.contains("unsupported PyPI source entry"),
        "expected unsupported PyPI source entry diagnostic: {cred_stderr}"
    );
    assert!(
        !cred_stderr.contains("super_secret_pw"),
        "error leaked URL password: {cred_stderr}"
    );
    assert!(
        cred_stderr.contains("https://example.com/pkg.git"),
        "redacted URL missing from diagnostic: {cred_stderr}"
    );

    // 6. Custom `.conda` with `../escape.txt` in `info/paths.json` is rejected in preflight (F1).
    let trav_custom = work.path().join("trav-custom");
    fs::create_dir_all(&trav_custom).expect("create trav-custom");
    {
        let staging = TempDir::new().expect("trav staging");
        let root = staging.path();
        fs::create_dir_all(root.join("info")).expect("create info");
        let idx = IndexJson {
            arch: None,
            build: BuildString::new_unchecked("0"),
            build_number: 0,
            constrains: Vec::new(),
            depends: Vec::new(),
            extra_depends: Default::default(),
            features: None,
            flags: Default::default(),
            license: Some("MIT".to_string()),
            license_family: None,
            name: PackageName::new_unchecked("trav-pkg"),
            noarch: NoArchType::none(),
            platform: None,
            purls: None,
            python_site_packages_path: None,
            repodata_revision: None,
            subdir: Some(subdir.as_str().to_string()),
            timestamp: None,
            track_features: Vec::new(),
            version: "1.0.0".parse::<VersionWithSource>().expect("ver"),
        };
        let idx_path = root.join("info/index.json");
        fs::write(&idx_path, serde_json::to_string(&idx).expect("ser idx")).expect("w idx");
        let paths = PathsJson {
            paths: vec![PathsEntry {
                relative_path: PathBuf::from("../escape.txt"),
                no_link: false,
                path_type: PathType::HardLink,
                prefix_placeholder: None,
                sha256: None,
                size_in_bytes: Some(4),
            }],
            paths_version: 1,
        };
        let paths_path = root.join("info/paths.json");
        fs::write(
            &paths_path,
            serde_json::to_string(&paths).expect("ser paths"),
        )
        .expect("w paths");
        let arc_path = trav_custom.join("trav-pkg-1.0.0-0.conda");
        let mut f = fs::File::create(&arc_path).expect("create trav .conda");
        rattler_package_streaming::write::write_conda_package(
            &mut f,
            root,
            &[idx_path, paths_path],
            CompressionLevel::Default,
            None,
            "trav-pkg-1.0.0-0",
            None,
            None,
        )
        .expect("write trav .conda");
    }
    let p_trav = work.path().join("p-trav");
    let out_trav = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            trav_custom.to_str().expect("utf8"),
            "--prefix",
            p_trav.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_trav.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_trav.stderr).contains("invalid path"),
        "got: {}",
        String::from_utf8_lossy(&out_trav.stderr)
    );
    assert!(!work.path().join("escape.txt").exists());
    assert!(!p_trav.exists());

    // 7. Existing prefix with symlinked `site-packages` is rejected without deleting outside target (F6).
    let outside_sp = work.path().join("outside-sp");
    fs::create_dir_all(outside_sp.join("victim-1.0.dist-info")).expect("create outside sp");
    fs::write(
        outside_sp.join("victim-1.0.dist-info/INSTALLER"),
        "inflexa-pkg\n",
    )
    .expect("write installer");
    fs::write(
        outside_sp.join("victim-1.0.dist-info/RECORD"),
        "keep.txt,,\n",
    )
    .expect("write record");
    fs::write(outside_sp.join("keep.txt"), "must-survive").expect("write keep");

    let sym_sp_prefix = work.path().join("sym-sp-prefix");
    fs::create_dir_all(sym_sp_prefix.join("lib/python3.12")).expect("create py dir");
    symlink(
        &outside_sp,
        sym_sp_prefix.join("lib/python3.12/site-packages"),
    )
    .expect("symlink site-packages");
    let out_sym_sp = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            sym_sp_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_sym_sp.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_sym_sp.stderr).contains("site-packages"),
        "got: {}",
        String::from_utf8_lossy(&out_sym_sp.stderr)
    );
    assert!(
        outside_sp.join("keep.txt").is_file(),
        "symlinked site-packages must never delete files outside --prefix"
    );

    // 8. Read-only cached wheel with a symlink inside `.dist-info/` is rejected (F7).
    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let sym_cache = work.path().join("sym-whl-cache");
    cache_conda_archive(&py_arc, &sym_cache, &py_rec);
    let (sym_whl, sym_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "sym-meta".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("sym_meta/__init__.py".to_string(), b"OK = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    let sym_whl_dir = sym_cache.join(sym_whl_name.strip_suffix(".whl").expect(".whl"));
    cache_wheel_archive(&sym_whl, &sym_whl_dir);
    symlink(
        &secret_outside,
        sym_whl_dir.join("sym_meta-1.0.0.dist-info/leak.txt"),
    )
    .expect("create symlink inside dist-info");
    fs::set_permissions(
        sym_whl_dir.join("sym_meta-1.0.0.dist-info/RECORD"),
        fs::Permissions::from_mode(0o444),
    )
    .expect("chmod 0444 RECORD");
    let sym_whl_lock = work.path().join("sym-whl.lock");
    write_lockfile(
        &sym_whl_lock,
        subdir,
        &[(
            "default",
            vec![py_rec],
            vec![pypi_lock_entry("sym-meta", "1.0.0", &sym_whl_name)],
        )],
    );
    let p_sym_whl = work.path().join("p-sym-whl");
    let out_sym_whl = run_materialize_offline(
        &[
            "--lock",
            sym_whl_lock.to_str().expect("utf8"),
            "--pkg-cache",
            sym_cache.to_str().expect("utf8"),
            "--prefix",
            p_sym_whl.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_sym_whl.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&out_sym_whl.stderr).contains("symlink"),
        "got: {}",
        String::from_utf8_lossy(&out_sym_whl.stderr)
    );
    assert!(
        !p_sym_whl
            .join("lib/python3.12/site-packages/sym_meta-1.0.0.dist-info/leak.txt")
            .exists(),
        "symlink inside .dist-info must not be copied into prefix"
    );

    // 9. Lockfile conda URL and channel credentials are stripped before persisting conda-meta (F21).
    let mut cred_conda_rec = base_rec.clone();
    cred_conda_rec.url = Url::parse(&format!(
        "https://alice:conda_secret_tok@conda.anaconda.org/conda-forge/{}/safe-base-1.0.0-0.conda",
        subdir.as_str()
    ))
    .expect("valid credentialed conda url");
    cred_conda_rec.channel =
        Some("https://alice:conda_secret_tok@conda.anaconda.org/conda-forge/".to_string());
    let cred_conda_lock = work.path().join("cred-conda.lock");
    write_lockfile(
        &cred_conda_lock,
        subdir,
        &[("default", vec![cred_conda_rec], Vec::new())],
    );
    let p_cred_conda = work.path().join("p-cred-conda");
    let out_cred_conda = run_materialize_offline(
        &[
            "--lock",
            cred_conda_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_cred_conda.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_cred_conda.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_cred_conda.stderr)
    );
    let persisted_meta = fs::read_to_string(p_cred_conda.join("conda-meta/safe-base-1.0.0-0.json"))
        .expect("read persisted conda-meta");
    assert!(
        !persisted_meta.contains("conda_secret_tok"),
        "conda-meta leaked URL credentials: {persisted_meta}"
    );

    // 10. Spec scenario "Reused prefix with a non-directory conda-meta fails before mutation": a
    //     prefix whose `conda-meta` is a regular file fails before any package links.
    let file_meta_prefix = work.path().join("file-meta-prefix");
    fs::create_dir_all(&file_meta_prefix).expect("create prefix");
    fs::write(file_meta_prefix.join("conda-meta"), b"not a directory")
        .expect("write conda-meta file");
    let out_file_meta = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            file_meta_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_file_meta.status.code(), Some(i32::from(EXIT_ERROR)));
    let file_meta_stderr = String::from_utf8_lossy(&out_file_meta.stderr);
    assert!(
        file_meta_stderr.contains("conda-meta") && file_meta_stderr.contains("non-directory"),
        "got: {file_meta_stderr}"
    );
    assert!(
        !file_meta_prefix.join("share/safe.txt").exists(),
        "no package file may link into a prefix with a non-directory conda-meta"
    );
}

#[test]
fn scenario_lockfile_multi_platform_same_subdir_resolution() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");

    let (arc, rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "multi-plat-pkg".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/multi.txt".to_string(),
                content: b"plat-b\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&arc, &pkg_cache, &rec);

    // Build a V7 lockfile with two named platforms sharing `subdir`, where `default` uses only
    // the second platform (`plat-b`).
    let plat_a = PlatformData {
        name: "plat-a".parse().expect("plat-a"),
        subdir,
        virtual_packages: Vec::new(),
    };
    let plat_b = PlatformData {
        name: "plat-b".parse().expect("plat-b"),
        subdir,
        virtual_packages: Vec::new(),
    };
    let mut builder = LockFileBuilder::new()
        .with_platforms(vec![plat_a, plat_b])
        .expect("with_platforms");
    builder.set_channels(
        "default",
        vec![LockChannel::from("https://conda.anaconda.org/conda-forge/")],
    );
    builder
        .add_environment_platform("default", "plat-b")
        .expect("add plat-b");
    builder
        .add_conda_package("default", "plat-b", CondaPackageData::from(rec))
        .expect("add pkg");
    let lock_path = work.path().join("multi-plat.lock");
    fs::write(
        &lock_path,
        builder.finish().render_to_string().expect("render"),
    )
    .expect("write lock");

    let prefix = work.path().join("multi-prefix");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock_path.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
            "--platform",
            subdir.as_str(),
        ],
        work.path(),
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(prefix.join("share/multi.txt")).expect("read multi.txt"),
        "plat-b\n"
    );
}

#[test]
fn scenario_clobbering_conda_packages_re_materialize_cleanly() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");

    let (a_arc, a_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "clobber-a".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/shared.txt".to_string(),
                content: b"from-a\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&a_arc, &pkg_cache, &a_rec);

    let (b_arc, b_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "clobber-b".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "share/shared.txt".to_string(),
                content: b"from-b\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&b_arc, &pkg_cache, &b_rec);

    let prefix = work.path().join("clobber-prefix");
    let lock_both = work.path().join("both.lock");
    write_lockfile(
        &lock_both,
        subdir,
        &[("default", vec![a_rec.clone(), b_rec], Vec::new())],
    );
    let out1 = run_materialize_offline(
        &[
            "--lock",
            lock_both.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        prefix.join("__clobbers__").is_dir(),
        "rattler must record a __clobbers__ directory when two packages own share/shared.txt"
    );

    // Re-materializing to keep only `clobber-a` must accept rattler's `__clobbers__/` record and
    // unclobber `share/shared.txt` back to `from-a` (KT2-1).
    let lock_a = work.path().join("only-a.lock");
    write_lockfile(&lock_a, subdir, &[("default", vec![a_rec], Vec::new())]);
    let out2 = run_materialize_offline(
        &[
            "--lock",
            lock_a.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out2.status.code(),
        Some(i32::from(EXIT_OK)),
        "re-materialize of clobbered prefix failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(
        fs::read_to_string(prefix.join("share/shared.txt")).expect("read unclobbered shared.txt"),
        "from-a\n"
    );
}

#[test]
fn scenario_two_pass_wheel_uninstall_and_directory_record_rejection() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    let (aaa_whl, aaa_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "aaa-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("aaa_wheel/__init__.py".to_string(), b"AAA = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &aaa_whl,
        &pkg_cache.join(aaa_name.strip_suffix(".whl").expect(".whl")),
    );

    let (zzz_whl, zzz_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "zzz-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("zzz_wheel/__init__.py".to_string(), b"ZZZ = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &zzz_whl,
        &pkg_cache.join(zzz_name.strip_suffix(".whl").expect(".whl")),
    );

    let prefix = work.path().join("twopass-prefix");
    let lock_v1 = work.path().join("v1.lock");
    write_lockfile(
        &lock_v1,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![
                pypi_lock_entry("aaa-wheel", "1.0.0", &aaa_name),
                pypi_lock_entry("zzz-wheel", "1.0.0", &zzz_name),
            ],
        )],
    );
    let out1 = run_materialize_offline(
        &[
            "--lock",
            lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out1.status.code(), Some(i32::from(EXIT_OK)));

    // Append a shared-directory entry (`../../../bin`) into `zzz_wheel`'s RECORD. Re-materializing
    // MUST reject `zzz_wheel`'s RECORD BEFORE deleting `aaa_wheel` or `<prefix>/bin` (KT2-2, KT2-4).
    let zzz_record = prefix.join("lib/python3.12/site-packages/zzz_wheel-1.0.0.dist-info/RECORD");
    let mut rec_text = fs::read_to_string(&zzz_record).expect("read zzz RECORD");
    rec_text.push_str("../../../bin,,\n");
    fs::write(&zzz_record, rec_text).expect("poison zzz RECORD");

    let lock_v2 = work.path().join("v2.lock");
    write_lockfile(&lock_v2, subdir, &[("default", vec![py_rec], Vec::new())]);
    let out2 = run_materialize_offline(
        &[
            "--lock",
            lock_v2.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out2.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr.contains("zzz_wheel") && stderr.contains("RECORD"),
        "expected zzz_wheel RECORD error, got: {stderr}"
    );
    assert!(
        prefix.join("bin/python3.12").is_file(),
        "directory-only RECORD entry must never wipe <prefix>/bin"
    );
    assert!(
        prefix
            .join("lib/python3.12/site-packages/aaa_wheel/__init__.py")
            .is_file(),
        "earlier wheel aaa_wheel must not be deleted when later wheel zzz_wheel fails validation"
    );
}

#[test]
fn scenario_entry_point_reserves_python_and_preserves_pkg_cache_hardlinks() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    // 1. Conda `noarch: python` package declaring reserved `python3.12` entry point fails in
    //    preflight (F17).
    let (bad_ep_arc, bad_ep_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "bad-ep".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "site-packages/bad_ep/__init__.py".to_string(),
                content: b"def main(): return 0\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: vec!["python3.12 = bad_ep:main".to_string()],
        },
    );
    cache_conda_archive(&bad_ep_arc, &pkg_cache, &bad_ep_rec);
    let bad_ep_lock = work.path().join("bad-ep.lock");
    write_lockfile(
        &bad_ep_lock,
        subdir,
        &[("default", vec![py_rec.clone(), bad_ep_rec], Vec::new())],
    );
    let p_bad_ep = work.path().join("p-bad-ep");
    let out_bad_ep = run_materialize_offline(
        &[
            "--lock",
            bad_ep_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_bad_ep.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_ep.status.code(), Some(i32::from(EXIT_ERROR)));
    let bad_ep_stderr = String::from_utf8_lossy(&out_bad_ep.stderr);
    assert!(
        bad_ep_stderr.contains("reserved") && bad_ep_stderr.contains("python3.12"),
        "expected reserved entry point error, got: {bad_ep_stderr}"
    );
    assert!(!p_bad_ep.exists());

    // 1b. Spec scenario "Package entry with a reserved Python script name fails before prefix
    //     mutation": a cached `noarch: python` package with `python-scripts/python3.12` and a
    //     custom archive with `bin/python3.13` fail in preflight.
    let (bin_script_arc, bin_script_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "bin-script".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "python-scripts/python3.12".to_string(),
                content: b"#!/bin/sh\necho fake\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&bin_script_arc, &pkg_cache, &bin_script_rec);
    let bin_script_lock = work.path().join("bin-script.lock");
    write_lockfile(
        &bin_script_lock,
        subdir,
        &[("default", vec![py_rec.clone(), bin_script_rec], Vec::new())],
    );
    let p_bin_script = work.path().join("p-bin-script");
    let out_bin_script = run_materialize_offline(
        &[
            "--lock",
            bin_script_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_bin_script.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bin_script.status.code(), Some(i32::from(EXIT_ERROR)));
    let bin_script_stderr = String::from_utf8_lossy(&out_bin_script.stderr);
    assert!(
        bin_script_stderr.contains("reserved")
            && bin_script_stderr.contains("python3.12")
            && bin_script_stderr.contains("bin-script-1.0.0-pyh_0"),
        "expected reserved package entry error, got: {bin_script_stderr}"
    );
    assert!(!p_bin_script.exists());

    let custom_bin_dir = work.path().join("custom-bin-script");
    let _ = build_conda_archive(
        &custom_bin_dir,
        &CondaFixtureSpec {
            name: "custom-bin-script".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.13".to_string(),
                content: b"#!/bin/sh\necho fake\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let py_only_lock = work.path().join("py-only.lock");
    write_lockfile(
        &py_only_lock,
        subdir,
        &[("default", vec![py_rec.clone()], Vec::new())],
    );
    let p_custom_bin = work.path().join("p-custom-bin");
    let out_custom_bin = run_materialize_offline(
        &[
            "--lock",
            py_only_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            custom_bin_dir.to_str().expect("utf8"),
            "--prefix",
            p_custom_bin.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_custom_bin.status.code(), Some(i32::from(EXIT_ERROR)));
    let custom_bin_stderr = String::from_utf8_lossy(&out_custom_bin.stderr);
    assert!(
        custom_bin_stderr.contains("reserved")
            && custom_bin_stderr.contains("python3.13")
            && custom_bin_stderr.contains("custom-bin-script-1.0.0-0"),
        "expected reserved custom package entry error, got: {custom_bin_stderr}"
    );
    assert!(!p_custom_bin.exists());

    // 1c. The same rule holds for the `./bin/python3.13` spelling of the entry.
    let dot_bin_dir = work.path().join("custom-dot-bin-script");
    let _ = build_conda_archive(
        &dot_bin_dir,
        &CondaFixtureSpec {
            name: "dot-bin-script".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "./bin/python3.13".to_string(),
                content: b"#!/bin/sh\necho fake\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let p_dot_bin = work.path().join("p-dot-bin");
    let out_dot_bin = run_materialize_offline(
        &[
            "--lock",
            py_only_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            dot_bin_dir.to_str().expect("utf8"),
            "--prefix",
            p_dot_bin.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_dot_bin.status.code(), Some(i32::from(EXIT_ERROR)));
    let dot_bin_stderr = String::from_utf8_lossy(&out_dot_bin.stderr);
    assert!(
        dot_bin_stderr.contains("reserved")
            && dot_bin_stderr.contains("python3.13")
            && dot_bin_stderr.contains("dot-bin-script-1.0.0-0"),
        "expected reserved package entry error for `./bin/python3.13`, got: {dot_bin_stderr}"
    );
    assert!(!p_dot_bin.exists());

    // 1d. A cached non-`noarch` package with a direct `bin/python3.13` entry fails in preflight.
    let (cached_bin_arc, cached_bin_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "cached-bin-script".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.13".to_string(),
                content: b"#!/bin/sh\necho fake\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&cached_bin_arc, &pkg_cache, &cached_bin_rec);
    let cached_bin_lock = work.path().join("cached-bin-script.lock");
    write_lockfile(
        &cached_bin_lock,
        subdir,
        &[("default", vec![py_rec.clone(), cached_bin_rec], Vec::new())],
    );
    let p_cached_bin = work.path().join("p-cached-bin");
    let out_cached_bin = run_materialize_offline(
        &[
            "--lock",
            cached_bin_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_cached_bin.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_cached_bin.status.code(), Some(i32::from(EXIT_ERROR)));
    let cached_bin_stderr = String::from_utf8_lossy(&out_cached_bin.stderr);
    assert!(
        cached_bin_stderr.contains("reserved")
            && cached_bin_stderr.contains("python3.13")
            && cached_bin_stderr.contains("cached-bin-script-1.0.0-0"),
        "expected reserved cached package entry error, got: {cached_bin_stderr}"
    );
    assert!(!p_cached_bin.exists());

    // The rule ignores the case of the directory name, because macOS is case-insensitive.
    let upper_bin_dir = work.path().join("custom-upper-bin-script");
    let _ = build_conda_archive(
        &upper_bin_dir,
        &CondaFixtureSpec {
            name: "upper-bin-script".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "Bin/python3.13".to_string(),
                content: b"#!/bin/sh\necho fake\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let p_upper_bin = work.path().join("p-upper-bin");
    let out_upper_bin = run_materialize_offline(
        &[
            "--lock",
            py_only_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            upper_bin_dir.to_str().expect("utf8"),
            "--prefix",
            p_upper_bin.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_upper_bin.status.code(), Some(i32::from(EXIT_ERROR)));
    let upper_bin_stderr = String::from_utf8_lossy(&out_upper_bin.stderr);
    assert!(
        upper_bin_stderr.contains("reserved")
            && upper_bin_stderr.contains("python3.13")
            && upper_bin_stderr.contains("upper-bin-script-1.0.0-0"),
        "expected reserved package entry error for `Bin/python3.13`, got: {upper_bin_stderr}"
    );
    assert!(!p_upper_bin.exists());

    // 2. Entry point replacing a hardlinked `bin/shared-cmd` file from `pkg-cache/` MUST replace
    //    atomically without mutating the cached `pkg-cache/` source inode (F17).
    let (base_bin_arc, base_bin_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "base-bin".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/shared-cmd".to_string(),
                content: b"ORIGINAL_CACHE_CONTENT\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    let base_bin_cache = cache_conda_archive(&base_bin_arc, &pkg_cache, &base_bin_rec);

    let (ep_arc, ep_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "ep-writer".to_string(),
            version: "1.0.0".to_string(),
            build: "pyh_0".to_string(),
            subdir: "noarch".to_string(),
            noarch: NoArchType::python(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "site-packages/ep_writer/__init__.py".to_string(),
                content: b"def main(): return 0\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            entry_points: vec!["shared-cmd = ep_writer:main".to_string()],
        },
    );
    cache_conda_archive(&ep_arc, &pkg_cache, &ep_rec);

    // Step 2a: install `python` + `base-bin` first so `bin/shared-cmd` is already linked from
    // `pkg-cache/`, then Step 2b: add `ep-writer` so its entry point replaces `bin/shared-cmd`.
    let ep_lock_v1 = work.path().join("ep-atomic-v1.lock");
    write_lockfile(
        &ep_lock_v1,
        subdir,
        &[(
            "default",
            vec![py_rec.clone(), base_bin_rec.clone()],
            Vec::new(),
        )],
    );
    let p_ep = work.path().join("p-ep-atomic");
    let out_ep1 = run_materialize_offline(
        &[
            "--lock",
            ep_lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_ep.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_ep1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_ep1.stderr)
    );
    assert_eq!(
        fs::read_to_string(p_ep.join("bin/shared-cmd")).expect("read v1 shared-cmd"),
        "ORIGINAL_CACHE_CONTENT\n"
    );

    let ep_lock = work.path().join("ep-atomic.lock");
    write_lockfile(
        &ep_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone(), base_bin_rec, ep_rec],
            Vec::new(),
        )],
    );
    let out_ep = run_materialize_offline(
        &[
            "--lock",
            ep_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_ep.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_ep.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_ep.stderr)
    );
    assert!(
        fs::read_to_string(p_ep.join("bin/shared-cmd"))
            .expect("read prefix shared-cmd")
            .contains("from ep_writer import main")
    );
    assert_eq!(
        fs::read_to_string(base_bin_cache.join("bin/shared-cmd")).expect("read cached shared-cmd"),
        "ORIGINAL_CACHE_CONTENT\n",
        "pkg-cache file must never be truncated in place by entry point creation"
    );

    // 3. Cached wheel with read-only nested `.dist-info/licenses/` directory installs and
    //    re-materializes cleanly on APFS/Linux (KT2-10).
    let (lic_whl, lic_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "lic-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                ("lic_wheel/__init__.py".to_string(), b"LIC = 1\n".to_vec()),
                (
                    "lic_wheel-1.0.0.dist-info/licenses/LICENSE.txt".to_string(),
                    b"MIT\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    let lic_dir = pkg_cache.join(lic_whl_name.strip_suffix(".whl").expect(".whl"));
    cache_wheel_archive(&lic_whl, &lic_dir);
    let lic_subdir = lic_dir.join("lic_wheel-1.0.0.dist-info/licenses");
    fs::set_permissions(
        lic_subdir.join("LICENSE.txt"),
        fs::Permissions::from_mode(0o444),
    )
    .expect("chmod 0444 license");
    fs::set_permissions(&lic_subdir, fs::Permissions::from_mode(0o555))
        .expect("chmod 0555 licenses dir");

    let lic_lock_v1 = work.path().join("lic-v1.lock");
    write_lockfile(
        &lic_lock_v1,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry("lic-wheel", "1.0.0", &lic_whl_name)],
        )],
    );
    let p_lic = work.path().join("p-lic");
    let out_lic1 = run_materialize_offline(
        &[
            "--lock",
            lic_lock_v1.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_lic.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_lic1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_lic1.stderr)
    );
    let lic_lock_v2 = work.path().join("lic-v2.lock");
    write_lockfile(
        &lic_lock_v2,
        subdir,
        &[("default", vec![py_rec], Vec::new())],
    );
    let out_lic2 = run_materialize_offline(
        &[
            "--lock",
            lic_lock_v2.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_lic.to_str().expect("utf8"),
        ],
        work.path(),
    );
    // Restore permissions in test cache so TempDir cleanup always succeeds.
    fs::set_permissions(&lic_subdir, fs::Permissions::from_mode(0o755))
        .expect("restore licenses dir perms");
    assert_eq!(
        out_lic2.status.code(),
        Some(i32::from(EXIT_OK)),
        "re-materializing wheel with 0555 .dist-info/licenses failed: {}",
        String::from_utf8_lossy(&out_lic2.stderr)
    );
    assert!(
        !p_lic
            .join("lib/python3.12/site-packages/lic_wheel-1.0.0.dist-info")
            .exists()
    );
}

#[test]
fn scenario_preflight_rejects_wheel_script_paths_data_scripts_and_ini_rules() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    let (base_whl, base_whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "baseline-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![(
                "baseline_wheel/__init__.py".to_string(),
                b"BASELINE = 1\n".to_vec(),
            )],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &base_whl,
        &pkg_cache.join(base_whl_name.strip_suffix(".whl").expect(".whl")),
    );

    let base_lock = work.path().join("base.lock");
    write_lockfile(
        &base_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry("baseline-wheel", "1.0.0", &base_whl_name)],
        )],
    );
    let existing_prefix = work.path().join("existing-prefix");
    let out_base = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_base.status.code(), Some(i32::from(EXIT_OK)));
    let baseline_wheel_mod =
        existing_prefix.join("lib/python3.12/site-packages/baseline_wheel/__init__.py");
    assert!(baseline_wheel_mod.is_file());

    // 1. Custom wheel with `[console_scripts]\n./python = evil:main` and `../escaped = evil:main`
    //    must fail in preflight without creating an absent prefix or deleting baseline wheels
    //    (KT4-1).
    for (slug, script_name) in [("dot-slash", "./python"), ("parent-rel", "../escaped")] {
        let custom_dir = work.path().join(format!("custom-{slug}"));
        let _ = build_wheel_archive(
            &custom_dir,
            &WheelFixtureSpec {
                name: format!("bad-ep-{slug}"),
                version: "1.0.0".to_string(),
                tag: "py3-none-any".to_string(),
                files: vec![("evil/__init__.py".to_string(), b"X = 1\n".to_vec())],
                console_scripts: vec![(script_name.to_string(), "evil:main".to_string())],
            },
        );
        let absent_prefix = work.path().join(format!("absent-{slug}"));
        let out_absent = run_materialize_offline(
            &[
                "--lock",
                base_lock.to_str().expect("utf8"),
                "--pkg-cache",
                pkg_cache.to_str().expect("utf8"),
                "--custom-pkgs",
                custom_dir.to_str().expect("utf8"),
                "--prefix",
                absent_prefix.to_str().expect("utf8"),
            ],
            work.path(),
        );
        assert_eq!(out_absent.status.code(), Some(i32::from(EXIT_ERROR)));
        let stderr_absent = String::from_utf8_lossy(&out_absent.stderr);
        assert!(
            stderr_absent.contains("invalid script name") && stderr_absent.contains(script_name),
            "expected preflight invalid script name error for `{script_name}`, got: {stderr_absent}"
        );
        assert!(
            !absent_prefix.exists(),
            "absent prefix must not be created on preflight failure for `{script_name}`"
        );

        let out_existing = run_materialize_offline(
            &[
                "--lock",
                base_lock.to_str().expect("utf8"),
                "--pkg-cache",
                pkg_cache.to_str().expect("utf8"),
                "--custom-pkgs",
                custom_dir.to_str().expect("utf8"),
                "--prefix",
                existing_prefix.to_str().expect("utf8"),
            ],
            work.path(),
        );
        assert_eq!(out_existing.status.code(), Some(i32::from(EXIT_ERROR)));
        assert!(
            baseline_wheel_mod.is_file(),
            "baseline wheel must survive preflight failure for `{script_name}`"
        );
    }

    // 2. Custom wheel with `.data/scripts/python` must fail in preflight without creating an
    //    absent prefix or mutating an existing prefix (KT4-1).
    let data_scripts_custom = work.path().join("custom-data-scripts");
    let _ = build_wheel_archive(
        &data_scripts_custom,
        &WheelFixtureSpec {
            name: "bad-data-script".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                (
                    "bad_data_script/__init__.py".to_string(),
                    b"X = 1\n".to_vec(),
                ),
                (
                    "bad_data_script-1.0.0.data/scripts/python".to_string(),
                    b"#!/bin/sh\necho bad\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    let absent_data_script = work.path().join("absent-data-script");
    let out_custom_ds_absent = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            data_scripts_custom.to_str().expect("utf8"),
            "--prefix",
            absent_data_script.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_custom_ds_absent.status.code(),
        Some(i32::from(EXIT_ERROR))
    );
    let ds_stderr = String::from_utf8_lossy(&out_custom_ds_absent.stderr);
    assert!(
        ds_stderr.contains("reserved") && ds_stderr.contains("python"),
        "expected preflight reserved script error for custom .data/scripts/python, got: {ds_stderr}"
    );
    assert!(
        !absent_data_script.exists(),
        "absent prefix must not be created for custom .data/scripts/python"
    );
    let out_custom_ds_existing = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            data_scripts_custom.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_custom_ds_existing.status.code(),
        Some(i32::from(EXIT_ERROR))
    );
    assert!(
        baseline_wheel_mod.is_file(),
        "baseline wheel must survive custom .data/scripts/python preflight failure"
    );

    // 3. Cached unpacked wheel in `pkg-cache/` with `.data/scripts/python` must fail in preflight
    //    without creating an absent prefix or deleting baseline wheels (KT4-1).
    let (bad_cached_whl, bad_cached_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "bad-cached-script".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                (
                    "bad_cached_script/__init__.py".to_string(),
                    b"X = 1\n".to_vec(),
                ),
                (
                    "bad_cached_script-1.0.0.data/scripts/python".to_string(),
                    b"#!/bin/sh\necho bad\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &bad_cached_whl,
        &pkg_cache.join(bad_cached_name.strip_suffix(".whl").expect(".whl")),
    );
    let bad_cached_lock = work.path().join("bad-cached-script.lock");
    write_lockfile(
        &bad_cached_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry(
                "bad-cached-script",
                "1.0.0",
                &bad_cached_name,
            )],
        )],
    );
    let absent_cached_ds = work.path().join("absent-cached-data-script");
    let out_cached_ds_absent = run_materialize_offline(
        &[
            "--lock",
            bad_cached_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            absent_cached_ds.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_cached_ds_absent.status.code(),
        Some(i32::from(EXIT_ERROR))
    );
    let cached_ds_stderr = String::from_utf8_lossy(&out_cached_ds_absent.stderr);
    assert!(
        cached_ds_stderr.contains("reserved") && cached_ds_stderr.contains("python"),
        "expected preflight reserved script error for cached .data/scripts/python, got: {cached_ds_stderr}"
    );
    assert!(
        !absent_cached_ds.exists(),
        "absent prefix must not be created for cached .data/scripts/python"
    );
    let out_cached_ds_existing = run_materialize_offline(
        &[
            "--lock",
            bad_cached_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            existing_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_cached_ds_existing.status.code(),
        Some(i32::from(EXIT_ERROR))
    );
    assert!(
        baseline_wheel_mod.is_file(),
        "baseline wheel must survive cached .data/scripts/python preflight failure"
    );

    // 4. Custom wheel with malformed entry point target (`bad module:main`) must fail in
    //    preflight rather than during uv_install_wheel after prefix mutation (KT4-1 class).
    let bad_target_custom = work.path().join("custom-bad-target");
    let _ = build_wheel_archive(
        &bad_target_custom,
        &WheelFixtureSpec {
            name: "bad-ep-target".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("bad_ep_target/__init__.py".to_string(), b"X = 1\n".to_vec())],
            console_scripts: vec![("good-cli".to_string(), "bad module:main".to_string())],
        },
    );
    let absent_bad_target = work.path().join("absent-bad-target");
    let out_bad_target = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            bad_target_custom.to_str().expect("utf8"),
            "--prefix",
            absent_bad_target.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_target.status.code(), Some(i32::from(EXIT_ERROR)));
    let bad_target_stderr = String::from_utf8_lossy(&out_bad_target.stderr);
    assert!(
        bad_target_stderr.contains("invalid entry point target"),
        "expected preflight invalid entry point target error, got: {bad_target_stderr}"
    );
    assert!(
        !absent_bad_target.exists(),
        "absent prefix must not be created for malformed entry point target"
    );

    // 5. Cached wheel with a non-directory `.data/scripts` file must fail in preflight rather
    //    than during `uv_install_wheel::install_data` after prefix mutation (KT4-1 class).
    let (file_scripts_whl, file_scripts_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "bad-scripts-file".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                (
                    "bad_scripts_file/__init__.py".to_string(),
                    b"X = 1\n".to_vec(),
                ),
                (
                    "bad_scripts_file-1.0.0.data/scripts".to_string(),
                    b"not a directory\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &file_scripts_whl,
        &pkg_cache.join(file_scripts_name.strip_suffix(".whl").expect(".whl")),
    );
    let bad_scripts_file_lock = work.path().join("bad-scripts-file.lock");
    write_lockfile(
        &bad_scripts_file_lock,
        subdir,
        &[(
            "default",
            vec![py_rec],
            vec![pypi_lock_entry(
                "bad-scripts-file",
                "1.0.0",
                &file_scripts_name,
            )],
        )],
    );
    let absent_scripts_file = work.path().join("absent-scripts-file");
    let out_scripts_file = run_materialize_offline(
        &[
            "--lock",
            bad_scripts_file_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            absent_scripts_file.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_scripts_file.status.code(), Some(i32::from(EXIT_ERROR)));
    let scripts_file_stderr = String::from_utf8_lossy(&out_scripts_file.stderr);
    assert!(
        scripts_file_stderr.contains(".data/scripts")
            && scripts_file_stderr.contains("not a real directory"),
        "expected preflight non-directory .data/scripts error, got: {scripts_file_stderr}"
    );
    assert!(
        !absent_scripts_file.exists(),
        "absent prefix must not be created for non-directory .data/scripts"
    );

    // 6. `[DEFAULT]` inheritance into `[gui_scripts]` is rejected in preflight, while
    //    non-matching case `[Console_Scripts]` is ignored by both preflight and installer (KT4-3).
    let gui_default_custom = work.path().join("custom-gui-default");
    let _ = build_wheel_archive(
        &gui_default_custom,
        &WheelFixtureSpec {
            name: "gui-default-ep".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                (
                    "gui_default_ep/__init__.py".to_string(),
                    b"X = 1\n".to_vec(),
                ),
                (
                    "gui_default_ep-1.0.0.dist-info/entry_points.txt".to_string(),
                    b"[DEFAULT]\npython = gui_default_ep:main\n[gui_scripts]\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    let absent_gui = work.path().join("absent-gui-default");
    let out_gui = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            gui_default_custom.to_str().expect("utf8"),
            "--prefix",
            absent_gui.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_gui.status.code(), Some(i32::from(EXIT_ERROR)));
    let gui_stderr = String::from_utf8_lossy(&out_gui.stderr);
    assert!(
        gui_stderr.contains("reserved") && gui_stderr.contains("python"),
        "expected reserved script error via [DEFAULT] into [gui_scripts], got: {gui_stderr}"
    );
    assert!(!absent_gui.exists());

    let case_sensitive_custom = work.path().join("custom-case-sensitive");
    let _ = build_wheel_archive(
        &case_sensitive_custom,
        &WheelFixtureSpec {
            name: "case-ep".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![
                ("case_ep/__init__.py".to_string(), b"OK = 1\n".to_vec()),
                (
                    "case_ep-1.0.0.dist-info/entry_points.txt".to_string(),
                    b"[Console_Scripts]\npython = case_ep:main\n".to_vec(),
                ),
            ],
            console_scripts: Vec::new(),
        },
    );
    let case_prefix = work.path().join("case-sensitive-prefix");
    let out_case = run_materialize_offline(
        &[
            "--lock",
            base_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--custom-pkgs",
            case_sensitive_custom.to_str().expect("utf8"),
            "--prefix",
            case_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_case.status.code(),
        Some(i32::from(EXIT_OK)),
        "[Console_Scripts] must be ignored by case-sensitive INI parsing; stderr: {}",
        String::from_utf8_lossy(&out_case.stderr)
    );
    assert!(
        case_prefix
            .join("lib/python3.12/site-packages/case_ep/__init__.py")
            .is_file()
    );
    assert!(
        !case_prefix.join("bin/python").exists(),
        "[Console_Scripts] must not generate a launcher script"
    );
}

#[test]
fn scenario_conda_owned_dist_info_with_installer_marker_is_never_uninstalled() {
    // Spec scenario "Conda-owned dist-info with the installer marker is never uninstalled".
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);

    // A conda package that ships a `.dist-info` with the `inflexa-pkg` marker, as a snapshot of an
    // earlier prefix would.
    let (snap_arc, snap_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "snapshot-pkg".to_string(),
            version: "1.0.0".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/site-packages/snap_tool-1.0.0.dist-info/INSTALLER"
                        .to_string(),
                    content: b"inflexa-pkg\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/site-packages/snap_tool-1.0.0.dist-info/RECORD"
                        .to_string(),
                    content:
                        b"../../../bin/python3.12,,\nlib/python3.12/site-packages/snap_tool.py,,\n"
                            .to_vec(),
                    executable: false,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/python3.12/site-packages/snap_tool.py".to_string(),
                    content: b"X = 1\n".to_vec(),
                    executable: false,
                    placeholder: None,
                },
            ],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&snap_arc, &pkg_cache, &snap_rec);

    let lock = work.path().join("snapshot.lock");
    write_lockfile(
        &lock,
        subdir,
        &[("default", vec![py_rec.clone(), snap_rec], Vec::new())],
    );
    let prefix = work.path().join("snapshot-prefix");
    let args = [
        "--lock",
        lock.to_str().expect("utf8"),
        "--pkg-cache",
        pkg_cache.to_str().expect("utf8"),
        "--prefix",
        prefix.to_str().expect("utf8"),
    ];
    let out_first = run_materialize_offline(&args, work.path());
    assert_eq!(
        out_first.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_first.stderr)
    );
    let interpreter = prefix.join("bin/python3.12");
    assert_eq!(
        fs::read_to_string(&interpreter).expect("read interpreter"),
        "#!/bin/sh\n"
    );

    let out_again = run_materialize_offline(&args, work.path());
    assert_eq!(out_again.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out_again.stderr);
    assert!(
        stderr.contains("snapshot-pkg") && stderr.contains("snap_tool-1.0.0.dist-info"),
        "expected conda-owned dist-info error, got: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&interpreter).expect("read interpreter again"),
        "#!/bin/sh\n",
        "conda-owned interpreter must survive re-materialization"
    );
    assert!(
        prefix
            .join("lib/python3.12/site-packages/snap_tool-1.0.0.dist-info/INSTALLER")
            .is_file()
    );
    assert!(
        prefix
            .join("lib/python3.12/site-packages/snap_tool.py")
            .is_file()
    );

    // Spec scenario "Conda-owned dist-info of a removed conda package leaves with the package".
    let lock_without = work.path().join("snapshot-without.lock");
    write_lockfile(
        &lock_without,
        subdir,
        &[("default", vec![py_rec], Vec::new())],
    );
    let out_removed = run_materialize_offline(
        &[
            "--lock",
            lock_without.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_removed.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_removed.stderr)
    );
    assert_eq!(
        fs::read_to_string(&interpreter).expect("read interpreter after removal"),
        "#!/bin/sh\n",
        "conda-owned interpreter must survive removal of the package that ships the marker"
    );
    assert!(
        !prefix
            .join("lib/python3.12/site-packages/snap_tool-1.0.0.dist-info")
            .exists()
    );
    assert!(
        !prefix
            .join("lib/python3.12/site-packages/snap_tool.py")
            .exists()
    );
}

#[test]
fn scenario_planted_non_regular_record_in_prefix_fails_before_wheel_links() {
    // Spec scenario "Planted non-regular RECORD in a reused prefix fails before that wheel links".
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");

    let (py_arc, py_rec) = build_conda_archive(
        &archives_dir,
        &CondaFixtureSpec {
            name: "python".to_string(),
            version: "3.12.16".to_string(),
            build: "0".to_string(),
            subdir: subdir.as_str().to_string(),
            noarch: NoArchType::none(),
            files: vec![FixtureFileSpec::Regular {
                rel_path: "bin/python3.12".to_string(),
                content: b"#!/bin/sh\n".to_vec(),
                executable: true,
                placeholder: None,
            }],
            entry_points: Vec::new(),
        },
    );
    cache_conda_archive(&py_arc, &pkg_cache, &py_rec);
    let (whl, whl_name) = build_wheel_archive(
        &archives_dir,
        &WheelFixtureSpec {
            name: "planted-wheel".to_string(),
            version: "1.0.0".to_string(),
            tag: "py3-none-any".to_string(),
            files: vec![("planted_wheel/__init__.py".to_string(), b"X = 1\n".to_vec())],
            console_scripts: Vec::new(),
        },
    );
    cache_wheel_archive(
        &whl,
        &pkg_cache.join(whl_name.strip_suffix(".whl").expect(".whl")),
    );
    let lock = work.path().join("planted.lock");
    write_lockfile(
        &lock,
        subdir,
        &[(
            "default",
            vec![py_rec],
            vec![pypi_lock_entry("planted-wheel", "1.0.0", &whl_name)],
        )],
    );
    let prefix = work.path().join("planted-prefix");
    let planted_record =
        prefix.join("lib/python3.12/site-packages/planted_wheel-1.0.0.dist-info/RECORD");
    fs::create_dir_all(&planted_record).expect("plant RECORD directory");
    let out = run_materialize_offline(
        &[
            "--lock",
            lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("installed `RECORD` path")
            && stderr.contains("planted_wheel-1.0.0.dist-info/RECORD"),
        "got: {stderr}"
    );
    assert!(
        !prefix
            .join("lib/python3.12/site-packages/planted_wheel/__init__.py")
            .exists(),
        "no file of the wheel may link into the prefix"
    );
}

#[test]
fn scenario_wheel_and_conda_package_that_write_the_same_path_fail_before_prefix_exists() {
    // Spec scenario "A wheel and a conda package that write the same path fail before the prefix
    // exists".
    let subdir = host_subdir();
    let host = subdir.as_str().to_string();
    let site_packages = "lib/python3.12/site-packages";
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    let py_rec = cached_conda_package(&archives_dir, &pkg_cache, &python_spec(subdir));

    // The `.dist-info` directory keeps the PyPI spelling of the name. The wheel filename holds
    // the normalized name.
    let dist_info_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "snap_tool",
            "1.0.0",
            "0",
            &host,
            NoArchType::none(),
            // `install_wheel` writes `INSTALLER`, but the wheel archive does not hold it: only
            // the ownership of the whole `.dist-info` directory sees this collision.
            vec![regular_file(
                &format!("{site_packages}/Snap_Tool-1.0.0.dist-info/INSTALLER"),
                b"pip\n",
            )],
            Vec::new(),
        ),
    );
    let dist_info_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "1.0.0",
            wheel_files(&[("Snap_Tool/__init__.py", b"X = 1\n")]),
            Vec::new(),
        ),
    );

    let shared_path = format!("{site_packages}/shared_mod/__init__.py");
    let shared_mod_spec = |build: &str| {
        conda_spec(
            "shared-mod",
            "1.0.0",
            build,
            "noarch",
            NoArchType::python(),
            vec![regular_file(
                "site-packages/shared_mod/__init__.py",
                b"from conda\n",
            )],
            Vec::new(),
        )
    };
    let payload_rec = cached_conda_package(&archives_dir, &pkg_cache, &shared_mod_spec("pyh_0"));
    let payload_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "2.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 2\n"),
                ("shared_mod/__init__.py", b"from wheel\n"),
            ]),
            Vec::new(),
        ),
    );

    let scripts_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "cli-tool",
            "1.0.0",
            "0",
            &host,
            NoArchType::none(),
            vec![regular_file("bin/snaptool", b"#!/bin/sh\nfrom conda\n")],
            Vec::new(),
        ),
    );
    let scripts_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "3.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 3\n"),
                (
                    "Snap_Tool-3.0.0.data/scripts/snaptool",
                    b"#!/usr/bin/env python3\nfrom wheel\n",
                ),
            ]),
            Vec::new(),
        ),
    );

    let data_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "data-owner",
            "1.0.0",
            "0",
            &host,
            NoArchType::none(),
            vec![regular_file(
                "share/snap_tool/config.json",
                b"{\"from\": \"conda\"}\n",
            )],
            Vec::new(),
        ),
    );
    let data_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "4.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 4\n"),
                (
                    "Snap_Tool-4.0.0.data/data/share/snap_tool/config.json",
                    b"{\"from\": \"wheel\"}\n",
                ),
            ]),
            Vec::new(),
        ),
    );

    let headers_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "header-owner",
            "1.0.0",
            "0",
            &host,
            NoArchType::none(),
            vec![regular_file(
                "include/python3.12/snap-tool/z.h",
                b"/* conda */\n",
            )],
            Vec::new(),
        ),
    );
    let headers_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "5.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 5\n"),
                ("Snap_Tool-5.0.0.data/headers/z.h", b"/* wheel */\n"),
            ]),
            Vec::new(),
        ),
    );

    let plib_path = format!("{site_packages}/plib/__init__.py");
    let purelib_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "plib-owner",
            "1.0.0",
            "pyh_0",
            "noarch",
            NoArchType::python(),
            vec![regular_file(
                "site-packages/plib/__init__.py",
                b"from conda\n",
            )],
            Vec::new(),
        ),
    );
    let purelib_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "6.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 6\n"),
                (
                    "Snap_Tool-6.0.0.data/purelib/plib/__init__.py",
                    b"from wheel\n",
                ),
            ]),
            Vec::new(),
        ),
    );

    let entry_point_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "ep-owner",
            "1.0.0",
            "pyh_0",
            "noarch",
            NoArchType::python(),
            vec![regular_file(
                "site-packages/ep_owner.py",
                b"def main():\n    pass\n",
            )],
            vec!["snaptool = ep_owner:main".to_string()],
        ),
    );
    let entry_point_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "7.0.0",
            wheel_files(&[("Snap_Tool/__init__.py", b"X = 7\n")]),
            vec![("snaptool".to_string(), "Snap_Tool.cli:main".to_string())],
        ),
    );

    let cases = [
        (
            "dist-info",
            &dist_info_rec,
            dist_info_whl.as_str(),
            "1.0.0",
            "snap_tool-1.0.0-0",
            "Snap_Tool-1.0.0.dist-info",
        ),
        (
            "payload",
            &payload_rec,
            payload_whl.as_str(),
            "2.0.0",
            "shared-mod-1.0.0-pyh_0",
            shared_path.as_str(),
        ),
        (
            "data-scripts",
            &scripts_rec,
            scripts_whl.as_str(),
            "3.0.0",
            "cli-tool-1.0.0-0",
            "bin/snaptool",
        ),
        (
            "data-data",
            &data_rec,
            data_whl.as_str(),
            "4.0.0",
            "data-owner-1.0.0-0",
            "share/snap_tool/config.json",
        ),
        (
            "data-headers",
            &headers_rec,
            headers_whl.as_str(),
            "5.0.0",
            "header-owner-1.0.0-0",
            "include/python3.12/snap-tool/z.h",
        ),
        (
            "data-purelib",
            &purelib_rec,
            purelib_whl.as_str(),
            "6.0.0",
            "plib-owner-1.0.0-pyh_0",
            plib_path.as_str(),
        ),
        (
            "console-script",
            &entry_point_rec,
            entry_point_whl.as_str(),
            "7.0.0",
            "ep-owner-1.0.0-pyh_0",
            "bin/snaptool",
        ),
    ];
    let mut gaps = Vec::new();
    for (label, conda_rec, wheel_name, wheel_version, package_key, path) in cases {
        let lock = work.path().join(format!("{label}.lock"));
        lock_with(
            &lock,
            subdir,
            vec![py_rec.clone(), conda_rec.clone()],
            vec![pypi_lock_entry("Snap_Tool", wheel_version, wheel_name)],
        );
        let prefix = work.path().join(format!("prefix-{label}"));
        let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
        if let Err(reason) = refusal_gap(&out, wheel_name, package_key, path, &prefix) {
            gaps.push(format!("{label}: {reason}"));
        }
    }

    // Each case: a conda package, the wheel files, the wheel console scripts, and the conda path
    // that the message names. The path is not always equal to a wheel path: a conda file or
    // softlink above a wheel path, a conda path below a wheel file, the transient `.data` tree of
    // the wheel, and a conda `__pycache__/` that `uninstall_wheel` removes all overlap.
    let relation_cases = vec![
        (
            "data-platlib",
            conda_spec(
                "platlib-owner",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![regular_file(
                    &format!("{site_packages}/qlib/core.so"),
                    b"conda\n",
                )],
                Vec::new(),
            ),
            vec![("{data}/platlib/qlib/core.so", "wheel\n")],
            Vec::new(),
            format!("{site_packages}/qlib/core.so"),
        ),
        (
            "pip-launcher",
            conda_spec(
                "launcher-owner",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![regular_file("bin/pip3.12", b"#!/bin/sh\n")],
                Vec::new(),
            ),
            Vec::new(),
            vec!["pip3"],
            "bin/pip3.12".to_string(),
        ),
        (
            "below-conda-softlink",
            conda_spec(
                "alias-owner",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![
                    regular_file("share/terminfo/x/xterm", b"conda\n"),
                    FixtureFileSpec::SoftLink {
                        rel_path: "lib/terminfo".to_string(),
                        target: "../share/terminfo".to_string(),
                    },
                ],
                Vec::new(),
            ),
            vec![("{data}/data/lib/terminfo/x/xterm", "wheel\n")],
            Vec::new(),
            "lib/terminfo".to_string(),
        ),
        (
            "below-conda-file",
            conda_spec(
                "file-owner",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![regular_file("share/snapdir", b"conda\n")],
                Vec::new(),
            ),
            vec![("{data}/data/share/snapdir/x.json", "{}\n")],
            Vec::new(),
            "share/snapdir".to_string(),
        ),
        (
            "conda-below-wheel-file",
            conda_spec(
                "below-owner",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![regular_file("share/snapfile/y", b"conda\n")],
                Vec::new(),
            ),
            vec![("{data}/data/share/snapfile", "wheel\n")],
            Vec::new(),
            "share/snapfile/y".to_string(),
        ),
        (
            "transient-data-dir",
            conda_spec(
                "data-dir-owner",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![regular_file(
                    &format!("{site_packages}/{{data}}/x"),
                    b"conda\n",
                )],
                Vec::new(),
            ),
            vec![("{data}/data/share/snap14.json", "{}\n")],
            Vec::new(),
            format!("{site_packages}/{{data}}/x"),
        ),
        (
            "conda-pycache",
            conda_spec(
                "hostpkg",
                "1.0.0",
                "0",
                &host,
                NoArchType::none(),
                vec![
                    regular_file(&format!("{site_packages}/hostpkg/__init__.py"), b"\n"),
                    regular_file(
                        &format!("{site_packages}/hostpkg/__pycache__/__init__.cpython-312.pyc"),
                        b"pyc\n",
                    ),
                ],
                Vec::new(),
            ),
            vec![("hostpkg/plugin.py", "X = 15\n")],
            Vec::new(),
            format!("{site_packages}/hostpkg/__pycache__/__init__.cpython-312.pyc"),
        ),
    ];
    for (index, (label, conda, files, scripts, path)) in relation_cases.into_iter().enumerate() {
        let version = format!("{}.0.0", 20 + index);
        let mut wheel_files_list = wheel_files(&[("Snap_Tool/__init__.py", b"X = 0\n")]);
        let data = format!("Snap_Tool-{version}.data");
        for (rel, content) in files {
            wheel_files_list.push((rel.replace("{data}", &data), content.as_bytes().to_vec()));
        }
        let console_scripts = scripts
            .into_iter()
            .map(|name| (name.to_string(), "Snap_Tool.cli:main".to_string()))
            .collect();
        let mut conda = conda;
        for file in &mut conda.files {
            if let FixtureFileSpec::Regular { rel_path, .. } = file {
                *rel_path = rel_path.replace("{data}", &data);
            }
        }
        let conda_rec = cached_conda_package(&archives_dir, &pkg_cache, &conda);
        let wheel_name = cached_wheel(
            &archives_dir,
            &pkg_cache,
            &wheel_spec("Snap_Tool", &version, wheel_files_list, console_scripts),
        );
        let package_key = format!(
            "{}-{}-{}",
            conda_rec.package_record.name.as_normalized(),
            conda_rec.package_record.version,
            conda_rec.package_record.build
        );
        let path = path.replace("{data}", &data);
        let lock = work.path().join(format!("{label}.lock"));
        lock_with(
            &lock,
            subdir,
            vec![py_rec.clone(), conda_rec],
            vec![pypi_lock_entry("Snap_Tool", &version, &wheel_name)],
        );
        let prefix = work.path().join(format!("prefix-{label}"));
        let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
        if let Err(reason) = refusal_gap(&out, &wheel_name, &package_key, &path, &prefix) {
            gaps.push(format!("{label}: {reason}"));
        }
    }

    // Each side also from `custom-pkgs/`: the conda package as a locked archive and as an
    // unmatched archive, and the wheel as an archive. `pkg-cache/` does not hold the build
    // `pyh_1`, so the conda package can only come from the archive.
    let custom_conda_dir = work.path().join("custom-pkgs-conda");
    let (_, shared_mod_custom_rec) =
        build_conda_archive(&custom_conda_dir, &shared_mod_spec("pyh_1"));
    let custom_wheel_dir = work.path().join("custom-pkgs-wheel");
    let dist_info_custom_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "snap_tool",
            "1.1.0",
            "0",
            &host,
            NoArchType::none(),
            // `install_wheel` writes `INSTALLER`, but the wheel archive does not hold it: only
            // the ownership of the whole `.dist-info` directory sees this collision.
            vec![regular_file(
                &format!("{site_packages}/Snap_Tool-1.1.0.dist-info/INSTALLER"),
                b"pip\n",
            )],
            Vec::new(),
        ),
    );
    let (_, dist_info_custom_whl) = build_wheel_archive(
        &custom_wheel_dir,
        &wheel_spec(
            "Snap_Tool",
            "1.1.0",
            wheel_files(&[("Snap_Tool/__init__.py", b"X = 11\n")]),
            Vec::new(),
        ),
    );
    let custom_cases = [
        (
            "locked-custom-conda",
            vec![py_rec.clone(), shared_mod_custom_rec.clone()],
            "2.0.0",
            payload_whl.as_str(),
            "shared-mod-1.0.0-pyh_1",
            shared_path.as_str(),
            Some(custom_conda_dir.as_path()),
        ),
        (
            "unmatched-custom-conda",
            vec![py_rec.clone()],
            "2.0.0",
            payload_whl.as_str(),
            "shared-mod-1.0.0-pyh_1",
            shared_path.as_str(),
            Some(custom_conda_dir.as_path()),
        ),
        (
            "custom-wheel",
            vec![py_rec.clone(), dist_info_custom_rec.clone()],
            "1.1.0",
            dist_info_custom_whl.as_str(),
            "snap_tool-1.1.0-0",
            "Snap_Tool-1.1.0.dist-info",
            Some(custom_wheel_dir.as_path()),
        ),
    ];
    for (label, conda, wheel_version, wheel_name, package_key, path, custom) in custom_cases {
        let lock = work.path().join(format!("{label}.lock"));
        lock_with(
            &lock,
            subdir,
            conda,
            vec![pypi_lock_entry("Snap_Tool", wheel_version, wheel_name)],
        );
        let prefix = work.path().join(format!("prefix-{label}"));
        let out = run_materialize(&lock, &pkg_cache, custom, &prefix, work.path());
        if let Err(reason) = refusal_gap(&out, wheel_name, package_key, path, &prefix) {
            gaps.push(format!("{label}: {reason}"));
        }
    }

    // A populated prefix: the new lock adds a conda package that writes a path of a wheel that
    // stays. The run refuses before any change, so the prefix keeps the state of the earlier run.
    let unrelated_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "unrelated",
            "1.0.0",
            "0",
            &host,
            NoArchType::none(),
            vec![regular_file("share/unrelated.txt", b"x\n")],
            Vec::new(),
        ),
    );
    let lock_v1 = work.path().join("populated-v1.lock");
    lock_with(
        &lock_v1,
        subdir,
        vec![py_rec.clone(), unrelated_rec.clone()],
        vec![pypi_lock_entry("Snap_Tool", "2.0.0", &payload_whl)],
    );
    let prefix = work.path().join("prefix-populated");
    let out_v1 = run_materialize(&lock_v1, &pkg_cache, None, &prefix, work.path());
    assert_eq!(
        out_v1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out_v1)
    );
    let shared_file = prefix.join(&shared_path);
    assert_eq!(fs::read(&shared_file).expect("wheel file"), b"from wheel\n");

    let lock_v2 = work.path().join("populated-v2.lock");
    lock_with(
        &lock_v2,
        subdir,
        vec![py_rec.clone(), unrelated_rec.clone(), payload_rec.clone()],
        vec![pypi_lock_entry("Snap_Tool", "2.0.0", &payload_whl)],
    );
    let out_v2 = run_materialize(&lock_v2, &pkg_cache, None, &prefix, work.path());
    let stderr_v2 = stderr_of(&out_v2);
    if out_v2.status.code() != Some(i32::from(EXIT_ERROR))
        || !stderr_v2.contains("both install")
        || !stderr_v2.contains(&payload_whl.to_ascii_lowercase())
        || !stderr_v2.contains("shared-mod-1.0.0-pyh_0")
        || !stderr_v2.contains(&shared_path)
    {
        gaps.push(format!(
            "populated: exit {:?}, stderr: {stderr_v2}",
            out_v2.status.code()
        ));
    }
    let record_names = conda_meta_record_names(&prefix);
    if record_names
        != BTreeSet::from([
            "python-3.12.16-0.json".to_string(),
            "unrelated-1.0.0-0.json".to_string(),
        ])
    {
        gaps.push(format!("populated: prefix records {record_names:?}"));
    }
    let shared_after = fs::read(&shared_file).expect("wheel file after the refused run");
    if shared_after != b"from wheel\n" {
        gaps.push(format!(
            "populated: the wheel file changed to {shared_after:?}"
        ));
    }

    assert!(gaps.is_empty(), "{}", gaps.join("\n"));
}

#[test]
fn scenario_wheel_data_categories_land_at_their_scheme_roots() {
    // Spec scenario "Wheel .data categories land at their scheme roots".
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    let py_rec = cached_conda_package(&archives_dir, &pkg_cache, &python_spec(subdir));
    let whl_name = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "8.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 8\n"),
                (
                    "Snap_Tool-8.0.0.data/scripts/snaptool",
                    b"#!/usr/bin/env python3\nfrom Snap_Tool import main\n",
                ),
                (
                    "Snap_Tool-8.0.0.data/data/share/snap_tool/config.json",
                    b"{}\n",
                ),
                ("Snap_Tool-8.0.0.data/headers/z.h", b"/* header */\n"),
                (
                    "Snap_Tool-8.0.0.data/purelib/plib/__init__.py",
                    b"from wheel\n",
                ),
                ("Snap_Tool-8.0.0.data/platlib/qlib/core.so", b"wheel\n"),
            ]),
            vec![("snapcmd".to_string(), "Snap_Tool.cli:main".to_string())],
        ),
    );
    let lock = work.path().join("scheme-roots.lock");
    lock_with(
        &lock,
        subdir,
        vec![py_rec],
        vec![pypi_lock_entry("Snap_Tool", "8.0.0", &whl_name)],
    );
    let prefix = work.path().join("scheme-roots-prefix");
    let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    for rel in [
        "bin/snaptool",
        "bin/snapcmd",
        "share/snap_tool/config.json",
        "include/python3.12/snap-tool/z.h",
        "lib/python3.12/site-packages/plib/__init__.py",
        "lib/python3.12/site-packages/qlib/core.so",
        "lib/python3.12/site-packages/Snap_Tool/__init__.py",
        "lib/python3.12/site-packages/Snap_Tool-8.0.0.dist-info/INSTALLER",
    ] {
        assert!(prefix.join(rel).is_file(), "missing `{rel}`");
    }
    let installer = fs::read_to_string(
        prefix.join("lib/python3.12/site-packages/Snap_Tool-8.0.0.dist-info/INSTALLER"),
    )
    .expect("INSTALLER");
    assert_eq!(installer.trim(), "inflexa-pkg");
}

#[test]
fn scenario_reserved_installer_directory_names_ignore_ascii_case() {
    // Spec scenario "A reserved installer directory in another ASCII case fails before mutation".
    let subdir = host_subdir();
    let host = subdir.as_str().to_string();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    let py_rec = cached_conda_package(&archives_dir, &pkg_cache, &python_spec(subdir));
    let py_only_lock = work.path().join("python-only.lock");
    lock_with(&py_only_lock, subdir, vec![py_rec.clone()], Vec::new());
    let mut gaps = Vec::new();

    // A conda package entry from `custom-pkgs/`.
    let custom_conda_dir = work.path().join("custom-pkgs-conda");
    build_conda_archive(
        &custom_conda_dir,
        &conda_spec(
            "case-meta",
            "1.0.0",
            "0",
            &host,
            NoArchType::none(),
            vec![regular_file("Conda-Meta/case-meta-1.0-0.json", b"{}\n")],
            Vec::new(),
        ),
    );
    let prefix = work.path().join("prefix-conda-entry");
    let out = run_materialize(
        &py_only_lock,
        &pkg_cache,
        Some(&custom_conda_dir),
        &prefix,
        work.path(),
    );
    let stderr = stderr_of(&out);
    if out.status.code() != Some(i32::from(EXIT_ERROR))
        || !stderr.contains("targets reserved installer directory")
        || !stderr.contains("Conda-Meta/case-meta-1.0-0.json")
        || !stderr.contains("case-meta-1.0.0-0")
        || prefix.exists()
    {
        gaps.push(format!(
            "conda entry: exit {:?}, prefix exists {}, stderr: {stderr}",
            out.status.code(),
            prefix.exists()
        ));
    }

    // A wheel archive entry from `custom-pkgs/`, then the same wheel from the cache, where the
    // `RECORD` entry carries the name.
    let custom_wheel_dir = work.path().join("custom-pkgs-wheel");
    let (whl, whl_name) = build_wheel_archive(
        &custom_wheel_dir,
        &wheel_spec(
            "Snap_Tool",
            "1.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 1\n"),
                ("Snap_Tool-1.0.0.data/data/Conda-Meta/planted.json", b"{}\n"),
            ]),
            Vec::new(),
        ),
    );
    let lock = work.path().join("case-wheel.lock");
    lock_with(
        &lock,
        subdir,
        vec![py_rec.clone()],
        vec![pypi_lock_entry("Snap_Tool", "1.0.0", &whl_name)],
    );
    let prefix = work.path().join("prefix-wheel-entry");
    let out = run_materialize(
        &lock,
        &pkg_cache,
        Some(&custom_wheel_dir),
        &prefix,
        work.path(),
    );
    let stderr = stderr_of(&out);
    if out.status.code() != Some(i32::from(EXIT_ERROR))
        || !stderr.contains("forbidden")
        || !stderr.contains("Conda-Meta/planted.json")
        || prefix.exists()
    {
        gaps.push(format!(
            "wheel archive entry: exit {:?}, prefix exists {}, stderr: {stderr}",
            out.status.code(),
            prefix.exists()
        ));
    }

    let stem = whl_name.strip_suffix(".whl").expect(".whl");
    cache_wheel_archive(&whl, &pkg_cache.join(stem));
    let prefix = work.path().join("prefix-wheel-record");
    let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    let stderr = stderr_of(&out);
    if out.status.code() != Some(i32::from(EXIT_ERROR))
        || !stderr.contains("reserved directory via")
        || !stderr.contains("Conda-Meta/planted.json")
        || prefix.exists()
    {
        gaps.push(format!(
            "cached wheel RECORD entry: exit {:?}, prefix exists {}, stderr: {stderr}",
            out.status.code(),
            prefix.exists()
        ));
    }

    // The same cached wheel with a `RECORD` that omits the file: only the directory walk of
    // `.data/data/` sees it, and `install_data` would move it before it fails on `RECORD`.
    let record_path = pkg_cache
        .join(stem)
        .join("Snap_Tool-1.0.0.dist-info/RECORD");
    let record = fs::read_to_string(&record_path).expect("read cached RECORD");
    let record: String = record
        .lines()
        .filter(|line| !line.contains("Conda-Meta"))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&record_path, record).expect("write cached RECORD");
    let prefix = work.path().join("prefix-wheel-data-dir");
    let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    let stderr = stderr_of(&out);
    if out.status.code() != Some(i32::from(EXIT_ERROR))
        || !stderr.contains("forbidden `.data/data/Conda-Meta` directory")
        || prefix.exists()
    {
        gaps.push(format!(
            "cached wheel .data/data directory: exit {:?}, prefix exists {}, stderr: {stderr}",
            out.status.code(),
            prefix.exists()
        ));
    }

    // An installed `RECORD` entry that names a shared scheme root in another case.
    let prefix = work.path().join("prefix-shared-root");
    let dist_info = prefix.join("lib/python3.12/site-packages/planted-1.0.0.dist-info");
    fs::create_dir_all(&dist_info).expect("plant dist-info");
    fs::write(dist_info.join("INSTALLER"), b"inflexa-pkg\n").expect("plant INSTALLER");
    fs::write(dist_info.join("RECORD"), b"../../../Bin,,\n").expect("plant RECORD");
    let out = run_materialize(&py_only_lock, &pkg_cache, None, &prefix, work.path());
    let stderr = stderr_of(&out);
    if out.status.code() != Some(i32::from(EXIT_ERROR))
        || !stderr.contains("targets shared prefix directory")
        || !stderr.contains("`Bin`")
        || !dist_info.join("RECORD").is_file()
    {
        gaps.push(format!(
            "installed RECORD entry: exit {:?}, stderr: {stderr}",
            out.status.code()
        ));
    }

    assert!(gaps.is_empty(), "{}", gaps.join("\n"));
}

#[test]
fn scenario_wheel_record_entry_owned_by_staying_conda_package_is_never_deleted() {
    // Spec scenario "Wheel RECORD entry owned by a staying conda package is never deleted".
    // `materialize` refuses to make a prefix with that overlap, so a prefix of another origin
    // holds it: the test plants the marked `RECORD`.
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    let py_rec = cached_conda_package(&archives_dir, &pkg_cache, &python_spec(subdir));
    let shared_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
            "shared-pkg",
            "1.0.0",
            "0",
            subdir.as_str(),
            NoArchType::none(),
            vec![regular_file(
                "lib/python3.12/site-packages/shared_mod/__init__.py",
                b"CONDA = 1\n",
            )],
            Vec::new(),
        ),
    );
    let lock = work.path().join("shared.lock");
    lock_with(&lock, subdir, vec![py_rec, shared_rec.clone()], Vec::new());
    let prefix = work.path().join("shared-prefix");
    let out_first = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    assert_eq!(
        out_first.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out_first)
    );

    let dist_info = prefix.join("lib/python3.12/site-packages/shared-wheel-1.0.0.dist-info");
    fs::create_dir_all(&dist_info).expect("plant dist-info");
    fs::write(dist_info.join("INSTALLER"), b"inflexa-pkg\n").expect("plant INSTALLER");
    fs::write(dist_info.join("RECORD"), b"shared_mod/__init__.py,,\n").expect("plant RECORD");

    let out_again = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    assert_eq!(
        out_again.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr: {}",
        stderr_of(&out_again)
    );
    let stderr = stderr_of(&out_again);
    assert!(
        stderr.contains("shared_mod/__init__.py") && stderr.contains("shared-pkg-1.0.0-0"),
        "got: {stderr}"
    );
    let shared_file = prefix.join("lib/python3.12/site-packages/shared_mod/__init__.py");
    assert_eq!(
        fs::read(&shared_file).expect("conda-owned file"),
        b"CONDA = 1\n"
    );
    assert!(dist_info.join("RECORD").is_file());
}
