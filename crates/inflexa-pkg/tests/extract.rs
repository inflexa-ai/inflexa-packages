mod json;

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use inflexa_pkg::error::{EXIT_ERROR, EXIT_OK, EXIT_USAGE};
use inflexa_pkg::extract::sha256_hex;
use rattler_conda_types::compression_level::CompressionLevel;
use rattler_conda_types::package::{BuildString, IndexJson, PathType, PathsEntry, PathsJson};
use rattler_conda_types::{
    NoArchType, PackageName, PackageRecord, RepoDataRecord, Subdir, VersionWithSource,
};
use rattler_digest::{Sha256, Sha256Hash, compute_file_digest};
use rattler_lock::{
    Channel as LockChannel, CondaPackageData, LockFileBuilder, PackageHashes, PlatformData,
    PypiDistributionData, PypiIndexes, PypiPackageData, UrlOrPath, Verbatim,
};
use tempfile::TempDir;
use url::Url;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn encode_base64url_nopad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

#[allow(
    clippy::too_many_arguments,
    reason = "test helper builds synthetic .conda archives with explicit defect toggles"
)]
fn make_conda_archive(
    out_dir: &Path,
    name: &str,
    version: &str,
    build: &str,
    subdir: &str,
    noarch: NoArchType,
    files: &[(&str, &[u8], bool)],
    omit_paths_json: bool,
    corrupt_paths_sha256: bool,
) -> (PathBuf, RepoDataRecord) {
    let staging = TempDir::new().expect("staging tempdir");
    let root = staging.path();
    fs::create_dir_all(root.join("info")).expect("create info");

    let mut archive_files = Vec::new();
    let mut paths_entries = Vec::new();

    for (rel, content, exec) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parents");
        }
        fs::write(&full, content).expect("write payload");
        fs::set_permissions(
            &full,
            fs::Permissions::from_mode(if *exec { 0o700 } else { 0o600 }),
        )
        .expect("chmod payload");
        let mut sha = compute_file_digest::<Sha256>(&full).expect("sha256");
        if corrupt_paths_sha256 {
            sha[0] ^= 0xff;
        }
        let size = fs::metadata(&full).expect("stat").len();
        paths_entries.push(PathsEntry {
            relative_path: PathBuf::from(rel),
            no_link: false,
            path_type: PathType::HardLink,
            prefix_placeholder: None,
            sha256: Some(sha),
            size_in_bytes: Some(size),
        });
        archive_files.push(full);
    }

    let index_json = IndexJson {
        arch: None,
        build: BuildString::new_unchecked(build),
        build_number: 0,
        constrains: Vec::new(),
        depends: Vec::new(),
        extra_depends: Default::default(),
        features: None,
        flags: Default::default(),
        license: Some("MIT".to_string()),
        license_family: None,
        name: PackageName::new_unchecked(name),
        noarch,
        platform: None,
        purls: None,
        python_site_packages_path: None,
        repodata_revision: None,
        subdir: Some(subdir.to_string()),
        timestamp: None,
        track_features: Vec::new(),
        version: version.parse::<VersionWithSource>().expect("version"),
    };
    let index_path = root.join("info/index.json");
    fs::write(
        &index_path,
        serde_json::to_string_pretty(&index_json).expect("json"),
    )
    .expect("write index.json");
    archive_files.push(index_path);

    if !omit_paths_json {
        let paths_json = PathsJson {
            paths: paths_entries,
            paths_version: 1,
        };
        let paths_path = root.join("info/paths.json");
        fs::write(
            &paths_path,
            serde_json::to_string_pretty(&paths_json).expect("json"),
        )
        .expect("write paths.json");
        archive_files.push(paths_path);
    }

    fs::create_dir_all(out_dir).expect("create out_dir");
    let stem = format!("{name}-{version}-{build}");
    let archive_path = out_dir.join(format!("{stem}.conda"));
    let mut file = fs::File::create(&archive_path).expect("create .conda");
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
    let size = fs::metadata(&archive_path).expect("stat").len();
    let package_record =
        PackageRecord::from_index_json(index_json, Some(size), Some(sha256), None).expect("rec");
    let url = Url::parse(&format!(
        "https://conda.anaconda.org/conda-forge/{subdir}/{stem}.conda"
    ))
    .expect("url");
    let record = RepoDataRecord {
        package_record,
        identifier: format!("{stem}.conda").parse().expect("identifier"),
        url,
        channel: Some("https://conda.anaconda.org/conda-forge/".to_string()),
    };
    (archive_path, record)
}

fn make_wheel_archive(
    out_dir: &Path,
    filename: &str,
    meta_name: &str,
    meta_version: &str,
    wheel_tag: &str,
    payloads: &[(&str, &[u8])],
    tamper_record_hash: bool,
) -> (PathBuf, Sha256Hash) {
    fs::create_dir_all(out_dir).expect("create wheel dir");
    let path = out_dir.join(filename);
    let file = fs::File::create(&path).expect("create wheel");
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o600);

    let dist_info = format!("{}-{}.dist-info", meta_name.replace('-', "_"), meta_version);
    let meta = format!(
        "Metadata-Version: 2.1\nName: {meta_name}\nVersion: {meta_version}\nLicense: MIT\n"
    );
    let whl =
        format!("Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: {wheel_tag}\n");

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for (rel, data) in payloads {
        entries.push(((*rel).to_string(), data.to_vec()));
    }
    entries.push((format!("{dist_info}/METADATA"), meta.into_bytes()));
    entries.push((format!("{dist_info}/WHEEL"), whl.into_bytes()));

    let mut record_lines = Vec::new();
    for (rel, data) in &entries {
        zip.start_file(rel, opts).expect("start zip entry");
        zip.write_all(data).expect("write zip entry");
        let mut digest = rattler_digest::compute_bytes_digest::<Sha256>(data);
        if tamper_record_hash && !rel.starts_with(&dist_info) {
            digest[0] ^= 0xff;
        }
        let b64 = encode_base64url_nopad(digest.as_slice());
        record_lines.push(format!("{rel},sha256={b64},{}", data.len()));
    }
    record_lines.push(format!("{dist_info}/RECORD,,"));
    let record_bytes = format!("{}\n", record_lines.join("\n"));
    zip.start_file(format!("{dist_info}/RECORD"), opts)
        .expect("start RECORD");
    zip.write_all(record_bytes.as_bytes())
        .expect("write RECORD");
    zip.finish().expect("finish zip");

    let sha256 = compute_file_digest::<Sha256>(&path).expect("wheel sha256");
    (path, sha256)
}

