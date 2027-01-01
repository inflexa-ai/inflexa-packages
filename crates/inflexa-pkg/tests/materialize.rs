mod elf_fixture;
mod json;

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

use elf_fixture::{x86_64_elf, x86_64_elf_with_interp};
use goblin::elf::header;
use inflexa_pkg::error::{EXIT_ERROR, EXIT_OK, EXIT_USAGE};
use inflexa_pkg::extract::sha256_hex;
use inflexa_pkg::materialize::FILES_SINCE;
use rattler_conda_types::compression_level::CompressionLevel;
use rattler_conda_types::package::{
    BuildString, EntryPoint, FileMode, IndexJson, LinkJson, NoArchLinks, PathType, PathsEntry,
    PathsJson, PrefixPlaceholder, PythonEntryPoints,
};
use rattler_conda_types::prefix_record::LinkType;
use rattler_conda_types::{
    NoArchType, PackageName, PackageRecord, PrefixRecord, RepoDataRecord, Subdir, VersionWithSource,
};
use rattler_digest::{Sha256, compute_bytes_digest, compute_file_digest};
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
                archive_files.push(full);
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
    let dist_name = spec.name.replace('-', "_");
    let filename = format!("{dist_name}-{}-{}.whl", spec.version, spec.tag);
    build_wheel_archive_as(out_dir, spec, &filename, &[&spec.tag])
}

/// Build `spec` under `filename`, with one `Tag:` line in `WHEEL` for each of `wheel_tags`.
fn build_wheel_archive_as(
    out_dir: &Path,
    spec: &WheelFixtureSpec,
    filename: &str,
    wheel_tags: &[&str],
) -> (PathBuf, String) {
    fs::create_dir_all(out_dir).expect("create wheel out dir");
    let dist_name = spec.name.replace('-', "_");
    let wheel_path = out_dir.join(filename);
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

    let mut wheel_txt =
        String::from("Wheel-Version: 1.0\nGenerator: test-fixture\nRoot-Is-Purelib: true\n");
    for tag in wheel_tags {
        wheel_txt.push_str(&format!("Tag: {tag}\n"));
    }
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
    (wheel_path, filename.to_string())
}

fn cache_wheel_archive(wheel_path: &Path, cache_dir: &Path) {
    fs::create_dir_all(cache_dir).expect("create wheel cache dir");
    let file = fs_err::File::open(wheel_path).expect("open wheel");
    uv_extract::unzip(file, cache_dir).expect("unzip wheel into cache");
}

fn regular_file(rel_path: &str, content: &[u8]) -> FixtureFileSpec {
    fixture_file(rel_path, content, false)
}

fn fixture_file(rel_path: &str, content: &[u8], executable: bool) -> FixtureFileSpec {
    FixtureFileSpec::Regular {
        rel_path: rel_path.to_string(),
        content: content.to_vec(),
        executable,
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

    let json_prefix = work.path().join("opt-tools-json");
    let run = json::run_json(
        "materialize",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--pkg-cache".as_ref(),
            pkg_cache.as_os_str(),
            "--env".as_ref(),
            "tools".as_ref(),
            "--prefix".as_ref(),
            json_prefix.as_os_str(),
        ],
    );
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "materialized", "{}", run.doc);
    assert_eq!(run.doc["environment"], "tools");
    assert_eq!(run.doc["prefix"], json_prefix.display().to_string());
    assert_eq!(run.doc["conda_packages"], 1, "{}", run.doc);
    let mode = run.doc["mode"].as_str().expect("mode");
    assert!(
        run.stderr.starts_with("materialized `tools`")
            && run
                .stderr
                .contains(&format!("(1 conda, 0 custom conda, 0 pypi, mode: {mode})")),
        "the report on stderr must match the result: {}",
        run.stderr
    );
    assert!(json_prefix.join("bin/samtools").is_file());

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
fn scenario_relative_prefix_normalization_and_existing_prefix_refusal() {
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

    // `materialize` only creates a prefix. A second run on the same relative prefix, even with a
    // smaller lock, exits before any write and leaves the files of the first run.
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
        Some(i32::from(EXIT_USAGE)),
        "stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        stderr2.contains("already exists and is not an empty directory")
            && stderr2.contains("rel-prefix"),
        "got: {stderr2}"
    );
    assert!(
        resolved_prefix
            .join("lib/python3.12/site-packages/rel_wheel/__init__.py")
            .is_file()
    );
    assert!(resolved_prefix.join("bin/rel-cli").is_file());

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
fn scenario_existing_prefix_is_refused_before_any_write() {
    // Spec scenario "An existing non-empty prefix is refused before any write".
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    let py_rec = cached_conda_package(&archives_dir, &pkg_cache, &python_spec(subdir));
    let lock = work.path().join("python.lock");
    lock_with(&lock, subdir, vec![py_rec], Vec::new());

    let assert_refused = |prefix: &Path, label: &str| {
        let out = run_materialize(&lock, &pkg_cache, None, prefix, work.path());
        let stderr = stderr_of(&out);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "{label}: stderr: {stderr}"
        );
        assert!(
            stderr.contains("already exists and is not an empty directory")
                && stderr.contains(&prefix.display().to_string()),
            "{label}: got: {stderr}"
        );
    };

    let non_empty = work.path().join("non-empty");
    fs::create_dir_all(&non_empty).expect("create non-empty prefix");
    fs::write(non_empty.join("keep.txt"), b"keep\n").expect("write keep.txt");
    assert_refused(&non_empty, "non-empty directory");
    let names: Vec<_> = fs::read_dir(&non_empty)
        .expect("read non-empty prefix")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("keep.txt")]);
    assert_eq!(
        fs::read(non_empty.join("keep.txt")).expect("keep.txt"),
        b"keep\n"
    );

    let file_prefix = work.path().join("file-prefix");
    fs::write(&file_prefix, b"a file\n").expect("write file prefix");
    assert_refused(&file_prefix, "regular file");
    assert_eq!(fs::read(&file_prefix).expect("file prefix"), b"a file\n");

    let link_target = work.path().join("empty-target");
    fs::create_dir_all(&link_target).expect("create empty link target");
    let link_prefix = work.path().join("link-prefix");
    symlink(&link_target, &link_prefix).expect("symlink prefix");
    assert_refused(&link_prefix, "symlink to an empty directory");
    assert_eq!(
        fs::read_dir(&link_target)
            .expect("read link target")
            .count(),
        0
    );

    let empty = work.path().join("empty");
    fs::create_dir_all(&empty).expect("create empty prefix");
    let out = run_materialize(&lock, &pkg_cache, None, &empty, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    assert!(empty.join("bin/python3.12").is_file());
    assert!(empty.join("conda-meta/python-3.12.16-0.json").is_file());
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
    let absent_prefix = work.path().join("absent-prefix");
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
            absent_prefix.to_str().expect("utf8"),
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
    assert!(!absent_prefix.exists());

    // 3. Locked custom `.whl` digest mismatch is rejected before the prefix exists (F3).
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
            absent_prefix.to_str().expect("utf8"),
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

    // 4. Locked custom `.conda` digest mismatch is rejected before the prefix exists (F3).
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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_conda_digest.status.code(), Some(i32::from(EXIT_ERROR)));
    let conda_digest_stderr = String::from_utf8_lossy(&out_conda_digest.stderr);
    assert!(
        conda_digest_stderr.contains("tampered-conda") && conda_digest_stderr.contains("sha256"),
        "expected sha256 mismatch for tampered-conda, got: {conda_digest_stderr}"
    );
    assert!(!absent_prefix.exists());

    // 5. Incomplete cached wheel (payload missing from RECORD) fails in preflight without
    //    creating the prefix (KT-6 + KT-8).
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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_inc.status.code(), Some(i32::from(EXIT_ERROR)));
    let inc_stderr = String::from_utf8_lossy(&out_inc.stderr);
    assert!(
        inc_stderr.contains("incomplete-whl") && inc_stderr.contains("incomplete_whl/__init__.py"),
        "expected missing payload error for incomplete-whl, got: {inc_stderr}"
    );
    assert!(!absent_prefix.exists());

    // 6. Corrupt custom `.whl` fails in preflight without creating the prefix (KT-6).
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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_zip.status.code(), Some(i32::from(EXIT_ERROR)));
    let bad_zip_stderr = String::from_utf8_lossy(&out_bad_zip.stderr);
    assert!(
        bad_zip_stderr.contains("corrupt_zip") && bad_zip_stderr.contains("zip"),
        "expected zip error for corrupt_zip, got: {bad_zip_stderr}"
    );
    assert!(!absent_prefix.exists());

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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_poison.status.code(), Some(i32::from(EXIT_ERROR)));
    let poison_stderr = String::from_utf8_lossy(&out_poison.stderr);
    assert!(
        poison_stderr.contains("conda-meta"),
        "expected forbidden conda-meta error, got: {poison_stderr}"
    );
    assert!(!absent_prefix.exists());

    // 7b. Mismatched wheel-named cache directory fails in preflight without creating the prefix (KT2-3).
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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_mismatch.status.code(), Some(i32::from(EXIT_ERROR)));
    let mismatch_stderr = String::from_utf8_lossy(&out_mismatch.stderr);
    assert!(
        mismatch_stderr.contains("actual-name"),
        "expected actual-name failure, got: {mismatch_stderr}"
    );
    assert!(!absent_prefix.exists());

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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_pct.status.code(), Some(i32::from(EXIT_ERROR)));
    let pct_stderr = String::from_utf8_lossy(&out_pct.stderr);
    assert!(
        pct_stderr.contains("sha256") && pct_stderr.contains("digest"),
        "percent-encoded .whl must still verify pinned digest, got: {pct_stderr}"
    );
    assert!(!absent_prefix.exists());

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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_whl_url.status.code(), Some(i32::from(EXIT_USAGE)));
    let bad_whl_url_stderr = String::from_utf8_lossy(&out_bad_whl_url.stderr);
    assert!(
        bad_whl_url_stderr.contains("not-a-wheel.whl"),
        "invalid locked .whl filename must fail with EXIT_USAGE, got: {bad_whl_url_stderr}"
    );
    assert!(!absent_prefix.exists());

    // 7d. Custom `.whl` with unknown `.data/` category or reserved console script fails in
    //     preflight without creating the prefix (KT2-8).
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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_bad_cat.status.code(), Some(i32::from(EXIT_ERROR)));
    let bad_cat_stderr = String::from_utf8_lossy(&out_bad_cat.stderr);
    assert!(
        bad_cat_stderr.contains("bogus") && bad_cat_stderr.contains(".data"),
        "expected unknown .data category error, got: {bad_cat_stderr}"
    );
    assert!(!absent_prefix.exists());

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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_res_script.status.code(), Some(i32::from(EXIT_ERROR)));
    let res_script_stderr = String::from_utf8_lossy(&out_res_script.stderr);
    assert!(
        res_script_stderr.contains("reserved") && res_script_stderr.contains("python"),
        "expected reserved script error, got: {res_script_stderr}"
    );
    assert!(!absent_prefix.exists());

    // 7e. Custom `.whl` with reserved `python` script inherited from `[DEFAULT]` in
    //     `entry_points.txt` fails in preflight without creating the prefix (KT3-1).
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
            absent_prefix.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(out_default_ep.status.code(), Some(i32::from(EXIT_ERROR)));
    let default_ep_stderr = String::from_utf8_lossy(&out_default_ep.stderr);
    assert!(
        default_ep_stderr.contains("reserved") && default_ep_stderr.contains("python"),
        "expected reserved script error via [DEFAULT] inheritance, got: {default_ep_stderr}"
    );
    assert!(!absent_prefix.exists());

    // 8. Custom `.whl` with forged `RECORD` targeting `../../../conda-meta/python-3.12.16-0.json`
    //    is healed: the conda-meta entry leaves RECORD and the unlisted file joins it (F4).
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

    // 4. Lockfile error on unsupported source URL must strip embedded credentials (F12).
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

    // 5. Custom `.conda` with `../escape.txt` in `info/paths.json` is rejected in preflight (F1).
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

    // 6. Read-only cached wheel with a symlink inside `.dist-info/` is rejected (F7).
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

    // 7. Lockfile conda URL and channel credentials are stripped before persisting conda-meta (F21).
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
fn scenario_r_finds_the_data_of_proj_in_its_own_share_folder() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let package_of = |name: &str, files: Vec<FixtureFileSpec>| {
        let none = NoArchType::none();
        let spec = conda_spec(name, "1.0", "0", subdir.as_str(), none, files, Vec::new());
        cached_conda_package(&archives_dir, &pkg_cache, &spec)
    };
    let package =
        |name: &str, file: &str| package_of(name, vec![regular_file(file, name.as_bytes())]);
    let r = package("r-base", "lib/R/share/licenses/GPL-2");
    let linked_share = vec![
        regular_file("resources/share/licenses/GPL-2", b"r-linked"),
        FixtureFileSpec::SoftLink {
            rel_path: "lib/R/share".to_string(),
            target: "../../resources/share".to_string(),
        },
    ];
    let r_linked = package_of("r-linked", linked_share);
    let proj = package("proj", "share/proj/proj.db");
    let own_data = package("r-own-proj", "lib/R/share/proj/proj.db");

    let materialize = |name: &str, conda: Vec<RepoDataRecord>| {
        let lock = work.path().join(format!("{name}.lock"));
        let prefix = work.path().join(name);
        lock_with(&lock, subdir, conda, Vec::new());
        let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
        assert!(out.status.success(), "{name}: {}", stderr_of(&out));
        prefix
    };
    let database = |prefix: &Path| fs::read_to_string(prefix.join("lib/R/share/proj/proj.db")).ok();

    let both = materialize("both", vec![r.clone(), proj.clone()]);
    assert_eq!(database(&both).as_deref(), Some("proj"));
    assert_eq!(
        fs::read_link(both.join("lib/R/share/proj")).expect("a link"),
        Path::new("../../../share/proj")
    );

    let only_r = materialize("only-r", vec![r.clone()]);
    assert!(only_r.join("lib/R/share/proj").symlink_metadata().is_err());

    let only_proj = materialize("only-proj", vec![proj.clone()]);
    assert!(!only_proj.join("lib").exists());

    let lock = work.path().join("linked.lock");
    lock_with(&lock, subdir, vec![r_linked, proj.clone()], Vec::new());
    let prefix = work.path().join("linked");
    let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    assert!(!out.status.success());
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("`lib/R/share` is not a real directory"),
        "{stderr}"
    );

    let own = materialize("own", vec![r, proj, own_data]);
    assert_eq!(database(&own).as_deref(), Some("r-own-proj"));
}

#[test]
fn scenario_clobbering_conda_packages_keep_one_file() {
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
        &[("default", vec![a_rec, b_rec], Vec::new())],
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

    // O5: `post_process` keeps one file. rattler picks it by the topological order of the
    // records, and for packages without dependencies `clobber-a` comes first.
    assert_eq!(
        fs::read_to_string(prefix.join("share/shared.txt")).expect("read shared.txt"),
        "from-a\n"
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

    // 2. An entry point and a hardlinked `bin/shared-cmd` file from `pkg-cache/` in one prefix
    //    never change the cached `pkg-cache/` source inode (F17).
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
    let p_ep = work.path().join("p-ep-atomic");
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
    // Rattler decides which of the two writers of `bin/shared-cmd` wins (map row O5). F17 needs
    // only that neither write goes through the cached inode.
    let prefix_cmd =
        fs::read_to_string(p_ep.join("bin/shared-cmd")).expect("read prefix shared-cmd");
    assert!(
        prefix_cmd == "ORIGINAL_CACHE_CONTENT\n"
            || prefix_cmd.contains("from ep_writer import main"),
        "got: {prefix_cmd}"
    );
    assert_eq!(
        fs::read_to_string(base_bin_cache.join("bin/shared-cmd")).expect("read cached shared-cmd"),
        "ORIGINAL_CACHE_CONTENT\n",
        "pkg-cache file must never be truncated in place by entry point creation"
    );

    // 3. Cached wheel with read-only nested `.dist-info/licenses/` directory installs on
    //    APFS/Linux (KT2-10).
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

    let lic_lock = work.path().join("lic.lock");
    write_lockfile(
        &lic_lock,
        subdir,
        &[(
            "default",
            vec![py_rec.clone()],
            vec![pypi_lock_entry("lic-wheel", "1.0.0", &lic_whl_name)],
        )],
    );
    let p_lic = work.path().join("p-lic");
    let out_lic = run_materialize_offline(
        &[
            "--lock",
            lic_lock.to_str().expect("utf8"),
            "--pkg-cache",
            pkg_cache.to_str().expect("utf8"),
            "--prefix",
            p_lic.to_str().expect("utf8"),
        ],
        work.path(),
    );
    assert_eq!(
        out_lic.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out_lic.stderr)
    );
    // Restore permissions in test cache so TempDir cleanup always succeeds.
    fs::set_permissions(&lic_subdir, fs::Permissions::from_mode(0o755))
        .expect("restore licenses dir perms");
    assert!(
        p_lic
            .join("lib/python3.12/site-packages/lic_wheel-1.0.0.dist-info/licenses/LICENSE.txt")
            .is_file()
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

    // 1. Custom wheel with `[console_scripts]\n./python = evil:main` and `../escaped = evil:main`
    //    must fail in preflight without creating the prefix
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
    }

    // 2. Custom wheel with `.data/scripts/python` must fail in preflight without creating the
    //    prefix (KT4-1).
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

    // 3. Cached unpacked wheel in `pkg-cache/` with `.data/scripts/python` must fail in preflight
    //    without creating the prefix (KT4-1).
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
    // softlink above a wheel path, a conda path below a wheel file, and the transient `.data` tree
    // of the wheel all overlap.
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

    // A conda `__pycache__/` next to a wheel file shares no path: both install.
    let hostpkg_rec = cached_conda_package(
        &archives_dir,
        &pkg_cache,
        &conda_spec(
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
    );
    let plugin_whl = cached_wheel(
        &archives_dir,
        &pkg_cache,
        &wheel_spec(
            "Snap_Tool",
            "40.0.0",
            wheel_files(&[
                ("Snap_Tool/__init__.py", b"X = 0\n"),
                ("hostpkg/plugin.py", b"X = 15\n"),
            ]),
            Vec::new(),
        ),
    );
    let lock = work.path().join("conda-pycache.lock");
    lock_with(
        &lock,
        subdir,
        vec![py_rec.clone(), hostpkg_rec],
        vec![pypi_lock_entry("Snap_Tool", "40.0.0", &plugin_whl)],
    );
    let prefix = work.path().join("prefix-conda-pycache");
    let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    if out.status.code() != Some(i32::from(EXIT_OK))
        || !prefix
            .join(format!(
                "{site_packages}/hostpkg/__pycache__/__init__.cpython-312.pyc"
            ))
            .is_file()
        || !prefix
            .join(format!("{site_packages}/hostpkg/plugin.py"))
            .is_file()
    {
        gaps.push(format!(
            "conda-pycache: exit {:?}, stderr: {}",
            out.status.code(),
            stderr_of(&out)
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

    assert!(gaps.is_empty(), "{}", gaps.join("\n"));
}

fn run_check(command: &str, prefix: &Path, pkg_cache: Option<&Path>) -> std::process::Output {
    let mut cmd = Command::new(bin());
    cmd.arg(command).arg("--prefix").arg(prefix);
    if let Some(cache) = pkg_cache {
        cmd.arg("--pkg-cache").arg(cache);
    }
    cmd.output().expect("run inflexa-pkg check")
}

// The copy rule of symlink mode: an ELF file that can be `/proc/self/exe` (`PT_INTERP` or
// `ET_EXEC`), a script with `#!` and an execute bit, and a script of `ld` are copies. Each other file
// is a symlink, also a shared library with an execute bit. `mixwheel` keeps its write bits, thus `uv` installs
// it with `LinkMode::Symlink`. `rowheel` has a read-only `RECORD`, thus the staged-metadata path
// installs it.
#[test]
fn scenario_symlink_mode_copies_each_file_that_depends_on_its_real_path_and_links_each_other_file()
{
    const INTERP: Option<&str> = Some("/lib64/ld-linux-x86-64.so.2");
    let elf = |e_type, interp| x86_64_elf_with_interp(e_type, &["libc.so.6"], &[], interp);
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("source-cache");
    let prefix = work.path().join("prefix");
    let lock_path = work.path().join("project.lock");

    let mut big_library = elf(header::ET_DYN, None);
    big_library.resize(256 * 1024, 0);
    let mut header_only_program = elf(header::ET_EXEC, INTERP);
    header_only_program.truncate(64);
    let python = cached_conda_package(&archives_dir, &source_cache, &python_spec(subdir));
    let mixpkg = cached_conda_package(
        &archives_dir,
        &source_cache,
        &conda_spec(
            "mixpkg",
            "1.0",
            "0",
            subdir.as_str(),
            NoArchType::none(),
            vec![
                fixture_file("bin/exec-no-interp", &elf(header::ET_EXEC, None), false),
                fixture_file("bin/pie", &elf(header::ET_DYN, INTERP), false),
                fixture_file("bin/script", b"#!/bin/sh\nexit 0\n", true),
                fixture_file("lib/libbig.so.1", &big_library, true),
                fixture_file("lib/libplain.so.1", &elf(header::ET_DYN, None), false),
                fixture_file("lib/obj.o", &elf(header::ET_REL, None), true),
                fixture_file("lib/bad.so", b"\x7fELF\x02\x01", true),
                fixture_file("lib/bad-phdr", &header_only_program, true),
                fixture_file("share/notes.sh", b"#!/bin/sh\n", false),
                fixture_file("share/data.txt", b"data\n", true),
                fixture_file(
                    "lib/libscript.so",
                    b"/* GNU ld script */\nGROUP ( /lib64/libc.so.6 )\n",
                    false,
                ),
                fixture_file("lib/libscript.a", b"INPUT ( -lother )\n", false),
                fixture_file("lib/libarchive.a", b"!<arch>\n", false),
                fixture_file("lib/libempty.so", b"", false),
            ],
            Vec::new(),
        ),
    );
    let mixwheel = cached_wheel(
        &archives_dir,
        &source_cache,
        &wheel_spec(
            "mixwheel",
            "1.0",
            vec![
                ("mixwheel/__init__.py".to_string(), b"X = 1\n".to_vec()),
                ("mixwheel/tool".to_string(), elf(header::ET_EXEC, INTERP)),
                ("mixwheel/_ext.so".to_string(), elf(header::ET_DYN, None)),
                (
                    "mixwheel-1.0.data/scripts/mixtool".to_string(),
                    elf(header::ET_EXEC, INTERP),
                ),
                (
                    "mixwheel-1.0.data/data/share/mixwheel/big.txt".to_string(),
                    vec![b'x'; 64 * 1024],
                ),
            ],
            Vec::new(),
        ),
    );
    let rowheel = cached_wheel(
        &archives_dir,
        &source_cache,
        &wheel_spec(
            "rowheel",
            "1.0",
            vec![
                ("rowheel/__init__.py".to_string(), b"Y = 1\n".to_vec()),
                ("rowheel/tool".to_string(), elf(header::ET_EXEC, INTERP)),
                ("rowheel/_ext.so".to_string(), elf(header::ET_DYN, None)),
            ],
            Vec::new(),
        ),
    );
    let mixwheel_stem = mixwheel.strip_suffix(".whl").expect(".whl");
    let rowheel_stem = rowheel.strip_suffix(".whl").expect(".whl");
    for (rel, mode) in [
        (format!("{mixwheel_stem}/mixwheel/_ext.so"), 0o755),
        (
            format!("{mixwheel_stem}/mixwheel-1.0.data/scripts/mixtool"),
            0o755,
        ),
        (format!("{rowheel_stem}/rowheel/_ext.so"), 0o755),
        (
            format!("{rowheel_stem}/rowheel-1.0.dist-info/RECORD"),
            0o444,
        ),
    ] {
        fs::set_permissions(source_cache.join(rel), fs::Permissions::from_mode(mode))
            .expect("chmod wheel file");
    }
    lock_with(
        &lock_path,
        subdir,
        vec![python, mixpkg],
        vec![
            pypi_lock_entry("mixwheel", "1.0", &mixwheel),
            pypi_lock_entry("rowheel", "1.0", &rowheel),
        ],
    );

    let xfs_cache = CrossFsReadOnlyCache::from_populated_dir_excluding(
        &source_cache,
        work.path(),
        &[mixwheel_stem],
    );
    let out = run_materialize(&lock_path, xfs_cache.path(), None, &prefix, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("mode: symlink"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let cache = fs::canonicalize(xfs_cache.path()).expect("canonical cache");
    let mixpkg_dir = cache.join("mixpkg-1.0-0");
    let mixwheel_dir = cache.join(mixwheel_stem);
    let rowheel_dir = cache.join(rowheel_stem);
    let site = "lib/python3.12/site-packages";
    let in_dir = |dir: &Path, rels: &[&str]| -> Vec<(String, PathBuf)> {
        rels.iter()
            .map(|rel| (rel.to_string(), dir.join(rel)))
            .collect()
    };

    let mixpkg_copies = in_dir(
        &mixpkg_dir,
        &[
            "bin/exec-no-interp",
            "bin/pie",
            "bin/script",
            "lib/libscript.so",
            "lib/libscript.a",
        ],
    );
    let mixpkg_links = in_dir(
        &mixpkg_dir,
        &[
            "lib/libbig.so.1",
            "lib/libplain.so.1",
            "lib/obj.o",
            "lib/bad.so",
            "lib/bad-phdr",
            "share/notes.sh",
            "share/data.txt",
            "lib/libarchive.a",
            "lib/libempty.so",
        ],
    );
    let mut copies = mixpkg_copies.clone();
    copies.extend([
        (
            "bin/python3.12".to_string(),
            cache.join("python-3.12.16-0/bin/python3.12"),
        ),
        (
            format!("{site}/mixwheel/tool"),
            mixwheel_dir.join("mixwheel/tool"),
        ),
        (
            "bin/mixtool".to_string(),
            mixwheel_dir.join("mixwheel-1.0.data/scripts/mixtool"),
        ),
        (
            format!("{site}/rowheel/tool"),
            rowheel_dir.join("rowheel/tool"),
        ),
    ]);
    let mut links = mixpkg_links.clone();
    links.extend([
        (
            format!("{site}/mixwheel/__init__.py"),
            mixwheel_dir.join("mixwheel/__init__.py"),
        ),
        (
            format!("{site}/mixwheel/_ext.so"),
            mixwheel_dir.join("mixwheel/_ext.so"),
        ),
        (
            "share/mixwheel/big.txt".to_string(),
            mixwheel_dir.join("mixwheel-1.0.data/data/share/mixwheel/big.txt"),
        ),
        (
            format!("{site}/rowheel/__init__.py"),
            rowheel_dir.join("rowheel/__init__.py"),
        ),
        (
            format!("{site}/rowheel/_ext.so"),
            rowheel_dir.join("rowheel/_ext.so"),
        ),
    ]);

    for (rel, cache_file) in &copies {
        let meta = fs::symlink_metadata(prefix.join(rel)).expect("lstat copy");
        let cache_meta = fs::metadata(cache_file).expect("stat cache file");
        assert!(
            meta.file_type().is_file(),
            "`{rel}` depends on its real path: a copy"
        );
        assert_eq!(meta.nlink(), 1, "`{rel}` is not a hardlink");
        assert_ne!(
            (meta.dev(), meta.ino()),
            (cache_meta.dev(), cache_meta.ino()),
            "`{rel}` is a new file"
        );
        assert_eq!(
            fs::read(prefix.join(rel)).expect("read copy"),
            fs::read(cache_file).expect("read cache file"),
            "`{rel}` has the content of its cache file"
        );
        assert_eq!(
            meta.permissions().mode() & 0o7777,
            cache_meta.permissions().mode() & 0o7777,
            "`{rel}` keeps the mode bits of its cache file"
        );
    }
    for (rel, cache_file) in &links {
        assert_eq!(
            fs::read_link(prefix.join(rel)).ok().as_ref(),
            Some(cache_file),
            "`{rel}` does not depend on its real path: a symlink to its cache file"
        );
    }

    let record = PrefixRecord::from_path(prefix.join("conda-meta/mixpkg-1.0-0.json"))
        .expect("read the prefix record");
    let path_type = |rel: &str| {
        record
            .paths_data
            .paths
            .iter()
            .find(|entry| entry.relative_path == Path::new(rel))
            .map(|entry| entry.path_type)
    };
    for (rels, expected) in [
        (
            &mixpkg_copies,
            rattler_conda_types::prefix_record::PathType::HardLink,
        ),
        (
            &mixpkg_links,
            rattler_conda_types::prefix_record::PathType::SoftLink,
        ),
    ] {
        for (rel, _) in rels {
            assert_eq!(path_type(rel), Some(expected), "path type of `{rel}`");
        }
    }

    let mut regular_files: Vec<(String, u64)> = walkdir::WalkDir::new(&prefix)
        .into_iter()
        .map(|entry| entry.expect("walk prefix"))
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| {
            let rel = entry
                .path()
                .strip_prefix(&prefix)
                .expect("in prefix")
                .display()
                .to_string();
            (rel, entry.metadata().expect("stat prefix file").len())
        })
        .filter(|(rel, _)| {
            rel != "CACHEDIR.TAG" && !rel.starts_with("conda-meta/") && !rel.contains(".dist-info/")
        })
        .collect();
    regular_files.sort();
    let mut expected: Vec<&str> = copies.iter().map(|(rel, _)| rel.as_str()).collect();
    expected.sort_unstable();
    assert_eq!(
        regular_files
            .iter()
            .map(|(rel, _)| rel.as_str())
            .collect::<Vec<_>>(),
        expected,
        "the copies are the only payload files of the prefix"
    );

    // The library with an execute bit (256 KiB) and the `.data` file (64 KiB) are symlinks, thus
    // the bytes of the prefix files are a small share of the payload.
    let payload: u64 = copies
        .iter()
        .chain(links.iter())
        .map(|(_, cache_file)| fs::metadata(cache_file).expect("stat cache file").len())
        .sum();
    let copied: u64 = regular_files.iter().map(|(_, len)| len).sum();
    assert!(
        copied * 10 < payload,
        "the prefix copies {copied} of {payload} payload bytes"
    );
}

// `libc.so` of a sysroot is a text file with absolute paths. `ld` puts the sysroot in front of them
// only when the real path of the file is in the sysroot. macOS has no such linker.
#[cfg(target_os = "linux")]
#[test]
fn scenario_the_linker_finds_the_libraries_of_a_sysroot_in_symlink_mode() {
    let ld = |args: &[&std::ffi::OsStr]| {
        let out = Command::new("ld").args(args).output().expect("run ld");
        assert!(out.status.success(), "ld {args:?}: {}", stderr_of(&out));
    };
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("source-cache");
    let prefix = work.path().join("prefix");
    let lock_path = work.path().join("project.lock");

    let data = work.path().join("data");
    let library = work.path().join("libdemo.so.6");
    fs::write(&data, b"demo").expect("write data");
    ld(&[
        "-shared".as_ref(),
        "-soname".as_ref(),
        "libdemo.so.6".as_ref(),
        "-o".as_ref(),
        library.as_os_str(),
        "-b".as_ref(),
        "binary".as_ref(),
        data.as_os_str(),
    ]);
    let sysroot = cached_conda_package(
        &archives_dir,
        &source_cache,
        &conda_spec(
            "sysroot_demo",
            "2.28",
            "0",
            subdir.as_str(),
            NoArchType::none(),
            vec![
                regular_file(
                    "demo/sysroot/usr/lib64/libdemo.so",
                    b"/* GNU ld script */\nGROUP ( /lib64/libdemo.so.6 )\n",
                ),
                regular_file(
                    "demo/sysroot/lib64/libdemo.so.6",
                    &fs::read(&library).expect("read library"),
                ),
            ],
            Vec::new(),
        ),
    );
    lock_with(&lock_path, subdir, vec![sysroot], Vec::new());

    let xfs_cache = CrossFsReadOnlyCache::from_populated_dir(&source_cache, work.path());
    let out = run_materialize(&lock_path, xfs_cache.path(), None, &prefix, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("mode: symlink"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let mut sysroot_flag = std::ffi::OsString::from("--sysroot=");
    sysroot_flag.push(prefix.join("demo/sysroot"));
    ld(&[
        sysroot_flag.as_ref(),
        "-shared".as_ref(),
        "-o".as_ref(),
        work.path().join("libuser.so").as_os_str(),
        "-L=/usr/lib64".as_ref(),
        "-ldemo".as_ref(),
    ]);
}

// Each symlink of the prefix whose canonical target is outside the prefix and outside the cache.
fn symlinks_outside(prefix: &Path, pkg_cache: &Path) -> Vec<String> {
    let roots = [
        fs::canonicalize(prefix).expect("canonical prefix"),
        fs::canonicalize(pkg_cache).expect("canonical cache"),
    ];
    walkdir::WalkDir::new(prefix)
        .into_iter()
        .map(|entry| entry.expect("walk prefix"))
        .filter(|entry| entry.path_is_symlink())
        .filter_map(|entry| {
            let target = fs::canonicalize(entry.path()).ok();
            match target {
                Some(t) if roots.iter().any(|root| t.starts_with(root)) => None,
                _ => Some(format!("{} -> {target:?}", entry.path().display())),
            }
        })
        .collect()
}

// The scenarios "An executable with a cross-package `$ORIGIN` dependency passes the audits"
// (#33) and "A prefix that materialize links into a read-only cache passes with the cache root"
// (#30). `libexec/elftool` needs `libfoo.so.1` of another package
// through `$ORIGIN/../lib`. It is a copy in the prefix, thus `ld.so` searches `lib/` of the
// prefix. A library searches the directory of its symlink, thus `libtooluser.so.1` finds
// `libfoo.so.1` of another package.
#[test]
fn scenario_an_executable_with_a_cross_package_origin_dependency_passes_the_audits() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("source-cache");
    let prefix = work.path().join("prefix");
    let lock_path = work.path().join("project.lock");

    let libpkg = cached_conda_package(
        &archives_dir,
        &source_cache,
        &conda_spec(
            "libpkg",
            "1.0",
            "0",
            subdir.as_str(),
            NoArchType::none(),
            vec![
                regular_file(
                    "lib/libfoo.so.1.0",
                    &x86_64_elf(header::ET_DYN, &["libc.so.6"], &["$ORIGIN"]),
                ),
                FixtureFileSpec::SoftLink {
                    rel_path: "lib/libfoo.so.1".to_string(),
                    target: "libfoo.so.1.0".to_string(),
                },
            ],
            Vec::new(),
        ),
    );
    let toolpkg = cached_conda_package(
        &archives_dir,
        &source_cache,
        &conda_spec(
            "toolpkg",
            "1.0",
            "0",
            subdir.as_str(),
            NoArchType::none(),
            vec![
                FixtureFileSpec::Regular {
                    rel_path: "bin/tool".to_string(),
                    content: b"#!/bin/sh\nexit 0\n".to_vec(),
                    executable: true,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "libexec/elftool".to_string(),
                    content: x86_64_elf(
                        header::ET_EXEC,
                        &["libtoolown.so.1", "libfoo.so.1", "libc.so.6"],
                        &["$ORIGIN/../lib"],
                    ),
                    executable: true,
                    placeholder: None,
                },
                regular_file(
                    "lib/libtoolown.so.1",
                    &x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
                ),
                regular_file(
                    "lib/libtooluser.so.1",
                    &x86_64_elf(header::ET_DYN, &["libfoo.so.1"], &["$ORIGIN"]),
                ),
            ],
            Vec::new(),
        ),
    );
    lock_with(&lock_path, subdir, vec![libpkg, toolpkg], Vec::new());

    let xfs_cache = CrossFsReadOnlyCache::from_populated_dir(&source_cache, work.path());
    let out = run_materialize(&lock_path, xfs_cache.path(), None, &prefix, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("mode: symlink"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let canonical_cache = fs::canonicalize(xfs_cache.path()).expect("canonical cache");
    for rel in ["bin/tool", "libexec/elftool"] {
        assert!(
            fs::symlink_metadata(prefix.join(rel))
                .expect("lstat executable")
                .file_type()
                .is_file(),
            "`{rel}` executes, thus it must be a copy"
        );
    }
    for rel in [
        "lib/libfoo.so.1.0",
        "lib/libtoolown.so.1",
        "lib/libtooluser.so.1",
    ] {
        let target = fs::read_link(prefix.join(rel)).expect("symlink mode entry");
        assert!(
            target.starts_with(&canonical_cache),
            "`{rel}` must link into the cache, got `{}`",
            target.display()
        );
    }
    assert_eq!(
        symlinks_outside(&prefix, xfs_cache.path()),
        Vec::<String>::new(),
        "each symlink of the prefix resolves inside the prefix or the cache root"
    );

    for command in ["elf-audit", "load-check"] {
        let out = run_check(command, &prefix, Some(xfs_cache.path()));
        assert_eq!(
            (out.status.code(), stderr_of(&out)),
            (Some(i32::from(EXIT_OK)), String::new()),
            "{command} with the cache root passes with no finding and no note: stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    let canonical_prefix = fs::canonicalize(&prefix).expect("canonical prefix");
    let out = run_check("elf-audit", &prefix, None);
    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let expected = format!(
        "  lib/libfoo.so.1.0 [{}]: ELF file symlink escapes prefix to `{}`",
        canonical_prefix.display(),
        canonical_cache
            .join("libpkg-1.0-0/lib/libfoo.so.1.0")
            .display()
    );
    assert!(
        stderr.contains(&expected),
        "elf-audit without the cache root keeps the rule of main, missing `{expected}` in: {stderr}"
    );

    let outside = work.path().join("host");
    let outside_lib = outside.join("libfoo.so.1.0");
    let outside_tool = outside.join("tool");
    fs::create_dir_all(&outside).expect("create outside dir");
    fs::copy(prefix.join("lib/libfoo.so.1.0"), &outside_lib).expect("copy library outside");
    fs::copy(prefix.join("bin/tool"), &outside_tool).expect("copy tool outside");
    for (rel, target) in [
        ("lib/libfoo.so.1.0", &outside_lib),
        ("bin/tool", &outside_tool),
    ] {
        fs::remove_file(prefix.join(rel)).expect("remove cache link");
        symlink(target, prefix.join(rel)).expect("link outside both roots");
    }
    let canonical_outside = fs::canonicalize(&outside).expect("canonical outside");
    for (command, expected) in [
        (
            "elf-audit",
            format!(
                "  lib/libfoo.so.1.0 [{}]: ELF file symlink escapes prefix to `{}`",
                canonical_prefix.display(),
                canonical_outside.join("libfoo.so.1.0").display()
            ),
        ),
        (
            "load-check",
            format!(
                "  [cli] bin/tool (package `toolpkg`) ({}): resolve path: symlink escapes prefix to `{}`",
                canonical_prefix.display(),
                canonical_outside.join("tool").display()
            ),
        ),
    ] {
        let out = run_check(command, &prefix, Some(xfs_cache.path()));
        let stderr = stderr_of(&out);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_ERROR)),
            "{command}: {stderr}"
        );
        assert!(
            stderr.contains(&expected),
            "{command}: missing `{expected}` in: {stderr}"
        );
    }
}

#[test]
fn scenario_url_wheel_dir_name_takes_precedence_for_non_normalized_wheels() {
    let work = TempDir::new().expect("tempdir");
    let subdir = host_subdir();
    let archives = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    fs::create_dir_all(pkg_cache.join("wheels")).expect("create wheels dir");

    let python = cached_conda_package(&archives, &pkg_cache, &python_spec(subdir));

    // Build a valid wheel for `ruamel-yaml 0.18.6` and unpack it under the non-normalized URL
    // basename `ruamel.yaml-0.18.6-py3-none-any` (matching `lock-packages.py`), alongside a
    // differently-populated normalized directory to prove `url_wheel_dir` takes precedence.
    let (wheel_path, _) = build_wheel_archive(
        &archives,
        &wheel_spec(
            "ruamel-yaml",
            "0.18.6",
            wheel_files(&[("ruamel_marker.py", b"SOURCE = 'url_stem'\n")]),
            Vec::new(),
        ),
    );
    let url_stem_dir = pkg_cache.join("wheels/ruamel.yaml-0.18.6-py3-none-any");
    cache_wheel_archive(&wheel_path, &url_stem_dir);

    let (norm_wheel_path, _) = build_wheel_archive(
        &archives,
        &wheel_spec(
            "ruamel-yaml",
            "0.18.6",
            wheel_files(&[("ruamel_marker.py", b"SOURCE = 'normalized_stem'\n")]),
            Vec::new(),
        ),
    );
    cache_wheel_archive(
        &norm_wheel_path,
        &pkg_cache.join("wheels/ruamel_yaml-0.18.6-py3-none-any"),
    );

    let pypi = PypiPackageData::Distribution(Box::new(PypiDistributionData {
        name: "ruamel-yaml".parse().expect("pkg name"),
        version: "0.18.6".parse().expect("version"),
        location: rattler_lock::UrlOrPath::Url(
            Url::parse(
                "https://files.pythonhosted.org/packages/ruamel.yaml-0.18.6-py3-none-any.whl",
            )
            .expect("wheel url"),
        )
        .into(),
        hash: None,
        requires_dist: Vec::new(),
        requires_python: None,
        index_url: None,
    }));

    let lock = work.path().join("project.lock");
    lock_with(&lock, subdir, vec![python], vec![pypi]);

    let prefix = work.path().join("env");
    let out = run_materialize(&lock, &pkg_cache, None, &prefix, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    let installed =
        fs::read_to_string(prefix.join("lib/python3.12/site-packages/ruamel_marker.py"))
            .expect("read installed marker");
    assert_eq!(installed, "SOURCE = 'url_stem'\n");

    // If the URL-stem directory is incomplete, materialize fails closed rather than falling back.
    fs::remove_dir_all(url_stem_dir.join("ruamel_yaml-0.18.6.dist-info"))
        .expect("corrupt url_stem dir");
    let prefix2 = work.path().join("env2");
    let bad = run_materialize(&lock, &pkg_cache, None, &prefix2, work.path());
    assert_eq!(bad.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        stderr_of(&bad).contains("is incomplete"),
        "stderr: {}",
        stderr_of(&bad)
    );
}

#[test]
fn scenario_materialize_reports_copied_executable_bytes_and_prefix_bytes_under_schema_1() {
    const INTERP: Option<&str> = Some("/lib64/ld-linux-x86-64.so.2");
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("source-cache");
    let lock_path = work.path().join("project.lock");

    let prog_bytes = x86_64_elf_with_interp(header::ET_EXEC, &["libc.so.6"], &[], INTERP);
    let script_bytes = b"#!/bin/sh\necho ok\n".to_vec();
    let mut big_lib = x86_64_elf_with_interp(header::ET_DYN, &["libc.so.6"], &[], None);
    big_lib.resize(256 * 1024, 0);
    // Large prefix-placeholder file (>10% of prefix) must be excluded from `copied_executable_bytes`.
    let mut placeholder_content = b"PREFIX=/opt/placeholder-root\n".to_vec();
    placeholder_content.resize(128 * 1024, b'P');

    let pkg = cached_conda_package(
        &archives_dir,
        &source_cache,
        &conda_spec(
            "sharepkg",
            "1.0",
            "0",
            subdir.as_str(),
            NoArchType::none(),
            vec![
                FixtureFileSpec::Regular {
                    rel_path: "bin/prog".to_string(),
                    content: prog_bytes.clone(),
                    executable: true,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "bin/helper".to_string(),
                    content: script_bytes.clone(),
                    executable: true,
                    placeholder: None,
                },
                FixtureFileSpec::Regular {
                    rel_path: "lib/libbig.so.1".to_string(),
                    content: big_lib.clone(),
                    executable: true,
                    placeholder: None,
                },
                FixtureFileSpec::SoftLink {
                    rel_path: "lib/libbig.so".to_string(),
                    target: "libbig.so.1".to_string(),
                },
                FixtureFileSpec::Regular {
                    rel_path: "share/placeholder.cfg".to_string(),
                    content: placeholder_content.clone(),
                    executable: false,
                    placeholder: Some(("/opt/placeholder-root".to_string(), FileMode::Text)),
                },
            ],
            Vec::new(),
        ),
    );
    lock_with(&lock_path, subdir, vec![pkg], Vec::new());

    // 1) Symlink mode: `copied_executable_bytes` equals strictly the `#33` copied files
    // (`bin/prog` + `bin/helper`), excluding the 128 KiB placeholder file and 256 KiB symlinked lib.
    let xfs_cache = CrossFsReadOnlyCache::from_populated_dir(&source_cache, work.path());
    let sym_prefix = work.path().join("prefix-symlink");
    let sym_run = json::run_json(
        "materialize",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--pkg-cache".as_ref(),
            xfs_cache.path().as_os_str(),
            "--env".as_ref(),
            "default".as_ref(),
            "--prefix".as_ref(),
            sym_prefix.as_os_str(),
        ],
    );
    assert_eq!(
        sym_run.code,
        i32::from(EXIT_OK),
        "stderr: {}",
        sym_run.stderr
    );
    assert_eq!(sym_run.doc["outcome"], "materialized", "{}", sym_run.doc);
    assert_eq!(sym_run.doc["mode"], "symlink", "{}", sym_run.doc);

    let expected_copied = u64::try_from(prog_bytes.len() + script_bytes.len()).expect("u64");
    let copied = sym_run.doc["copied_executable_bytes"]
        .as_u64()
        .expect("copied_executable_bytes u64");
    let prefix_bytes = sym_run.doc["prefix_bytes"]
        .as_u64()
        .expect("prefix_bytes u64");
    assert_eq!(
        copied, expected_copied,
        "copied_executable_bytes must count only #33 executable/script copies: {}",
        sym_run.doc
    );
    let min_expected_prefix = expected_copied
        + u64::try_from(big_lib.len()).expect("u64")
        + u64::try_from(placeholder_content.len()).expect("u64");
    // Alias symlink `lib/libbig.so -> libbig.so.1` must NOT double-count the 256 KiB library.
    let double_counted_floor = min_expected_prefix + u64::try_from(big_lib.len()).expect("u64");
    assert!(
        prefix_bytes >= min_expected_prefix && prefix_bytes < double_counted_floor,
        "prefix_bytes={prefix_bytes} expected in [{min_expected_prefix}, {double_counted_floor})"
    );
    assert!(
        copied * 10 <= prefix_bytes,
        "placeholder copy >10% must not push #33 share over 10%: copied={copied} prefix={prefix_bytes}"
    );

    // 2) Same-filesystem mode: `copied_executable_bytes` is 0 while `prefix_bytes` stays exact.
    let same_prefix = work.path().join("prefix-same-fs");
    let same_run = json::run_json(
        "materialize",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--pkg-cache".as_ref(),
            source_cache.as_os_str(),
            "--env".as_ref(),
            "default".as_ref(),
            "--prefix".as_ref(),
            same_prefix.as_os_str(),
        ],
    );
    assert_eq!(
        same_run.code,
        i32::from(EXIT_OK),
        "stderr: {}",
        same_run.stderr
    );
    assert_eq!(
        same_run.doc["copied_executable_bytes"].as_u64(),
        Some(0),
        "same-fs mode must report copied_executable_bytes == 0: {}",
        same_run.doc
    );
    let same_prefix_bytes = same_run.doc["prefix_bytes"]
        .as_u64()
        .expect("same-fs prefix_bytes u64");
    assert!(
        same_prefix_bytes >= min_expected_prefix && same_prefix_bytes < double_counted_floor,
        "same-fs prefix_bytes={same_prefix_bytes} expected in [{min_expected_prefix}, {double_counted_floor})"
    );
}

#[cfg(unix)]
#[test]
fn scenario_materialize_counts_pypi_wheel_33_copies_in_writable_and_readonly_cache() {
    use std::os::unix::fs::PermissionsExt;

    const INTERP: Option<&str> = Some("/lib64/ld-linux-x86-64.so.2");
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let source_cache = work.path().join("source-cache");
    let lock_path = work.path().join("project.lock");

    // Conda `python` package with one `#33`-copied shebang script `bin/python3.12`.
    let py_spec = python_spec(subdir);
    let py_script_len = b"#!/bin/sh\n".len();
    let py_rec = cached_conda_package(&archives_dir, &source_cache, &py_spec);

    let writable_elf = x86_64_elf_with_interp(header::ET_EXEC, &["libc.so.6"], &[], INTERP);
    let writable_script = b"#!/bin/sh\necho writable-wheel-tool\n".to_vec();
    let mut writable_so = x86_64_elf_with_interp(header::ET_DYN, &["libc.so.6"], &[], None);
    writable_so.resize(64 * 1024, 0);
    let writable_py = b"def main(): return 0\n".to_vec();

    let ro_elf = x86_64_elf_with_interp(header::ET_EXEC, &["libc.so.6"], &[], INTERP);
    let ro_script = b"#!/bin/sh\necho readonly-wheel-tool\n".to_vec();
    let mut ro_so = x86_64_elf_with_interp(header::ET_DYN, &["libc.so.6"], &[], None);
    ro_so.resize(64 * 1024, 0);
    let ro_py = b"def main(): return 0\n".to_vec();

    // Wheel 1 (writable metadata): exercises `copy_linked_wheel_programs` in symlink mode.
    let w_spec = wheel_spec(
        "wshare",
        "1.0.0",
        wheel_files(&[
            ("wshare/__init__.py", &writable_py),
            ("wshare/native_exe", &writable_elf),
            ("wshare/libwshare.so", &writable_so),
            ("wshare-1.0.0.data/scripts/wtool", &writable_script),
        ]),
        vec![("wshare-ep".to_string(), "wshare:main".to_string())],
    );
    let w_name = cached_wheel(&archives_dir, &source_cache, &w_spec);
    let w_stem = w_name.strip_suffix(".whl").expect(".whl");
    let w_dir = source_cache.join(w_stem);
    fs::set_permissions(
        w_dir.join("wshare/native_exe"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod wshare native_exe");
    fs::set_permissions(
        w_dir.join("wshare/libwshare.so"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod wshare lib");
    fs::set_permissions(
        w_dir.join("wshare-1.0.0.data/scripts/wtool"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod wshare script");

    // Wheel 2 (read-only RECORD): exercises `install_readonly_cached_wheel` (`link_wheel_payload_tree`).
    // Payload executables/scripts (`ro_exe`, `ro_script.sh`) go through `place_cache_file` under `#33`,
    // while `.data/scripts/` is copied by read-only metadata staging in all modes (excluded from `#33`).
    let ro_spec = wheel_spec(
        "roshare",
        "2.0.0",
        wheel_files(&[
            ("roshare/__init__.py", &ro_py),
            ("roshare/ro_exe", &ro_elf),
            ("roshare/ro_script.sh", &ro_script),
            ("roshare/libroshare.so", &ro_so),
            ("roshare-2.0.0.data/data/share/ro_note.txt", b"ro-data\n"),
        ]),
        vec![("roshare-ep".to_string(), "roshare:main".to_string())],
    );
    let ro_name = cached_wheel(&archives_dir, &source_cache, &ro_spec);
    let ro_dir = source_cache.join(ro_name.strip_suffix(".whl").expect(".whl"));
    fs::set_permissions(
        ro_dir.join("roshare/ro_exe"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod roshare exe");
    fs::set_permissions(
        ro_dir.join("roshare/ro_script.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod roshare script");
    fs::set_permissions(
        ro_dir.join("roshare/libroshare.so"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod roshare lib");
    fs::set_permissions(
        ro_dir.join("roshare-2.0.0.dist-info/RECORD"),
        fs::Permissions::from_mode(0o444),
    )
    .expect("chmod roshare RECORD 0444");

    lock_with(
        &lock_path,
        subdir,
        vec![py_rec],
        vec![
            pypi_lock_entry("wshare", "1.0.0", &w_name),
            pypi_lock_entry("roshare", "2.0.0", &ro_name),
        ],
    );

    // 1) Symlink mode: `copied_executable_bytes` equals strictly the `#33` copies across conda,
    // writable cached wheel, and read-only cached wheel, excluding symlinked `.py`/`.so` files
    // and freshly generated `console_scripts` entry points.
    let xfs_cache =
        CrossFsReadOnlyCache::from_populated_dir_excluding(&source_cache, work.path(), &[w_stem]);
    let sym_prefix = work.path().join("prefix-pypi-symlink");
    let sym_run = json::run_json(
        "materialize",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--pkg-cache".as_ref(),
            xfs_cache.path().as_os_str(),
            "--env".as_ref(),
            "default".as_ref(),
            "--prefix".as_ref(),
            sym_prefix.as_os_str(),
        ],
    );
    assert_eq!(
        sym_run.code,
        i32::from(EXIT_OK),
        "stderr: {}",
        sym_run.stderr
    );
    assert_eq!(sym_run.doc["mode"], "symlink", "{}", sym_run.doc);

    let expected_copied = u64::try_from(
        py_script_len + writable_elf.len() + writable_script.len() + ro_elf.len() + ro_script.len(),
    )
    .expect("u64");
    let copied = sym_run.doc["copied_executable_bytes"]
        .as_u64()
        .expect("copied_executable_bytes u64");
    let prefix_bytes = sym_run.doc["prefix_bytes"]
        .as_u64()
        .expect("prefix_bytes u64");
    assert_eq!(
        copied, expected_copied,
        "symlink mode must count exact #33 copies from conda + writable wheel + readonly wheel (excluding .py, .so, and entry points): {}",
        sym_run.doc
    );
    let min_prefix = expected_copied
        + u64::try_from(writable_so.len() + ro_so.len() + writable_py.len() + ro_py.len())
            .expect("u64");
    assert!(
        prefix_bytes >= min_prefix,
        "prefix_bytes={prefix_bytes} must include copied files and symlinked wheel libraries (>={min_prefix})"
    );

    // 2) Same-filesystem mode: `copied_executable_bytes` is 0 while `prefix_bytes` includes all files.
    let same_prefix = work.path().join("prefix-pypi-same-fs");
    let same_run = json::run_json(
        "materialize",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--pkg-cache".as_ref(),
            source_cache.as_os_str(),
            "--env".as_ref(),
            "default".as_ref(),
            "--prefix".as_ref(),
            same_prefix.as_os_str(),
        ],
    );
    assert_eq!(
        same_run.code,
        i32::from(EXIT_OK),
        "stderr: {}",
        same_run.stderr
    );
    assert_eq!(
        same_run.doc["copied_executable_bytes"].as_u64(),
        Some(0),
        "same-fs mode must report copied_executable_bytes == 0 for PyPI wheels: {}",
        same_run.doc
    );
    let same_prefix_bytes = same_run.doc["prefix_bytes"]
        .as_u64()
        .expect("same-fs prefix_bytes u64");
    assert!(
        same_prefix_bytes >= min_prefix,
        "same-fs prefix_bytes={same_prefix_bytes} expected >= {min_prefix}"
    );
}

/// Where `materialize` finds the wheel of a [`WheelIdentityCase`].
#[derive(Debug, Clone, Copy)]
enum WheelPlace {
    /// `pkg-cache/<stem of the file>/`: the exact directory when the lock names the same file,
    /// and a directory of the scan when it names another file or an sdist.
    StemDir,
    /// `pkg-cache/demo-1.0/`.
    NameDir,
    Custom,
}

/// One wheel of the package `demo`. Each fact that names it is a field.
struct WheelIdentityCase {
    what: &'static str,
    place: WheelPlace,
    /// The version and the filename of the lock entry. `None` for a custom wheel that no lock
    /// entry names.
    lock: Option<(&'static str, &'static str)>,
    file: &'static str,
    metadata_version: &'static str,
    wheel_tags: &'static [&'static str],
}

impl WheelIdentityCase {
    fn run(&self) -> std::process::Output {
        let subdir = host_subdir();
        let work = TempDir::new().expect("tempdir");
        let archives = work.path().join("archives");
        let pkg_cache = work.path().join("pkg-cache");
        let custom = work.path().join("custom");
        fs::create_dir_all(&custom).expect("custom dir");
        let python = cached_conda_package(&archives, &pkg_cache, &python_spec(subdir));

        let spec = wheel_spec(
            "demo",
            self.metadata_version,
            wheel_files(&[("demo_marker.py", b"")]),
            Vec::new(),
        );
        let out_dir = match self.place {
            WheelPlace::Custom => &custom,
            WheelPlace::StemDir | WheelPlace::NameDir => &archives,
        };
        let (wheel, _) = build_wheel_archive_as(out_dir, &spec, self.file, self.wheel_tags);
        match self.place {
            WheelPlace::StemDir => {
                let stem = self.file.strip_suffix(".whl").expect(".whl");
                cache_wheel_archive(&wheel, &pkg_cache.join(stem));
            }
            WheelPlace::NameDir => cache_wheel_archive(&wheel, &pkg_cache.join("demo-1.0")),
            WheelPlace::Custom => {}
        }

        let lock = work.path().join("project.lock");
        let pypi = self
            .lock
            .map(|(version, file)| pypi_lock_entry("demo", version, file));
        lock_with(&lock, subdir, vec![python], pypi.into_iter().collect());
        let prefix = work.path().join("env");
        let out = run_materialize(&lock, &pkg_cache, Some(&custom), &prefix, work.path());
        assert_eq!(
            out.status.success(),
            prefix
                .join("lib/python3.12/site-packages/demo_marker.py")
                .is_file(),
            "{}: {}",
            self.what,
            stderr_of(&out)
        );
        out
    }
}

const LOCAL: &str = "demo-1.0+local-py3-none-any.whl";
const PURE: &str = "demo-1.0-py3-none-any.whl";
const SDIST: &str = "demo-1.0.tar.gz";
const PY3: &[&str] = &["py3-none-any"];
/// It fits Python 3.12, and it is not the tag of [`PURE`].
const CP312: &[&str] = &["cp312-none-any"];

/// Spec: "The version of a wheel can leave out the local part".
#[test]
fn a_local_version_can_be_absent_from_the_lock_entry_and_from_metadata() {
    use WheelPlace::{Custom, StemDir};
    let case = |what, place, lock, metadata_version| WheelIdentityCase {
        what,
        place,
        lock,
        file: LOCAL,
        metadata_version,
        wheel_tags: PY3,
    };
    let failed: Vec<String> = [
        case(
            "exact dir, lock and METADATA without it",
            StemDir,
            Some(("1.0", LOCAL)),
            "1.0",
        ),
        case(
            "exact dir, METADATA without it",
            StemDir,
            Some(("1.0+local", LOCAL)),
            "1.0",
        ),
        case(
            "exact dir, lock without it",
            StemDir,
            Some(("1.0", LOCAL)),
            "1.0+local",
        ),
        case(
            "exact dir, all with it",
            StemDir,
            Some(("1.0+local", LOCAL)),
            "1.0+local",
        ),
        case("scan for an sdist", StemDir, Some(("1.0", SDIST)), "1.0"),
        case(
            "custom exact, both without it",
            Custom,
            Some(("1.0", LOCAL)),
            "1.0",
        ),
        case(
            "custom exact, METADATA without it",
            Custom,
            Some(("1.0+local", LOCAL)),
            "1.0",
        ),
        case(
            "custom for an sdist",
            Custom,
            Some(("1.0", SDIST)),
            "1.0+local",
        ),
        case("custom without a lock entry", Custom, None, "1.0"),
        WheelIdentityCase {
            file: "demo-1.0%2Blocal-py3-none-any.whl",
            ..case(
                "exact dir with the raw name of the URL",
                StemDir,
                Some(("1.0", "demo-1.0%2Blocal-py3-none-any.whl")),
                "1.0",
            )
        },
    ]
    .iter()
    .filter_map(|case| {
        let out = case.run();
        (!out.status.success()).then(|| format!("{}: {}", case.what, stderr_of(&out)))
    })
    .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// Spec: "Facts of different wheels are refused". Each message names the fact that differs.
#[test]
fn a_wheel_whose_facts_name_different_wheels_is_refused() {
    use WheelPlace::{Custom, NameDir, StemDir};
    let case = |what, place, lock, file, metadata_version, wheel_tags| WheelIdentityCase {
        what,
        place,
        lock,
        file,
        metadata_version,
        wheel_tags,
    };
    const LOCK_ENTRY: &str = "the lock entry names";
    const RAW: &str = "demo-1.0%2Blocal-py3-none-any.whl";
    const TWO: &str = "demo-1.0-cp311.py3-none-any.whl";
    const VARIANT: &str = "demo-1.0-py3-none-any-cuda130.whl";
    let line: &'static str = Box::leak(format!("py3-none-{}", ["any"; 64].join(".")).into());
    let long_line: &'static [&'static str] = Box::leak(Box::new([line]));
    let locked = Some(("1.0", PURE));
    let sdist = Some(("1.0", SDIST));
    let build = Some(("1.0", "demo-1.0-1-py3-none-any.whl"));
    let cases = [
        (
            case("exact dir, METADATA", StemDir, locked, PURE, "2.0", PY3),
            "METADATA",
        ),
        (
            case(
                "exact dir, lock entry",
                StemDir,
                Some(("2.0", PURE)),
                PURE,
                "1.0",
                PY3,
            ),
            LOCK_ENTRY,
        ),
        (
            case(
                "raw dir, lock entry",
                StemDir,
                Some(("2.0", RAW)),
                RAW,
                "2.0",
                PY3,
            ),
            LOCK_ENTRY,
        ),
        (
            case(
                "raw dir, METADATA",
                StemDir,
                Some(("1.0", RAW)),
                RAW,
                "2.0",
                PY3,
            ),
            "METADATA",
        ),
        (
            case("custom, METADATA", Custom, locked, PURE, "2.0", PY3),
            "METADATA",
        ),
        (
            case("exact dir, WHEEL", StemDir, locked, PURE, "1.0", CP312),
            "no tag in common",
        ),
        (
            case("scan, WHEEL", StemDir, sdist, PURE, "1.0", CP312),
            "no tag in common",
        ),
        (
            case("custom exact, WHEEL", Custom, locked, PURE, "1.0", CP312),
            "no tag in common",
        ),
        (
            case("custom fallback, WHEEL", Custom, build, PURE, "1.0", CP312),
            "no tag in common",
        ),
        (
            case(
                "custom for an sdist, WHEEL",
                Custom,
                sdist,
                PURE,
                "1.0",
                CP312,
            ),
            "no tag in common",
        ),
        (
            case("custom alone, WHEEL", Custom, None, PURE, "1.0", CP312),
            "no tag in common",
        ),
        (
            case(
                "the common tag does not fit",
                StemDir,
                Some(("1.0", TWO)),
                TWO,
                "1.0",
                &["cp311.cp312-none-any"],
            ),
            "does not fit",
        ),
        (
            case(
                "name dir, Python ABI",
                NameDir,
                sdist,
                PURE,
                "1.0",
                &["cp311-none-any"],
            ),
            "does not fit",
        ),
        (
            case(
                "WHEEL variant",
                StemDir,
                locked,
                PURE,
                "1.0",
                &["py3-none-any-cuda130"],
            ),
            "variant",
        ),
        (
            case("custom variant", Custom, None, VARIANT, "1.0", PY3),
            "variant",
        ),
        (
            case(
                "WHEEL variant with a build tag",
                StemDir,
                locked,
                PURE,
                "1.0",
                &["py3-none-any", "1-py3-none-any-cuda130"],
            ),
            "`1-py3-none-any-cuda130`",
        ),
        (
            case(
                "WHEEL variant with a wrong label",
                StemDir,
                locked,
                PURE,
                "1.0",
                &["py3-none-any", "py3-none-any-CUDA"],
            ),
            "`py3-none-any-CUDA`",
        ),
        (
            case(
                "WHEEL line without a limit",
                StemDir,
                locked,
                PURE,
                "1.0",
                long_line,
            ),
            "longer than 255 bytes",
        ),
    ];
    let failed: Vec<String> = cases
        .iter()
        .filter_map(|(case, fact)| {
            let out = case.run();
            let stderr = stderr_of(&out);
            // A lock entry that contradicts itself is an error of the lockfile.
            let code = if *fact == LOCK_ENTRY {
                EXIT_USAGE
            } else {
                EXIT_ERROR
            };
            let refused = out.status.code() == Some(i32::from(code)) && stderr.contains(fact);
            (!refused).then(|| {
                format!(
                    "{}: exit {:?}, not {fact:?}: {stderr}",
                    case.what,
                    out.status.code()
                )
            })
        })
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// A wheel of `demo` in the store of a [`SelectionCase`].
struct StoredWheel {
    /// The directory in `pkg-cache/`. `None` puts the archive into `custom-pkgs/`.
    dir: Option<&'static str>,
    file: &'static str,
    metadata_version: &'static str,
    wheel_tags: &'static [&'static str],
}

fn cached(dir: &'static str, metadata_version: &'static str) -> StoredWheel {
    StoredWheel {
        dir: Some(dir),
        file: PURE,
        metadata_version,
        wheel_tags: PY3,
    }
}

fn custom(file: &'static str, metadata_version: &'static str) -> StoredWheel {
    StoredWheel {
        dir: None,
        file,
        metadata_version,
        wheel_tags: PY3,
    }
}

/// A lock entry and more than one wheel, or one wheel that is not the locked file.
struct SelectionCase {
    what: &'static str,
    version: &'static str,
    file: &'static str,
    pinned: bool,
    wheels: Vec<StoredWheel>,
    /// The index of the wheel that is installed, or the refusal.
    expected: Result<usize, &'static str>,
}

impl SelectionCase {
    fn gap(&self) -> Option<String> {
        let subdir = host_subdir();
        let work = TempDir::new().expect("tempdir");
        let archives = work.path().join("archives");
        let pkg_cache = work.path().join("pkg-cache");
        let custom_pkgs = work.path().join("custom");
        fs::create_dir_all(&custom_pkgs).expect("custom dir");
        let python = cached_conda_package(&archives, &pkg_cache, &python_spec(subdir));
        let mut locked_sha256 = rattler_digest::compute_bytes_digest::<Sha256>(b"-");
        for (index, wheel) in self.wheels.iter().enumerate() {
            let marker = index.to_string();
            let spec = wheel_spec(
                "demo",
                wheel.metadata_version,
                wheel_files(&[("demo_marker.py", marker.as_bytes())]),
                Vec::new(),
            );
            let out_dir = match wheel.dir {
                Some(_) => archives.join(&marker),
                None => custom_pkgs.clone(),
            };
            let (path, _) = build_wheel_archive_as(&out_dir, &spec, wheel.file, wheel.wheel_tags);
            if let Some(dir) = wheel.dir {
                cache_wheel_archive(&path, &pkg_cache.join("wheels").join(dir));
            }
            if wheel.file == self.file {
                locked_sha256 = compute_file_digest::<Sha256>(&path).expect("wheel sha256");
            }
        }
        let hash = self.pinned.then_some(PackageHashes::Sha256(locked_sha256));
        let lock = work.path().join("project.lock");
        let pypi = pypi_lock_entry_with_hash("demo", self.version, self.file, hash);
        lock_with(&lock, subdir, vec![python], vec![pypi]);
        let prefix = work.path().join("env");
        let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &prefix, work.path());
        let stderr = stderr_of(&out);
        let installed =
            fs::read_to_string(prefix.join("lib/python3.12/site-packages/demo_marker.py"));
        let met = match self.expected {
            Ok(index) => installed.as_deref().ok() == Some(index.to_string().as_str()),
            Err(message) => {
                out.status.code() == Some(i32::from(EXIT_ERROR))
                    && installed.is_err()
                    && stderr.contains(message)
            }
        };
        (!met).then(|| {
            format!(
                "{}: exit {:?}, installed {installed:?}, expected {:?}: {stderr}",
                self.what,
                out.status.code(),
                self.expected
            )
        })
    }
}

/// Spec: "A lock entry selects one wheel".
#[test]
fn a_lock_entry_selects_one_wheel() {
    const PURE_DIR: &str = "demo-1.0-py3-none-any";
    const LOCAL_DIR: &str = "demo-1.0+local-py3-none-any";
    const RAW_DIR: &str = "demo-1.0%2Blocal-py3-none-any";
    const BUILD_1: &str = "demo-1.0-1-py3-none-any.whl";
    const BUILD_2: &str = "demo-1.0-2-py3-none-any.whl";
    const OTHER_PLATFORM: &str = "demo-1.0-cp312-cp312-win32.whl";
    const ABSENT: &str = "is absent from";
    let locked_file = |what, file, wheels, expected| SelectionCase {
        what,
        version: "1.0",
        file,
        pinned: true,
        wheels,
        expected,
    };
    const SBSA: &[&str] = &["py3-none-manylinux2014_sbsa"];
    let sdist = |what, version, wheels, expected| SelectionCase {
        what,
        version,
        file: SDIST,
        pinned: true,
        wheels,
        expected,
    };
    let gaps: Vec<String> = [
        locked_file(
            "the cache has another build of the locked file",
            BUILD_2,
            vec![cached("demo-1.0-1-py3-none-any", "1.0")],
            Err(ABSENT),
        ),
        locked_file(
            "the cache has another tag than the locked file",
            "demo-1.0-cp312-none-any.whl",
            vec![StoredWheel {
                wheel_tags: &["cp312-none-any", "py3-none-any"],
                ..cached(PURE_DIR, "1.0")
            }],
            Err(ABSENT),
        ),
        locked_file(
            "the cache has another version under its raw name",
            PURE,
            vec![cached(RAW_DIR, "1.0")],
            Err(ABSENT),
        ),
        locked_file(
            "the cache has another spelling of the version",
            PURE,
            vec![cached("demo-1.0.0-py3-none-any", "1.0.0")],
            Err(ABSENT),
        ),
        locked_file(
            "the cache has a directory without a filename",
            PURE,
            vec![cached("demo-1.0", "1.0")],
            Err(ABSENT),
        ),
        SelectionCase {
            pinned: false,
            ..locked_file(
                "without a hash, another build of the version",
                BUILD_2,
                vec![cached("demo-1.0-1-py3-none-any", "1.0")],
                Ok(0),
            )
        },
        SelectionCase {
            pinned: false,
            ..locked_file(
                "without a hash, a tag that the locked file does not have",
                "demo-1.0-cp312-none-any.whl",
                vec![StoredWheel {
                    wheel_tags: &["cp312-none-any", "py3-none-any"],
                    ..cached(PURE_DIR, "1.0")
                }],
                Err("no tag in common"),
            )
        },
        SelectionCase {
            pinned: false,
            ..locked_file(
                "without a hash, METADATA has another local version than the locked file",
                "demo-1.0+a-py3-none-any.whl",
                vec![cached("demo-1.0", "1.0+b")],
                Err("`METADATA` names"),
            )
        },
        SelectionCase {
            pinned: false,
            ..locked_file(
                "without a hash, METADATA leaves out the local version of the locked file",
                "demo-1.0+a-py3-none-any.whl",
                vec![cached("demo-1.0", "1.0")],
                Ok(0),
            )
        },
        SelectionCase {
            pinned: false,
            ..locked_file(
                "without a hash, another version",
                PURE,
                vec![cached(LOCAL_DIR, "1.0")],
                Err(ABSENT),
            )
        },
        locked_file(
            "the raw name of the locked file has another spelling",
            PURE,
            vec![cached("Demo-1.0-py3-none-any", "1.0")],
            Ok(0),
        ),
        locked_file(
            "a custom wheel with a local version is not the locked file",
            PURE,
            vec![cached(PURE_DIR, "1.0"), custom(LOCAL, "1.0+local")],
            Err("conflicts with"),
        ),
        locked_file(
            "a custom wheel with another spelling of the version is not the locked file",
            PURE,
            vec![
                cached(PURE_DIR, "1.0"),
                custom("demo-1.0.0-py3-none-any.whl", "1.0.0"),
            ],
            Err("conflicts with"),
        ),
        locked_file(
            "a custom wheel with another build is not the locked file",
            PURE,
            vec![cached(PURE_DIR, "1.0"), custom(BUILD_1, "1.0")],
            Err("conflicts with"),
        ),
        locked_file(
            "a custom wheel for another platform",
            PURE,
            vec![
                cached(PURE_DIR, "1.0"),
                StoredWheel {
                    wheel_tags: &["cp312-cp312-win32"],
                    ..custom(OTHER_PLATFORM, "1.0")
                },
            ],
            Ok(0),
        ),
        locked_file(
            "a custom wheel of another version for another platform",
            PURE,
            vec![
                cached(PURE_DIR, "1.0"),
                StoredWheel {
                    wheel_tags: &["cp312-cp312-win32"],
                    ..custom("demo-2.0-cp312-cp312-win32.whl", "2.0")
                },
            ],
            Err("conflicts with"),
        ),
        locked_file(
            "WHEEL of the locked file in the cache has another platform",
            PURE,
            vec![StoredWheel {
                wheel_tags: SBSA,
                ..cached(PURE_DIR, "1.0")
            }],
            Ok(0),
        ),
        locked_file(
            "WHEEL of the locked file in custom-pkgs has another platform",
            PURE,
            vec![StoredWheel {
                wheel_tags: SBSA,
                ..custom(PURE, "1.0")
            }],
            Ok(0),
        ),
        locked_file(
            "METADATA of the locked file has another version",
            PURE,
            vec![cached(PURE_DIR, "2.0")],
            Err("METADATA"),
        ),
        locked_file(
            "the locked file is for another platform",
            OTHER_PLATFORM,
            vec![cached("demo-1.0-cp312-cp312-win32", "1.0")],
            Err("does not fit"),
        ),
        SelectionCase {
            pinned: false,
            ..locked_file(
                "without a hash, WHEEL has another platform",
                PURE,
                vec![StoredWheel {
                    wheel_tags: SBSA,
                    ..cached(PURE_DIR, "1.0")
                }],
                Err("no tag in common"),
            )
        },
        locked_file(
            "a custom wheel that is the locked file, and a cached one with other bytes",
            PURE,
            vec![cached(PURE_DIR, "1.0"), custom(PURE, "1.0")],
            Ok(1),
        ),
        sdist(
            "the exact version wins in the cache",
            "1.0",
            vec![cached(LOCAL_DIR, "1.0+local"), cached(PURE_DIR, "1.0")],
            Ok(1),
        ),
        sdist(
            "the exact version wins in custom-pkgs",
            "1.0",
            vec![cached(LOCAL_DIR, "1.0+local"), custom(PURE, "1.0")],
            Ok(1),
        ),
        sdist(
            "the exact version wins over a directory without a filename",
            "1.0+local",
            vec![cached("demo-1.0", "1.0"), cached(LOCAL_DIR, "1.0")],
            Ok(1),
        ),
        sdist(
            "a directory without a filename that does not fit",
            "1.0",
            vec![
                StoredWheel {
                    wheel_tags: &["cp311-none-any"],
                    ..cached("demo-1.0", "1.0")
                },
                cached(PURE_DIR, "1.0"),
            ],
            Ok(1),
        ),
        sdist(
            "a wheel with a local version, alone",
            "1.0",
            vec![cached(LOCAL_DIR, "1.0")],
            Ok(0),
        ),
        sdist(
            "METADATA leaves out the local version of the directory",
            "1.0+local",
            vec![cached("demo-1.0+local", "1.0")],
            Ok(0),
        ),
        sdist(
            "METADATA has a local version that the directory leaves out",
            "1.0",
            vec![cached("demo-1.0", "1.0+local")],
            Ok(0),
        ),
        sdist(
            "METADATA has another version than a directory without a filename",
            "1.0",
            vec![cached("demo-1.0", "2.0")],
            Err("`METADATA` names `demo 2.0`, not `demo 1.0`"),
        ),
        sdist(
            "the raw directory has another tag than WHEEL",
            "1.0",
            vec![StoredWheel {
                wheel_tags: CP312,
                ..cached(RAW_DIR, "1.0")
            }],
            Err("no tag in common"),
        ),
        sdist(
            "a directory name with a wrong label",
            "1.0",
            vec![cached("demo-1.0-py3-none-any-CUDA", "1.0")],
            Err(ABSENT),
        ),
    ]
    .iter()
    .filter_map(SelectionCase::gap)
    .collect();
    assert!(gaps.is_empty(), "{}", gaps.join("\n"));
}

#[test]
fn a_custom_conda_with_a_long_record_is_refused_at_its_index() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives_dir = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let custom_pkgs = work.path().join("custom-pkgs");
    let prefix = work.path().join("prefix");
    let lock = work.path().join("project.lock");
    fs::create_dir_all(&custom_pkgs).expect("create custom-pkgs");
    let python = cached_conda_package(&archives_dir, &pkg_cache, &python_spec(subdir));
    lock_with(&lock, subdir, vec![python], Vec::new());

    let mut info = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::GNULongName);
    header.set_size((1 << 20) + 1);
    header.set_cksum();
    info.append(&header, std::io::repeat(b'n').take((1 << 20) + 1))
        .expect("append record");
    let index = format!(
        r#"{{"name":"demo","version":"1","build":"0","build_number":0,"subdir":"{subdir}","depends":[]}}"#
    );
    for (name, content) in [("info/a", ""), ("info/index.json", index.as_str())] {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        info.append_data(&mut header, name, content.as_bytes())
            .expect("append");
    }
    let info = info.into_inner().expect("finish tar");
    let archive = fs::File::create(custom_pkgs.join("demo-1-0.conda")).expect("create .conda");
    let mut zip = ZipWriter::new(archive);
    zip.start_file(
        "info-demo-1-0.tar.zst",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .expect("start entry");
    zip.write_all(&zstd::encode_all(&info[..], 1).expect("compress"))
        .expect("write entry");
    zip.finish().expect("finish .conda");

    let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &prefix, work.path());
    let stderr = stderr_of(&out);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("failed to read `info/index.json` from custom package")
            && stderr.contains("a tar record has more than 1048576 bytes"),
        "stderr: {stderr}"
    );
    assert!(!prefix.exists());
}

/// Write the package of a `.conda` archive as a `.tar.bz2` archive in `out_dir`, with its record.
fn repack_as_tar_bz2(
    conda: &Path,
    record: &RepoDataRecord,
    out_dir: &Path,
) -> (PathBuf, RepoDataRecord) {
    let tree = TempDir::new().expect("tree tempdir");
    rattler_package_streaming::fs::extract(conda, tree.path()).expect("extract .conda");
    let files: Vec<PathBuf> = walkdir::WalkDir::new(tree.path())
        .into_iter()
        .map(|entry| entry.expect("walk tree"))
        .filter(|entry| !entry.file_type().is_dir())
        .map(walkdir::DirEntry::into_path)
        .collect();
    let name = conda
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".conda"))
        .expect(".conda name");
    fs::create_dir_all(out_dir).expect("create out dir");
    let archive = out_dir.join(format!("{name}.tar.bz2"));
    rattler_package_streaming::write::write_tar_bz2_package(
        fs::File::create(&archive).expect("create .tar.bz2"),
        tree.path(),
        &files,
        CompressionLevel::Default,
        None,
        None,
    )
    .expect("write .tar.bz2");
    let mut record = record.clone();
    record.package_record.sha256 =
        Some(compute_file_digest::<Sha256>(&archive).expect("archive sha256"));
    record.package_record.md5 = None;
    record.url = Url::parse(&format!(
        "https://conda.anaconda.org/conda-forge/noarch/{name}.tar.bz2"
    ))
    .expect("archive URL");
    (archive, record)
}

#[test]
fn scenario_custom_tar_bz2_archive_unpacks_and_two_formats_of_a_package_are_refused() {
    // Spec scenarios "Custom conda archive unpacks into the prefix and records metadata" and
    // "A package in two conda formats is refused".
    let work = TempDir::new().expect("work tempdir");
    let pkg_cache = work.path().join("pkg-cache");
    let custom_pkgs = work.path().join("custom-pkgs");
    fs::create_dir_all(&pkg_cache).expect("create pkg-cache");
    let (conda, record) = build_conda_archive(
        &work.path().join("archives"),
        &conda_spec(
            "tifffile",
            "2020.6.3",
            "py_0",
            "noarch",
            NoArchType::generic(),
            vec![FixtureFileSpec::Regular {
                rel_path: "share/tifffile/data.txt".to_string(),
                content: b"from-tar-bz2\n".to_vec(),
                executable: false,
                placeholder: None,
            }],
            Vec::new(),
        ),
    );
    let (_, record) = repack_as_tar_bz2(&conda, &record, &custom_pkgs);
    let lock = work.path().join("legacy.lock");
    lock_with(&lock, host_subdir(), vec![record], Vec::new());

    let prefix = work.path().join("prefix");
    let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &prefix, work.path());
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        stderr_of(&out)
    );
    assert_eq!(
        fs::read_to_string(prefix.join("share/tifffile/data.txt")).expect("read data"),
        "from-tar-bz2\n"
    );
    assert!(
        prefix
            .join("conda-meta/tifffile-2020.6.3-py_0.json")
            .is_file()
    );

    let empty_lock = work.path().join("empty.lock");
    lock_with(&empty_lock, host_subdir(), Vec::new(), Vec::new());
    let unlocked = work.path().join("unlocked");
    let out = run_materialize(
        &empty_lock,
        &pkg_cache,
        Some(&custom_pkgs),
        &unlocked,
        work.path(),
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    let record: serde_json::Value = serde_json::from_slice(
        &fs::read(unlocked.join("conda-meta/tifffile-2020.6.3-py_0.json")).expect("read record"),
    )
    .expect("parse record");
    assert_eq!(record["fn"], "tifffile-2020.6.3-py_0.tar.bz2");

    fs::copy(&conda, custom_pkgs.join("tifffile-2020.6.3-py_0.conda")).expect("copy .conda");
    let refused = work.path().join("refused");
    let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &refused, work.path());
    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(
        stderr.contains("duplicate custom conda package `tifffile-2020.6.3-py_0`"),
        "{stderr}"
    );
    assert!(!refused.exists());
}

#[test]
fn scenario_an_archive_of_the_lock_comes_before_a_cached_package_with_other_bytes() {
    let work = TempDir::new().expect("work tempdir");
    let pkg_cache = work.path().join("pkg-cache");
    let custom_pkgs = work.path().join("custom-pkgs");
    let demo = |content: &[u8]| {
        conda_spec(
            "demo",
            "1.0",
            "0",
            "noarch",
            NoArchType::generic(),
            vec![FixtureFileSpec::Regular {
                rel_path: "share/demo.txt".to_string(),
                content: content.to_vec(),
                executable: false,
                placeholder: None,
            }],
            Vec::new(),
        )
    };
    let base = cached_conda_package(&work.path().join("base"), &pkg_cache, &demo(b"base"));
    let (_, project) = build_conda_archive(&custom_pkgs, &demo(b"project"));
    let lock = work.path().join("project.lock");

    lock_with(&lock, host_subdir(), vec![project], Vec::new());
    let prefix = work.path().join("prefix");
    let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &prefix, work.path());
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert_eq!(
        fs::read_to_string(prefix.join("share/demo.txt")).expect("read demo.txt"),
        "project"
    );

    lock_with(&lock, host_subdir(), vec![base], Vec::new());
    let refused = work.path().join("refused");
    let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &refused, work.path());
    let stderr = stderr_of(&out);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(
        stderr.contains("`demo-1.0-0`") && stderr.contains("sha256 digest mismatch"),
        "{stderr}"
    );
    assert!(!refused.exists());
}

#[test]
fn scenario_materialize_takes_the_directory_that_fetch_writes() {
    let subdir = host_subdir();
    let work = TempDir::new().expect("work tempdir");
    let archives = work.path().join("archives");
    let pkg_cache = work.path().join("pkg-cache");
    let python = cached_conda_package(&archives, &pkg_cache, &python_spec(subdir));
    let (tool_archive, mut tool) = build_conda_archive(
        &archives,
        &conda_spec(
            "tool",
            "1.0",
            "0",
            "noarch",
            NoArchType::generic(),
            vec![regular_file("share/tool.txt", b"tool")],
            Vec::new(),
        ),
    );
    tool.url = Url::from_file_path(&tool_archive).expect("tool URL");
    let (wheel, wheel_name) = build_wheel_archive(
        &archives,
        &wheel_spec(
            "demo",
            "1.0",
            wheel_files(&[("demo.py", b"demo")]),
            Vec::new(),
        ),
    );
    let sha256 = compute_file_digest::<Sha256>(&wheel).expect("wheel sha256");
    let demo = PypiPackageData::Distribution(Box::new(PypiDistributionData {
        name: "demo".parse().expect("name"),
        version: "1.0".parse().expect("version"),
        location: Verbatim::from(UrlOrPath::Url(
            Url::from_file_path(&wheel).expect("wheel URL"),
        )),
        index_url: None,
        hash: Some(PackageHashes::Sha256(sha256)),
        requires_dist: Vec::new(),
        requires_python: None,
    }));
    let base_lock = work.path().join("base.lock");
    lock_with(&base_lock, subdir, vec![python.clone()], Vec::new());
    let lock = work.path().join("project.lock");
    lock_with(&lock, subdir, vec![python, tool], vec![demo]);

    let custom_pkgs = work.path().join("custom-pkgs/default");
    let out = Command::new(bin())
        .args(["fetch", "--lock"])
        .arg(&lock)
        .arg("--base-lock")
        .arg(&base_lock)
        .arg("--out")
        .arg(&custom_pkgs)
        .output()
        .expect("run fetch");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    assert!(custom_pkgs.join(wheel_name).is_file());

    let prefix = work.path().join("prefix");
    let out = run_materialize(&lock, &pkg_cache, Some(&custom_pkgs), &prefix, work.path());
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_of(&out));
    for (path, content) in [
        ("share/tool.txt", "tool"),
        ("lib/python3.12/site-packages/demo.py", "demo"),
    ] {
        assert_eq!(
            fs::read_to_string(prefix.join(path)).expect("installed file"),
            content
        );
    }
}

/// Each path of a tree, with its type and mode, and its content or its target.
type Tree = std::collections::BTreeMap<PathBuf, (u32, Vec<u8>)>;

fn tree(root: &Path) -> Tree {
    walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .map(|entry| {
            let entry = entry.expect("walk");
            let meta = entry.path().symlink_metadata().expect("lstat");
            let content = if meta.is_symlink() {
                let target = fs::read_link(entry.path()).expect("read_link");
                target.into_os_string().into_encoded_bytes()
            } else if meta.is_file() {
                fs::read(entry.path()).expect("read")
            } else {
                Vec::new()
            };
            let path = entry.path().strip_prefix(root).expect("below the root");
            (path.to_path_buf(), (meta.mode(), content))
        })
        .collect()
}

/// A base image, and the packages of a project on it. Each prefix is made at `env`, as the ones of
/// the images are made at `/opt/env`.
struct OnBase {
    work: TempDir,
    conda: Vec<RepoDataRecord>,
    pypi: Vec<PypiPackageData>,
}

struct Made {
    out: std::process::Output,
    json: serde_json::Value,
    tree: Tree,
}

impl Made {
    /// The result without what names the way of the run.
    fn outcome(&self) -> (Option<i32>, serde_json::Value, &Tree) {
        let mut json = self.json.clone();
        if let Some(fields) = json.as_object_mut() {
            fields.remove("layer");
            fields.remove("complete_because");
        }
        (self.out.status.code(), json, &self.tree)
    }
}

impl OnBase {
    fn new() -> Self {
        let mut base = Self {
            work: TempDir::new().expect("work tempdir"),
            conda: Vec::new(),
            pypi: Vec::new(),
        };
        let lib = base.arch(
            "lib",
            "1.0",
            vec![
                regular_file("lib/liba.txt", b"liba"),
                with_prefix("share/lib/prefix.txt", FileMode::Text, false),
                FixtureFileSpec::SoftLink {
                    rel_path: "lib64".to_string(),
                    target: "lib".to_string(),
                },
            ],
        );
        let python = base.cached(&python_spec(host_subdir()));
        let lib = base.cached(&lib);
        let wheel = base.wheel("base-wheel", "1.0", "base_wheel.py", &["base-script"]);
        cache_wheel_archive(
            &wheel.0,
            &base.path("base/pkg-cache/base_wheel-1.0-py3-none-any"),
        );
        fs::remove_file(&wheel.0).expect("no archive in the project");
        base.conda = vec![python, lib];
        base.pypi = vec![wheel.1];
        base.make_ready();
        base
    }

    fn path(&self, path: &str) -> PathBuf {
        self.work.path().join(path)
    }

    fn arch(&self, name: &str, version: &str, files: Vec<FixtureFileSpec>) -> CondaFixtureSpec {
        let subdir = host_subdir();
        conda_spec(
            name,
            version,
            "0",
            subdir.as_str(),
            NoArchType::none(),
            files,
            Vec::new(),
        )
    }

    /// A package of `pkg-cache/`.
    fn cached(&self, spec: &CondaFixtureSpec) -> RepoDataRecord {
        cached_conda_package(&self.path("archives"), &self.path("base/pkg-cache"), spec)
    }

    /// A package of `custom-pkgs/`.
    fn new_conda(&self, spec: &CondaFixtureSpec) -> RepoDataRecord {
        build_conda_archive(&self.path("custom-pkgs"), spec).1
    }

    /// A package of `custom-pkgs/` with one file.
    fn new_file(&self, name: &str, path: &str) -> RepoDataRecord {
        self.new_conda(&self.arch(name, "1.0", vec![regular_file(path, name.as_bytes())]))
    }

    /// A wheel of `custom-pkgs/`, and its lock entry with a digest.
    fn wheel(
        &self,
        name: &str,
        version: &str,
        file: &str,
        scripts: &[&str],
    ) -> (PathBuf, PypiPackageData) {
        let scripts = scripts
            .iter()
            .map(|script| (script.to_string(), "demo:main".to_string()));
        let files = wheel_files(&[(file, name.as_bytes())]);
        let spec = wheel_spec(name, version, files, scripts.collect());
        let (path, file) = build_wheel_archive(&self.path("custom-pkgs"), &spec);
        let sha256 = compute_file_digest::<Sha256>(&path).expect("sha256");
        let hash = Some(PackageHashes::Sha256(sha256));
        (path, pypi_lock_entry_with_hash(name, version, &file, hash))
    }

    /// Write `base.lock`, `base-env/`, and `manifest.json`.
    fn make_ready(&self) {
        let made = self.run("default", self.conda.clone(), self.pypi.clone(), None);
        assert!(made.out.status.success(), "{}", stderr_of(&made.out));
        fs::rename(self.path("made"), self.path("base/base-env")).expect("move base-env");
        fs::rename(self.path("project.lock"), self.path("base/base.lock")).expect("move the lock");
        self.write_manifest();
    }

    fn write_manifest(&self) {
        let lock = self.path("base/base.lock");
        let lock = compute_file_digest::<Sha256>(&lock).expect("sha256");
        let manifest = serde_json::json!({
            "inflexa_pkg_version": env!("CARGO_PKG_VERSION"),
            "base_lock": { "sha256": sha256_hex(&lock) },
            "environments": {
                "default": { "prefix": self.path("env") },
                "tools": { "prefix": self.path("env") },
            },
        });
        let to = self.path("base/manifest.json");
        fs::write(to, manifest.to_string()).expect("write the manifest");
    }

    fn edit_manifest(&self, change: &dyn Fn(&mut serde_json::Value)) {
        let path = self.path("base/manifest.json");
        let text = fs::read(&path).expect("read the manifest");
        let mut manifest = serde_json::from_slice(&text).expect("parse the manifest");
        change(&mut manifest);
        fs::write(path, manifest.to_string()).expect("write the manifest");
    }

    /// Materialize at `env`, and move the result to `made`.
    fn run(
        &self,
        environment: &str,
        conda: Vec<RepoDataRecord>,
        pypi: Vec<PypiPackageData>,
        base: Option<&Path>,
    ) -> Made {
        let lock = self.path("project.lock");
        write_lockfile(&lock, host_subdir(), &[(environment, conda, pypi)]);
        fs::create_dir_all(self.path("custom-pkgs")).expect("create custom-pkgs");
        let cache = self.path("base/pkg-cache");
        self.materialize(environment, &cache, &self.path("env"), base)
    }

    fn materialize(
        &self,
        environment: &str,
        pkg_cache: &Path,
        prefix: &Path,
        base: Option<&Path>,
    ) -> Made {
        let mut args = vec!["--json", "--env", environment];
        let (lock, custom) = (self.path("project.lock"), self.path("custom-pkgs"));
        for (flag, path) in [
            ("--lock", Some(lock.as_path())),
            ("--pkg-cache", Some(pkg_cache)),
            ("--custom-pkgs", Some(custom.as_path())),
            ("--prefix", Some(prefix)),
            ("--base", base),
        ] {
            if let Some(path) = path {
                args.extend([flag, path.to_str().expect("UTF-8")]);
            }
        }
        let out = run_materialize_offline(&args, self.work.path());
        let made = self.path("made");
        if made.exists() {
            fs::remove_dir_all(&made).expect("delete the earlier result");
        }
        if prefix.exists() {
            fs::rename(prefix, &made).expect("move the prefix");
        }
        let tree = if made.exists() {
            tree(&made)
        } else {
            Tree::new()
        };
        let json = serde_json::from_slice(&out.stdout).expect("JSON result");
        Made { out, json, tree }
    }

    /// The packages of the base with more ones, without and with `--base`.
    fn both(&self, conda: Vec<RepoDataRecord>, pypi: Vec<PypiPackageData>) -> (Made, Made) {
        let complete = self.run("default", conda.clone(), pypi.clone(), None);
        let base = self.path("base");
        let with_base = self.run("default", conda, pypi, Some(&base));
        (complete, with_base)
    }

    fn with(&self, more: Vec<RepoDataRecord>) -> Vec<RepoDataRecord> {
        self.conda.iter().cloned().chain(more).collect()
    }

    /// With `--base`, the run gives what it gives without it, and `reason` in one line.
    fn assert_complete(
        &self,
        conda: Vec<RepoDataRecord>,
        pypi: Vec<PypiPackageData>,
        reason: &str,
    ) {
        let (complete, with_base) = self.both(conda, pypi);
        let stderr = stderr_of(&with_base.out);
        assert!(
            complete.outcome() == with_base.outcome(),
            "{reason}: {stderr}"
        );
        assert_ne!(with_base.json["layer"], true, "{reason}");
        if with_base.out.status.success() {
            let because = with_base.json["complete_because"].as_str();
            assert!(because.is_some_and(|of| of.contains(reason)), "{because:?}");
        }
        let notes: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("note: "))
            .collect();
        assert_eq!(notes.len(), 1, "{reason}: {stderr}");
        assert!(notes[0].contains(reason), "{reason}: {stderr}");
    }

    /// With `--base`, the run writes only new paths, and with the ready environment they are the
    /// complete one.
    fn assert_layer(&self, conda: Vec<RepoDataRecord>, pypi: Vec<PypiPackageData>) -> Made {
        let (complete, layer) = self.both(conda, pypi);
        assert!(
            complete.out.status.success(),
            "{}",
            stderr_of(&complete.out)
        );
        assert!(layer.out.status.success(), "{}", stderr_of(&layer.out));
        assert_eq!(complete.json["layer"], false);
        assert_eq!(layer.json["layer"], true, "{}", stderr_of(&layer.out));
        for run in [&complete, &layer] {
            assert_eq!(
                run.json.get("complete_because"),
                Some(&serde_json::Value::Null)
            );
        }
        let ready = tree(&self.path("base/base-env"));
        for (path, entry) in &layer.tree {
            // `rattler` writes these two into each prefix.
            let is_of_each = ["CACHEDIR.TAG", "conda-meta/history"].map(Path::new);
            let can_be_in_both = is_folder(entry) || is_of_each.contains(&path.as_path());
            let hidden = ready.get(path);
            assert!(
                hidden.is_none() || can_be_in_both && hidden == Some(entry),
                "{} is hidden",
                path.display()
            );
        }
        assert_same(&complete.tree, &mount(ready, &layer.tree));
        layer
    }

    /// As `assert_layer` for a package of the base that moves, with the whiteouts of the layer.
    #[cfg(target_os = "linux")]
    fn assert_whiteouts(&self, conda: Vec<RepoDataRecord>, whiteouts: &[&str]) {
        let (complete, layer) = self.both(conda, self.pypi.clone());
        for run in [&complete, &layer] {
            assert!(run.out.status.success(), "{}", stderr_of(&run.out));
        }
        assert_eq!(layer.json["layer"], true, "{}", stderr_of(&layer.out));
        let found: Vec<_> = layer
            .tree
            .iter()
            .filter(|(_, entry)| is_whiteout(entry))
            .map(|(path, _)| path.to_str().expect("UTF-8"))
            .collect();
        assert_eq!(found, whiteouts);
        let ready = tree(&self.path("base/base-env"));
        assert_same(&complete.tree, &mount(ready, &layer.tree));
    }
}

fn is_folder(entry: &(u32, Vec<u8>)) -> bool {
    entry.0 & 0o170_000 == 0o040_000
}

fn is_whiteout(entry: &(u32, Vec<u8>)) -> bool {
    entry.0 & 0o170_000 == 0o020_000
}

/// What overlayfs shows: a path of the layer wins, and only a folder shows the paths of `ready` below it.
fn mount(mut ready: Tree, layer: &Tree) -> Tree {
    for (path, entry) in layer {
        let is_below_folder = is_folder(entry) && ready.get(path).is_none_or(is_folder);
        ready.retain(|of, _| is_below_folder || !of.starts_with(path));
        if !is_whiteout(entry) {
            ready.insert(path.clone(), entry.clone());
        }
    }
    ready
}

fn assert_same(complete: &Tree, merged: &Tree) {
    let differs = |path: &&PathBuf| complete.get(*path) != merged.get(*path);
    let paths: std::collections::BTreeSet<_> = complete.keys().chain(merged.keys()).collect();
    let differences: Vec<_> = paths.into_iter().filter(differs).collect();
    assert!(differences.is_empty(), "{differences:?}");
}

/// A file with the path of the prefix.
fn with_prefix(path: &str, mode: FileMode, executable: bool) -> FixtureFileSpec {
    let placeholder = format!("/placeholder{}", "_".repeat(200));
    let content = match mode {
        FileMode::Text => format!("prefix={placeholder}/bin\n"),
        FileMode::Binary => format!("prefix={placeholder}/bin\0end"),
    };
    FixtureFileSpec::Regular {
        rel_path: path.to_string(),
        content: content.into_bytes(),
        executable,
        placeholder: Some((placeholder, mode)),
    }
}

#[test]
fn scenario_an_install_that_only_adds_packages_gets_a_layer() {
    let base = OnBase::new();
    let tool = base.new_conda(&base.arch(
        "tool",
        "1.0",
        vec![
            with_prefix("bin/tool", FileMode::Text, true),
            with_prefix("lib/libtool.txt", FileMode::Binary, false),
            regular_file("lib/tool/data/x.txt", b"x"),
            FixtureFileSpec::SoftLink {
                rel_path: "lib/libtool-link.txt".to_string(),
                target: "libtool.txt".to_string(),
            },
        ],
    ));
    let pure = base.new_conda(&conda_spec(
        "pure",
        "1.0",
        "0",
        "noarch",
        NoArchType::python(),
        vec![regular_file("site-packages/pure/__init__.py", b"pure")],
        vec!["pure-script = pure:main".to_string()],
    ));
    let (_, wheel) = base.wheel("demo", "1.0", "demo.py", &["demo-script"]);
    let pypi = [base.pypi.clone(), vec![wheel]].concat();

    let layer = base.assert_layer(base.with(vec![tool, pure]), pypi);
    for path in [
        "bin/tool",
        "bin/pure-script",
        "bin/demo-script",
        "lib/python3.12/site-packages/pure/__init__.py",
        "conda-meta/tool-1.0-0.json",
    ] {
        assert!(layer.tree.contains_key(Path::new(path)), "{path}");
    }
    let env = base.path("env");
    let (_, script) = &layer.tree[Path::new("bin/tool")];
    assert_eq!(
        *script,
        format!("prefix={}/bin\n", env.display()).into_bytes()
    );
    let count = |field: &str| layer.json[field].as_u64();
    assert_eq!(count("custom_conda_packages"), Some(2));
    assert_eq!(
        (count("conda_packages"), count("pypi_packages")),
        (Some(0), Some(1))
    );
}

#[test]
fn scenario_a_package_of_the_base_that_leaves_gives_the_complete_environment() {
    let base = OnBase::new();
    let [python, lib] = [&base.conda[0], &base.conda[1]].map(Clone::clone);
    base.assert_complete(vec![python.clone()], base.pypi.clone(), "`lib` of the base");
    base.assert_complete(vec![python, lib], Vec::new(), "`base-wheel` of the base");
}

/// A base with the package `old` and two more, one of them with a folder of `old`.
fn base_with_old() -> OnBase {
    let mut base = OnBase::new();
    let folder = |rel_path: &str| FixtureFileSpec::Directory {
        rel_path: rel_path.to_string(),
        no_link: false,
    };
    let site = "lib/python3.12/site-packages";
    let old = vec![
        regular_file("share/old/one.txt", b"one"),
        regular_file("share/old/deep/two.txt", b"two"),
        regular_file("share/both/old.txt", b"old"),
        regular_file("share/kept/old.txt", b"old"),
        regular_file(&format!("{site}/old/__init__.py"), b"old"),
        regular_file(&format!("{site}/old_module.py"), b"old"),
        folder("share/empty-of-old"),
        folder("share/empty-of-both"),
        FixtureFileSpec::SoftLink {
            rel_path: "old-link".to_string(),
            target: "share".to_string(),
        },
    ];
    let other = vec![
        regular_file("share/both/other.txt", b"other"),
        folder("share/kept"),
        folder("share/empty-of-both"),
    ];
    base.conda.push(base.cached(&base.arch("old", "1.0", old)));
    base.conda
        .push(base.cached(&base.arch("other", "1.0", other)));
    fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
    base.make_ready();
    base
}

/// The base with another archive of `old`.
fn with_moved_old(
    base: &OnBase,
    version: &str,
    files: Vec<FixtureFileSpec>,
) -> Vec<RepoDataRecord> {
    let moved = base.new_conda(&base.arch("old", version, files));
    let kept = base.conda.iter();
    let kept = kept.filter(|record| record.package_record.name.as_normalized() != "old");
    kept.cloned().chain([moved]).collect()
}

#[cfg(target_os = "linux")]
#[test]
fn scenario_a_package_of_the_base_moves() {
    const SITE: &str = "lib/python3.12/site-packages";
    let of_old = [
        "conda-meta/old-1.0-0.json",
        &format!("{SITE}/old"),
        &format!("{SITE}/old_module.py"),
        "old-link",
        "share/both/old.txt",
        "share/empty-of-old",
        "share/kept/old.txt",
        "share/old",
    ];
    let without = |paths: &[&str]| -> Vec<&str> {
        let kept = of_old.iter().filter(|path| !paths.contains(path));
        kept.copied().collect()
    };
    type Case<'a> = (&'a str, Vec<FixtureFileSpec>, Vec<&'a str>);
    let cases: [Case<'_>; 5] = [
        ("1.1", Vec::new(), without(&[])),
        // The same version and build, thus the record has the same path.
        (
            "1.0",
            vec![regular_file("share/old/one.txt", b"new")],
            [
                &without(&["conda-meta/old-1.0-0.json", "share/old"])[..],
                &["share/old/deep"],
            ]
            .concat(),
        ),
        // A file in the place of a folder.
        (
            "1.1",
            vec![regular_file("share/old", b"new")],
            without(&["share/old"]),
        ),
        // A folder in the place of a file and of a link.
        (
            "1.1",
            vec![
                regular_file("old-link/new.txt", b"new"),
                regular_file("share/old/one.txt/new.txt", b"new"),
            ],
            [
                &without(&["old-link", "share/old"])[..],
                &["share/old/deep"],
            ]
            .concat(),
        ),
        // The same empty folder.
        (
            "1.1",
            vec![FixtureFileSpec::Directory {
                rel_path: "share/empty-of-old".to_string(),
                no_link: false,
            }],
            without(&["share/empty-of-old"]),
        ),
    ];
    for (version, files, whiteouts) in cases {
        let base = base_with_old();
        let conda = with_moved_old(&base, version, files);
        base.assert_whiteouts(conda, &whiteouts);
    }
}

/// Only Linux has the whiteout.
#[cfg(not(target_os = "linux"))]
#[test]
fn scenario_a_place_without_whiteouts_gives_the_complete_environment() {
    let base = base_with_old();
    let conda = with_moved_old(&base, "1.1", Vec::new());
    base.assert_complete(conda, base.pypi.clone(), "takes no whiteout");
}

#[test]
fn scenario_a_move_that_changes_another_package_gives_the_complete_environment() {
    let base = OnBase::new();
    let mut python = python_spec(host_subdir());
    python.build = "1".to_string();
    let conda = vec![base.new_conda(&python), base.conda[1].clone()];
    base.assert_complete(conda, base.pypi.clone(), "another `python`");

    // `old` has the same file, or a link above it.
    for path in ["share/old/one.txt", "old-link/below.txt"] {
        let mut base = base_with_old();
        let more = base.arch("more", "1.0", vec![regular_file(path, b"more")]);
        base.conda.push(base.cached(&more));
        fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
        base.make_ready();
        let conda = with_moved_old(&base, "1.1", Vec::new());
        base.assert_complete(conda, base.pypi.clone(), "shares a path");
    }

    // A new package cannot take a path of a package that stays.
    let base = base_with_old();
    let files = vec![regular_file("share/both/other.txt", b"new")];
    let conda = with_moved_old(&base, "1.1", files);
    base.assert_complete(conda, base.pypi.clone(), "`share/both/other.txt`");
}

/// No record of a package names the link of PROJ.
#[test]
fn scenario_the_data_of_proj_leaves_with_a_move() {
    let mut base = OnBase::new();
    for (name, path) in [
        ("old", "share/proj/proj.db"),
        ("r-base", "lib/R/share/a.txt"),
    ] {
        let package = base.arch(name, "1.0", vec![regular_file(path, b"1")]);
        base.conda.push(base.cached(&package));
    }
    fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
    base.make_ready();
    let conda = with_moved_old(&base, "1.1", Vec::new());
    base.assert_complete(conda, base.pypi.clone(), "no `share/proj`");
}

#[test]
fn scenario_a_package_of_the_base_without_a_digest_gives_the_complete_environment() {
    let base = OnBase::new();
    let without = pypi_lock_entry("base-wheel", "1.0", "base_wheel-1.0-py3-none-any.whl");
    write_lockfile(
        &base.path("base/base.lock"),
        host_subdir(),
        &[("default", base.conda.clone(), vec![without.clone()])],
    );
    base.write_manifest();
    let new = base.new_file("new", "share/new.txt");
    base.assert_complete(
        base.with(vec![new]),
        vec![without],
        "`base-wheel` of the base",
    );
}

#[test]
fn scenario_a_new_path_that_meets_another_package_gives_the_complete_environment() {
    for (paths, reason) in [
        (&["lib/liba.txt"][..], "`lib/liba.txt`"),
        (&["share/lib"], "`share/lib`"),
        (&["lib/liba.txt/below.txt"], "`lib/liba.txt/below.txt`"),
        (&["lib64/new.txt"], "`lib64/new.txt`"),
        (
            &["lib/python3.12/site-packages/base_wheel-1.0.dist-info/licenses/new.txt"],
            "`lib/python3.12/site-packages/base_wheel-1.0.dist-info/licenses/new.txt`",
        ),
        (
            &["lib/python3.12/site-packages/base_wheel-1.0.data/new.txt"],
            "`lib/python3.12/site-packages/base_wheel-1.0.data/new.txt`",
        ),
        (&["lib64/a\nnote: forged"], r"`lib64/a\nnote: forged`"),
        (&["share/new.txt", "share/new.txt"], "two new packages"),
        (
            &["share/new", "share/new/below.txt"],
            "`share/new/below.txt`",
        ),
    ] {
        let base = OnBase::new();
        let new = paths.iter().zip(["new-a", "new-b"]);
        let new = new.map(|(path, name)| base.new_file(name, path)).collect();
        base.assert_complete(base.with(new), base.pypi.clone(), reason);
    }

    let base = OnBase::new();
    let (_, wheel) = base.wheel("other", "1.0", "base_wheel.py", &[]);
    let pypi = [base.pypi.clone(), vec![wheel]].concat();
    base.assert_complete(base.with(Vec::new()), pypi, "base_wheel.py`");
}

#[test]
fn scenario_a_ready_environment_that_is_not_the_one_of_base_lock_is_not_used() {
    const SITE: &str = "base/base-env/lib/python3.12/site-packages";
    let rename = |base: &OnBase, from: &str, to: &str| {
        fs::rename(base.path(from), base.path(to)).expect("rename");
    };
    let edit = |base: &OnBase, to: &str, change: &dyn Fn(&mut serde_json::Value)| {
        let from = base.path("base/base-env/conda-meta/lib-1.0-0.json");
        let text = fs::read(from).expect("read the record");
        let mut record = serde_json::from_slice(&text).expect("parse the record");
        change(&mut record);
        let to = base.path("base/base-env/conda-meta").join(to);
        // The record is a hard link in no case, because `materialize` writes it.
        fs::write(to, record.to_string()).expect("write the record");
    };
    let other_bytes = |record: &mut serde_json::Value| record["sha256"] = "0".repeat(64).into();
    type Change<'a> = &'a dyn Fn(&OnBase);
    let cases: [(&str, Change<'_>); 11] = [
        ("`lib` has two records", &|base| {
            edit(base, "lib-copy.json", &|_| {});
        }),
        ("`base.lock`: ", &|base| {
            fs::write(base.path("base/base.lock"), "version: 99\n").expect("write");
            base.write_manifest();
        }),
        ("`base-env/conda-meta/more.json`", &|base| {
            fs::write(base.path("base/base-env/conda-meta/more.json"), "{").expect("write");
        }),
        ("`lib` is not there", &|base| {
            fs::remove_file(base.path("base/base-env/conda-meta/lib-1.0-0.json")).expect("delete");
        }),
        ("`more` is no package", &|base| {
            edit(base, "more-1.0-0.json", &|record| {
                other_bytes(record);
                record["name"] = "more".into();
            });
        }),
        ("`lib` is not there", &|base| {
            edit(base, "lib-1.0-0.json", &other_bytes)
        }),
        ("`base-wheel 1.0` is not there", &|base| {
            rename(base, &format!("{SITE}/base_wheel-1.0.dist-info"), "gone");
        }),
        ("`base-wheel 1.0` is not there", &|base| {
            let to = format!("{SITE}/base_wheel-1.1.dist-info");
            rename(base, &format!("{SITE}/base_wheel-1.0.dist-info"), &to);
        }),
        ("`more` is no package", &|base| {
            fs::create_dir(base.path(SITE).join("more-1.0.dist-info")).expect("a wheel more");
        }),
        ("has no `base.lock` and `base-env`", &|base| {
            rename(base, "base/base-env", "gone")
        }),
        ("has no `base.lock` and `base-env`", &|base| {
            rename(base, "base/base.lock", "gone")
        }),
    ];
    for (reason, change) in cases {
        let base = OnBase::new();
        change(&base);
        let new = base.new_file("new", "share/new.txt");
        base.assert_complete(base.with(vec![new]), base.pypi.clone(), reason);
    }
}

#[test]
fn scenario_two_packages_of_one_name_give_the_complete_environment() {
    let base = OnBase::new();
    let files = vec![regular_file("share/new.txt", b"new")];
    let second = base.new_conda(&base.arch("lib", "1.1", files));
    let conda = base.with(vec![second]);
    base.assert_complete(conda, base.pypi.clone(), "two packages `lib`");

    let base = OnBase::new();
    let (_, second) = base.wheel("base-wheel", "2.0", "second.py", &[]);
    let pypi = [base.pypi.clone(), vec![second]].concat();
    base.assert_complete(base.with(Vec::new()), pypi, "two packages `base-wheel`");
}

/// The last wheel wins a path, and the lockfile sorts the wheels by their URL.
#[test]
fn scenario_the_wheels_of_the_base_have_another_order() {
    let mut base = OnBase::new();
    let wheels = ["w-one", "w-two"].map(|name| {
        let (archive, wheel) = base.wheel(name, "1.0", "shared.py", &[]);
        let stem = archive.file_stem().expect("a stem").to_owned();
        cache_wheel_archive(&archive, &base.path("base/pkg-cache").join(stem));
        fs::remove_file(archive).expect("no archive in the project");
        wheel
    });
    base.pypi.extend(wheels);
    fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
    base.make_ready();
    let new = base.new_file("new", "share/new.txt");
    let conda = base.with(vec![new]);
    let layer = base.assert_layer(conda.clone(), base.pypi.clone());
    let shared = Path::new("lib/python3.12/site-packages/shared.py");
    let of_base = &tree(&base.path("base/base-env"))[shared];
    assert!(!layer.tree.contains_key(shared));

    let mut pypi = base.pypi.clone();
    let PypiPackageData::Distribution(last) = &mut pypi[2] else {
        panic!("a wheel");
    };
    let mirror = "https://a.example/w_two-1.0-py3-none-any.whl";
    last.location = Verbatim::from(UrlOrPath::Url(Url::parse(mirror).expect("a URL")));
    base.assert_complete(conda.clone(), pypi.clone(), "in another order");
    let complete = base.run("default", conda, pypi, None);
    assert_ne!(&complete.tree[shared], of_base, "the case shows nothing");
}

#[test]
fn scenario_a_new_wheel_of_pkg_cache_gives_the_complete_environment() {
    let base = OnBase::new();
    let (archive, wheel) = base.wheel("demo", "1.0", "demo.py", &[]);
    cache_wheel_archive(&archive, &base.path("base/pkg-cache/demo-1.0-py3-none-any"));
    fs::remove_file(archive).expect("delete the archive");
    let pypi = [base.pypi.clone(), vec![wheel]].concat();
    base.assert_complete(base.with(Vec::new()), pypi, "is in `pkg-cache`");
}

/// `rattler-build` has an entry for each empty folder of a package. Two packages can have the same one.
#[test]
fn scenario_a_package_with_an_empty_folder() {
    let mut base = OnBase::new();
    let with_folders = |name: &str| {
        let folders = ["share/empty".to_string(), format!("share/{name}/empty")];
        let folders = folders.map(|rel_path| FixtureFileSpec::Directory {
            rel_path,
            no_link: false,
        });
        base.arch(name, "1.0", folders.into())
    };
    let cached = ["b-one", "c-two"].map(|name| base.cached(&with_folders(name)));
    let new = base.new_conda(&with_folders("new"));
    let pure = base.new_conda(&conda_spec(
        "pure",
        "1.0",
        "0",
        "noarch",
        NoArchType::python(),
        vec![FixtureFileSpec::Directory {
            rel_path: "site-packages/pure/empty".to_string(),
            no_link: false,
        }],
        Vec::new(),
    ));
    base.conda.extend(cached);
    let conda = base.with(vec![new, pure]);
    let complete = base.run("default", conda, base.pypi.clone(), None);
    assert!(
        complete.out.status.success(),
        "{}",
        stderr_of(&complete.out)
    );
    let paths = complete.tree.keys();
    let folders: Vec<_> = paths.filter(|of| of.ends_with("empty")).collect();
    let wanted = [
        "lib/python3.12/site-packages/pure/empty",
        "share/b-one/empty",
        "share/c-two/empty",
        "share/empty",
        "share/new/empty",
    ];
    assert_eq!(folders, wanted.map(Path::new));
}

/// `materialize` writes the link of PROJ there, and does not write it through a link of a package.
#[test]
fn scenario_a_link_at_the_share_folder_of_r_gives_the_complete_environment() {
    let mut base = OnBase::new();
    let link = FixtureFileSpec::SoftLink {
        rel_path: "lib/R/share".to_string(),
        target: "../../share/lib".to_string(),
    };
    base.conda
        .push(base.cached(&base.arch("r-base", "1.0", vec![link])));
    fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
    base.make_ready();
    let proj = base.new_file("proj", "share/proj/proj.db");
    let conda = base.with(vec![proj]);
    base.assert_complete(conda, base.pypi.clone(), "is not a real folder");
}

#[test]
fn scenario_an_archive_that_the_lockfile_does_not_name_gives_the_complete_environment() {
    let base = OnBase::new();
    let new = base.new_file("new", "share/new.txt");
    base.new_file("stray", "share/stray.txt");
    base.assert_complete(base.with(vec![new]), base.pypi.clone(), "`--custom-pkgs`");

    let base = OnBase::new();
    base.wheel("stray", "1.0", "stray.py", &[]);
    base.assert_complete(base.with(Vec::new()), base.pypi.clone(), "`--custom-pkgs`");
}

#[test]
fn scenario_a_layer_for_another_prefix_gives_the_complete_environment() {
    let base = OnBase::new();
    let new = base.new_file("new", "share/new.txt");
    let conda = base.with(vec![new]);
    base.assert_layer(conda.clone(), base.pypi.clone());

    let cache = base.path("base/pkg-cache");
    // The path of the ready environment starts with the second one.
    for other in ["other", "en"].map(|name| base.path(name)) {
        let complete = base.materialize("default", &cache, &other, None);
        let with_base = base.materialize("default", &cache, &other, Some(&base.path("base")));
        let stderr = stderr_of(&with_base.out);
        assert!(complete.out.status.success(), "{stderr}");
        assert!(complete.outcome() == with_base.outcome(), "{stderr}");
        let reason = format!("not for `{}`", other.display());
        assert!(stderr.contains(&reason), "{stderr}");
    }
}

#[test]
fn scenario_the_manifest_of_the_base_decides() {
    let base = OnBase::new();
    let conda = base.with(vec![base.new_file("new", "share/new.txt")]);
    let good = fs::read(base.path("base/manifest.json")).expect("read the manifest");
    let env = base.path("env").display().to_string();

    type Change<'a> = &'a dyn Fn(&mut serde_json::Value);
    let prefix = |of: &mut serde_json::Value, prefix: String| {
        of["environments"]["default"]["prefix"] = prefix.into();
    };
    let remove = |of: &mut serde_json::Value, key: &str| {
        of.as_object_mut().expect("an object").remove(key);
    };
    let made_by = |maker: &str| {
        let own = env!("CARGO_PKG_VERSION");
        format!("`inflexa-pkg` {maker} made `base-env`, and {own} can write other files")
    };
    let cases: [(&str, Change<'_>); 13] = [
        ("is made for `/mnt/", &|of| prefix(of, format!("/mnt{env}"))),
        ("/nested`, not for `", &|of| {
            prefix(of, format!("{env}/nested"))
        }),
        ("-old`, not for `", &|of| prefix(of, format!("{env}-old"))),
        ("another `base.lock`", &|of| {
            of["base_lock"]["sha256"] = "0".repeat(64).into();
        }),
        (&made_by("0.4.0"), &|of| {
            of["inflexa_pkg_version"] = "0.4.0".into()
        }),
        (&made_by("999.0.0"), &|of| {
            of["inflexa_pkg_version"] = "999.0.0".into();
        }),
        (
            "`inflexa_pkg_version` of `manifest.json`: `no version` is no release",
            &|of| of["inflexa_pkg_version"] = "no version".into(),
        ),
        ("no text `inflexa_pkg_version`", &|of| {
            remove(of, "inflexa_pkg_version")
        }),
        ("no text `base_lock.sha256`", &|of| remove(of, "base_lock")),
        ("no text `environments.default.prefix`", &|of| {
            remove(&mut of["environments"]["default"], "prefix");
        }),
        ("no text `environments.default.prefix`", &|of| {
            remove(&mut of["environments"], "default");
        }),
        ("no text `environments.default.prefix`", &|of| {
            of["environments"]["default"] = serde_json::json!([env]);
        }),
        ("no text `base_lock.sha256`", &|of| {
            of["base_lock"] = serde_json::json!([of["base_lock"]["sha256"]]);
        }),
    ];
    for (reason, change) in cases {
        fs::write(base.path("base/manifest.json"), &good).expect("write the good manifest");
        base.edit_manifest(change);
        base.assert_complete(conda.clone(), base.pypi.clone(), reason);
    }
    fs::write(base.path("base/manifest.json"), "{").expect("write");
    base.assert_complete(
        conda.clone(),
        base.pypi.clone(),
        "`manifest.json`: EOF while parsing",
    );
    fs::remove_file(base.path("base/manifest.json")).expect("delete");
    base.assert_complete(
        conda,
        base.pypi.clone(),
        "manifest.json`: No such file or directory",
    );
}

#[test]
fn scenario_a_named_environment_is_complete() {
    let base = OnBase::new();
    let new = base.new_file("new", "share/new.txt");
    let made = base.run(
        "legacy",
        base.with(vec![new]),
        base.pypi.clone(),
        Some(&base.path("base")),
    );
    assert!(made.out.status.success(), "{}", stderr_of(&made.out));
    assert_eq!(made.json["layer"], false);
    assert!(made.tree.contains_key(Path::new("lib/liba.txt")));
}

#[test]
fn scenario_a_new_package_that_changes_which_file_of_the_base_stays() {
    let mut base = OnBase::new();
    for name in ["b-one", "c-two"] {
        let shared = regular_file("share/shared.txt", name.as_bytes());
        let package = base.cached(&base.arch(name, "1.0", vec![shared]));
        base.conda.push(package);
    }
    fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
    base.make_ready();
    let shared = Path::new("share/shared.txt");
    let of_base = tree(&base.path("base/base-env"))[shared].clone();

    let mut last = base.new_file("z-new", "share/z.txt");
    last.package_record.depends = vec!["lib".to_string()];
    base.assert_layer(base.with(vec![last]), base.pypi.clone());

    fs::remove_dir_all(base.path("custom-pkgs")).expect("delete the first archive");
    let mut first = base.new_file("a-new", "share/a.txt");
    first.package_record.depends = vec!["c-two".to_string()];
    let conda = base.with(vec![first]);
    base.assert_complete(conda.clone(), base.pypi.clone(), "changes the order");
    let complete = base.run("default", conda, base.pypi.clone(), None);
    assert_ne!(complete.tree[shared], of_base, "the case shows nothing");
}

#[test]
fn scenario_a_new_package_that_changes_which_path_of_the_base_stays() {
    for paths in [["share/x", "share/x/y.txt"], ["share/x/y.txt", "share/x"]] {
        let mut base = OnBase::new();
        for (name, path) in ["b-one", "c-two"].into_iter().zip(paths) {
            let file = regular_file(path, name.as_bytes());
            let package = base.cached(&base.arch(name, "1.0", vec![file]));
            base.conda.push(package);
        }
        fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
        base.make_ready();
        let of_base = tree(&base.path("base/base-env"));

        let mut first = base.new_file("a-new", "share/a.txt");
        first.package_record.depends = vec!["c-two".to_string()];
        let conda = base.with(vec![first]);
        base.assert_complete(conda.clone(), base.pypi.clone(), "changes the order");
        let complete = base.run("default", conda, base.pypi.clone(), None);
        let below_x = |tree: &Tree| -> Tree {
            let paths = tree.iter().filter(|(path, _)| path.starts_with("share/x"));
            paths
                .map(|(path, entry)| (path.clone(), entry.clone()))
                .collect()
        };
        assert!(
            below_x(&complete.tree) != below_x(&of_base),
            "{paths:?} shows nothing"
        );
    }
}

#[test]
fn scenario_a_layer_has_copies_of_the_packages_of_pkg_cache() {
    let base = OnBase::new();
    let subdir = host_subdir();
    let files = vec![
        regular_file("bin/a", b"a"),
        with_prefix("share/a/prefix.txt", FileMode::Text, false),
    ];
    let tool = base.cached(&base.arch("base-tool", "1.0", files));
    let made = base.run("tools", vec![tool.clone()], Vec::new(), None);
    assert!(made.out.status.success(), "{}", stderr_of(&made.out));
    fs::rename(base.path("made"), base.path("base/base-tools")).expect("move base-tools");
    write_lockfile(
        &base.path("base/base.lock"),
        subdir,
        &[
            ("default", base.conda.clone(), base.pypi.clone()),
            ("tools", vec![tool.clone()], Vec::new()),
        ],
    );
    base.write_manifest();
    let conda = vec![tool, base.conda[1].clone()];
    write_lockfile(
        &base.path("project.lock"),
        subdir,
        &[("tools", conda, Vec::new())],
    );
    let cache =
        CrossFsReadOnlyCache::from_populated_dir(&base.path("base/pkg-cache"), base.work.path());

    let prefix = base.path("env");
    let complete = base.materialize("tools", cache.path(), &prefix, None);
    assert_eq!(
        complete.json["mode"],
        "symlink",
        "{}",
        stderr_of(&complete.out)
    );
    let layer = base.materialize("tools", cache.path(), &prefix, Some(&base.path("base")));
    assert_eq!(layer.json["layer"], true, "{}", stderr_of(&layer.out));
    assert_eq!(layer.json["mode"], "copy");
    let made = base.path("made");
    let record = fs::read_to_string(made.join("conda-meta/lib-1.0-0.json")).expect("a record");
    let record = PrefixRecord::from_str(&record).expect("parse the record");
    let link_type = record.link.and_then(|link| link.link_type);
    assert_eq!(link_type, Some(LinkType::Copy));
    assert_eq!(symlinks_outside(&made, &made), Vec::<String>::new());
    assert_eq!(fs::read(made.join("lib/liba.txt")).expect("read"), b"liba");
    assert!(
        made.join("lib/liba.txt")
            .symlink_metadata()
            .expect("lstat")
            .is_file()
    );
    assert_eq!(
        fs::read_link(made.join("lib64")).expect("a link"),
        Path::new("lib")
    );
}

#[test]
fn scenario_a_layer_has_the_proj_link_that_the_ready_environment_does_not_have() {
    let link = Path::new("lib/R/share/proj");
    let r = ("r-base", "lib/R/share/licenses/GPL-2");
    let proj = ("proj", "share/proj/proj.db");
    for (of_base, new) in [
        (vec![r, proj], ("new", "share/new.txt")),
        (vec![proj], r),
        (vec![r], proj),
    ] {
        let mut base = OnBase::new();
        for (name, file) in &of_base {
            let package = base.cached(&base.arch(name, "1.0", vec![regular_file(file, b"x")]));
            base.conda.push(package);
        }
        fs::remove_dir_all(base.path("base/base-env")).expect("delete the old base-env");
        base.make_ready();
        let layer = base.assert_layer(
            base.with(vec![base.new_file(new.0, new.1)]),
            base.pypi.clone(),
        );
        let target = layer.tree.get(link).map(|(_, target)| target.as_slice());
        let wanted = (of_base.len() == 1).then_some(b"../../../share/proj".as_slice());
        assert_eq!(target, wanted, "the new package is {}", new.0);
    }
}

#[test]
fn scenario_a_script_of_tools_gets_the_interpreter_that_its_package_brings() {
    let base = OnBase::new();
    let python = base.conda[0].clone();
    let script = "#!/usr/bin/env python3.12\nprint('a\0')\n";
    let helper = "#!/bin/bash\npython3 $CONDA_PREFIX/bin/a.py\n";
    let names = "#!/usr/bin/env python3.12\nos.environ['CONDA_PREFIX']\n";
    let link = |path: &str, target: &str| FixtureFileSpec::SoftLink {
        rel_path: path.to_string(),
        target: target.to_string(),
    };
    let files = vec![
        fixture_file("bin/script", script.as_bytes(), true),
        fixture_file("bin/data.py", script.as_bytes(), false),
        fixture_file("bin/helper", helper.as_bytes(), true),
        fixture_file("bin/shell", b"#!/bin/bash\npython3 a.py\n", true),
        fixture_file("bin/names.py", names.as_bytes(), true),
        fixture_file("bin/program", b"\x7fELF", true),
        fixture_file("share/tool/linked", script.as_bytes(), true),
        fixture_file("share/tool/other", script.as_bytes(), true),
        link("bin/linked", "../share/tool/linked"),
        link("bin/again", "linked"),
    ];
    let mut tool = base.cached(&base.arch("tool", "1.0", files));
    tool.package_record.depends = vec!["library >=1".to_string()];
    let mut library = base.cached(&base.arch("library", "1.0", Vec::new()));
    library.package_record.depends = vec!["python >=3.12,<3.13.0a0".to_string()];
    let plots = vec![fixture_file("bin/plots", script.as_bytes(), true)];
    let plots = base.cached(&base.arch("plots", "1.0", plots));
    let packages = vec![python.clone(), library, tool, plots];
    let cache = base.path("base/pkg-cache");
    let before = tree(&cache);
    let prefix = base.path("env");
    let in_tool = format!("#!{}/bin/python3.12\nprint('a\0')\n", prefix.display());
    let assert_made = |made: &Made, wanted: &str| {
        assert!(made.out.status.success(), "{}", stderr_of(&made.out));
        let (mut of_helper, mut of_names) = (helper.to_string(), names.to_string());
        if wanted != script {
            let prefix = prefix.display();
            let environment = format!("CONDA_PREFIX={prefix} PATH={prefix}/bin:${{PATH}}");
            of_helper = helper.replace("#!", &format!("#!/usr/bin/env -S {environment} "));
            of_names = names.replace("/usr/bin/env ", &format!("{prefix}/bin/"));
        }
        for (path, text) in [
            ("bin/script", wanted),
            ("share/tool/linked", wanted),
            ("bin/plots", script),
            ("bin/data.py", script),
            ("bin/helper", of_helper.as_str()),
            ("bin/shell", "#!/bin/bash\npython3 a.py\n"),
            ("bin/names.py", of_names.as_str()),
            ("bin/program", "\x7fELF"),
            ("share/tool/other", script),
        ] {
            let (mode, content) = &made.tree[Path::new(path)];
            assert_eq!(String::from_utf8_lossy(content), text, "{path}");
            assert_eq!(mode & 0o111 != 0, path != "bin/data.py", "{path}");
        }
        for path in ["bin/linked", "bin/again"] {
            assert_eq!(made.tree[Path::new(path)].0 & 0o170_000, 0o120_000);
        }
        let mut of_changed = Vec::new();
        for (path, (_, record)) in &made.tree {
            if !path.starts_with("conda-meta") || path.extension() != Some(OsStr::new("json")) {
                continue;
            }
            let record = String::from_utf8_lossy(record);
            let record = PrefixRecord::from_str(&record).expect("parse the record");
            for entry in record.paths_data.paths {
                let (mode, content) = &made.tree[&entry.relative_path];
                if mode & 0o170_000 != 0o100_000 {
                    continue;
                }
                let digest = entry.sha256_in_prefix.or(entry.sha256).expect("a digest");
                let path = entry.relative_path.display().to_string();
                assert_eq!(digest, compute_bytes_digest::<Sha256>(content), "{path}");
                assert_eq!(entry.size_in_bytes, Some(content.len() as u64), "{path}");
                if entry.sha256_in_prefix.is_some() {
                    of_changed.push(path);
                }
            }
        }
        of_changed.sort();
        let changed = [
            "bin/helper",
            "bin/names.py",
            "bin/script",
            "share/tool/linked",
        ];
        assert_eq!(
            of_changed,
            if wanted == script { &[][..] } else { &changed }
        );
    };
    for (environment, wanted) in [("default", script), ("tools", in_tool.as_str())] {
        let made = base.run(environment, packages.clone(), Vec::new(), None);
        assert_made(&made, wanted);
        assert!(tree(&cache) == before, "`{environment}` changed the cache");
    }

    // The interpreter is in the ready environment below the layer.
    let ready = base.run("tools", vec![python.clone()], Vec::new(), None);
    assert!(ready.out.status.success(), "{}", stderr_of(&ready.out));
    fs::rename(base.path("made"), base.path("base/base-tools")).expect("move base-tools");
    let tools = [("tools", vec![python], Vec::new())];
    write_lockfile(&base.path("base/base.lock"), host_subdir(), &tools);
    base.write_manifest();
    let layer = base.run("tools", packages, Vec::new(), Some(&base.path("base")));
    assert_eq!(layer.json["layer"], true, "{}", stderr_of(&layer.out));
    assert_made(&layer, &in_tool);
}

/// The old archive of `tool` is in the ready environment, and it requires no Python.
#[cfg(target_os = "linux")]
#[test]
fn scenario_a_tool_that_moves_gets_the_interpreter_of_its_new_archive() {
    let base = OnBase::new();
    let python = base.conda[0].clone();
    let script = b"#!/usr/bin/env python3.12\n";
    let tool = |version: &str| {
        let files = vec![fixture_file("bin/script", script, true)];
        base.cached(&base.arch("tool", version, files))
    };
    let conda = vec![python.clone(), tool("1.0")];
    let ready = base.run("tools", conda.clone(), Vec::new(), None);
    assert!(ready.out.status.success(), "{}", stderr_of(&ready.out));
    assert_eq!(ready.tree[Path::new("bin/script")].1, script);
    fs::rename(base.path("made"), base.path("base/base-tools")).expect("move base-tools");
    let tools = [("tools", conda, Vec::new())];
    write_lockfile(&base.path("base/base.lock"), host_subdir(), &tools);
    base.write_manifest();

    let mut moved = tool("1.1");
    moved.package_record.depends = vec!["python".to_string()];
    let conda = vec![python, moved];
    let complete = base.run("tools", conda.clone(), Vec::new(), None);
    let layer = base.run("tools", conda, Vec::new(), Some(&base.path("base")));
    assert_eq!(layer.json["layer"], true, "{}", stderr_of(&layer.out));
    assert_ne!(layer.tree[Path::new("bin/script")].1, script);
    assert_same(&complete.tree, &mount(ready.tree, &layer.tree));
}

/// `FILES_SINCE` lets `inflexa-pkg` take a base of an older release. Thus it must move with the files.
#[test]
fn scenario_the_files_of_a_prefix_name_their_first_release() {
    let mut base = OnBase::new();
    let script = fixture_file("bin/script", b"#!/usr/bin/env python3.12\n", true);
    let helper = fixture_file("bin/helper", b"#!/bin/sh\necho $CONDA_PREFIX\n", true);
    let mut script = base.cached(&base.arch("script", "1.0", vec![script, helper]));
    script.package_record.depends = vec!["python".to_string()];
    let conda = vec![base.conda[0].clone(), script];
    let tools = base.run("tools", conda, Vec::new(), None);
    assert!(tools.out.status.success(), "{}", stderr_of(&tools.out));
    fs::remove_dir_all(base.path("made")).expect("delete the environment");
    let files = |name: &str| {
        let placeholder = "/placeholder".to_string();
        vec![
            FixtureFileSpec::Regular {
                rel_path: format!("bin/{name}-python"),
                content: b"#!/placeholder/bin/python\nprint()\n".to_vec(),
                executable: true,
                placeholder: Some((placeholder, FileMode::Text)),
            },
            with_prefix(&format!("bin/{name}"), FileMode::Text, true),
            with_prefix(&format!("lib/{name}.bin"), FileMode::Binary, false),
            regular_file(&format!("share/{name}/data.txt"), b"data"),
            FixtureFileSpec::SoftLink {
                rel_path: format!("lib/{name}-link.bin"),
                target: format!("{name}.bin"),
            },
            FixtureFileSpec::Directory {
                rel_path: format!("share/{name}/empty"),
                no_link: false,
            },
        ]
    };
    let pure = |name: &str| {
        conda_spec(
            name,
            "1.0",
            "0",
            "noarch",
            NoArchType::python(),
            vec![
                regular_file(&format!("site-packages/{name}/__init__.py"), b"pure"),
                fixture_file(&format!("python-scripts/{name}-tool"), b"#!/bin/sh\n", true),
            ],
            vec![format!("{name}-script = {name}:main")],
        )
    };
    let of_r = regular_file("lib/R/share/licenses/GPL-2", b"GPL");
    let of_proj = regular_file("share/proj/proj.db", b"proj");
    let shared = |name: &str| vec![regular_file("share/shared.txt", name.as_bytes())];
    let cached = [
        base.arch("shared-a", "1.0", shared("a")),
        base.arch("shared-b", "1.0", shared("b")),
        base.arch("cached", "1.0", files("cached")),
        base.arch("r-base", "1.0", vec![of_r]),
        base.arch("proj", "1.0", vec![of_proj]),
        pure("cachedpure"),
    ];
    let cached = cached.map(|spec| base.cached(&spec)).to_vec();
    let custom = [
        base.arch("custom", "1.0", files("custom")),
        pure("custompure"),
    ];
    let custom = custom.map(|spec| base.new_conda(&spec)).to_vec();
    let (_, wheel) = base.wheel("demo", "1.0", "demo.py", &["demo-script"]);
    base.pypi.push(wheel);
    for (name, is_cached) in [("cacheddata", true), ("customdata", false)] {
        let files = [
            (
                format!("{name}-1.0.data/scripts/{name}-tool"),
                b"#!python\n".to_vec(),
            ),
            (
                format!("{name}-1.0.data/data/share/{name}.txt"),
                b"data".to_vec(),
            ),
        ];
        let spec = wheel_spec(name, "1.0", files.to_vec(), Vec::new());
        let file = if is_cached {
            cached_wheel(&base.path("archives"), &base.path("base/pkg-cache"), &spec)
        } else {
            build_wheel_archive(&base.path("custom-pkgs"), &spec).1
        };
        base.pypi.push(pypi_lock_entry(name, "1.0", &file));
    }
    let conda = base.with([cached, custom].concat());
    let made = base.run("default", conda, base.pypi.clone(), None);
    assert!(made.out.status.success(), "{}", stderr_of(&made.out));

    let env = base.path("env");
    let is_short = env.as_os_str().len() < 100;
    assert!(
        is_short,
        "a long path gives a script another first line, thus set a shorter TMPDIR"
    );
    let of_us = base.path("mode");
    fs::write(&of_us, "").expect("write");
    let mode = of_us.metadata().expect("stat").mode() & 0o777;
    assert_eq!(mode, 0o644, "the modes are of the umask 022, thus set it");
    let listing = listing(&tools.tree, &env) + &listing(&made.tree, &env);
    let digest = sha256_hex(&compute_bytes_digest::<Sha256>(&listing));
    assert_eq!(
        (FILES_SINCE, digest.as_str()),
        (
            "0.7.0",
            "2ab4c757b2bf034550a6f1ffe086af0d71616d1ee11b2acd4d09b3a9d15cbb26"
        ),
        "`materialize` writes other files. Set `FILES_SINCE` to the next version of `inflexa-pkg`, \
         thus a base of an older release gets no layer. Then change the two values here. The files:\n\
         {listing}"
    );
}

/// Each path with its mode, and its content or its target, without what the path of the prefix changes:
/// the path itself, the count of zero bytes after it, and the digest and the size of a script.
fn listing(tree: &Tree, prefix: &Path) -> String {
    let mut lines = String::new();
    for (path, (mode, content)) in tree {
        let utf8 = || std::str::from_utf8(content).expect("UTF-8");
        let text = if path.starts_with("conda-meta") && path.extension() == Some("json".as_ref()) {
            paths_of_record(utf8())
        } else if path.ends_with("RECORD") {
            let lines = utf8().lines().map(|line| match line.split_once(',') {
                Some((script, _)) if line.starts_with("../../../bin/") => script,
                _ => line,
            });
            lines.collect::<Vec<_>>().join("\\n")
        } else {
            without_prefix(content, prefix)
        };
        // The system gives a link its mode, and no other mode has a meaning there.
        let is_link = mode & 0o170_000 == 0o120_000;
        let mode = if is_link { 0o120_000 } else { *mode };
        lines.push_str(&format!("{} {mode:o} {text}\n", path.display()));
    }
    lines
}

/// In a binary file, zero bytes keep the length of a string when a prefix replaces the placeholder.
/// Thus the length of the prefixes in a string and the count of its zero bytes have a constant sum.
fn without_prefix(content: &[u8], prefix: &Path) -> String {
    let prefix = prefix.to_str().expect("UTF-8");
    let escaped = prefix.as_bytes().escape_ascii().to_string();
    let mut text = String::new();
    let mut rest = content;
    while !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == 0);
        let (string, after) = rest.split_at(end.unwrap_or(rest.len()));
        let zeros = after.iter().take_while(|byte| **byte == 0).count();
        let string = string.escape_ascii().to_string();
        text.push_str(&string.replace(&escaped, "<prefix>"));
        if zeros > 0 {
            let constant = zeros + string.matches(&escaped).count() * prefix.len();
            text.push_str(&format!("<{constant} zero bytes>"));
        }
        rest = &after[zeros..];
    }
    text
}

fn paths_of_record(record: &str) -> String {
    let mut record: serde_json::Value = serde_json::from_str(record).expect("a record");
    let mut data = record["paths_data"].take();
    for path in data["paths"].as_array_mut().expect("the paths") {
        let of_prefix: &[&str] = match path["path_type"].as_str() {
            Some("unix_python_entry_point") => &["sha256", "size_in_bytes"],
            _ if path.get("sha256_in_prefix").is_some() => &["sha256_in_prefix", "size_in_bytes"],
            _ => &[],
        };
        for key in of_prefix {
            if let Some(value) = path.get_mut(*key) {
                *value = "of the prefix".into();
            }
        }
    }
    data.to_string()
}