#[test]
fn scenario_extract_lockfile_json_verifies_conda_wheels_sdist_and_permissions() {
    let tmp = TempDir::new().expect("tempdir");
    let archives_dir = tmp.path().join("archives");
    let conda_store = archives_dir.join("conda");
    let pypi_store = archives_dir.join("pypi");
    let built_dir = tmp.path().join("built-wheels");
    fs::create_dir_all(&conda_store).expect("conda store");
    fs::create_dir_all(&pypi_store).expect("pypi store");

    let raw_conda_dir = tmp.path().join("raw-conda");
    let (py_archive, py_record) = make_conda_archive(
        &raw_conda_dir,
        "python",
        "3.12.8",
        "h0_0",
        "linux-64",
        NoArchType::none(),
        &[("bin/python", b"#!/bin/sh\n", true)],
        false,
        false,
    );
    let py_sha = py_record.package_record.sha256.expect("py sha");
    fs::copy(
        &py_archive,
        conda_store.join(format!("{}.conda", sha256_hex(&py_sha))),
    )
    .expect("store python .conda");

    let (whl_raw, whl_sha) = make_wheel_archive(
        &tmp.path().join("raw-whl"),
        "purepkg-1.0.0-py3-none-any.whl",
        "purepkg",
        "1.0.0",
        "py3-none-any",
        &[("purepkg/__init__.py", b"VALUE = 1\n")],
        false,
    );
    fs::copy(
        &whl_raw,
        pypi_store.join(format!("{}.whl", sha256_hex(&whl_sha))),
    )
    .expect("store purepkg .whl");

    let (built_sdist_whl, _built_sha) = make_wheel_archive(
        &built_dir,
        "csdist-2.0.0-cp312-cp312-manylinux_2_17_x86_64.whl",
        "csdist",
        "2.0.0",
        "cp312-cp312-manylinux_2_17_x86_64",
        &[("csdist/__init__.py", b"OK = True\n")],
        false,
    );

    let sdist_sha = rattler_digest::compute_bytes_digest::<Sha256>(b"dummy-sdist-tarball");

    let platform_data = PlatformData {
        name: "linux-64".parse().expect("platform name"),
        subdir: Subdir::Linux64,
        virtual_packages: vec!["__glibc=2.28".to_string()],
    };
    let mut builder = LockFileBuilder::new()
        .with_platforms(vec![platform_data])
        .expect("with_platforms");
    builder.set_channels(
        "default",
        [LockChannel::from("https://conda.anaconda.org/conda-forge/")],
    );
    builder.set_pypi_indexes(
        "default",
        PypiIndexes {
            indexes: vec![Url::parse("https://pypi.org/simple").expect("pypi index")],
            find_links: Vec::new(),
        },
    );
    builder
        .add_environment_platform("default", "linux-64")
        .expect("add_environment_platform");
    builder
        .add_conda_package("default", "linux-64", CondaPackageData::from(py_record))
        .expect("add conda");
    builder
        .add_pypi_package(
            "default",
            "linux-64",
            PypiPackageData::Distribution(Box::new(PypiDistributionData {
                name: "purepkg".parse().expect("name"),
                version: "1.0.0".parse().expect("ver"),
                location: Verbatim::new(UrlOrPath::Url(
                    Url::parse(
                        "https://files.pythonhosted.org/packages/Purepkg-1.0.0%2Blocal-py3-none-any.whl",
                    )
                    .expect("url"),
                )),
                hash: Some(PackageHashes::Sha256(whl_sha)),
                requires_dist: Vec::new(),
                requires_python: None,
                index_url: None,
            })),
        )
        .expect("add purepkg");
    builder
        .add_pypi_package(
            "default",
            "linux-64",
            PypiPackageData::Distribution(Box::new(PypiDistributionData {
                name: "csdist".parse().expect("name"),
                version: "2.0.0".parse().expect("ver"),
                location: Verbatim::new(UrlOrPath::Url(
                    Url::parse("https://files.pythonhosted.org/packages/csdist-2.0.0.tar.gz")
                        .expect("url"),
                )),
                hash: Some(PackageHashes::Sha256(sdist_sha)),
                requires_dist: Vec::new(),
                requires_python: None,
                index_url: None,
            })),
        )
        .expect("add csdist");

    let lock_path = tmp.path().join("pixi.lock");
    builder
        .finish()
        .to_path(&lock_path)
        .expect("write pixi.lock");

    let out_dir = tmp.path().join("pkg-cache");
    let run = json::run_json(
        "extract",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--archives-dir".as_ref(),
            archives_dir.as_os_str(),
            "--out".as_ref(),
            out_dir.as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
            "--env".as_ref(),
            "default".as_ref(),
            "--wheel".as_ref(),
            built_sdist_whl.as_os_str(),
        ],
    );
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "extracted");
    assert_eq!(run.doc["platform"], "linux-64");
    assert_eq!(run.doc["environments"], serde_json::json!(["default"]));
    assert_eq!(run.doc["conda_packages"], 1);
    assert_eq!(run.doc["pypi_wheels"], 2);
    assert_eq!(run.doc["out"], out_dir.display().to_string());

    // Extracted dirs and files must be world-traversable/readable for `--user 1000:1000` (KF31).
    let py_dir = out_dir.join("python-3.12.8-h0_0");
    let py_bin = py_dir.join("bin/python");
    assert!(py_bin.is_file());
    assert_eq!(
        fs::metadata(&py_dir).expect("stat").permissions().mode() & 0o755,
        0o755
    );
    assert_eq!(
        fs::metadata(&py_bin).expect("stat").permissions().mode() & 0o755,
        0o755
    );
    // `sbom` and `materialize` look for the raw name of the URL. The lock entry and `METADATA`
    // leave out the local part of the version.
    let pure_init = out_dir.join("wheels/Purepkg-1.0.0%2Blocal-py3-none-any/purepkg/__init__.py");
    assert!(pure_init.is_file());
    assert_eq!(
        fs::metadata(&pure_init).expect("stat").permissions().mode() & 0o444,
        0o444
    );
    assert!(
        out_dir
            .join("wheels/csdist-2.0.0/csdist/__init__.py")
            .is_file()
    );

    // Non-empty `--out` must fail with EXIT_USAGE.
    let rerun = json::run_json(
        "extract",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--archives-dir".as_ref(),
            archives_dir.as_os_str(),
            "--out".as_ref(),
            out_dir.as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
            "--wheel".as_ref(),
            built_sdist_whl.as_os_str(),
        ],
    );
    assert_eq!(rerun.code, i32::from(EXIT_USAGE));
    assert_eq!(rerun.doc["outcome"], "error");
    assert_eq!(rerun.doc["error"]["class"], "usage");

    // Wrong ABI built wheel for locked sdist must fail closed (KF36).
    let (wrong_abi_whl, _) = make_wheel_archive(
        &tmp.path().join("wrong-abi"),
        "csdist-2.0.0-cp311-cp311-manylinux_2_17_x86_64.whl",
        "csdist",
        "2.0.0",
        "cp311-cp311-manylinux_2_17_x86_64",
        &[("csdist/__init__.py", b"OK = True\n")],
        false,
    );
    let bad_abi_run = json::run_json(
        "extract",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--archives-dir".as_ref(),
            archives_dir.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("out-bad-abi").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
            "--wheel".as_ref(),
            wrong_abi_whl.as_os_str(),
        ],
    );
    assert_eq!(bad_abi_run.code, i32::from(EXIT_ERROR));
    assert_eq!(bad_abi_run.doc["outcome"], "error");
    assert!(
        bad_abi_run
            .stderr
            .contains("does not fit `linux-64` with Python 3.12"),
        "stderr: {}",
        bad_abi_run.stderr
    );

    // Tampered conda archive in store must fail closed on lockfile sha256 check.
    fs::write(
        conda_store.join(format!("{}.conda", sha256_hex(&py_sha))),
        b"corrupted-bytes",
    )
    .expect("tamper conda archive");
    let tamper_run = json::run_json(
        "extract",
        [
            "--lock".as_ref(),
            lock_path.as_os_str(),
            "--archives-dir".as_ref(),
            archives_dir.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("out-tamper").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
            "--wheel".as_ref(),
            built_sdist_whl.as_os_str(),
        ],
    );
    assert_eq!(tamper_run.code, i32::from(EXIT_ERROR));
    assert_eq!(tamper_run.doc["outcome"], "error");
    assert!(
        tamper_run.stderr.contains("sha256 mismatch"),
        "stderr: {}",
        tamper_run.stderr
    );
}

#[test]
fn scenario_extract_standalone_archives_rejects_missing_paths_tampered_hashes_and_bad_wheels() {
    let tmp = TempDir::new().expect("tempdir");

    // Valid `.conda` + valid `.whl` pass standalone `--archive` extraction.
    let (good_conda, _) = make_conda_archive(
        &tmp.path().join("good"),
        "r-demo",
        "1.0.0",
        "h0_0",
        "noarch",
        NoArchType::generic(),
        &[("share/r-demo/ok.txt", b"ok\n", false)],
        false,
        false,
    );
    let (good_whl, _) = make_wheel_archive(
        &tmp.path().join("good"),
        "demo-1.0.0-py3-none-any.whl",
        "demo",
        "1.0.0",
        "py3-none-any",
        &[("demo/__init__.py", b"x = 1\n")],
        false,
    );
    let good_out = tmp.path().join("out-good");
    let good = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            good_conda.as_os_str(),
            "--archive".as_ref(),
            good_whl.as_os_str(),
            "--out".as_ref(),
            good_out.as_os_str(),
            "--platform".as_ref(),
            "linux-aarch64".as_ref(),
        ],
    );
    assert_eq!(good.code, i32::from(EXIT_OK), "stderr: {}", good.stderr);
    assert_eq!(good.doc["conda_packages"], 1);
    assert_eq!(good.doc["pypi_wheels"], 1);
    assert!(
        good_out
            .join("r-demo-1.0.0-h0_0/share/r-demo/ok.txt")
            .is_file()
    );
    assert!(
        good_out
            .join("wheels/demo-1.0.0/demo/__init__.py")
            .is_file()
    );

    // `.conda` missing `info/paths.json` fails closed (TF8).
    let (no_paths_conda, _) = make_conda_archive(
        &tmp.path().join("nopaths"),
        "r-nopaths",
        "1.0.0",
        "h0_0",
        "noarch",
        NoArchType::generic(),
        &[("share/ok.txt", b"ok\n", false)],
        true,
        false,
    );
    let np = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            no_paths_conda.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("out-nopaths").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(np.code, i32::from(EXIT_ERROR));
    assert!(
        np.stderr.contains("info/paths.json"),
        "stderr: {}",
        np.stderr
    );

    // `.conda` with tampered `info/paths.json` sha256 fails closed.
    let (bad_sha_conda, _) = make_conda_archive(
        &tmp.path().join("badsha"),
        "r-badsha",
        "1.0.0",
        "h0_0",
        "noarch",
        NoArchType::generic(),
        &[("share/ok.txt", b"ok\n", false)],
        false,
        true,
    );
    let bs = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            bad_sha_conda.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("out-badsha").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(bs.code, i32::from(EXIT_ERROR));
    assert!(
        bs.stderr.contains("sha256 mismatch"),
        "stderr: {}",
        bs.stderr
    );

    // `.whl` with mismatched filename vs METADATA fails closed (KF36).
    let (misnamed_whl, _) = make_wheel_archive(
        &tmp.path().join("misnamed"),
        "other-1.0.0-py3-none-any.whl",
        "demo",
        "1.0.0",
        "py3-none-any",
        &[("demo/__init__.py", b"x = 1\n")],
        false,
    );
    let mn = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            misnamed_whl.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("out-misnamed").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(mn.code, i32::from(EXIT_ERROR));
    assert!(
        mn.stderr
            .contains("`METADATA` names `demo 1.0.0`, not `other-1.0.0"),
        "stderr: {}",
        mn.stderr
    );

    // `.whl` with tampered `RECORD` sha256 fails closed.
    let (bad_rec_whl, _) = make_wheel_archive(
        &tmp.path().join("badrec"),
        "demo-1.0.0-py3-none-any.whl",
        "demo",
        "1.0.0",
        "py3-none-any",
        &[("demo/__init__.py", b"x = 1\n")],
        true,
    );
    let br = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            bad_rec_whl.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("out-badrec").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(br.code, i32::from(EXIT_ERROR));
    assert!(
        br.stderr.contains("RECORD") && br.stderr.contains("sha256 mismatch"),
        "stderr: {}",
        br.stderr
    );

    // Text mode (without `--json`) succeeds and prints human report on stdout.
    let text_out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["extract", "--archive"])
        .arg(&good_conda)
        .args(["--out"])
        .arg(tmp.path().join("out-text"))
        .args(["--platform", "linux-64"])
        .output()
        .expect("run text extract");
    assert_eq!(text_out.status.code(), Some(i32::from(EXIT_OK)));
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("extracted"), "stdout: {stdout}");
    assert!(text_out.stderr.is_empty());
}

fn make_raw_conda_from_dir(out_dir: &Path, stem: &str, root: &Path, files: &[PathBuf]) -> PathBuf {
    fs::create_dir_all(out_dir).expect("create out_dir");
    let archive_path = out_dir.join(format!("{stem}.conda"));
    let mut file = fs::File::create(&archive_path).expect("create .conda");
    rattler_package_streaming::write::write_conda_package(
        &mut file,
        root,
        files,
        CompressionLevel::Default,
        None,
        stem,
        None,
        None,
    )
    .expect("write_conda_package");
    archive_path
}

#[test]
fn scenario_extract_rejects_crafted_conda_escaping_paths_and_symlinks_kf44_tf14() {
    let tmp = TempDir::new().expect("tempdir");
    let host_secret = tmp.path().join("host-secret.txt");
    fs::write(&host_secret, b"HOST_SECRET_CONTENT\n").expect("write host secret");
    let host_secret_sha = compute_file_digest::<Sha256>(&host_secret).expect("secret sha");

    let index_json_text = |name: &str| {
        format!(
            r#"{{"name":"{name}","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"noarch","noarch":"generic","depends":[]}}"#
        )
    };

    // Attack 1 (KF44/TF14): info/paths.json declares an absolute host `_path` with matching sha256.
    {
        let stage = TempDir::new().expect("stage1");
        let root = stage.path();
        fs::create_dir_all(root.join("info")).expect("info");
        let idx = root.join("info/index.json");
        fs::write(&idx, index_json_text("evil-abs")).expect("write idx");
        let paths = root.join("info/paths.json");
        let paths_doc = serde_json::json!({
            "paths_version": 1,
            "paths": [{
                "_path": host_secret.to_str().expect("utf8"),
                "path_type": "hardlink",
                "sha256": sha256_hex(&host_secret_sha),
                "size_in_bytes": 20
            }]
        });
        fs::write(&paths, paths_doc.to_string()).expect("write paths");
        let arc = make_raw_conda_from_dir(
            &tmp.path().join("a1"),
            "evil-abs-1.0.0-h0_0",
            root,
            &[idx, paths],
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                arc.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-a1").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "absolute _path in info/paths.json must fail closed (KF44/TF14); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("invalid path"),
            "expected invalid path error, got: {}",
            res.stderr
        );
    }

    // Attack 2 (KF44/TF14): info/paths.json declares a `../` traversing `_path`.
    {
        let stage = TempDir::new().expect("stage2");
        let root = stage.path();
        fs::create_dir_all(root.join("info")).expect("info");
        let idx = root.join("info/index.json");
        fs::write(&idx, index_json_text("evil-dotdot")).expect("write idx");
        let paths = root.join("info/paths.json");
        let paths_doc = serde_json::json!({
            "paths_version": 1,
            "paths": [{
                "_path": "../../host-secret.txt",
                "path_type": "hardlink",
                "sha256": sha256_hex(&host_secret_sha),
                "size_in_bytes": 20
            }]
        });
        fs::write(&paths, paths_doc.to_string()).expect("write paths");
        let arc = make_raw_conda_from_dir(
            &tmp.path().join("a2"),
            "evil-dotdot-1.0.0-h0_0",
            root,
            &[idx, paths],
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                arc.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-a2").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "../ _path in info/paths.json must fail closed (KF44/TF14); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("invalid path"),
            "expected invalid path error, got: {}",
            res.stderr
        );
    }

    // Attack 3 (KF44/TF14): tar symlink `share/leak -> host_secret` declared `hardlink` in info/paths.json.
    {
        let stage = TempDir::new().expect("stage3");
        let root = stage.path();
        fs::create_dir_all(root.join("info")).expect("info");
        fs::create_dir_all(root.join("share")).expect("share");
        let leak = root.join("share/leak");
        std::os::unix::fs::symlink(&host_secret, &leak).expect("symlink leak");
        let idx = root.join("info/index.json");
        fs::write(&idx, index_json_text("evil-sym")).expect("write idx");
        let paths = root.join("info/paths.json");
        let paths_doc = serde_json::json!({
            "paths_version": 1,
            "paths": [{
                "_path": "share/leak",
                "path_type": "hardlink",
                "sha256": sha256_hex(&host_secret_sha),
                "size_in_bytes": 20
            }]
        });
        fs::write(&paths, paths_doc.to_string()).expect("write paths");
        let arc = make_raw_conda_from_dir(
            &tmp.path().join("a3"),
            "evil-sym-1.0.0-h0_0",
            root,
            &[idx, paths, leak],
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                arc.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-a3").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "symlink declared hardlink must fail closed (KF44/TF14); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("not a regular file"),
            "expected not a regular file error, got: {}",
            res.stderr
        );
    }

    // Attack 4 (KF44/TF14): symlinked `info/index.json -> host_index` must fail closed.
    {
        let outside_idx = tmp.path().join("outside-index.json");
        fs::write(&outside_idx, index_json_text("evil-idxsym")).expect("write outside idx");
        let stage = TempDir::new().expect("stage4");
        let root = stage.path();
        fs::create_dir_all(root.join("info")).expect("info");
        let idx = root.join("info/index.json");
        std::os::unix::fs::symlink(&outside_idx, &idx).expect("symlink idx");
        let paths = root.join("info/paths.json");
        fs::write(&paths, r#"{"paths_version":1,"paths":[]}"#).expect("write paths");
        let arc = make_raw_conda_from_dir(
            &tmp.path().join("a4"),
            "evil-idxsym-1.0.0-h0_0",
            root,
            &[idx, paths],
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                arc.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-a4").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "symlinked info/index.json must fail closed (KF44/TF14); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("not a regular file"),
            "expected not a regular file error, got: {}",
            res.stderr
        );
    }

    // Attack 5 (KF44): symlinked `info -> outside_info_dir` must fail closed.
    {
        let outside_info = tmp.path().join("outside-info");
        fs::create_dir_all(&outside_info).expect("mkdir outside info");
        fs::write(
            outside_info.join("index.json"),
            index_json_text("evil-infodir"),
        )
        .expect("write outside index");
        fs::write(
            outside_info.join("paths.json"),
            r#"{"paths_version":1,"paths":[]}"#,
        )
        .expect("write outside paths");

        let stage = TempDir::new().expect("stage5");
        let root = stage.path();
        let info_link = root.join("info");
        std::os::unix::fs::symlink(&outside_info, &info_link).expect("symlink info dir");
        let arc = make_raw_conda_from_dir(
            &tmp.path().join("a5"),
            "evil-infodir-1.0.0-h0_0",
            root,
            &[info_link],
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                arc.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-a5").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "symlinked info/ directory must fail closed (KF44); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("not a real directory"),
            "expected not a real directory error, got: {}",
            res.stderr
        );
    }
}

#[test]
fn scenario_extract_wheel_record_missing_musllinux_data_tamper_and_nested_umask_kf47_kf50_kf51() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. KF47(a): Wheel whose RECORD names a payload file MISSING from the archive must fail closed!
    {
        let dir = tmp.path().join("missing-rec");
        fs::create_dir_all(&dir).expect("mkdir");
        let whl_path = dir.join("ghost-1.0.0-py3-none-any.whl");
        let f = fs::File::create(&whl_path).expect("create");
        let mut zip = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let meta = b"Metadata-Version: 2.1\nName: ghost\nVersion: 1.0.0\n";
        let whl =
            b"Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n";
        zip.start_file("ghost-1.0.0.dist-info/METADATA", opts)
            .expect("meta");
        zip.write_all(meta).expect("w meta");
        zip.start_file("ghost-1.0.0.dist-info/WHEEL", opts)
            .expect("whl");
        zip.write_all(whl).expect("w whl");
        let m_b64 =
            encode_base64url_nopad(rattler_digest::compute_bytes_digest::<Sha256>(meta).as_slice());
        let w_b64 =
            encode_base64url_nopad(rattler_digest::compute_bytes_digest::<Sha256>(whl).as_slice());
        let ghost_b64 = encode_base64url_nopad(
            rattler_digest::compute_bytes_digest::<Sha256>(b"never-packed").as_slice(),
        );
        let rec = format!(
            "ghost-1.0.0.dist-info/METADATA,sha256={m_b64},{}\n\
             ghost-1.0.0.dist-info/WHEEL,sha256={w_b64},{}\n\
             ghost/__init__.py,sha256={ghost_b64},12\n\
             ghost-1.0.0.dist-info/RECORD,,\n",
            meta.len(),
            whl.len()
        );
        zip.start_file("ghost-1.0.0.dist-info/RECORD", opts)
            .expect("rec");
        zip.write_all(rec.as_bytes()).expect("w rec");
        zip.finish().expect("finish");

        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                whl_path.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-missing-rec").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "wheel missing RECORD-listed payload must fail closed (KF47); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("missing") || res.stderr.contains("RECORD"),
            "stderr: {}",
            res.stderr
        );
    }

    // 2. KF47(b): `musllinux` wheel on glibc `linux-64` must fail closed in `--archive` mode!
    {
        let (musl_whl, _) = make_wheel_archive(
            &tmp.path().join("musl"),
            "muslpkg-1.0.0-cp312-cp312-musllinux_1_2_x86_64.whl",
            "muslpkg",
            "1.0.0",
            "cp312-cp312-musllinux_1_2_x86_64",
            &[("muslpkg/__init__.py", b"X = 1\n")],
            false,
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                musl_whl.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-musl").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res.code,
            i32::from(EXIT_ERROR),
            "musllinux wheel must be rejected on glibc linux-64 (KF47); stderr={}",
            res.stderr
        );
        assert!(
            res.stderr.contains("does not fit `linux-64`"),
            "stderr: {}",
            res.stderr
        );
    }

    // 3. KF51: nested `--out` under `umask 0077` must chmod ALL newly created ancestor dirs to 0755!
    {
        let (good_conda, _) = make_conda_archive(
            &tmp.path().join("umask-conda"),
            "r-umask",
            "1.0.0",
            "h0_0",
            "noarch",
            NoArchType::generic(),
            &[("share/ok.txt", b"ok\n", false)],
            false,
            false,
        );
        let nested_parent = tmp.path().join("nested_parent");
        let nested_sub = nested_parent.join("sub");
        let nested_out = nested_sub.join("pkg-cache");
        let out = Command::new("/bin/sh")
            .args(["-c", "umask 0077 && exec \"$@\"", "--"])
            .arg(env!("CARGO_BIN_EXE_inflexa-pkg"))
            .args(["extract", "--archive"])
            .arg(&good_conda)
            .args(["--out"])
            .arg(&nested_out)
            .args(["--platform", "linux-64"])
            .output()
            .expect("run extract under umask 0077");
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_OK)),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        for d in [&nested_parent, &nested_sub, &nested_out] {
            let mode = fs::metadata(d).expect("stat dir").permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o755,
                "newly created directory `{}` must be 0o755 under umask 0077 (KF51), got {mode:#o}",
                d.display()
            );
        }
    }
}

#[test]
fn scenario_extract_data_record_tar_bz2_multi_env_python_wheel_errors_and_multi_archives_kf50() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. CF10 / KF50: `.data/` wheel payload with tampered RECORD sha256 AND omitted `.data/` entry fail closed.
    {
        let (tampered_data_whl, _) = make_wheel_archive(
            &tmp.path().join("data-tamper"),
            "datapkg-1.0.0-py3-none-any.whl",
            "datapkg",
            "1.0.0",
            "py3-none-any",
            &[
                ("datapkg/__init__.py", b"OK = 1\n"),
                ("datapkg-1.0.0.data/scripts/mytool", b"#!/bin/sh\necho hi\n"),
            ],
            true,
        );
        let res = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                tampered_data_whl.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-data-tamper").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(res.code, i32::from(EXIT_ERROR), "stderr: {}", res.stderr);
        assert!(
            res.stderr.contains("RECORD") && res.stderr.contains("sha256 mismatch"),
            "stderr: {}",
            res.stderr
        );

        // Unlisted `.data/` payload present in ZIP but omitted from RECORD must also fail closed.
        let unlisted_path = tmp
            .path()
            .join("data-unlisted/datapkg-1.0.0-py3-none-any.whl");
        fs::create_dir_all(unlisted_path.parent().expect("parent")).expect("mkdir");
        let f = fs::File::create(&unlisted_path).expect("create whl");
        let mut zip = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let meta = b"Metadata-Version: 2.1\nName: datapkg\nVersion: 1.0.0\n";
        let whl =
            b"Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n";
        let init_py = b"OK = 1\n";
        let secret_script = b"#!/bin/sh\necho unlisted\n";
        for (rel, bytes) in [
            ("datapkg/__init__.py", init_py.as_slice()),
            (
                "datapkg-1.0.0.data/scripts/unlisted",
                secret_script.as_slice(),
            ),
            ("datapkg-1.0.0.dist-info/METADATA", meta.as_slice()),
            ("datapkg-1.0.0.dist-info/WHEEL", whl.as_slice()),
        ] {
            zip.start_file(rel, opts).expect("start");
            zip.write_all(bytes).expect("write");
        }
        let rec = format!(
            "datapkg/__init__.py,sha256={},{}\n\
             datapkg-1.0.0.dist-info/METADATA,sha256={},{}\n\
             datapkg-1.0.0.dist-info/WHEEL,sha256={},{}\n\
             datapkg-1.0.0.dist-info/RECORD,,\n",
            encode_base64url_nopad(
                rattler_digest::compute_bytes_digest::<Sha256>(init_py).as_slice()
            ),
            init_py.len(),
            encode_base64url_nopad(rattler_digest::compute_bytes_digest::<Sha256>(meta).as_slice()),
            meta.len(),
            encode_base64url_nopad(rattler_digest::compute_bytes_digest::<Sha256>(whl).as_slice()),
            whl.len(),
        );
        zip.start_file("datapkg-1.0.0.dist-info/RECORD", opts)
            .expect("rec");
        zip.write_all(rec.as_bytes()).expect("w rec");
        zip.finish().expect("finish");

        let res_unlisted = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                unlisted_path.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-data-unlisted").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            res_unlisted.code,
            i32::from(EXIT_ERROR),
            "stderr: {}",
            res_unlisted.stderr
        );
        assert!(
            res_unlisted.stderr.contains("missing from `RECORD`"),
            "stderr: {}",
            res_unlisted.stderr
        );
    }

    // 2. TF8 / KF50: legacy `.tar.bz2` extraction with `info/files` (no `info/paths.json`) succeeds
    //    when valid and fails closed when `info/files` names a missing or escaping path.
    {
        let make_tbz2 = |dir_name: &str, stem: &str, files_txt: &str, include_payload: bool| {
            let stage = tmp.path().join(dir_name);
            fs::create_dir_all(stage.join("info")).expect("mkdir info");
            fs::write(
                stage.join("info/index.json"),
                r#"{"name":"legacy","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"noarch","noarch":"generic","depends":[]}"#,
            )
            .expect("write idx");
            fs::write(stage.join("info/files"), files_txt).expect("write files");
            let mut tar_items = vec!["info"];
            if include_payload {
                fs::create_dir_all(stage.join("share")).expect("mkdir share");
                fs::write(stage.join("share/hello.txt"), b"legacy-ok\n").expect("write hello");
                tar_items.push("share");
            }
            let out_arc = tmp.path().join(format!("{dir_name}-{stem}.tar.bz2"));
            let status = Command::new("tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-cjf")
                .arg(&out_arc)
                .arg("-C")
                .arg(&stage)
                .args(&tar_items)
                .status()
                .expect("run tar -cjf");
            assert!(status.success(), "tar -cjf failed");
            out_arc
        };

        let ok_tbz2 = make_tbz2("tbz2-ok", "legacy-1.0.0-h0_0", "share/hello.txt\n", true);
        let ok_arc = tmp.path().join("legacy-1.0.0-h0_0.tar.bz2");
        fs::rename(&ok_tbz2, &ok_arc).expect("rename ok tbz2");
        let ok_out = tmp.path().join("out-tbz2-ok");
        let ok_run = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                ok_arc.as_os_str(),
                "--out".as_ref(),
                ok_out.as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(ok_run.code, i32::from(EXIT_OK), "stderr: {}", ok_run.stderr);
        assert!(ok_out.join("legacy-1.0.0-h0_0/share/hello.txt").is_file());

        // Missing file declared in `info/files` fails closed.
        let bad_missing_dir = tmp.path().join("tbz2-missing-out");
        let bad_missing_raw = make_tbz2(
            "tbz2-missing",
            "legacy-1.0.0-h0_0",
            "share/hello.txt\n",
            false,
        );
        let bad_missing = tmp.path().join("tbz2-missing/legacy-1.0.0-h0_0.tar.bz2");
        fs::rename(&bad_missing_raw, &bad_missing).expect("rename bad missing");
        let bad_m = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                bad_missing.as_os_str(),
                "--out".as_ref(),
                bad_missing_dir.as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            bad_m.code,
            i32::from(EXIT_ERROR),
            "stderr: {}",
            bad_m.stderr
        );
        assert!(
            bad_m.stderr.contains("missing payload file"),
            "stderr: {}",
            bad_m.stderr
        );

        // Escaping `../` entry in `info/files` fails closed (KF44/TF14 class).
        let bad_esc_raw = make_tbz2(
            "tbz2-escape",
            "legacy-1.0.0-h0_0",
            "../../etc/passwd\n",
            false,
        );
        let bad_esc = tmp.path().join("tbz2-escape/legacy-1.0.0-h0_0.tar.bz2");
        fs::rename(&bad_esc_raw, &bad_esc).expect("rename bad esc");
        let bad_e = json::run_json(
            "extract",
            [
                "--archive".as_ref(),
                bad_esc.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("tbz2-escape-out").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
            ],
        );
        assert_eq!(
            bad_e.code,
            i32::from(EXIT_ERROR),
            "stderr: {}",
            bad_e.stderr
        );
        assert!(
            bad_e.stderr.contains("invalid path"),
            "stderr: {}",
            bad_e.stderr
        );
    }

    // 3. KF22 / KF50 / CF44: distinct per-env Python versions, repeatable `--archives-dir`,
    //    and missing / unused / ambiguous `--wheel` errors.
    {
        let cache_dir = tmp.path().join("cache-archives");
        let run_archives_dir = tmp.path().join("run-archives");
        fs::create_dir_all(cache_dir.join("conda")).expect("mkdir");
        fs::create_dir_all(cache_dir.join("pypi")).expect("mkdir");
        fs::create_dir_all(run_archives_dir.join("conda")).expect("mkdir");

        let raw_c = tmp.path().join("multi-conda");
        let (py311_arc, py311_rec) = make_conda_archive(
            &raw_c,
            "python",
            "3.11.9",
            "h0_0",
            "linux-64",
            NoArchType::none(),
            &[("bin/python", b"#!/bin/sh\n", true)],
            false,
            false,
        );
        let (py312_arc, py312_rec) = make_conda_archive(
            &raw_c,
            "python",
            "3.12.8",
            "h1_0",
            "linux-64",
            NoArchType::none(),
            &[("bin/python", b"#!/bin/sh\n", true)],
            false,
            false,
        );
        let (local_arc, local_rec) = make_conda_archive(
            &raw_c,
            "r-local",
            "1.0.0",
            "h0_0",
            "noarch",
            NoArchType::generic(),
            &[("share/local.txt", b"ok\n", false)],
            false,
            false,
        );
        let py311_sha = py311_rec.package_record.sha256.expect("sha");
        let py312_sha = py312_rec.package_record.sha256.expect("sha");
        let local_sha = local_rec.package_record.sha256.expect("sha");
        fs::copy(
            &py311_arc,
            cache_dir
                .join("conda")
                .join(format!("{}.conda", sha256_hex(&py311_sha))),
        )
        .expect("cp py311");
        fs::copy(
            &py312_arc,
            cache_dir
                .join("conda")
                .join(format!("{}.conda", sha256_hex(&py312_sha))),
        )
        .expect("cp py312");
        // Stage `r-local` ONLY in `--archives-dir <run-archives>` to prove CF44 repeatable lookup!
        fs::copy(
            &local_arc,
            run_archives_dir
                .join("conda")
                .join(format!("{}.conda", sha256_hex(&local_sha))),
        )
        .expect("cp r-local");

        let (whl311, whl311_sha) = make_wheel_archive(
            &tmp.path().join("raw-w"),
            "ext311-1.0.0-cp311-cp311-manylinux_2_17_x86_64.whl",
            "ext311",
            "1.0.0",
            "cp311-cp311-manylinux_2_17_x86_64",
            &[("ext311/__init__.py", b"V = 311\n")],
            false,
        );
        let (whl312, whl312_sha) = make_wheel_archive(
            &tmp.path().join("raw-w"),
            "ext312-1.0.0-cp312-cp312-manylinux_2_17_x86_64.whl",
            "ext312",
            "1.0.0",
            "cp312-cp312-manylinux_2_17_x86_64",
            &[("ext312/__init__.py", b"V = 312\n")],
            false,
        );
        fs::copy(
            &whl311,
            cache_dir
                .join("pypi")
                .join(format!("{}.whl", sha256_hex(&whl311_sha))),
        )
        .expect("cp w311");
        fs::copy(
            &whl312,
            cache_dir
                .join("pypi")
                .join(format!("{}.whl", sha256_hex(&whl312_sha))),
        )
        .expect("cp w312");

        let sdist_sha = rattler_digest::compute_bytes_digest::<Sha256>(b"sdist-bytes");
        let (built_sdist_a, _) = make_wheel_archive(
            &tmp.path().join("built-a"),
            "mysdist-1.0.0-cp312-cp312-manylinux_2_17_x86_64.whl",
            "mysdist",
            "1.0.0",
            "cp312-cp312-manylinux_2_17_x86_64",
            &[("mysdist/__init__.py", b"A = 1\n")],
            false,
        );
        let (built_sdist_b, _) = make_wheel_archive(
            &tmp.path().join("built-b"),
            "mysdist-1.0.0-cp312-cp312-manylinux_2_28_x86_64.whl",
            "mysdist",
            "1.0.0",
            "cp312-cp312-manylinux_2_28_x86_64",
            &[("mysdist/__init__.py", b"B = 2\n")],
            false,
        );
        let (unused_whl, _) = make_wheel_archive(
            &tmp.path().join("built-u"),
            "otherpkg-9.9.9-py3-none-any.whl",
            "otherpkg",
            "9.9.9",
            "py3-none-any",
            &[("otherpkg/__init__.py", b"U = 1\n")],
            false,
        );

        let platform_data = PlatformData {
            name: "linux-64".parse().expect("plat"),
            subdir: Subdir::Linux64,
            virtual_packages: vec!["__glibc=2.28".to_string()],
        };
        let mut builder = LockFileBuilder::new()
            .with_platforms(vec![platform_data])
            .expect("with_platforms");
        for env_n in ["env311", "env312"] {
            builder.set_channels(
                env_n,
                [LockChannel::from("https://conda.anaconda.org/conda-forge/")],
            );
            builder.set_pypi_indexes(
                env_n,
                PypiIndexes {
                    indexes: vec![Url::parse("https://pypi.org/simple").expect("idx")],
                    find_links: Vec::new(),
                },
            );
            builder
                .add_environment_platform(env_n, "linux-64")
                .expect("add plat");
        }
        builder
            .add_conda_package("env311", "linux-64", CondaPackageData::from(py311_rec))
            .expect("py311");
        builder
            .add_pypi_package(
                "env311",
                "linux-64",
                PypiPackageData::Distribution(Box::new(PypiDistributionData {
                    name: "ext311".parse().expect("n"),
                    version: "1.0.0".parse().expect("v"),
                    location: Verbatim::new(UrlOrPath::Url(
                        Url::parse("https://files.pythonhosted.org/packages/ext311-1.0.0-cp311-cp311-manylinux_2_17_x86_64.whl").expect("u"),
                    )),
                    hash: Some(PackageHashes::Sha256(whl311_sha)),
                    requires_dist: Vec::new(),
                    requires_python: None,
                    index_url: None,
                })),
            )
            .expect("ext311");

        builder
            .add_conda_package("env312", "linux-64", CondaPackageData::from(py312_rec))
            .expect("py312");
        builder
            .add_conda_package("env312", "linux-64", CondaPackageData::from(local_rec))
            .expect("local");
        builder
            .add_pypi_package(
                "env312",
                "linux-64",
                PypiPackageData::Distribution(Box::new(PypiDistributionData {
                    name: "ext312".parse().expect("n"),
                    version: "1.0.0".parse().expect("v"),
                    location: Verbatim::new(UrlOrPath::Url(
                        Url::parse("https://files.pythonhosted.org/packages/ext312-1.0.0-cp312-cp312-manylinux_2_17_x86_64.whl").expect("u"),
                    )),
                    hash: Some(PackageHashes::Sha256(whl312_sha)),
                    requires_dist: Vec::new(),
                    requires_python: None,
                    index_url: None,
                })),
            )
            .expect("ext312");
        builder
            .add_pypi_package(
                "env312",
                "linux-64",
                PypiPackageData::Distribution(Box::new(PypiDistributionData {
                    name: "mysdist".parse().expect("n"),
                    version: "1.0.0".parse().expect("v"),
                    location: Verbatim::new(UrlOrPath::Url(
                        Url::parse("https://files.pythonhosted.org/packages/mysdist-1.0.0.tar.gz")
                            .expect("u"),
                    )),
                    hash: Some(PackageHashes::Sha256(sdist_sha)),
                    requires_dist: Vec::new(),
                    requires_python: None,
                    index_url: None,
                })),
            )
            .expect("mysdist");

        let multi_lock = tmp.path().join("multi.lock");
        builder
            .finish()
            .to_path(&multi_lock)
            .expect("write multi.lock");

        // Positive: extract BOTH `env311` (Python 3.11) and `env312` (Python 3.12 + repeatable `--archives-dir`) in one run!
        let ok_multi_out = tmp.path().join("out-multi-ok");
        let ok_multi = json::run_json(
            "extract",
            [
                "--lock".as_ref(),
                multi_lock.as_os_str(),
                "--archives-dir".as_ref(),
                cache_dir.as_os_str(),
                "--archives-dir".as_ref(),
                run_archives_dir.as_os_str(),
                "--out".as_ref(),
                ok_multi_out.as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
                "--env".as_ref(),
                "env311".as_ref(),
                "--env".as_ref(),
                "env312".as_ref(),
                "--wheel".as_ref(),
                built_sdist_a.as_os_str(),
            ],
        );
        assert_eq!(
            ok_multi.code,
            i32::from(EXIT_OK),
            "multi-env distinct Python versions must succeed (KF22): {}",
            ok_multi.stderr
        );
        assert_eq!(ok_multi.doc["conda_packages"], 3);
        assert_eq!(ok_multi.doc["pypi_wheels"], 3);
        assert!(
            ok_multi_out
                .join("r-local-1.0.0-h0_0/share/local.txt")
                .is_file()
        );

        // Negative: missing `--wheel` for locked sdist `mysdist`.
        let miss_whl = json::run_json(
            "extract",
            [
                "--lock".as_ref(),
                multi_lock.as_os_str(),
                "--archives-dir".as_ref(),
                cache_dir.as_os_str(),
                "--archives-dir".as_ref(),
                run_archives_dir.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-miss-whl").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
                "--env".as_ref(),
                "env312".as_ref(),
            ],
        );
        assert_eq!(miss_whl.code, i32::from(EXIT_ERROR));
        assert!(
            miss_whl.stderr.contains("no matching `--wheel`"),
            "stderr: {}",
            miss_whl.stderr
        );

        // Negative: unused `--wheel` not matching any locked sdist.
        let unused = json::run_json(
            "extract",
            [
                "--lock".as_ref(),
                multi_lock.as_os_str(),
                "--archives-dir".as_ref(),
                cache_dir.as_os_str(),
                "--archives-dir".as_ref(),
                run_archives_dir.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-unused-whl").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
                "--env".as_ref(),
                "env312".as_ref(),
                "--wheel".as_ref(),
                built_sdist_a.as_os_str(),
                "--wheel".as_ref(),
                unused_whl.as_os_str(),
            ],
        );
        assert_eq!(unused.code, i32::from(EXIT_ERROR));
        assert!(
            unused.stderr.contains("unused `--wheel`"),
            "stderr: {}",
            unused.stderr
        );

        // Negative: ambiguous `--wheel` (two compatible wheels for the same sdist).
        let ambig = json::run_json(
            "extract",
            [
                "--lock".as_ref(),
                multi_lock.as_os_str(),
                "--archives-dir".as_ref(),
                cache_dir.as_os_str(),
                "--archives-dir".as_ref(),
                run_archives_dir.as_os_str(),
                "--out".as_ref(),
                tmp.path().join("out-ambig-whl").as_os_str(),
                "--platform".as_ref(),
                "linux-64".as_ref(),
                "--env".as_ref(),
                "env312".as_ref(),
                "--wheel".as_ref(),
                built_sdist_a.as_os_str(),
                "--wheel".as_ref(),
                built_sdist_b.as_os_str(),
            ],
        );
        assert_eq!(ambig.code, i32::from(EXIT_ERROR));
        assert!(
            ambig.stderr.contains("ambiguous `--wheel`"),
            "stderr: {}",
            ambig.stderr
        );
    }
}

#[test]
fn scenario_extract_rejects_multi_tag_musllinux_only_wheel_and_oversized_metadata_exits_1_kf57_kf60()
 {
    let tmp = TempDir::new().expect("tempdir");

    // 1. KF57: Multi-tag filename `manylinux + musllinux`, but `.dist-info/WHEEL` declares ONLY
    //    `musllinux` (no single tag matches both filename and linux-64). Must fail closed!
    let (sneaky_whl, _) = make_wheel_archive(
        &tmp.path().join("kf57-sneaky"),
        "sneaky-1.0.0-cp312-cp312-manylinux_2_17_x86_64.musllinux_1_2_x86_64.whl",
        "sneaky",
        "1.0.0",
        "cp312-cp312-musllinux_1_2_x86_64",
        &[("sneaky/__init__.py", b"X = 1\n")],
        false,
    );
    let sneaky_run = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            sneaky_whl.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("kf57-out-sneaky").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(
        sneaky_run.code,
        i32::from(EXIT_ERROR),
        "KF57: multi-tag filename with musllinux-only WHEEL must fail; doc={} stderr={}",
        sneaky_run.doc,
        sneaky_run.stderr
    );
    assert_eq!(sneaky_run.doc["outcome"], "error");
    assert_eq!(sneaky_run.doc["error"]["class"], "io");
    assert!(
        sneaky_run
            .stderr
            .contains("`WHEEL` (`cp312-cp312-musllinux_1_2_x86_64`) does not fit"),
        "KF57 stderr must explain WHEEL tag incompatibility: {}",
        sneaky_run.stderr
    );

    // 2. KF57 split-tag attack: `WHEEL` declares TWO tags (`cp312-cp312-musllinux_1_2_x86_64`
    //    matching filename only, plus `cp311-cp311-manylinux_2_17_x86_64` matching linux-64 only).
    //    NO single tag satisfies both filename and linux-64 -> must fail closed!
    let (split_whl, _) = make_wheel_archive(
        &tmp.path().join("kf57-split"),
        "splitpkg-1.0.0-cp312-cp312-manylinux_2_17_x86_64.musllinux_1_2_x86_64.whl",
        "splitpkg",
        "1.0.0",
        "cp312-cp312-musllinux_1_2_x86_64\nTag: cp311-cp311-manylinux_2_17_x86_64",
        &[("splitpkg/__init__.py", b"Y = 2\n")],
        false,
    );
    let split_run = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            split_whl.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("kf57-out-split").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(
        split_run.code,
        i32::from(EXIT_ERROR),
        "KF57 split-tag WHEEL must fail; doc={} stderr={}",
        split_run.doc,
        split_run.stderr
    );
    assert!(
        split_run
            .stderr
            .contains("`cp311-cp311-manylinux_2_17_x86_64`) does not fit `linux-64`"),
        "stderr: {}",
        split_run.stderr
    );

    // 3. KF57 positive control: multi-tag filename with a WHEEL tag matching BOTH filename and linux-64 passes.
    let (good_multi_whl, _) = make_wheel_archive(
        &tmp.path().join("kf57-good"),
        "goodmulti-1.0.0-cp312-cp312-manylinux_2_17_x86_64.musllinux_1_2_x86_64.whl",
        "goodmulti",
        "1.0.0",
        "cp312-cp312-musllinux_1_2_x86_64\nTag: cp312-cp312-manylinux_2_17_x86_64",
        &[("goodmulti/__init__.py", b"Z = 3\n")],
        false,
    );
    let good_run = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            good_multi_whl.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("kf57-out-good").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(
        good_run.code,
        i32::from(EXIT_OK),
        "KF57 positive multi-tag control must pass; stderr={}",
        good_run.stderr
    );

    // 4. KF60: Oversized `.conda` `info/index.json` (> MAX_CONDA_INDEX_BYTES = 4 MiB) MUST exit 1
    //    with `error.class == "io"` (PkgError::Materialize), NOT exit 2 / `"usage"`!
    let huge_idx = format!(
        r#"{{"name":"huge","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"noarch","noarch":"generic","depends":[],"pad":"{}"}}"#,
        "A".repeat(4 * 1024 * 1024 + 64)
    );
    let huge_stage = TempDir::new().expect("huge stage");
    let huge_root = huge_stage.path();
    fs::create_dir_all(huge_root.join("info")).expect("mkdir info");
    let huge_idx_path = huge_root.join("info/index.json");
    let huge_paths_path = huge_root.join("info/paths.json");
    fs::write(&huge_idx_path, huge_idx.as_bytes()).expect("write huge index");
    fs::write(&huge_paths_path, br#"{"paths_version":1,"paths":[]}"#).expect("write paths");
    let huge_conda = make_raw_conda_from_dir(
        &tmp.path().join("kf60-huge"),
        "huge-1.0.0-h0_0",
        huge_root,
        &[huge_idx_path, huge_paths_path],
    );
    let huge_run = json::run_json(
        "extract",
        [
            "--archive".as_ref(),
            huge_conda.as_os_str(),
            "--out".as_ref(),
            tmp.path().join("kf60-out-huge").as_os_str(),
            "--platform".as_ref(),
            "linux-64".as_ref(),
        ],
    );
    assert_eq!(
        huge_run.code,
        i32::from(EXIT_ERROR),
        "KF60: oversized info/index.json must exit 1 (io), not 2 (usage); doc={} stderr={}",
        huge_run.doc,
        huge_run.stderr
    );
    assert_eq!(huge_run.doc["outcome"], "error");
    assert_eq!(
        huge_run.doc["error"]["class"], "io",
        "KF60: error.class must be `io`, doc={}",
        huge_run.doc
    );
    assert!(
        huge_run.stderr.contains("exceeds maximum size"),
        "stderr: {}",
        huge_run.stderr
    );
}

/// A lockfile with the environments `a` and `b`, Python 3.12, and one PyPI package. `archives`
/// holds the archives of the lockfile.
struct TwoEnvironments {
    tmp: TempDir,
    platform: Subdir,
    lock: PathBuf,
    archives: PathBuf,
    python: PathBuf,
}

impl TwoEnvironments {
    /// Each `locks` row is the version of `package`, its file, and the hash of the file. `store`
    /// holds the wheels that the lockfile names.
    fn new(
        platform: Subdir,
        package: &str,
        locks: [(&str, &str, Sha256Hash); 2],
        store: &[&Path],
    ) -> Self {
        let tmp = TempDir::new().expect("temp dir");
        let archives = tmp.path().join("archives");
        fs::create_dir_all(archives.join("conda")).expect("conda store");
        fs::create_dir_all(archives.join("pypi")).expect("pypi store");
        let (python, record) = make_conda_archive(
            &tmp.path().join("raw"),
            "python",
            "3.12.8",
            "h0_0",
            platform.as_str(),
            NoArchType::none(),
            &[("bin/python", b"#!/bin/sh\n", true)],
            false,
            false,
        );
        let sha256 = record.package_record.sha256.expect("python sha256");
        let stored = |kind: &str, sha256: &Sha256Hash, ext: &str| {
            archives.join(kind).join(sha256_hex(sha256) + ext)
        };
        fs::copy(&python, stored("conda", &sha256, ".conda")).expect("store python");
        for wheel in store {
            let sha256 = compute_file_digest::<Sha256>(wheel).expect("wheel sha256");
            fs::copy(wheel, stored("pypi", &sha256, ".whl")).expect("store wheel");
        }

        let mut builder = LockFileBuilder::new()
            .with_platforms(vec![PlatformData {
                name: platform.as_str().parse().expect("platform name"),
                subdir: platform,
                virtual_packages: vec!["__glibc=2.28".to_string()],
            }])
            .expect("with_platforms");
        for (env, (version, file, sha256)) in ["a", "b"].into_iter().zip(locks) {
            builder.set_channels(
                env,
                [LockChannel::from("https://conda.anaconda.org/conda-forge/")],
            );
            builder.set_pypi_indexes(
                env,
                PypiIndexes {
                    indexes: vec![Url::parse("https://pypi.org/simple").expect("index")],
                    find_links: Vec::new(),
                },
            );
            builder
                .add_environment_platform(env, platform.as_str())
                .expect("add platform");
            builder
                .add_conda_package(
                    env,
                    platform.as_str(),
                    CondaPackageData::from(record.clone()),
                )
                .expect("add python");
            let url = Url::parse(&format!("https://files.pythonhosted.org/packages/{file}"));
            builder
                .add_pypi_package(
                    env,
                    platform.as_str(),
                    PypiPackageData::Distribution(Box::new(PypiDistributionData {
                        name: package.parse().expect("name"),
                        version: version.parse().expect("version"),
                        location: Verbatim::from(UrlOrPath::Url(url.expect("url"))),
                        index_url: None,
                        hash: Some(PackageHashes::Sha256(sha256)),
                        requires_dist: Vec::new(),
                        requires_python: None,
                    })),
                )
                .expect("add the PyPI package");
        }
        let lock = tmp.path().join("pixi.lock");
        fs::write(&lock, builder.finish().render_to_string().expect("render")).expect("write lock");
        Self {
            tmp,
            platform,
            lock,
            archives,
            python,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn command(&self, subcommand: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"));
        command.args([subcommand, "--platform", self.platform.as_str()]);
        command
    }

    fn extract(&self, envs: &[&str], built: &[&Path], out: &Path) -> std::process::Output {
        let mut command = self.command("extract");
        command.arg("--lock").arg(&self.lock);
        command.arg("--archives-dir").arg(&self.archives);
        for env in envs {
            command.args(["--env", env]);
        }
        for wheel in built {
            command.arg("--wheel").arg(wheel);
        }
        command.arg("--out").arg(out);
        command.output().expect("run extract")
    }

    fn extract_archives(&self, archives: &[&Path], out: &Path) -> std::process::Output {
        let mut command = self.command("extract");
        for archive in archives {
            command.arg("--archive").arg(archive);
        }
        command.arg("--out").arg(out);
        command.output().expect("run extract")
    }

    /// The content of `demo.py` that `materialize` installs, or its error.
    fn installed(&self, env: &str, pkg_cache: &Path) -> Result<String, String> {
        let prefixes = TempDir::new_in(self.tmp.path()).expect("temp dir");
        let prefix = prefixes.path().join("env");
        let mut command = self.command("materialize");
        command.arg("--lock").arg(&self.lock).args(["--env", env]);
        command.arg("--pkg-cache").arg(pkg_cache);
        let run = command.arg("--prefix").arg(&prefix).output().expect("run");
        if !run.status.success() {
            return Err(String::from_utf8_lossy(&run.stderr).into_owned());
        }
        let module = prefix.join("lib/python3.12/site-packages/demo.py");
        Ok(fs::read_to_string(module).expect("demo.py"))
    }
}

fn demo_wheel(dir: &Path, filename: &str, content: &[u8]) -> (PathBuf, Sha256Hash) {
    let payload: &[(&str, &[u8])] = &[("demo.py", content)];
    make_wheel_archive(dir, filename, "demo", "1.0", "py3-none-any", payload, false)
}

fn sdist_sha256() -> Sha256Hash {
    rattler_digest::compute_bytes_digest::<Sha256>(b"the sdist")
}

#[test]
fn each_environment_gets_the_built_wheel_with_its_exact_version() {
    let tmp = TempDir::new().expect("temp dir");
    let (exact, _) = demo_wheel(tmp.path(), "demo-1.0-py3-none-any.whl", b"exact");
    let (local, _) = demo_wheel(tmp.path(), "demo-1.0+local-py3-none-any.whl", b"local");
    let locked = TwoEnvironments::new(
        Subdir::Linux64,
        "demo",
        [
            ("1.0", "demo-1.0.tar.gz", sdist_sha256()),
            ("1.0+local", "demo-1.0%2Blocal.tar.gz", sdist_sha256()),
        ],
        &[],
    );
    let out = locked.path("out");
    let run = locked.extract(&["a", "b"], &[&exact, &local], &out);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    assert_eq!(locked.installed("a", &out).as_deref(), Ok("exact"));
    assert_eq!(locked.installed("b", &out).as_deref(), Ok("local"));
}

#[test]
fn two_locked_files_that_differ_never_share_a_directory() {
    let tmp = TempDir::new().expect("temp dir");
    let (one, one_sha256) = demo_wheel(&tmp.path().join("1"), "demo-1.0-py3-none-any.whl", b"one");
    let (two, two_sha256) = demo_wheel(&tmp.path().join("2"), "demo-1.0-py3-none-any.whl", b"two");
    let locked = TwoEnvironments::new(
        Subdir::Linux64,
        "demo",
        [
            ("1.0", "demo-1.0-py3-none-any.whl", one_sha256),
            ("1.0", "Demo-1.0-py3-none-any.whl", two_sha256),
        ],
        &[&one, &two],
    );
    let run = locked.extract(&["a", "b"], &[], &locked.path("out"));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(stderr.contains("conflicting PyPI wheels"), "{stderr}");
}

/// Spec: "extract writes the directory that the other commands read".
#[test]
fn sbom_and_materialize_read_the_directory_that_extract_writes() {
    let tmp = TempDir::new().expect("temp dir");
    let (file, sha256) = make_wheel_archive(
        tmp.path(),
        "demo-1.0+local-py3-none-any.whl",
        "demo",
        "1.0+local",
        "py3-none-any",
        &[("demo.py", b"local")],
        false,
    );
    let entry = ("1.0+local", "Demo-1.0%2Blocal-py3-none-any.whl", sha256);
    let locked = TwoEnvironments::new(Subdir::Linux64, "demo", [entry, entry], &[&file]);
    let out = locked.path("out");
    let run = locked.extract(&["a", "b"], &[], &out);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(locked.installed("a", &out).as_deref(), Ok("local"));

    let sbom = locked.path("sbom.json");
    let mut command = locked.command("sbom");
    command.arg("--lockfile").arg(&locked.lock);
    command.arg("--pkg-cache").arg(&out);
    let run = command.arg("--output").arg(&sbom).output().expect("sbom");
    assert!(run.status.success(), "{run:?}");
    let sbom = fs::read_to_string(sbom).expect("the SBOM");
    assert!(sbom.contains("pkg:pypi/demo@1.0+local"), "{sbom}");
}

/// Spec: "Only a file with the hash of its lock entry takes the place of a locked file".
#[test]
fn only_a_file_with_its_locked_hash_takes_the_place_of_a_locked_file() {
    const FILE: &str = "demo-1.0-py3-none-any.whl";
    let tmp = TempDir::new().expect("temp dir");
    let (file, file_sha256) = demo_wheel(&tmp.path().join("locked"), FILE, b"locked");
    let (built, _) = demo_wheel(&tmp.path().join("built"), FILE, b"built");
    let locked = TwoEnvironments::new(
        Subdir::Linux64,
        "demo",
        [
            ("1.0", "demo-1.0.tar.gz", sdist_sha256()),
            ("1.0", FILE, file_sha256),
        ],
        &[&file],
    );
    let absent = |out: &Path| {
        let error = locked.installed("b", out).expect_err("no locked file");
        assert!(error.contains("is absent from"), "{error}");
    };

    let of_archives = locked.path("of-archives");
    let run = locked.extract_archives(&[&locked.python, &built], &of_archives);
    assert!(run.status.success(), "{run:?}");
    absent(&of_archives);
    assert_eq!(locked.installed("a", &of_archives).as_deref(), Ok("built"));

    let dist_info = "demo-1.0.dist-info";
    let wheel_in_conda = [
        ("demo.py".to_string(), "conda"),
        (
            format!("{dist_info}/METADATA"),
            "Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n",
        ),
        (
            format!("{dist_info}/WHEEL"),
            "Wheel-Version: 1.0\nTag: py3-none-any\n",
        ),
        (format!("{dist_info}/RECORD"), "demo.py,,\n"),
    ];
    let wheel_in_conda: Vec<(&str, &[u8], bool)> = wheel_in_conda
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_bytes(), false))
        .collect();
    let (conda, _) = make_conda_archive(
        &tmp.path().join("conda"),
        "demo-1.0-py3",
        "none",
        "any",
        "linux-64",
        NoArchType::none(),
        &wheel_in_conda,
        false,
        false,
    );
    let of_conda = locked.path("of-conda");
    let run = locked.extract_archives(&[&locked.python, &conda], &of_conda);
    assert!(run.status.success(), "{run:?}");
    absent(&of_conda);

    let of_a = locked.path("of-a");
    let run = locked.extract(&["a"], &[&built], &of_a);
    assert!(run.status.success(), "{run:?}");
    absent(&of_a);

    let of_both = locked.path("of-both");
    let run = locked.extract(&["a", "b"], &[&built], &of_both);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(locked.installed("a", &of_both).as_deref(), Ok("built"));
    assert_eq!(locked.installed("b", &of_both).as_deref(), Ok("locked"));

    let stored = format!("pypi/{}.whl", sha256_hex(&file_sha256));
    fs::copy(&built, locked.archives.join(stored)).expect("replace the stored file");
    let of_wrong_hash = locked.path("of-wrong-hash");
    let run = locked.extract(&["b"], &[], &of_wrong_hash);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(stderr.contains("sha256 mismatch"), "{stderr}");
    assert!(!of_wrong_hash.join("wheels/demo-1.0-py3-none-any").exists());
}

/// Spec: "The hash of the lock entry stands for the tags of `WHEEL`". The names are the ones of
/// the real wheel: NVIDIA writes another platform into `WHEEL` than into the filename.
#[test]
fn a_locked_file_is_not_compared_with_the_tags_of_wheel() {
    const PACKAGE: &str = "nvidia-cusparselt-cu13";
    const FILE: &str = "nvidia_cusparselt_cu13-0.8.1-py3-none-manylinux2014_aarch64.whl";
    let tmp = TempDir::new().expect("temp dir");
    let (file, file_sha256) = make_wheel_archive(
        tmp.path(),
        FILE,
        PACKAGE,
        "0.8.1",
        "py3-none-manylinux2014_sbsa",
        &[("demo.py", b"nvidia")],
        false,
    );
    let locked = TwoEnvironments::new(
        Subdir::LinuxAarch64,
        PACKAGE,
        [
            (
                "0.8.1",
                "nvidia_cusparselt_cu13-0.8.1.tar.gz",
                sdist_sha256(),
            ),
            ("0.8.1", FILE, file_sha256),
        ],
        &[&file],
    );
    let out = locked.path("out");
    let run = locked.extract(&["b"], &[], &out);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(locked.installed("b", &out).as_deref(), Ok("nvidia"));

    for run in [
        locked.extract(&["a"], &[&file], &locked.path("built")),
        locked.extract_archives(&[&file], &locked.path("archive")),
    ] {
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
        assert!(stderr.contains("no tag in common"), "{stderr}");
    }
}

/// Spec: "A wheel that loses its filename has no other tag in `WHEEL`". `py3` of `WHEEL` fits
/// Python 3.12, and the filename `cp311` does not.
#[test]
fn a_wheel_that_loses_its_filename_has_no_other_tag_in_wheel() {
    const LOCKED: &str = "demo-1.0-cp312-none-any.whl";
    let tmp = TempDir::new().expect("temp dir");
    let wheel = |file: &str, tag: &str| {
        let tags = format!("{tag}-none-any\nTag: py3-none-any");
        let payload: &[(&str, &[u8])] = &[("demo.py", tag.as_bytes())];
        make_wheel_archive(tmp.path(), file, "demo", "1.0", &tags, payload, false)
    };
    let (more, _) = wheel("demo-1.0-cp311-none-any.whl", "cp311");
    let (same, _) = wheel("demo-1.0-cp310.py3-none-any.whl", "cp310");
    let (file, file_sha256) = wheel(LOCKED, "cp312");
    let locked = TwoEnvironments::new(
        Subdir::Linux64,
        "demo",
        [
            ("1.0", "demo-1.0.tar.gz", sdist_sha256()),
            ("1.0", LOCKED, file_sha256),
        ],
        &[&file],
    );

    let out = locked.path("same");
    let run = locked.extract_archives(&[&locked.python, &same], &out);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(locked.installed("a", &out).as_deref(), Ok("cp310"));

    let out = locked.path("more");
    let run = locked.extract_archives(&[&locked.python, &more], &out);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(
        run.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "installed {:?}: {stderr}",
        locked.installed("a", &out)
    );
    assert!(stderr.contains("the tag `py3-none-any`"), "{stderr}");

    let out = locked.path("locked");
    let run = locked.extract(&["b"], &[], &out);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(locked.installed("b", &out).as_deref(), Ok("cp312"));
}

/// Spec: "A lock entry selects one wheel". PEP 440 says that the versions are equal.
#[test]
fn the_file_of_another_environment_never_stands_for_a_locked_file() {
    let tmp = TempDir::new().expect("temp dir");
    let wheel = |version: &str, content: &[u8]| {
        let file = format!("demo-{version}-py3-none-any.whl");
        let payload: &[(&str, &[u8])] = &[("demo.py", content)];
        let tag = "py3-none-any";
        make_wheel_archive(tmp.path(), &file, "demo", version, tag, payload, false)
    };
    let (short, short_sha256) = wheel("1.0", b"short");
    let (long, long_sha256) = wheel("1.0.0", b"long");
    let locked = TwoEnvironments::new(
        Subdir::Linux64,
        "demo",
        [
            ("1.0", "demo-1.0-py3-none-any.whl", short_sha256),
            ("1.0.0", "demo-1.0.0-py3-none-any.whl", long_sha256),
        ],
        &[&short, &long],
    );
    let of_b = locked.path("of-b");
    let run = locked.extract(&["b"], &[], &of_b);
    assert!(run.status.success(), "{run:?}");
    let error = locked.installed("a", &of_b).expect_err("no locked file");
    assert!(error.contains("is absent from"), "{error}");

    let of_both = locked.path("of-both");
    let run = locked.extract(&["a", "b"], &[], &of_both);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(locked.installed("a", &of_both).as_deref(), Ok("short"));
    assert_eq!(locked.installed("b", &of_both).as_deref(), Ok("long"));
}

#[test]
fn an_archive_of_a_wheel_variant_is_refused() {
    let tmp = TempDir::new().expect("temp dir");
    let (wheel, _) = demo_wheel(tmp.path(), "demo-1.0-py3-none-any-cuda130.whl", b"");
    let run = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["extract", "--platform", "linux-64", "--archive"])
        .arg(wheel)
        .arg("--out")
        .arg(tmp.path().join("out"))
        .output()
        .expect("run extract");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(stderr.contains("variant `cuda130`"), "{stderr}");
}

fn run_extract_under_umask(umask: &str, archive: &Path, out: &Path) -> (Option<i32>, String) {
    let output = Command::new("/bin/sh")
        .args(["-c", &format!("umask {umask} && exec \"$@\""), "--"])
        .arg(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["extract", "--platform", "linux-64", "--archive"])
        .arg(archive)
        .arg("--out")
        .arg(out)
        .output()
        .expect("run extract");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// 129 zstd frames of 64 MiB of zeros in a file of some KiB. The zeros are the end marker of the tar
/// stream and data after it.
fn make_conda_past_the_limit(dir: &Path) -> PathBuf {
    let frame = zstd::encode_all(io::repeat(0).take(64 << 20), 1).expect("zstd");
    let path = dir.join("r-huge-1.0.0-h0_0.conda");
    let mut zip = ZipWriter::new(fs::File::create(&path).expect("create .conda"));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("pkg-r-huge-1.0.0-h0_0.tar.zst", stored)
        .expect("start entry");
    zip.write_all(&frame.repeat(129)).expect("write entry");
    zip.finish().expect("finish .conda");
    path
}

/// A wheel whose central directory declares `declared` bytes for each `demo/*.bin` file.
fn make_wheel_with_declared_size(dir: &Path, declared: u32) -> PathBuf {
    let (path, _) = make_wheel_archive(
        dir,
        "demo-1.0-py3-none-any.whl",
        "demo",
        "1.0",
        "py3-none-any",
        &[
            ("demo/a.bin", &[0u8; 4096][..]),
            ("demo/b.bin", &[0u8; 4096][..]),
            ("demo/c.bin", &[0u8; 4096][..]),
        ],
        false,
    );
    let mut bytes = fs::read(&path).expect("read wheel");
    let mut patched = 0;
    for at in 0..bytes.len() - 46 {
        if bytes[at..].starts_with(b"PK\x01\x02") && bytes[at + 46..].starts_with(b"demo/") {
            bytes[at + 24..at + 28].copy_from_slice(&declared.to_le_bytes());
            patched += 1;
        }
    }
    assert_eq!(patched, 3, "central directory entries of `demo/`");
    fs::write(&path, bytes).expect("write wheel");
    path
}

#[test]
fn an_archive_that_unpacks_past_the_limit_is_refused() {
    let tmp = TempDir::new().expect("temp dir");
    let cases = [
        (
            "conda",
            make_conda_past_the_limit(tmp.path()),
            "unpacks to more than 8 GiB",
        ),
        (
            "wheel entry",
            make_wheel_with_declared_size(tmp.path(), 10),
            "cannot read entry #0: File is larger than its declared uncompressed size",
        ),
    ];
    for (label, archive, message) in cases {
        let out = tmp.path().join(format!("out-{label}"));
        let (code, stderr) = run_extract_under_umask("0022", &archive, &out);
        assert_eq!(code, Some(i32::from(EXIT_ERROR)), "{label}: {stderr}");
        assert!(stderr.contains(message), "{label}: {stderr}");
    }
}

#[test]
fn an_extracted_tree_is_writable_for_its_owner_alone() {
    let tmp = TempDir::new().expect("temp dir");
    let (conda, _) = make_conda_archive(
        &tmp.path().join("conda"),
        "r-open",
        "1.0.0",
        "h0_0",
        "noarch",
        NoArchType::generic(),
        &[
            ("share/deep/ok.txt", b"ok\n", false),
            ("bin/run", b"#!/bin/sh\n", true),
        ],
        false,
        false,
    );
    let (wheel, _) = make_wheel_archive(
        tmp.path(),
        "demo-1.0-py3-none-any.whl",
        "demo",
        "1.0",
        "py3-none-any",
        &[("demo/__init__.py", b"")],
        false,
    );
    for (label, archive) in [("conda", conda), ("wheel", wheel)] {
        let out = tmp.path().join(format!("out-{label}"));
        let (code, stderr) = run_extract_under_umask("0000", &archive, &out);
        assert_eq!(code, Some(i32::from(EXIT_OK)), "{label}: {stderr}");
        let open: Vec<String> = walkdir::WalkDir::new(&out)
            .into_iter()
            .map(|entry| entry.expect("walk"))
            .filter(|entry| entry.metadata().expect("stat").permissions().mode() & 0o7022 != 0)
            .map(|entry| entry.path().display().to_string())
            .collect();
        assert!(open.is_empty(), "{label}: writable for others: {open:#?}");
    }
}
