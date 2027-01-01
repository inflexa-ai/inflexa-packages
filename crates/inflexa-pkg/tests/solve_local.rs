mod json;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use inflexa_pkg::error::{EXIT_CONFLICT, EXIT_ERROR, EXIT_NETWORK, EXIT_OK, EXIT_USAGE};
use rattler_conda_types::RepoData;
use rattler_lock::{LockFile, PypiPackageData};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

const SHA256_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MD5_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn fake_sha256(seed: &str) -> String {
    rattler_digest::compute_bytes_digest::<rattler_digest::Sha256>(seed.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct CondaPkgSpec {
    name: &'static str,
    version: &'static str,
    build: &'static str,
    subdir: &'static str,
    /// An item that starts with `CONSTRAINS` is an item of `constrains`.
    depends: Vec<&'static str>,
}

const CONSTRAINS: &str = "constrains ";

fn split_constrains(items: &[&'static str]) -> (Vec<&'static str>, Vec<&'static str>) {
    let (constrains, depends): (Vec<&str>, Vec<&str>) =
        items.iter().partition(|item| item.starts_with(CONSTRAINS));
    let constrains = constrains.iter().map(|item| &item[CONSTRAINS.len()..]);
    (depends, constrains.collect())
}

fn write_conda_channel(dir: &Path, subdirs: &[(&str, Vec<CondaPkgSpec>)]) {
    for (subdir, pkgs) in subdirs {
        let sub_dir = dir.join(subdir);
        fs::create_dir_all(&sub_dir).expect("create channel subdir");
        let mut packages_conda = serde_json::Map::new();
        for pkg in pkgs {
            let filename = format!("{}-{}-{}.conda", pkg.name, pkg.version, pkg.build);
            let build_number = pkg.build.rsplit('_').next().map(str::parse::<u64>);
            let (depends, constrains) = split_constrains(&pkg.depends);
            packages_conda.insert(
                filename,
                json!({
                    "name": pkg.name,
                    "version": pkg.version,
                    "build": pkg.build,
                    "build_number": build_number.and_then(Result::ok).unwrap_or(0),
                    "subdir": pkg.subdir,
                    "depends": depends,
                    "constrains": constrains,
                    "sha256": SHA256_A,
                    "md5": MD5_A,
                    "size": 1024,
                    "timestamp": 1700000000000_i64
                }),
            );
        }
        let repodata_json = json!({
            "info": { "subdir": subdir },
            "packages": {},
            "packages.conda": packages_conda,
            "removed": [],
            "repodata_version": 2
        });
        let typed: RepoData =
            serde_json::from_value(repodata_json).expect("valid rattler_conda_types::RepoData");
        fs::write(
            sub_dir.join("repodata.json"),
            serde_json::to_string_pretty(&typed).expect("serialize typed RepoData"),
        )
        .expect("write repodata.json");
    }
}

fn file_channel_url(dir: &Path) -> String {
    Url::from_directory_path(dir)
        .expect("valid file:// channel URL")
        .to_string()
}

struct PypiWheelEntry {
    filename: String,
    metadata: String,
    is_wheel: bool,
}

type RouteMap = BTreeMap<String, (u16, String, Vec<u8>)>;

#[derive(Clone)]
struct MockHttpState {
    routes: Arc<RouteMap>,
    archive_downloads: Arc<AtomicUsize>,
}

async fn start_mock_http_server(
    routes: RouteMap,
) -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local test HTTP server");
    let addr = listener.local_addr().expect("local addr");
    let archive_downloads = Arc::new(AtomicUsize::new(0));
    let state = MockHttpState {
        routes: Arc::new(routes),
        archive_downloads: Arc::clone(&archive_downloads),
    };

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let mut buf = vec![0_u8; 8192];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let raw_path = parts.next().unwrap_or("/");
                let path = raw_path.split('?').next().unwrap_or(raw_path);

                if path.ends_with(".whl") || path.ends_with(".tar.gz") {
                    state.archive_downloads.fetch_add(1, Ordering::SeqCst);
                }

                let (status, content_type, body) = match state.routes.get(path) {
                    Some((code, ct, data)) => (*code, ct.as_str(), data.as_slice()),
                    None => (404, "text/plain", b"not found".as_slice()),
                };

                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Error",
                };
                let header = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if stream.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                if method != "HEAD" && stream.write_all(body).await.is_err() {
                    return;
                }
                if stream.shutdown().await.is_err() {}
            });
        }
    });

    (addr, archive_downloads, handle)
}

fn build_pep503_routes(packages: BTreeMap<&str, Vec<PypiWheelEntry>>) -> RouteMap {
    let mut routes = BTreeMap::new();
    for (pkg_name, entries) in packages {
        let mut files = Vec::new();
        for entry in entries {
            let file_url = format!("/files/{}", entry.filename);
            if entry.is_wheel {
                let meta_bytes = entry.metadata.as_bytes().to_vec();
                let meta_sha: String =
                    rattler_digest::compute_bytes_digest::<rattler_digest::Sha256>(&meta_bytes)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                routes.insert(
                    format!("{file_url}.metadata"),
                    (200, "text/plain; charset=utf-8".to_string(), meta_bytes),
                );
                routes.insert(
                    file_url.clone(),
                    (
                        200,
                        "application/octet-stream".to_string(),
                        b"dummy".to_vec(),
                    ),
                );
                let file_sha = fake_sha256(&entry.filename);
                files.push(json!({
                    "filename": entry.filename,
                    "url": file_url,
                    "hashes": { "sha256": file_sha },
                    "requires-python": ">=3.12",
                    "core-metadata": { "sha256": meta_sha }
                }));
            } else {
                let file_sha = fake_sha256(&entry.filename);
                routes.insert(
                    file_url.clone(),
                    (
                        200,
                        "application/octet-stream".to_string(),
                        b"dummy".to_vec(),
                    ),
                );
                files.push(json!({
                    "filename": entry.filename,
                    "url": file_url,
                    "hashes": { "sha256": file_sha },
                    "requires-python": ">=3.8"
                }));
            }
        }
        let body = serde_json::to_vec(&json!({
            "meta": { "api-version": "1.1" },
            "name": pkg_name,
            "files": files
        }))
        .expect("serialize PEP 691 JSON");
        routes.insert(
            format!("/simple/{pkg_name}/"),
            (200, "application/vnd.pypi.simple.v1+json".to_string(), body),
        );
    }
    routes
}

fn wheel_metadata(name: &str, version: &str, requires_dist: &[&str]) -> String {
    let mut s = format!(
        "Metadata-Version: 2.1\nName: {name}\nVersion: {version}\nRequires-Python: >=3.12\n"
    );
    for req in requires_dist {
        s.push_str(&format!("Requires-Dist: {req}\n"));
    }
    s
}

fn build_standard_local_pypi_routes() -> BTreeMap<String, (u16, String, Vec<u8>)> {
    build_pep503_routes(standard_local_pypi_packages())
}

fn standard_local_pypi_packages() -> BTreeMap<&'static str, Vec<PypiWheelEntry>> {
    let mut pkgs: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs.insert(
        "numpy",
        vec![
            PypiWheelEntry {
                filename: "numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.1.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-2.4.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.4.0", &[]),
                is_wheel: true,
            },
        ],
    );
    pkgs.insert(
        "polars",
        vec![PypiWheelEntry {
            filename: "polars-1.30.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("polars", "1.30.0", &["numpy>=2.0"]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "scipy",
        vec![PypiWheelEntry {
            filename: "scipy-1.14.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
            metadata: wheel_metadata("scipy", "1.14.0", &["numpy>=2.0,<2.5"]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "legacy-pkg",
        vec![PypiWheelEntry {
            filename: "legacy_pkg-1.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("legacy-pkg", "1.0.0", &["numpy>=2.0,<2.2"]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "good-pkg",
        vec![PypiWheelEntry {
            filename: "good_pkg-1.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("good-pkg", "1.0.0", &[]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "annoy",
        vec![PypiWheelEntry {
            filename: "annoy-1.17.3.tar.gz".to_string(),
            metadata: String::new(),
            is_wheel: false,
        }],
    );
    pkgs
}

fn write_base_lock_yaml(
    cf_url: &str,
    bio_url: &str,
    pypi_index: &str,
    pypi_files_base: &str,
    include_sdist: bool,
) -> String {
    let cf = cf_url.trim_end_matches('/');
    let bio = bio_url.trim_end_matches('/');
    let sdist_env_line = if include_sdist {
        format!("        - pypi: {pypi_files_base}/files/annoy-1.17.3.tar.gz\n")
    } else {
        String::new()
    };
    let sha_numpy = fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl");
    let sha_scipy = fake_sha256("scipy-1.14.0-cp312-cp312-manylinux_2_28_x86_64.whl");
    let sha_legacy = fake_sha256("legacy_pkg-1.0.0-py3-none-any.whl");
    let sha_good = fake_sha256("good_pkg-1.0.0-py3-none-any.whl");
    let sha_annoy = fake_sha256("annoy-1.17.3.tar.gz");
    let sdist_pkg_block = if include_sdist {
        format!(
            "  - pypi: {pypi_files_base}/files/annoy-1.17.3.tar.gz\n    name: annoy\n    version: \"1.17.3\"\n    sha256: \"{sha_annoy}\"\n    requires_python: \">=3.8\"\n"
        )
    } else {
        String::new()
    };

    format!(
        r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - conda: {cf}/linux-64/core-1.0.0-h0_0.conda
        - conda: {cf}/linux-64/alpha-1.0.0-h0_0.conda
        - conda: {cf}/linux-64/beta-1.0.0-h0_0.conda
        - conda: {cf}/linux-64/stable-1.0.0-h0_0.conda
        - pypi: {pypi_files_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_files_base}/files/scipy-1.14.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_files_base}/files/legacy_pkg-1.0.0-py3-none-any.whl
        - pypi: {pypi_files_base}/files/good_pkg-1.0.0-py3-none-any.whl
{sdist_env_line}  tools:
    channels:
      - url: {cf}/
      - url: {bio}/
    packages:
      linux-64:
        - conda: {bio}/linux-64/samtools-1.22.1-h0_0.conda
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {cf}/linux-64/core-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {cf}/linux-64/alpha-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends:
      - core ==1.0.0
  - conda: {cf}/linux-64/beta-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends:
      - core ==1.0.0
  - conda: {cf}/linux-64/stable-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {bio}/linux-64/samtools-1.22.1-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {pypi_files_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{sha_numpy}"
    requires_python: ">=3.12"
  - pypi: {pypi_files_base}/files/scipy-1.14.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: scipy
    version: "1.14.0"
    sha256: "{sha_scipy}"
    requires_dist:
      - "numpy>=2.0,<2.5"
    requires_python: ">=3.12"
  - pypi: {pypi_files_base}/files/legacy_pkg-1.0.0-py3-none-any.whl
    name: legacy-pkg
    version: "1.0.0"
    sha256: "{sha_legacy}"
    requires_dist:
      - "numpy>=2.0,<2.2"
    requires_python: ">=3.12"
  - pypi: {pypi_files_base}/files/good_pkg-1.0.0-py3-none-any.whl
    name: good-pkg
    version: "1.0.0"
    sha256: "{sha_good}"
    requires_python: ">=3.12"
{sdist_pkg_block}"#
    )
}

fn setup_local_conda_channels(root: &Path) -> (String, String) {
    let cf_dir = root.join("conda-forge");
    let bio_dir = root.join("bioconda");

    write_conda_channel(
        &cf_dir,
        &[
            (
                "linux-64",
                vec![
                    CondaPkgSpec {
                        name: "python",
                        version: "3.12.16",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "core",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "core",
                        version: "2.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "slot",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "slot",
                        version: "2.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "alpha",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["core ==1.0.0"],
                    },
                    CondaPkgSpec {
                        name: "alpha",
                        version: "2.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["core >=2.0.0", "slot ==1.0.0"],
                    },
                    CondaPkgSpec {
                        name: "beta",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["core ==1.0.0"],
                    },
                    CondaPkgSpec {
                        name: "beta",
                        version: "2.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["core >=2.0.0", "slot ==2.0.0"],
                    },
                    CondaPkgSpec {
                        name: "stable",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "extra-lib",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["core >=1.0.0"],
                    },
                    CondaPkgSpec {
                        name: "old-only",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["core <2.0.0"],
                    },
                ],
            ),
            ("noarch", vec![]),
        ],
    );

    write_conda_channel(
        &bio_dir,
        &[
            (
                "linux-64",
                vec![
                    CondaPkgSpec {
                        name: "samtools",
                        version: "1.22.1",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "bedtools",
                        version: "2.31.1",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "bioconda-only",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                ],
            ),
            ("noarch", vec![]),
        ],
    );

    (file_channel_url(&cf_dir), file_channel_url(&bio_dir))
}

fn solve_json(
    base_lock: &Path,
    project: &Path,
    config: &Path,
    output: &Path,
    cache_dir: &Path,
) -> json::JsonRun {
    let run = json::run_json(
        "solve",
        [
            "--base-lock".as_ref(),
            base_lock.as_os_str(),
            "--project".as_ref(),
            project.as_os_str(),
            "--config".as_ref(),
            config.as_os_str(),
            "--output".as_ref(),
            output.as_os_str(),
            "--cache-dir".as_ref(),
            cache_dir.as_os_str(),
        ],
    );
    if run.doc["outcome"] == "solved" {
        assert_reports_each_change(base_lock, output, &run.doc);
    }
    run
}

/// A package of an environment: its source, its name there, and its version.
type Locked = (&'static str, String, String);

/// Each Python package of an environment, with the packages that give it in a known version. The
/// second value has the names whose version is not known.
fn python_packages(
    lock_path: &Path,
    environment: &str,
    platform: &str,
) -> (BTreeMap<String, Vec<Locked>>, BTreeSet<String>) {
    let normalize = |name: &str| name.to_lowercase().replace(['_', '.'], "-");
    let raw = fs::read_to_string(lock_path).expect("read lockfile");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse lockfile");
    let env = lock.environment(environment).expect("environment");
    let platform = lock.platform(platform).expect("platform");
    let mut packages: BTreeMap<String, Vec<Locked>> = BTreeMap::new();
    let mut unknown = BTreeSet::new();
    for package in env.conda_packages(platform).into_iter().flatten() {
        let record = package.record().expect("binary conda record");
        let conda = record.name.as_normalized();
        let own = normalize(conda);
        let row = include_str!("../src/solve/conda_names/names.txt")
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{conda} ")));
        let mut names: Vec<String> = match &record.purls {
            Some(purls) => purls.iter().map(|purl| purl.name().to_string()).collect(),
            None => row
                .into_iter()
                .flat_map(|row| row.split(' '))
                .map(str::to_string)
                .collect(),
        };
        if names.contains(&own) {
            names.retain(|name| *name != own);
            unknown.append(&mut names.drain(..).collect());
            names.push(own);
        } else if record.purls.is_none()
            && conda != "python"
            && record.depends.iter().any(|of| of.starts_with("python"))
        {
            names.push(own);
        }
        for name in names {
            let locked = ("conda", conda.to_string(), record.version.to_string());
            packages.entry(name).or_default().push(locked);
        }
    }
    for package in env.pypi_packages(platform).into_iter().flatten() {
        let name = package.name().to_string();
        let locked = ("pypi", name.clone(), package.version_string());
        packages.entry(name).or_default().push(locked);
    }
    (packages, unknown)
}

/// Compares the Python packages of the base and of each lock with `moved` and `dropped`, with a
/// reader of its own (M1, M2, M3).
fn assert_reports_each_change(base_lock: &Path, output: &Path, doc: &Value) {
    assert!(
        !doc.to_string().contains("\\u001b"),
        "a color code of the terminal: {doc}"
    );
    let text = |value: &Value| value.as_str().expect("a string").to_string();
    let platforms = doc["platforms"].as_array().expect("platforms");
    let named = doc["envs"].as_object().expect("envs");
    let locks = named
        .iter()
        .map(|(name, path)| (name.as_str(), text(path)))
        .chain([("default", output.display().to_string())]);
    for (environment, lock) in locks {
        for platform in platforms.iter().map(text) {
            let entries = |list: &str| -> Vec<Value> {
                let all = doc[list].as_array().expect("a list").iter();
                all.filter(|of| of["environment"] == environment && of["platform"] == platform)
                    .cloned()
                    .collect()
            };
            let (moved, dropped) = (entries("moved"), entries("dropped"));
            let (base, _) = python_packages(base_lock, "default", &platform);
            let (solved, unknown) = python_packages(Path::new(&lock), environment, &platform);
            for (python, from) in &base {
                let (source, name, version) = &from[0];
                if unknown.contains(python) {
                    assert!(moved.iter().all(|of| of["name"] != *python), "{doc}");
                    continue;
                }
                let is_dropped = dropped
                    .iter()
                    .any(|of| of["name"] == *name && of["ecosystem"] == *source);
                let Some(to) = solved.get(python) else {
                    assert!(is_dropped, "`{python}` is absent in {environment}: {doc}");
                    continue;
                };
                let same = to.iter().find(|of| (of.0, &of.1) == (*source, name));
                let (to_source, to_name, to_version) = same.unwrap_or(&to[0]);
                let of_package: Vec<&Value> = moved
                    .iter()
                    .filter(|of| of["name"] == *name && of["ecosystem"] == *source)
                    .collect();
                let parse = |version: &str| {
                    version
                        .parse::<rattler_conda_types::Version>()
                        .expect("version")
                };
                if parse(version) == parse(to_version) {
                    assert!(of_package.is_empty(), "`{python}` did not change: {doc}");
                    continue;
                }
                let [entry] = of_package[..] else {
                    panic!("`{python}` {version} -> {to_version} has no single entry: {doc}");
                };
                assert_eq!(entry["from"], *version, "{doc}");
                assert_eq!(entry["to"], *to_version, "{doc}");
                assert_eq!(entry["to_ecosystem"], *to_source, "{doc}");
                assert_eq!(entry["to_package"], *to_name, "{doc}");
            }
        }
    }
}

fn requirement(name: &str, specifier: &str, source: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "specifier": specifier, "source": source })
}

fn conda_versions_in_lock(lock_path: &Path, env_name: &str) -> BTreeMap<String, String> {
    conda_versions_on(lock_path, env_name, "linux-64")
}

fn conda_versions_on(lock_path: &Path, env_name: &str, platform: &str) -> BTreeMap<String, String> {
    let raw = fs::read_to_string(lock_path).expect("read lockfile");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse lockfile");
    let env = lock.environment(env_name).expect("environment exists");
    let platform = lock.platform(platform).expect("platform");
    let mut map = BTreeMap::new();
    for pkg in env.conda_packages(platform).expect("conda packages") {
        let ver = pkg
            .record()
            .expect("binary conda record")
            .version
            .to_string();
        map.insert(pkg.name().as_normalized().to_string(), ver);
    }
    map
}

fn pypi_versions_in_lock(lock_path: &Path, env_name: &str) -> BTreeMap<String, String> {
    let raw = fs::read_to_string(lock_path).expect("read lockfile");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse lockfile");
    let env = lock.environment(env_name).expect("environment exists");
    let platform = lock.platform("linux-64").expect("linux-64 platform");
    let mut map = BTreeMap::new();
    for pkg in env.pypi_packages(platform).expect("pypi packages") {
        map.insert(pkg.name().to_string(), pkg.version_string());
    }
    map
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_tier1_keeps_base_pins_and_resolves_locked_sdists() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let (pypi_addr, downloads, server) =
        start_mock_http_server(build_standard_local_pypi_routes()).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        write_base_lock_yaml(&cf_url, &bio_url, &pypi_index, &pypi_base, true),
    )
    .expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
r2_channel = ""
pypi_indexes = ["{pypi_index}"]

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write channels.toml");

    // Compatible addition: adds conda `extra-lib`, PyPI `polars`, and tools `bedtools`.
    let project = tmp.path().join("project.toml");
    fs::write(
        &project,
        r#"
[dependencies]
extra-lib = ">=1.0"

[pypi-dependencies]
polars = ">=1.0"

[tools.dependencies]
bedtools = ">=2.31"
"#,
    )
    .expect("write project.toml");

    let out_lock = tmp.path().join("project.lock");
    let cache_dir = tmp.path().join("cache");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run inflexa-pkg solve");

    server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("tier 2:"),
        "unexpected Tier 2 drop: {stdout}"
    );
    assert!(!stdout.contains("moved "), "unexpected move: {stdout}");

    // Tier 1 kept `core == 1.0.0`, `numpy == 2.1.0`, `annoy == 1.17.3` (locked sdist),
    // and added `extra-lib`, `polars`, and `bedtools` (in `tools` only).
    let def_conda = conda_versions_in_lock(&out_lock, "default");
    assert_eq!(def_conda.get("core").map(String::as_str), Some("1.0.0"));
    assert_eq!(
        def_conda.get("extra-lib").map(String::as_str),
        Some("1.0.0")
    );
    assert!(!def_conda.contains_key("bedtools"));
    assert!(!def_conda.contains_key("samtools"));

    let tools_conda = conda_versions_in_lock(&out_lock, "tools");
    assert_eq!(
        tools_conda.get("samtools").map(String::as_str),
        Some("1.22.1")
    );
    assert_eq!(
        tools_conda.get("bedtools").map(String::as_str),
        Some("2.31.1")
    );

    let def_pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(def_pypi.get("numpy").map(String::as_str), Some("2.1.0"));
    assert_eq!(def_pypi.get("polars").map(String::as_str), Some("1.30.0"));
    assert_eq!(def_pypi.get("scipy").map(String::as_str), Some("1.14.0"));
    assert_eq!(
        def_pypi.get("legacy-pkg").map(String::as_str),
        Some("1.0.0")
    );
    assert_eq!(def_pypi.get("annoy").map(String::as_str), Some("1.17.3"));

    // Zero wheel or sdist archive downloads occurred during resolution.
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_pypi_base_pin_refuses_a_local_variant_of_the_base_version() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let mut pkgs = standard_local_pypi_packages();
    pkgs.get_mut("numpy").expect("numpy").push(PypiWheelEntry {
        filename: "numpy-2.1.0+cpu-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
        metadata: wheel_metadata("numpy", "2.1.0+cpu", &[]),
        is_wheel: true,
    });
    let (pypi_addr, downloads, server) = start_mock_http_server(build_pep503_routes(pkgs)).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        write_base_lock_yaml(&cf_url, &bio_url, &pypi_index, &pypi_base, false),
    )
    .expect("write base.lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write channels.toml");
    let project = tmp.path().join("project.toml");
    fs::write(&project, "[pypi-dependencies]\npolars = \">=1.0\"\n").expect("write project.toml");

    let out_lock = tmp.path().join("project.lock");
    let run = solve_json(
        &base_lock,
        &project,
        &config,
        &out_lock,
        &tmp.path().join("cache"),
    );
    server.abort();

    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["moved"], json!([]), "{}", run.doc);
    let def_pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(def_pypi.get("numpy").map(String::as_str), Some("2.1.0"));
    assert_eq!(def_pypi.get("polars").map(String::as_str), Some("1.30.0"));
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

/// `torch 2.5.1+cpu` of the base has the index `cpu`. The index of the project also has `torch`, with
/// the same version and with newer versions. It is a mirror, which the base does not name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_pypi_base_package_of_its_own_index_comes_only_from_that_index() {
    let wheel = |name: &str, version: &str, requires_dist: &[&str]| PypiWheelEntry {
        filename: format!("{}-{version}-py3-none-any.whl", name.replace('-', "_")),
        metadata: wheel_metadata(name, version, requires_dist),
        is_wheel: true,
    };
    let (mirror_addr, _, mirror) = start_mock_http_server(build_pep503_routes(BTreeMap::from([
        (
            "torch",
            ["2.5.1", "2.6.0", "2.7.0"]
                .map(|version| wheel("torch", version, &["cuda"]))
                .into(),
        ),
        ("cuda", vec![wheel("cuda", "13.0", &[])]),
        ("plain", vec![wheel("plain", "1.0", &[])]),
        ("tabulate", vec![wheel("tabulate", "0.9.0", &[])]),
        (
            "old-torch",
            vec![wheel("old-torch", "1.0", &["torch>=2.5"])],
        ),
        (
            "new-torch",
            vec![wheel("new-torch", "1.0", &["torch>=2.6"])],
        ),
        (
            "next-torch",
            vec![wheel("next-torch", "1.0", &["torch>=2.7"])],
        ),
    ])))
    .await;
    let (cpu_addr, _, cpu) = start_mock_http_server(build_pep503_routes(BTreeMap::from([(
        "torch",
        ["2.5.1+cpu", "2.6.0+cpu"]
            .map(|version| wheel("torch", version, &[]))
            .into(),
    )])))
    .await;
    let cpu_index = format!("http://{cpu_addr}/simple");

    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let cf = cf_url.trim_end_matches('/');
    let plain = "https://files.pypi.invalid/plain-1.0-py3-none-any.whl";
    let torch = format!("http://{cpu_addr}/files/torch-2.5.1+cpu-py3-none-any.whl");
    let sha256 = fake_sha256("wheel of the base");
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - https://pypi.invalid/simple
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - pypi: {plain}
        - pypi: {torch}
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {plain}
    name: plain
    version: "1.0"
    sha256: "{sha256}"
  - pypi: {torch}
    name: torch
    version: 2.5.1+cpu
    sha256: "{sha256}"
    index: {cpu_index}
"#
        ),
    )
    .expect("write base lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"http://{mirror_addr}/simple\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write channels.toml");
    fs::write(
        tmp.path().join("tabulate.toml"),
        "[pypi-dependencies]\ntabulate = \"*\"\n",
    )
    .expect("write project");
    let solve = |requested: &str| {
        let project = tmp.path().join("project.toml");
        fs::write(&project, format!("[pypi-dependencies]\n{requested}\n")).expect("write project");
        let output = tmp.path().join("project.lock");
        let run = solve_json(
            &base_lock,
            &project,
            &config,
            &output,
            &tmp.path().join("cache"),
        );
        (run, output)
    };

    for (requested, version) in [
        ("tabulate = \"*\"", "2.5.1+cpu"),
        ("old-torch = \"*\"", "2.5.1+cpu"),
        ("torch = \">=2\"", "2.5.1+cpu"),
        ("new-torch = \"*\"", "2.6.0+cpu"),
        ("torch = \"==2.6.0\"", "2.6.0+cpu"),
    ] {
        let (run, output) = solve(requested);
        assert_eq!(run.code, i32::from(EXIT_OK), "{requested}: {}", run.stderr);
        let records = pypi_records_in_lock(&output);
        let torch = records["torch"].as_wheel().expect("a wheel");
        assert_eq!(torch.version.to_string(), version, "{requested}");
        assert_eq!(
            torch.index_url.as_ref().map(Url::as_str),
            Some(cpu_index.as_str()),
            "{requested}"
        );
        assert!(!records.contains_key("cuda"), "{requested}");
        assert!(records.contains_key("plain"), "{requested}");
        let is_moved = version != "2.5.1+cpu";
        assert_eq!(moves(&run.doc).len(), usize::from(is_moved), "{requested}");
        assert_eq!(run.doc["dropped"], json!([]), "{requested}");
    }

    fs::remove_file(tmp.path().join("project.lock")).expect("remove the last lock");
    for (requested, name) in [
        ("next-torch = \"*\"", "next-torch"),
        ("torch = \"==2.7.0\"", "torch"),
    ] {
        let (run, output) = solve(requested);
        assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{requested}");
        assert_eq!(run.doc["conflict"]["chain"][0]["name"], name, "{}", run.doc);
        assert!(!output.exists(), "{requested}");
    }

    // An index that gives no package list is an error. It drops nothing from the base.
    let no_lists = [
        (403, "text/plain", ""),
        (404, "text/plain", ""),
        (
            200,
            "text/html",
            "<!DOCTYPE html><html><body>Sign in</body></html>",
        ),
        (
            200,
            "text/html",
            "<!DOCTYPE html><html><body>\
             <a href=\"torch-9.0-py3-none-any.whl\">torch-9.0-py3-none-any.whl</a>\
             <a href=\"plain-9.0-py3-none-any.whl\">plain-9.0-py3-none-any.whl</a>\
             </body></html>",
        ),
    ];
    let refused = tmp.path().join("refused.lock");
    let expect_no_list = |run: &json::JsonRun, index: &str, name: &str, case: &str| {
        assert_eq!(run.code, i32::from(EXIT_NETWORK), "{case}: {}", run.doc);
        for part in [index, name, "the network or a proxy"] {
            assert!(run.stderr.contains(part), "{case}: {}", run.stderr);
        }
        assert!(!refused.exists(), "{case}");
    };
    for (status, content_type, body) in no_lists {
        let page = (status, content_type.to_string(), body.as_bytes().to_vec());
        let routes = BTreeMap::from([("/simple/torch/".to_string(), page)]);
        let (addr, _, server) = start_mock_http_server(routes).await;
        let index = format!("http://{addr}/simple");
        let lock = tmp.path().join("other-index.lock");
        let text = fs::read_to_string(&base_lock).expect("read base lock");
        fs::write(&lock, text.replace(&cpu_index, &index)).expect("write base lock");
        let run = solve_json(
            &lock,
            &tmp.path().join("tabulate.toml"),
            &config,
            &refused,
            &tmp.path().join("cache"),
        );
        server.abort();
        expect_no_list(&run, &index, "`torch`", &format!("own index, {status}"));
    }

    // A conda package that gives `torch` replaces the wheel of the base.
    let conda = tmp.path().join("conda-torch");
    write_conda_channel(
        &conda,
        &[
            (
                "linux-64",
                vec![CondaPkgSpec {
                    name: "torch",
                    version: "2.9.0",
                    build: "h0_0",
                    subdir: "linux-64",
                    depends: vec!["python"],
                }],
            ),
            ("noarch", vec![]),
        ],
    );
    let channels = fs::read_to_string(&config).expect("read channels.toml");
    let conda_url = file_channel_url(&conda);
    fs::write(
        &config,
        channels.replacen(
            &format!("[\"{cf_url}\"]"),
            &format!("[\"{cf_url}\", \"{conda_url}\"]"),
            1,
        ),
    )
    .expect("write channels.toml");
    let (run, output) = solve("next-torch = \"*\"\n\n[dependencies]\ntorch = \"*\"");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert!(!pypi_records_in_lock(&output).contains_key("torch"));
    assert_eq!(conda_versions_in_lock(&output, "default")["torch"], "2.9.0");

    // The same for the configured index, also when no request is for a PyPI package.
    let conda_only = tmp.path().join("conda-only.toml");
    fs::write(&conda_only, "[dependencies]\ntorch = \"*\"\n").expect("write project");
    let channels = fs::read_to_string(&config).expect("read channels.toml");
    for (status, content_type, body) in no_lists {
        let page = (status, content_type.to_string(), body.as_bytes().to_vec());
        let routes = BTreeMap::from([("/simple/plain/".to_string(), page)]);
        let (addr, _, server) = start_mock_http_server(routes).await;
        let index = format!("http://{addr}/simple");
        let other = tmp.path().join("other-channels.toml");
        let mirror_index = format!("http://{mirror_addr}/simple");
        fs::write(&other, channels.replace(&mirror_index, &index)).expect("write channels.toml");
        let run = solve_json(
            &base_lock,
            &conda_only,
            &other,
            &refused,
            &tmp.path().join("cache"),
        );
        server.abort();
        expect_no_list(&run, &index, "`plain`", &format!("PyPI, {status}"));
    }
    mirror.abort();
    cpu.abort();
}

// uv permits a yanked version only beside its exact pin. `awrap` alone needs that version too, thus a
// solve without the pin must have the same candidates, else `{awrap, yl}` is the chain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_yanked_version_stays_a_candidate_of_each_solve() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let mut pkgs = standard_local_pypi_packages();
    for (name, requires) in [
        ("zpulled", &[][..]),
        ("awrap", &["zpulled"]),
        ("yl", &["numpy>=2.4"]),
        ("yr", &["numpy<2.4"]),
    ] {
        let wheel = PypiWheelEntry {
            filename: format!("{name}-1.0.0-py3-none-any.whl"),
            metadata: wheel_metadata(name, "1.0.0", requires),
            is_wheel: true,
        };
        pkgs.insert(name, vec![wheel]);
    }
    let mut routes = build_pep503_routes(pkgs);
    let (_, _, page) = routes.get_mut("/simple/zpulled/").expect("the index page");
    let mut index: Value = serde_json::from_slice(page).expect("the index page parses");
    index["files"][0]["yanked"] = json!("broken");
    *page = index.to_string().into_bytes();
    let (pypi_addr, _, server) = start_mock_http_server(routes).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        write_base_lock_yaml(&cf_url, &bio_url, &pypi_index, &pypi_base, false),
    )
    .expect("write base.lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write channels.toml");
    let project = tmp.path().join("project.toml");
    let solve = |requests: &str| {
        fs::write(&project, format!("[pypi-dependencies]\n{requests}")).expect("project.toml");
        solve_json(
            &base_lock,
            &project,
            &config,
            &tmp.path().join("project.lock"),
            &tmp.path().join("cache"),
        )
    };
    let unpinned = solve("awrap = \"*\"\n");
    let pinned = solve("awrap = \"*\"\nzpulled = \"==1.0.0\"\n");
    let conflict = solve("awrap = \"*\"\nzpulled = \"==1.0.0\"\nyl = \"*\"\nyr = \"*\"\n");
    server.abort();

    assert_eq!(unpinned.code, i32::from(EXIT_CONFLICT), "{}", unpinned.doc);
    assert_eq!(pinned.code, i32::from(EXIT_OK), "{}", pinned.stderr);
    assert_eq!(conflict.code, i32::from(EXIT_CONFLICT), "{}", conflict.doc);
    assert_eq!(
        conflict.doc["conflict"]["chain"],
        json!([
            requirement("yl", "*", "project"),
            requirement("yr", "*", "project")
        ]),
        "{}",
        conflict.doc
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let (pypi_addr, downloads, server) =
        start_mock_http_server(build_standard_local_pypi_routes()).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        write_base_lock_yaml(&cf_url, &bio_url, &pypi_index, &pypi_base, false),
    )
    .expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
pypi_indexes = ["{pypi_index}"]

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write channels.toml");

    // 1) Conda overlapping conflict: `core >=2.0` causes `alpha` (slot==1) and `beta` (slot==2)
    //    to mutually conflict; deterministic inclusion-minimal drop keeps `alpha`, drops ONLY `beta`.
    // 2) PyPI conflict: `polars >=1.0` + `numpy >=2.3` conflicts with unused `legacy-pkg` (<2.2);
    //    drops ONLY `legacy-pkg`, keeps `scipy` and `good-pkg`.
    let project = tmp.path().join("project.toml");
    fs::write(
        &project,
        r#"
[dependencies]
core = ">=2.0"

[pypi-dependencies]
polars = ">=1.0"
numpy = ">=2.3"
"#,
    )
    .expect("write project.toml");

    let out_lock = tmp.path().join("project.lock");
    let cache_dir = tmp.path().join("cache");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run inflexa-pkg solve");

    // The same request with `--json`, twice: the result is deterministic.
    let run = solve_json(&base_lock, &project, &config, &out_lock, &cache_dir);
    let again = solve_json(&base_lock, &project, &config, &out_lock, &cache_dir);
    server.abort();
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(
        run.doc, again.doc,
        "the same inputs must give the same result"
    );
    assert_eq!(
        run.stderr,
        String::from_utf8_lossy(&out.stdout),
        "--json moves the report to stderr"
    );
    assert_eq!(run.doc["outcome"], "solved");
    assert_eq!(run.doc["lock"], out_lock.display().to_string());
    assert_eq!(run.doc["platforms"], serde_json::json!(["linux-64"]));
    assert_eq!(run.doc["envs"], serde_json::json!({}));
    let dropped = run.doc["dropped"].as_array().expect("dropped");
    assert_eq!(dropped.len(), 2, "{}", run.doc);
    let beta = &dropped[0];
    assert_eq!(
        (&beta["name"], &beta["version"], &beta["ecosystem"]),
        (&"beta".into(), &"1.0.0".into(), &"conda".into()),
        "{beta}"
    );
    assert_eq!(
        (&beta["environment"], &beta["platform"]),
        (&"default".into(), &"linux-64".into())
    );
    // `beta` conflicts only with the request `core >=2.0` and the kept catalog package `alpha`.
    assert_eq!(
        beta["needed_by"],
        serde_json::json!([
            requirement("core", ">=2.0", "project"),
            requirement("alpha", "*", "base.lock"),
        ]),
        "{beta}"
    );
    assert!(
        beta["reason"].as_str().is_some_and(|r| r.contains("slot")),
        "{beta}"
    );
    let legacy = &dropped[1];
    assert_eq!(
        (&legacy["name"], &legacy["version"], &legacy["ecosystem"]),
        (&"legacy-pkg".into(), &"1.0.0".into(), &"pypi".into()),
        "{legacy}"
    );
    // `polars >=1.0` solves with `legacy-pkg`, thus only `numpy >=2.3` forces the drop.
    assert_eq!(
        legacy["needed_by"],
        serde_json::json!([requirement("numpy", ">=2.3", "project")]),
        "{legacy}"
    );
    assert!(
        legacy["reason"]
            .as_str()
            .is_some_and(|r| r.contains("numpy")),
        "{legacy}"
    );

    // The final solve of Tier 2 moves requested and kept base packages, and reports each move.
    // `core >=2.0` and `numpy >=2.3` exclude their base versions, thus each is the move of its
    // package. The move of `alpha` names `core >=2.0`, a request on a base package, whose pin
    // would undo that request.
    let moved: Vec<Value> = run.doc["moved"]
        .as_array()
        .expect("moved")
        .iter()
        .map(|entry| {
            json!({
                "name": entry["name"],
                "from": entry["from"],
                "to": entry["to"],
                "ecosystem": entry["ecosystem"],
                "needed_by": entry["needed_by"],
                "suggestion": entry["suggestion"],
                "pin": entry["pin"],
            })
        })
        .collect();
    assert_eq!(
        moved,
        [
            json!({
                "name": "alpha", "from": "1.0.0", "to": "2.0.0", "ecosystem": "conda",
                "needed_by": [requirement("core", ">=2.0", "project")],
                "suggestion": null, "pin": null,
            }),
            json!({
                "name": "core", "from": "1.0.0", "to": "2.0.0", "ecosystem": "conda",
                "needed_by": [requirement("core", ">=2.0", "project")],
                "suggestion": null, "pin": null,
            }),
            json!({
                "name": "numpy", "from": "2.1.0", "to": "2.4.0", "ecosystem": "pypi",
                "needed_by": [requirement("numpy", ">=2.3", "project")],
                "suggestion": null, "pin": null,
            }),
        ],
        "{}",
        run.doc
    );
    assert!(
        run.doc["moved"]
            .as_array()
            .expect("moved")
            .iter()
            .all(|entry| entry["environment"] == "default"
                && entry["platform"] == "linux-64"
                && entry["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains(entry["name"].as_str().unwrap_or("?")))),
        "{}",
        run.doc
    );

    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "tier 2: dropped unused conda catalog package(s) from `default` (linux-64): beta"
        ),
        "stdout missing conda Tier 2 drop report for `beta`: {stdout}"
    );
    assert!(
        stdout.contains(
            "tier 2: dropped unused pypi catalog package(s) from `default` (linux-64): legacy-pkg"
        ),
        "stdout missing PyPI Tier 2 drop report for `legacy-pkg`: {stdout}\nlockfile:\n{}",
        fs::read_to_string(&out_lock).unwrap_or_default()
    );
    assert!(
        stdout.contains(
            "moved pypi base package `numpy` in `default` (linux-64): 2.1.0 -> 2.4.0, needed by numpy >=2.3\n"
        ),
        "stdout missing the move of `numpy`: {stdout}"
    );

    let def_conda = conda_versions_in_lock(&out_lock, "default");
    assert_eq!(def_conda.get("core").map(String::as_str), Some("2.0.0"));
    assert_eq!(def_conda.get("alpha").map(String::as_str), Some("2.0.0"));
    assert!(!def_conda.contains_key("beta"), "beta must be dropped");
    assert_eq!(def_conda.get("stable").map(String::as_str), Some("1.0.0"));

    let def_pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(def_pypi.get("numpy").map(String::as_str), Some("2.4.0"));
    assert_eq!(def_pypi.get("polars").map(String::as_str), Some("1.30.0"));
    assert_eq!(def_pypi.get("scipy").map(String::as_str), Some("1.14.0"));
    assert_eq!(def_pypi.get("good-pkg").map(String::as_str), Some("1.0.0"));
    assert!(
        !def_pypi.contains_key("legacy-pkg"),
        "legacy-pkg must be dropped"
    );

    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_tier3_named_env_and_tier4_conflict_chain_and_atomicity() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let (pypi_addr, downloads, server) =
        start_mock_http_server(build_standard_local_pypi_routes()).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        write_base_lock_yaml(&cf_url, &bio_url, &pypi_index, &pypi_base, false),
    )
    .expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
pypi_indexes = ["{pypi_index}"]

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write channels.toml");

    // Tier 3: primary env gets `polars` + `numpy >=2.3`, while `[envs.legacy]` keeps `legacy-pkg` + `numpy <2.2`.
    let project_t3 = tmp.path().join("project-t3.toml");
    fs::write(
        &project_t3,
        r#"
[pypi-dependencies]
polars = ">=1.0"
numpy = ">=2.3"

[envs.legacy.pypi-dependencies]
legacy-pkg = ">=1.0"
numpy = "<2.2"
"#,
    )
    .expect("write project-t3.toml");

    let out_lock = tmp.path().join("gen1").join("project.lock");
    let cache_dir = tmp.path().join("cache");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_t3)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run Tier 3 solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let legacy_lock = tmp.path().join("gen1").join("envs").join("legacy.lock");
    assert!(legacy_lock.exists(), "envs/legacy.lock must exist");
    assert_eq!(
        pypi_versions_in_lock(&out_lock, "default")
            .get("numpy")
            .map(String::as_str),
        Some("2.4.0")
    );
    let legacy_pypi = pypi_versions_in_lock(&legacy_lock, "legacy");
    assert_eq!(legacy_pypi.get("numpy").map(String::as_str), Some("2.1.0"));
    assert_eq!(
        legacy_pypi.get("legacy-pkg").map(String::as_str),
        Some("1.0.0")
    );

    // With `--json`, the solved result names each written lock.
    let json_lock = tmp.path().join("gen1-json").join("project.lock");
    let run = solve_json(&base_lock, &project_t3, &config, &json_lock, &cache_dir);
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "solved");
    assert_eq!(run.doc["lock"], json_lock.display().to_string());
    let json_legacy_lock = tmp
        .path()
        .join("gen1-json")
        .join("envs")
        .join("legacy.lock");
    assert_eq!(
        run.doc["envs"],
        serde_json::json!({ "legacy": json_legacy_lock.display().to_string() })
    );
    assert!(json_legacy_lock.is_file());

    // Tier 4 (PyPI): impossible single-process request (`legacy-pkg` + `numpy >=2.3`).
    let project_t4_pypi = tmp.path().join("project-t4-pypi.toml");
    fs::write(
        &project_t4_pypi,
        r#"
[pypi-dependencies]
legacy-pkg = ">=1.0"
numpy = ">=2.3"
"#,
    )
    .expect("write project-t4-pypi.toml");

    let t4_pypi_lock = tmp.path().join("t4-pypi").join("project.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_t4_pypi)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&t4_pypi_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run Tier 4 PyPI solve");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_CONFLICT)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("legacy-pkg"),
        "conflict chain missing legacy-pkg: {stderr}"
    );
    assert!(
        stderr.contains("numpy"),
        "conflict chain missing numpy: {stderr}"
    );
    assert!(
        !t4_pypi_lock.exists(),
        "failed Tier 4 solve must not write project.lock"
    );

    // Tier 4 (Conda): impossible single-process request (`old-only` needs `core <2.0` + `core >=2.0`).
    let project_t4_conda = tmp.path().join("project-t4-conda.toml");
    fs::write(
        &project_t4_conda,
        r#"
[dependencies]
old-only = ">=1.0"
core = ">=2.0"
"#,
    )
    .expect("write project-t4-conda.toml");

    let t4_conda_lock = tmp.path().join("t4-conda").join("project.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_t4_conda)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&t4_conda_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run Tier 4 conda solve");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_CONFLICT)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("old-only"),
        "conflict chain missing old-only: {stderr}"
    );
    assert!(
        stderr.contains("core"),
        "conflict chain missing core: {stderr}"
    );
    assert!(
        !t4_conda_lock.exists(),
        "failed Tier 4 solve must not write project.lock"
    );

    // Tier 4 with `--json`: the chain is the minimal set, without the unrelated `good-pkg`.
    let project_t4_json = tmp.path().join("project-t4-json.toml");
    fs::write(
        &project_t4_json,
        r#"
[pypi-dependencies]
good-pkg = ">=1.0"
legacy-pkg = ">=1.0"
numpy = ">=2.3"
"#,
    )
    .expect("write project-t4-json.toml");
    let t4_json_lock = tmp.path().join("t4-json").join("project.lock");
    let run = solve_json(
        &base_lock,
        &project_t4_json,
        &config,
        &t4_json_lock,
        &cache_dir,
    );
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "conflict");
    for absent in ["lock", "envs", "dropped", "stale_lock"] {
        assert!(run.doc.get(absent).is_none(), "{absent} in {}", run.doc);
    }
    let conflict = &run.doc["conflict"];
    assert_eq!(
        conflict["root"],
        serde_json::json!({
            "environment": "default",
            "platform": "linux-64",
            "ecosystem": "pypi",
            "requested": [
                requirement("good-pkg", ">=1.0", "project"),
                requirement("legacy-pkg", ">=1.0", "project"),
                requirement("numpy", ">=2.3", "project"),
            ],
        })
    );
    assert_eq!(conflict["solver"], "pubgrub");
    assert_eq!(
        conflict["chain"],
        serde_json::json!([
            requirement("legacy-pkg", ">=1.0", "project"),
            requirement("numpy", ">=2.3", "project"),
        ])
    );
    assert_eq!(conflict["suggestion"], "named-environment");
    let reason = conflict["reason"].as_str().expect("reason");
    assert!(
        reason.contains("legacy-pkg") && reason.contains("numpy"),
        "{reason}"
    );
    assert!(run.stderr.contains(reason), "stderr: {}", run.stderr);
    assert!(
        !t4_json_lock.exists(),
        "a conflict must not write project.lock"
    );

    // An exact pin in the chain suggests relaxing the pin.
    let project_t4_pin = tmp.path().join("project-t4-pin.toml");
    fs::write(
        &project_t4_pin,
        r#"
[pypi-dependencies]
legacy-pkg = "==1.0.0"
numpy = ">=2.3"
"#,
    )
    .expect("write project-t4-pin.toml");
    let run = solve_json(
        &base_lock,
        &project_t4_pin,
        &config,
        &t4_json_lock,
        &cache_dir,
    );
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    assert_eq!(
        run.doc["conflict"]["chain"],
        serde_json::json!([
            requirement("legacy-pkg", "==1.0.0", "project"),
            requirement("numpy", ">=2.3", "project"),
        ])
    );
    assert_eq!(run.doc["conflict"]["suggestion"], "relax-pin");

    // A conda conflict gives the chain as data, without the unrelated `stable`.
    let project_t4_conda_json = tmp.path().join("project-t4-conda-json.toml");
    fs::write(
        &project_t4_conda_json,
        r#"
[dependencies]
core = ">=2.0"
old-only = ">=1.0"
stable = "*"
"#,
    )
    .expect("write project-t4-conda-json.toml");
    let run = solve_json(
        &base_lock,
        &project_t4_conda_json,
        &config,
        &t4_json_lock,
        &cache_dir,
    );
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    let conflict = &run.doc["conflict"];
    assert_eq!(conflict["root"]["ecosystem"], "conda");
    assert_eq!(conflict["solver"], "resolvo");
    assert_eq!(
        conflict["chain"],
        serde_json::json!([
            requirement("core", ">=2.0", "project"),
            requirement("old-only", ">=1.0", "project"),
        ])
    );
    assert_eq!(conflict["suggestion"], "named-environment");
    assert!(
        conflict["reason"]
            .as_str()
            .is_some_and(|r| r.contains("core")),
        "{conflict}"
    );

    // A single project requirement suggests replace-or-remove.
    let project_t4_single = tmp.path().join("project-t4-single.toml");
    fs::write(
        &project_t4_single,
        r#"
[dependencies]
core = ">=99"
stable = "*"
"#,
    )
    .expect("write project-t4-single.toml");
    let run = solve_json(
        &base_lock,
        &project_t4_single,
        &config,
        &t4_json_lock,
        &cache_dir,
    );
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    let conflict = &run.doc["conflict"];
    assert_eq!(
        conflict["chain"],
        serde_json::json!([requirement("core", ">=99", "project")])
    );
    assert_eq!(conflict["suggestion"], "replace-or-remove");

    // Cross-env atomicity: `default` succeeds, Tier 3 `[envs.broken]` fails ->
    // NEITHER `project.lock` NOR `envs/broken.lock` is written.
    let project_broken_named = tmp.path().join("project-broken-named.toml");
    fs::write(
        &project_broken_named,
        r#"
[dependencies]
extra-lib = ">=1.0"

[envs.broken.pypi-dependencies]
legacy-pkg = ">=1.0"
numpy = ">=2.3"
"#,
    )
    .expect("write project-broken-named.toml");

    let atomic_dir = tmp.path().join("atomic-check");
    let atomic_lock = atomic_dir.join("project.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_broken_named)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&atomic_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run atomic check solve");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_CONFLICT)));
    let broken_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        broken_stderr.contains("broken")
            && broken_stderr.contains("legacy-pkg")
            && broken_stderr.contains("numpy"),
        "expected broken named env conflict stderr naming broken/legacy-pkg/numpy, got: {broken_stderr}"
    );
    assert!(
        !atomic_lock.exists(),
        "project.lock must not be written when a named env fails"
    );
    assert!(
        !atomic_dir.join("envs").join("broken.lock").exists(),
        "broken.lock must not exist"
    );

    // Pre-existing `project.lock` stays byte-for-byte intact and untruncated on a failed solve.
    let existing_lock = tmp.path().join("preexisting.lock");
    let sentinel = "# sentinel-lockfile-must-not-change\n";
    fs::write(&existing_lock, sentinel).expect("write preexisting lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project_broken_named)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&existing_lock)
        .args(["--cache-dir"])
        .arg(&cache_dir)
        .output()
        .expect("run solve over existing lock");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_CONFLICT)));
    assert_eq!(
        fs::read_to_string(&existing_lock).expect("read preexisting lock"),
        sentinel,
        "pre-existing project.lock must stay intact on failure"
    );

    // With `--json`, the conflict of a Tier 3 environment names that environment, and the
    // result names the older lock at `--output` as `stale_lock`.
    let run = solve_json(
        &base_lock,
        &project_broken_named,
        &config,
        &existing_lock,
        &cache_dir,
    );
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    assert_eq!(run.doc["conflict"]["root"]["environment"], "broken");
    assert_eq!(
        run.doc["conflict"]["chain"],
        serde_json::json!([
            requirement("legacy-pkg", ">=1.0", "project"),
            requirement("numpy", ">=2.3", "project"),
        ])
    );
    assert_eq!(run.doc["stale_lock"], existing_lock.display().to_string());
    assert_eq!(
        fs::read_to_string(&existing_lock).expect("read preexisting lock"),
        sentinel
    );

    // Zero wheel downloads across all Tier 3 and Tier 4 runs.
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_r2_channel_404_partial_and_network_error_handling() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        write_base_lock_yaml(
            &cf_url,
            &bio_url,
            "https://pypi.org/simple",
            "https://files.pythonhosted.org",
            false,
        ),
    )
    .expect("write base.lock");

    let project = tmp.path().join("project.toml");
    fs::write(&project, "[dependencies]\nextra-lib = \">=1.0\"\n").expect("write project.toml");

    // 1. Empty R2 HTTP server returning 404 for both `noarch/repodata.json` and `linux-64/repodata.json`.
    let (empty_r2_addr, _, empty_server) = start_mock_http_server(BTreeMap::new()).await;
    let empty_cfg = tmp.path().join("cfg-empty-r2.toml");
    fs::write(
        &empty_cfg,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
r2_channel = "http://{empty_r2_addr}"

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write empty R2 config");

    let out_empty = tmp.path().join("empty-r2.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&empty_cfg)
        .args(["--output"])
        .arg(&out_empty)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-empty"))
        .output()
        .expect("run solve with empty 404 R2 channel");
    empty_server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "empty 404 R2 channel must pass, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&out_empty)
            .expect("stat output lockfile")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644, "lockfile must be world-readable mode 0644");
    }
    assert!(conda_versions_in_lock(&out_empty, "default").contains_key("extra-lib"));

    // 2a. Partial R2 HTTP server: `noarch/repodata.json` returns 200 with `r-noarch`, `linux-64` returns 404.
    let mut noarch_only_routes = BTreeMap::new();
    let r2_noarch: Value = json!({
        "info": { "subdir": "noarch" },
        "packages": {},
        "packages.conda": {
            "r-noarch-0.9.0-r46_0.conda": {
                "name": "r-noarch",
                "version": "0.9.0",
                "build": "r46_0",
                "build_number": 0,
                "subdir": "noarch",
                "depends": ["core >=1.0.0"],
                "sha256": SHA256_A,
                "md5": MD5_A,
                "size": 1024,
                "timestamp": 1700000000000_i64
            }
        },
        "removed": [],
        "repodata_version": 2
    });
    noarch_only_routes.insert(
        "/noarch/repodata.json".to_string(),
        (
            200,
            "application/json".to_string(),
            serde_json::to_vec(&r2_noarch).expect("serialize noarch r2 repodata"),
        ),
    );
    let (noarch_r2_addr, _, noarch_server) = start_mock_http_server(noarch_only_routes).await;
    let noarch_cfg = tmp.path().join("cfg-noarch-r2.toml");
    fs::write(
        &noarch_cfg,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
r2_channel = "http://{noarch_r2_addr}"

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write noarch R2 config");
    let noarch_project = tmp.path().join("project-noarch-r2.toml");
    fs::write(&noarch_project, "[dependencies]\nr-noarch = \"==0.9.0\"\n")
        .expect("write noarch r2 project");
    let out_noarch = tmp.path().join("noarch-r2.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&noarch_project)
        .args(["--config"])
        .arg(&noarch_cfg)
        .args(["--output"])
        .arg(&out_noarch)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-noarch"))
        .output()
        .expect("run solve with noarch-only R2 channel");
    noarch_server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "partial R2 channel (200 noarch, 404 linux-64) must pass, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        conda_versions_in_lock(&out_noarch, "default")
            .get("r-noarch")
            .map(String::as_str),
        Some("0.9.0")
    );

    // 2. Partial R2 HTTP server: `noarch/repodata.json` returns 404, `linux-64/repodata.json` serves `r-custom`.
    let mut partial_routes = BTreeMap::new();
    let r2_repodata: Value = json!({
        "info": { "subdir": "linux-64" },
        "packages": {},
        "packages.conda": {
            "r-custom-1.2.3-h0_0.conda": {
                "name": "r-custom",
                "version": "1.2.3",
                "build": "h0_0",
                "build_number": 0,
                "subdir": "linux-64",
                "depends": ["core >=1.0.0"],
                "sha256": SHA256_A,
                "md5": MD5_A,
                "size": 1024,
                "timestamp": 1700000000000_i64
            }
        },
        "removed": [],
        "repodata_version": 2
    });
    partial_routes.insert(
        "/linux-64/repodata.json".to_string(),
        (
            200,
            "application/json".to_string(),
            serde_json::to_vec(&r2_repodata).expect("serialize r2 repodata"),
        ),
    );
    let (partial_r2_addr, _, partial_server) = start_mock_http_server(partial_routes).await;
    let partial_cfg = tmp.path().join("cfg-partial-r2.toml");
    fs::write(
        &partial_cfg,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
r2_channel = "http://{partial_r2_addr}"

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write partial R2 config");

    let r2_project = tmp.path().join("project-r2.toml");
    fs::write(&r2_project, "[dependencies]\nr-custom = \"==1.2.3\"\n").expect("write r2 project");
    let out_partial = tmp.path().join("partial-r2.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&r2_project)
        .args(["--config"])
        .arg(&partial_cfg)
        .args(["--output"])
        .arg(&out_partial)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-partial"))
        .output()
        .expect("run solve with partial R2 channel");
    partial_server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "partial R2 channel (404 noarch, 200 linux-64) must pass, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        conda_versions_in_lock(&out_partial, "default")
            .get("r-custom")
            .map(String::as_str),
        Some("1.2.3")
    );

    // 3. Broken R2 HTTP server returning 500 must fail with EXIT_NETWORK (4) and write no lockfile.
    let mut err_routes = BTreeMap::new();
    err_routes.insert(
        "/noarch/repodata.json".to_string(),
        (500, "text/plain".to_string(), b"internal error".to_vec()),
    );
    err_routes.insert(
        "/linux-64/repodata.json".to_string(),
        (500, "text/plain".to_string(), b"internal error".to_vec()),
    );
    let (err_r2_addr, _, err_server) = start_mock_http_server(err_routes).await;
    let err_cfg = tmp.path().join("cfg-err-r2.toml");
    fs::write(
        &err_cfg,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
r2_channel = "http://{err_r2_addr}"

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write broken R2 config");

    let out_err = tmp.path().join("err-r2.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&err_cfg)
        .args(["--output"])
        .arg(&out_err)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-err"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run solve with 500 R2 channel");

    // With `--json` and credentials in the R2 URL, the error result names the channel by its
    // redacted URL, and neither stream holds the credentials.
    let secret_cfg = tmp.path().join("cfg-err-r2-secret.toml");
    fs::write(
        &secret_cfg,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]
r2_channel = "http://alice:s3cret@{err_r2_addr}"

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write R2 config with credentials");
    let run = solve_json(
        &base_lock,
        &project,
        &secret_cfg,
        &out_err,
        &tmp.path().join("cache-err-secret"),
    );
    let out = out.wait_with_output().expect("solve with 500 R2 channel");
    err_server.abort();
    assert_eq!(run.code, i32::from(EXIT_NETWORK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "error");
    assert_eq!(run.doc["error"]["class"], "network");
    let target = run.doc["error"]["target"].as_str().expect("target");
    assert!(
        target.contains(&err_r2_addr.to_string()),
        "target: {target}"
    );
    // The lines before it say that another attempt comes.
    let message = run.doc["error"]["message"].as_str().expect("message");
    assert!(
        run.stderr.ends_with(&format!("{message}\n")),
        "stderr: {}",
        run.stderr
    );
    let doc = run.doc.to_string();
    assert!(
        !doc.contains("s3cret") && !doc.contains("alice") && !run.stderr.contains("s3cret"),
        "credentials leak: {doc}\nstderr: {}",
        run.stderr
    );
    let err_r2_stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_NETWORK)),
        "HTTP 500 R2 channel must fail with EXIT_NETWORK (4), stderr: {err_r2_stderr}"
    );
    assert!(
        err_r2_stderr.contains(&err_r2_addr.to_string()),
        "R2 HTTP 500 stderr must name failing channel {err_r2_addr}, got: {err_r2_stderr}"
    );
    assert!(
        !out_err.exists(),
        "failed network solve must not write lockfile"
    );

    // 4. Environment isolation: requesting a bioconda-only package in `[dependencies]` (`default`) fails.
    let iso_project = tmp.path().join("project-iso.toml");
    fs::write(&iso_project, "[dependencies]\nbioconda-only = \">=1.0\"\n")
        .expect("write iso project");
    let iso_cfg = tmp.path().join("cfg-iso.toml");
    fs::write(
        &iso_cfg,
        format!(
            r#"
[default]
conda_channels = ["{cf_url}"]

[tools]
conda_channels = ["{cf_url}", "{bio_url}"]
"#
        ),
    )
    .expect("write iso cfg");
    let out_iso = tmp.path().join("iso.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&iso_project)
        .args(["--config"])
        .arg(&iso_cfg)
        .args(["--output"])
        .arg(&out_iso)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-iso"))
        .output()
        .expect("run isolation test");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_CONFLICT)));
    let iso_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        iso_stderr.contains("bioconda-only"),
        "isolation conflict stderr must name bioconda-only, got: {iso_stderr}"
    );
    assert!(!out_iso.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_tier2_pypi_overlapping_conflicts_drop_deterministic_minimal_subset() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());

    // Two unused PyPI packages (`alpha-py` and `beta-py`) coexist at `numpy==2.1.0`,
    // but at `numpy>=2.3` `alpha-py 2.0.0` requires `slot-py==1.0.0` while `beta-py 2.0.0`
    // requires `slot-py==2.0.0`. Dropping either one alone succeeds; deterministic inclusion-minimal
    // drop must keep `alpha-py` and drop only `beta-py`.
    let mut pkgs: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs.insert(
        "numpy",
        vec![
            PypiWheelEntry {
                filename: "numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.1.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-2.4.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.4.0", &[]),
                is_wheel: true,
            },
        ],
    );
    pkgs.insert(
        "slot-py",
        vec![
            PypiWheelEntry {
                filename: "slot_py-1.0.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("slot-py", "1.0.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "slot_py-2.0.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("slot-py", "2.0.0", &[]),
                is_wheel: true,
            },
        ],
    );
    pkgs.insert(
        "alpha-py",
        vec![
            PypiWheelEntry {
                filename: "alpha_py-1.0.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("alpha-py", "1.0.0", &["numpy==2.1.0"]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "alpha_py-2.0.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("alpha-py", "2.0.0", &["numpy>=2.3", "slot-py==1.0.0"]),
                is_wheel: true,
            },
        ],
    );
    pkgs.insert(
        "beta-py",
        vec![
            PypiWheelEntry {
                filename: "beta_py-1.0.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("beta-py", "1.0.0", &["numpy==2.1.0"]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "beta_py-2.0.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("beta-py", "2.0.0", &["numpy>=2.3", "slot-py==2.0.0"]),
                is_wheel: true,
            },
        ],
    );
    pkgs.insert(
        "steady-py",
        vec![PypiWheelEntry {
            filename: "steady_py-1.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("steady-py", "1.0.0", &[]),
            is_wheel: true,
        }],
    );

    let (pypi_addr, downloads, server) = start_mock_http_server(build_pep503_routes(pkgs)).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock_yaml = format!(
        r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_base}/files/alpha_py-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/beta_py-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/steady_py-1.0.0-py3-none-any.whl
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/alpha_py-1.0.0-py3-none-any.whl
    name: alpha-py
    version: "1.0.0"
    sha256: "{}"
    requires_dist:
      - "numpy==2.1.0"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/beta_py-1.0.0-py3-none-any.whl
    name: beta-py
    version: "1.0.0"
    sha256: "{}"
    requires_dist:
      - "numpy==2.1.0"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/steady_py-1.0.0-py3-none-any.whl
    name: steady-py
    version: "1.0.0"
    sha256: "{}"
    requires_python: ">=3.12"
"#,
        fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl"),
        fake_sha256("alpha_py-1.0.0-py3-none-any.whl"),
        fake_sha256("beta_py-1.0.0-py3-none-any.whl"),
        fake_sha256("steady_py-1.0.0-py3-none-any.whl"),
    );

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(&base_lock, base_lock_yaml).expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");

    let project = tmp.path().join("project.toml");
    fs::write(&project, "[pypi-dependencies]\nnumpy = \">=2.3\"\n").expect("write project");

    let out_lock = tmp.path().join("project.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache"))
        .output()
        .expect("run overlapping PyPI solve");

    server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "tier 2: dropped unused pypi catalog package(s) from `default` (linux-64): beta-py"
        ),
        "expected only `beta-py` dropped, stdout: {stdout}"
    );
    let pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(pypi.get("numpy").map(String::as_str), Some("2.4.0"));
    assert_eq!(pypi.get("alpha-py").map(String::as_str), Some("2.0.0"));
    assert_eq!(pypi.get("steady-py").map(String::as_str), Some("1.0.0"));
    assert!(!pypi.contains_key("beta-py"), "beta-py must be dropped");
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_pypi_wheel_hash_and_conflicting_locked_sdist_tier2_drop() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());

    // `polars 1.30.0` publishes BOTH a wheel and an sdist `.tar.gz` (different sha256).
    // `pywgcna` has locked sdist `2.2.1` (requiring `numpy>=2.1`) and older unlocked sdist `2.2.0`.
    let mut pkgs: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs.insert(
        "numpy",
        vec![
            PypiWheelEntry {
                filename: "numpy-1.26.4-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "1.26.4", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-1.26.4.tar.gz".to_string(),
                metadata: String::new(),
                is_wheel: false,
            },
            PypiWheelEntry {
                filename: "numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.1.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-2.1.0.tar.gz".to_string(),
                metadata: String::new(),
                is_wheel: false,
            },
        ],
    );
    pkgs.insert(
        "polars",
        vec![
            PypiWheelEntry {
                filename: "polars-1.30.0-py3-none-any.whl".to_string(),
                metadata: wheel_metadata("polars", "1.30.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "polars-1.30.0.tar.gz".to_string(),
                metadata: String::new(),
                is_wheel: false,
            },
        ],
    );
    pkgs.insert(
        "pywgcna",
        vec![
            PypiWheelEntry {
                filename: "pywgcna-2.2.0.tar.gz".to_string(),
                metadata: String::new(),
                is_wheel: false,
            },
            PypiWheelEntry {
                filename: "pywgcna-2.2.1.tar.gz".to_string(),
                metadata: String::new(),
                is_wheel: false,
            },
        ],
    );

    let (pypi_addr, downloads, server) = start_mock_http_server(build_pep503_routes(pkgs)).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock_yaml = format!(
        r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_base}/files/pywgcna-2.2.1.tar.gz
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/pywgcna-2.2.1.tar.gz
    name: pywgcna
    version: "2.2.1"
    sha256: "{}"
    requires_dist:
      - "numpy>=2.1.0"
    requires_python: ">=3.8"
"#,
        fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl"),
        fake_sha256("pywgcna-2.2.1.tar.gz"),
    );

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(&base_lock, base_lock_yaml).expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");

    // 1. Tier 1: verify wheel sha256 matches the wheel file, NOT the `.tar.gz` sdist hash.
    let proj_hash = tmp.path().join("project-hash.toml");
    fs::write(&proj_hash, "[pypi-dependencies]\npolars = \">=1.0\"\n").expect("write proj");
    let out_hash = tmp.path().join("hash.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_hash)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_hash)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-hash"))
        .output()
        .expect("run hash test");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let raw = fs::read_to_string(&out_hash).expect("read hash.lock");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse hash.lock");
    let env = lock.environment("default").expect("default env");
    let plat = lock.platform("linux-64").expect("linux-64");
    for pkg in env.pypi_packages(plat).expect("pypi packages") {
        let wheel = pkg.as_wheel().expect("wheel data");
        if wheel.name.as_ref() == "polars" {
            let actual = wheel.hash.as_ref().and_then(|h| h.sha256()).map(|digest| {
                digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            });
            assert_eq!(
                actual.as_deref(),
                Some(fake_sha256("polars-1.30.0-py3-none-any.whl").as_str()),
                "polars wheel sha256 must match wheel file, not sdist tarball"
            );
        }
        if wheel.name.as_ref() == "numpy" {
            let actual = wheel.hash.as_ref().and_then(|h| h.sha256()).map(|digest| {
                digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            });
            assert_eq!(
                actual.as_deref(),
                Some(fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl").as_str()),
                "numpy wheel sha256 must match wheel file, not sdist tarball"
            );
        }
    }

    // 2. Tier 2: requesting `numpy <2.0` conflicts with locked sdist `pywgcna 2.2.1`;
    //    backtracking onto unlocked sdist `pywgcna 2.2.0` must NOT fail with exit code 1,
    //    and Tier 2 must drop `pywgcna` cleanly.
    let proj_sdist = tmp.path().join("project-sdist.toml");
    fs::write(
        &proj_sdist,
        "[pypi-dependencies]\npolars = \">=1.0\"\nnumpy = \"<2.0\"\n",
    )
    .expect("write sdist conflict project");
    let out_sdist = tmp.path().join("sdist.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_sdist)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_sdist)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-sdist"))
        .output()
        .expect("run conflicting locked sdist solve");

    server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "Tier 2 must drop conflicting locked sdist instead of aborting, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "tier 2: dropped unused pypi catalog package(s) from `default` (linux-64): pywgcna"
        ),
        "expected `pywgcna` dropped, stdout: {stdout}"
    );
    let pypi = pypi_versions_in_lock(&out_sdist, "default");
    assert_eq!(pypi.get("numpy").map(String::as_str), Some("1.26.4"));
    assert_eq!(pypi.get("polars").map(String::as_str), Some("1.30.0"));
    assert!(!pypi.contains_key("pywgcna"), "pywgcna must be dropped");
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_conda_pypi_deduplication_multi_platform_extras_and_python_upgrade() {
    let tmp = TempDir::new().expect("tempdir");

    // Multi-arch local conda channel with `python` 3.12 and 3.13, `packaging` (conda Python pkg),
    // and `numpy` (conda Python pkg).
    let cf_dir = tmp.path().join("conda-forge-multi");
    write_conda_channel(
        &cf_dir,
        &[
            (
                "linux-64",
                vec![
                    CondaPkgSpec {
                        name: "python",
                        version: "3.12.16",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "python",
                        version: "3.13.2",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "numpy",
                        version: "2.1.0",
                        build: "py312_0",
                        subdir: "linux-64",
                        depends: vec!["python >=3.12,<3.13.0a0"],
                    },
                ],
            ),
            (
                "linux-aarch64",
                vec![
                    CondaPkgSpec {
                        name: "python",
                        version: "3.12.16",
                        build: "h0_0",
                        subdir: "linux-aarch64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "python",
                        version: "3.13.2",
                        build: "h0_0",
                        subdir: "linux-aarch64",
                        depends: vec![],
                    },
                ],
            ),
            (
                "noarch",
                vec![CondaPkgSpec {
                    name: "packaging",
                    version: "26.4",
                    build: "pyhd_0",
                    subdir: "noarch",
                    depends: vec!["python >=3.10"],
                }],
            ),
        ],
    );
    let bio_dir = tmp.path().join("bioconda-multi");
    write_conda_channel(&bio_dir, &[("linux-64", vec![]), ("linux-aarch64", vec![])]);
    let cf_url = file_channel_url(&cf_dir);
    let bio_url = file_channel_url(&bio_dir);

    let mut pkgs: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs.insert(
        "packaging",
        vec![PypiWheelEntry {
            filename: "packaging-26.4-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("packaging", "26.4", &[]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "numpy",
        vec![
            PypiWheelEntry {
                filename: "numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.1.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-2.1.0-cp312-cp312-manylinux_2_28_aarch64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.1.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-2.4.0-cp313-cp313-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.4.0", &[]),
                is_wheel: true,
            },
        ],
    );
    pkgs.insert(
        "dask",
        vec![PypiWheelEntry {
            filename: "dask-2026.1.0-py3-none-any.whl".to_string(),
            metadata: format!(
                "{}Provides-Extra: array\nRequires-Dist: packaging>=26.0\nRequires-Dist: extra-dep>=1.0 ; extra == \"array\"\n",
                wheel_metadata("dask", "2026.1.0", &[])
            ),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "extra-dep",
        vec![PypiWheelEntry {
            filename: "extra_dep-1.2.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("extra-dep", "1.2.0", &[]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "annoy",
        vec![PypiWheelEntry {
            filename: "annoy-1.17.3.tar.gz".to_string(),
            metadata: wheel_metadata("annoy", "1.17.3", &[]),
            is_wheel: false,
        }],
    );
    pkgs.insert(
        "py312-only",
        vec![PypiWheelEntry {
            filename: "py312_only-1.0.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
            metadata: "Metadata-Version: 2.1\nName: py312-only\nVersion: 1.0.0\nRequires-Python: >=3.12,<3.13\n".to_string(),
            is_wheel: true,
        }],
    );

    let (pypi_addr, downloads, server) = start_mock_http_server(build_pep503_routes(pkgs)).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock_yaml = format!(
        r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
  - name: linux-aarch64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=aarch64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - conda: {cf}/noarch/packaging-26.4-pyhd_0.conda
        - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_base}/files/py312_only-1.0.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_base}/files/annoy-1.17.3.tar.gz
      linux-aarch64:
        - conda: {cf}/linux-aarch64/python-3.12.16-h0_0.conda
        - conda: {cf}/noarch/packaging-26.4-pyhd_0.conda
        - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_aarch64.whl
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {cf}/linux-aarch64/python-3.12.16-h0_0.conda
    subdir: linux-aarch64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {cf}/noarch/packaging-26.4-pyhd_0.conda
    subdir: noarch
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends:
      - python >=3.10
    purls:
      - pkg:pypi/packaging?source=compressed-mapping
  - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_aarch64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/py312_only-1.0.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: py312-only
    version: "1.0.0"
    sha256: "{}"
    requires_python: ">=3.12,<3.13"
  - pypi: {pypi_base}/files/annoy-1.17.3.tar.gz
    name: annoy
    version: "1.17.3"
    sha256: "{}"
"#,
        fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl"),
        fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_aarch64.whl"),
        fake_sha256("py312_only-1.0.0-cp312-cp312-manylinux_2_28_x86_64.whl"),
        fake_sha256("annoy-1.17.3.tar.gz"),
    );

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(&base_lock, base_lock_yaml).expect("write base lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");

    // 1. Multi-platform solve with PyPI extras (`dask[array]` depends on `packaging` + `extra-dep`):
    //    `packaging` is provided by conda PURL so PyPI MUST NOT duplicate it; `extra-dep` IS resolved.
    let proj_multi = tmp.path().join("project-multi.toml");
    fs::write(
        &proj_multi,
        "[pypi-dependencies]\ndask = { version = \"*\", extras = [\"array\"] }\n",
    )
    .expect("write proj multi");
    let out_multi = tmp.path().join("multi.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_multi)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_multi)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-multi"))
        .output()
        .expect("run multi-platform extras solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = fs::read_to_string(&out_multi).expect("read multi.lock");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse multi.lock");
    let env = lock.environment("default").expect("default env");
    for plat_name in ["linux-64", "linux-aarch64"] {
        let plat = lock.platform(plat_name).expect("platform exists");
        let pypi_names: Vec<String> = env
            .pypi_packages(plat)
            .expect("pypi packages")
            .map(|p| p.name().to_string())
            .collect();
        assert!(
            pypi_names.contains(&"dask".to_string()),
            "{plat_name} missing dask: {pypi_names:?}"
        );
        assert!(
            pypi_names.contains(&"extra-dep".to_string()),
            "{plat_name} missing extra-dep from [array] extra: {pypi_names:?}"
        );
        assert!(
            !pypi_names.contains(&"packaging".to_string()),
            "{plat_name} duplicated conda-provided packaging in PyPI: {pypi_names:?}"
        );
    }

    // 2. Adding conda `numpy` (`[dependencies]` only, empty `[pypi-dependencies]`) deduplicates
    //    `numpy` out of PyPI so `numpy` is present in conda only.
    let proj_conda_np = tmp.path().join("project-conda-np.toml");
    fs::write(
        &proj_conda_np,
        "platforms = [\"linux-64\"]\n[dependencies]\nnumpy = \"==2.1.0\"\n",
    )
    .expect("write conda numpy project");
    let out_conda_np = tmp.path().join("conda-np.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_conda_np)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_conda_np)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-conda-np"))
        .output()
        .expect("run conda numpy deduplication solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let conda_vers = conda_versions_in_lock(&out_conda_np, "default");
    let pypi_vers = pypi_versions_in_lock(&out_conda_np, "default");
    assert_eq!(conda_vers.get("numpy").map(String::as_str), Some("2.1.0"));
    assert!(
        !pypi_vers.contains_key("numpy"),
        "conda-provided numpy must not be duplicated in PyPI: {pypi_vers:?}"
    );
    assert!(pypi_vers.contains_key("annoy"), "{pypi_vers:?}");

    // 3. Conda `python` upgrade (3.12.16 -> 3.13.2) triggers PyPI re-solve even when
    //    `[pypi-dependencies]` is empty, upgrading `numpy` to cp313 wheel and dropping `py312-only`.
    //    The base built `annoy` from its source archive for 3.12 only, thus it goes away too.
    let proj_py313 = tmp.path().join("project-py313.toml");
    fs::write(
        &proj_py313,
        "platforms = [\"linux-64\"]\n[dependencies]\npython = \"==3.13.2\"\n",
    )
    .expect("write py313 project");
    let out_py313 = tmp.path().join("py313.lock");
    let run = solve_json(
        &base_lock,
        &proj_py313,
        &config,
        &out_py313,
        &tmp.path().join("cache-py313"),
    );
    server.abort();
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("py312-only"),
        "python 3.13 upgrade must drop py312-only, stderr: {}",
        run.stderr
    );
    // The PyPI base `numpy ==2.1.0` has no cp313 wheel, thus the request for Python is the cause.
    let moved: Vec<Value> = run.doc["moved"]
        .as_array()
        .expect("moved")
        .iter()
        .map(|entry| {
            json!({
                "name": entry["name"],
                "ecosystem": entry["ecosystem"],
                "from": entry["from"],
                "to": entry["to"],
                "needed_by": entry["needed_by"],
                "suggestion": entry["suggestion"],
                "pin": entry["pin"],
            })
        })
        .collect();
    assert_eq!(
        moved,
        [
            json!({
                "name": "python", "ecosystem": "conda", "from": "3.12.16", "to": "3.13.2",
                "needed_by": [requirement("python", "==3.13.2", "project")],
                "suggestion": null, "pin": null,
            }),
            json!({
                "name": "numpy", "ecosystem": "pypi", "from": "2.1.0", "to": "2.4.0",
                "needed_by": [requirement("python", "==3.13.2", "project")],
                "suggestion": null, "pin": null,
            }),
        ],
        "{}",
        run.doc
    );
    assert!(
        run.stderr.contains(
            "moved pypi base package `numpy` in `default` (linux-64): 2.1.0 -> 2.4.0, needed by python ==3.13.2\n"
        ),
        "{}",
        run.stderr
    );
    let pypi_313 = pypi_versions_in_lock(&out_py313, "default");
    assert_eq!(pypi_313.get("numpy").map(String::as_str), Some("2.4.0"));
    assert!(!pypi_313.contains_key("py312-only"));
    assert!(!pypi_313.contains_key("annoy"), "{pypi_313:?}");
    let dropped = run.doc["dropped"].as_array().expect("dropped");
    assert!(
        dropped.iter().any(|of| of["name"] == "annoy"),
        "{}",
        run.doc
    );
    for of in dropped {
        assert_eq!(
            of["needed_by"],
            json!([requirement("python", "==3.13.2", "project")]),
            "{of}"
        );
    }
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_tier2_pypi_binary_split_fallback_handles_independent_conflicts() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());

    // Two independent conflicting unused PyPI packages (`conflict-a` and `conflict-b`) both pin
    // `numpy==2.1.0`. In Tier 1, PubGrub reports one conflict first, so the packages that it does
    // not name still fail, and `Facts::keep_maximal` takes the names in their sorted order.
    let mut pkgs: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs.insert(
        "numpy",
        vec![
            PypiWheelEntry {
                filename: "numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.1.0", &[]),
                is_wheel: true,
            },
            PypiWheelEntry {
                filename: "numpy-2.4.0-cp312-cp312-manylinux_2_28_x86_64.whl".to_string(),
                metadata: wheel_metadata("numpy", "2.4.0", &[]),
                is_wheel: true,
            },
        ],
    );
    for bad in ["conflict-a", "conflict-b"] {
        let fname = format!("{}-1.0.0-py3-none-any.whl", bad.replace('-', "_"));
        pkgs.insert(
            bad,
            vec![PypiWheelEntry {
                filename: fname,
                metadata: wheel_metadata(bad, "1.0.0", &["numpy==2.1.0"]),
                is_wheel: true,
            }],
        );
    }
    for good in ["good-a", "good-b", "good-c"] {
        let fname = format!("{}-1.0.0-py3-none-any.whl", good.replace('-', "_"));
        pkgs.insert(
            good,
            vec![PypiWheelEntry {
                filename: fname,
                metadata: wheel_metadata(good, "1.0.0", &[]),
                is_wheel: true,
            }],
        );
    }

    let (pypi_addr, downloads, server) = start_mock_http_server(build_pep503_routes(pkgs)).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock_yaml = format!(
        r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
        - pypi: {pypi_base}/files/conflict_a-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/conflict_b-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/good_a-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/good_b-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/good_c-1.0.0-py3-none-any.whl
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {pypi_base}/files/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/conflict_a-1.0.0-py3-none-any.whl
    name: conflict-a
    version: "1.0.0"
    sha256: "{}"
    requires_dist: ["numpy==2.1.0"]
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/conflict_b-1.0.0-py3-none-any.whl
    name: conflict-b
    version: "1.0.0"
    sha256: "{}"
    requires_dist: ["numpy==2.1.0"]
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/good_a-1.0.0-py3-none-any.whl
    name: good-a
    version: "1.0.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/good_b-1.0.0-py3-none-any.whl
    name: good-b
    version: "1.0.0"
    sha256: "{}"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/good_c-1.0.0-py3-none-any.whl
    name: good-c
    version: "1.0.0"
    sha256: "{}"
    requires_python: ">=3.12"
"#,
        fake_sha256("numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl"),
        fake_sha256("conflict_a-1.0.0-py3-none-any.whl"),
        fake_sha256("conflict_b-1.0.0-py3-none-any.whl"),
        fake_sha256("good_a-1.0.0-py3-none-any.whl"),
        fake_sha256("good_b-1.0.0-py3-none-any.whl"),
        fake_sha256("good_c-1.0.0-py3-none-any.whl"),
    );

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(&base_lock, base_lock_yaml).expect("write base lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");
    let project = tmp.path().join("project.toml");
    fs::write(&project, "[pypi-dependencies]\nnumpy = \">=2.3\"\n").expect("write project");
    let out_lock = tmp.path().join("project.lock");

    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache"))
        .output()
        .expect("run binary-split PyPI solve");
    server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("tier 2: dropped unused pypi catalog package(s) from `default` (linux-64): conflict-a, conflict-b"),
        "expected both conflict-a and conflict-b dropped, stdout: {stdout}"
    );
    let pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(pypi.get("numpy").map(String::as_str), Some("2.4.0"));
    assert_eq!(pypi.get("good-a").map(String::as_str), Some("1.0.0"));
    assert_eq!(pypi.get("good-b").map(String::as_str), Some("1.0.0"));
    assert_eq!(pypi.get("good-c").map(String::as_str), Some("1.0.0"));
    assert!(!pypi.contains_key("conflict-a"));
    assert!(!pypi.contains_key("conflict-b"));
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_isolation_guards_channel_relations_tools_r_ban_and_hashes() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. CEP-42 `channel_relations` in repodata cannot pull sibling `../bioconda` into `default`.
    let ch_root = tmp.path().join("cep42");
    let primary_dir = ch_root.join("conda-forge");
    let sibling_bio = ch_root.join("bioconda");
    write_conda_channel(
        &sibling_bio,
        &[
            (
                "linux-64",
                vec![
                    CondaPkgSpec {
                        name: "bioconda-only",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "r-base",
                        version: "4.6.2",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec![],
                    },
                    CondaPkgSpec {
                        name: "bio-pulls-r",
                        version: "1.0.0",
                        build: "h0_0",
                        subdir: "linux-64",
                        depends: vec!["r-base >=4.0"],
                    },
                ],
            ),
            ("noarch", vec![]),
        ],
    );
    let primary_sub = primary_dir.join("linux-64");
    fs::create_dir_all(&primary_sub).expect("create primary subdir");
    let repodata_with_rel = json!({
        "info": {
            "subdir": "linux-64",
            "channel_relations": {
                "base": "../bioconda"
            }
        },
        "packages": {},
        "packages.conda": {
            "core-1.0.0-h0_0.conda": {
                "name": "core",
                "version": "1.0.0",
                "build": "h0_0",
                "build_number": 0,
                "subdir": "linux-64",
                "depends": [],
                "sha256": SHA256_A,
                "md5": MD5_A,
                "size": 1024,
                "timestamp": 1700000000000_i64
            }
        },
        "removed": [],
        "repodata_version": 2
    });
    fs::write(
        primary_sub.join("repodata.json"),
        serde_json::to_string_pretty(&repodata_with_rel).expect("serialize cep42 repodata"),
    )
    .expect("write cep42 repodata");
    let primary_noarch = primary_dir.join("noarch");
    fs::create_dir_all(&primary_noarch).expect("create noarch");
    fs::write(
        primary_noarch.join("repodata.json"),
        serde_json::to_string_pretty(&json!({
            "info": { "subdir": "noarch" },
            "packages": {},
            "packages.conda": {},
            "removed": [],
            "repodata_version": 2
        }))
        .expect("serialize empty noarch"),
    )
    .expect("write noarch");

    let primary_url = file_channel_url(&primary_dir);
    let bio_url = file_channel_url(&sibling_bio);
    let cf_trimmed = primary_url.trim_end_matches('/');

    let base_lock = tmp.path().join("base.lock");
    fs::write(
        &base_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf_trimmed}/
    indexes:
      - https://pypi.org/simple
    packages:
      linux-64:
        - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
  tools:
    channels:
      - url: {cf_trimmed}/
      - url: {}/
    packages:
      linux-64: []
packages:
  - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
"#,
            bio_url.trim_end_matches('/')
        ),
    )
    .expect("write base.lock");

    let cfg = tmp.path().join("channels.toml");
    fs::write(
        &cfg,
        format!(
            "[default]\nconda_channels = [\"{primary_url}\"]\n\n[tools]\nconda_channels = [\"{primary_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write cfg");

    let proj_cep42 = tmp.path().join("proj-cep42.toml");
    fs::write(&proj_cep42, "[dependencies]\nbioconda-only = \">=1.0\"\n").expect("write proj");
    let out_cep42 = tmp.path().join("cep42.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_cep42)
        .args(["--config"])
        .arg(&cfg)
        .args(["--output"])
        .arg(&out_cep42)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-cep42"))
        .output()
        .expect("run cep42 test");
    let stderr_cep42 = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_CONFLICT)),
        "CEP-42 channel_relations must stay disabled; stderr: {stderr_cep42}"
    );
    assert!(
        stderr_cep42.contains("unsatisfiable dependencies")
            && stderr_cep42.contains("bioconda-only"),
        "CEP-42 rejection stderr must name the unsatisfiable bioconda-only package, got: {stderr_cep42}"
    );
    assert!(!out_cep42.exists());

    // 2. Transitive R package (`bio-pulls-r -> r-base`) in `tools` is rejected before write.
    let proj_tools_r = tmp.path().join("proj-tools-r.toml");
    fs::write(
        &proj_tools_r,
        "[tools.dependencies]\nbio-pulls-r = \">=1.0\"\n",
    )
    .expect("write tools r proj");
    let out_tools_r = tmp.path().join("tools-r.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_tools_r)
        .args(["--config"])
        .arg(&cfg)
        .args(["--output"])
        .arg(&out_tools_r)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-tools-r"))
        .output()
        .expect("run tools R ban test");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_CONFLICT)),
        "expected EXIT_CONFLICT for transitive R package in tools, stderr: {stderr}"
    );
    assert!(
        stderr.contains("r-base") && stderr.contains("tools"),
        "expected tools R ban error naming r-base, got: {stderr}"
    );
    assert!(!out_tools_r.exists());

    let run = solve_json(
        &base_lock,
        &proj_tools_r,
        &cfg,
        &out_tools_r,
        &tmp.path().join("cache-tools-r"),
    );
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    let conflict = &run.doc["conflict"];
    assert_eq!(conflict["root"]["environment"], "tools");
    assert_eq!(
        conflict["root"]["requested"],
        serde_json::json!([requirement("bio-pulls-r", ">=1.0", "project")])
    );
    assert_eq!(conflict["chain"], serde_json::json!([]));
    assert_eq!(conflict["suggestion"], serde_json::Value::Null);
    assert!(
        conflict["reason"]
            .as_str()
            .is_some_and(|r| r.contains("\"r-base\" 4.")),
        "the reason must name the R package and its version: {conflict}"
    );
    assert!(!out_tools_r.exists());

    let proj_empty = tmp.path().join("proj-empty.toml");
    fs::write(&proj_empty, "").expect("write empty proj");

    // 3. PyPI HTTP 500 exits with EXIT_NETWORK (4) and stderr names both URL and 500 status.
    //    PEP 503 wheel missing `sha256` fails closed.
    let mut bad_pypi_routes = BTreeMap::new();
    bad_pypi_routes.insert(
        "/simple/err-500/".to_string(),
        (500, "text/plain".to_string(), b"server error".to_vec()),
    );
    let nohash_meta = wheel_metadata("nohash-pkg", "1.0.0", &[]).into_bytes();
    let nohash_meta_sha: String =
        rattler_digest::compute_bytes_digest::<rattler_digest::Sha256>(&nohash_meta)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    bad_pypi_routes.insert(
        "/files/nohash_pkg-1.0.0-py3-none-any.whl.metadata".to_string(),
        (200, "text/plain; charset=utf-8".to_string(), nohash_meta),
    );
    bad_pypi_routes.insert(
        "/simple/nohash-pkg/".to_string(),
        (
            200,
            "application/vnd.pypi.simple.v1+json".to_string(),
            serde_json::to_vec(&json!({
                "meta": { "api-version": "1.1" },
                "name": "nohash-pkg",
                "files": [{
                    "filename": "nohash_pkg-1.0.0-py3-none-any.whl",
                    "url": "/files/nohash_pkg-1.0.0-py3-none-any.whl",
                    "hashes": {},
                    "requires-python": ">=3.12",
                    "core-metadata": { "sha256": nohash_meta_sha }
                }]
            }))
            .expect("serialize nohash-pkg"),
        ),
    );

    let (bad_pypi_addr, bad_downloads, bad_pypi_server) =
        start_mock_http_server(bad_pypi_routes).await;
    let bad_pypi_cfg = tmp.path().join("cfg-bad-pypi.toml");
    fs::write(
        &bad_pypi_cfg,
        format!(
            "[default]\nconda_channels = [\"{primary_url}\"]\npypi_indexes = [\"http://{bad_pypi_addr}/simple\"]\n\n[tools]\nconda_channels = [\"{primary_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write bad pypi cfg");

    // 3a. PyPI HTTP 500 -> EXIT_NETWORK (4) with URL and status 500 in stderr.
    let proj_500 = tmp.path().join("proj-500.toml");
    fs::write(&proj_500, "[pypi-dependencies]\nerr-500 = \"*\"\n").expect("write proj 500");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_500)
        .args(["--config"])
        .arg(&bad_pypi_cfg)
        .args(["--output"])
        .arg(tmp.path().join("out-500.lock"))
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-500"))
        .output()
        .expect("run pypi 500 test");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_NETWORK)));
    let stderr_500 = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr_500.contains(&bad_pypi_addr.to_string()) && stderr_500.contains("500"),
        "PyPI HTTP 500 stderr must include URL and 500 status, got: {stderr_500}"
    );

    // 3b. Missing SHA-256 on resolved PyPI wheel fails closed with EXIT_ERROR (1).
    let proj_nohash = tmp.path().join("proj-nohash.toml");
    fs::write(&proj_nohash, "[pypi-dependencies]\nnohash-pkg = \"*\"\n").expect("write nohash");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_nohash)
        .args(["--config"])
        .arg(&bad_pypi_cfg)
        .args(["--output"])
        .arg(tmp.path().join("out-nohash.lock"))
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-nohash"))
        .output()
        .expect("run nohash test");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr_nohash = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr_nohash.contains("SHA-256"),
        "missing hash stderr must mention SHA-256, got: {stderr_nohash}"
    );
    assert_eq!(bad_downloads.load(Ordering::SeqCst), 0);

    // 4. CLI rejects `bioconda` in `[default]` with exit code 2 before any network access.
    let cli_bio_cfg = tmp.path().join("cfg-cli-bio.toml");
    fs::write(
        &cli_bio_cfg,
        format!(
            "[default]\nconda_channels = [\"http://{bad_pypi_addr}/bioconda\"]\n\n[tools]\nconda_channels = [\"{primary_url}\"]\n"
        ),
    )
    .expect("write cli bio cfg");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&proj_empty)
        .args(["--config"])
        .arg(&cli_bio_cfg)
        .args(["--output"])
        .arg(tmp.path().join("out-cli-bio.lock"))
        .output()
        .expect("run cli bioconda rejection");
    bad_pypi_server.abort();
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr_bio = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr_bio.contains("bioconda"),
        "expected bioconda error, got: {stderr_bio}"
    );

    // 5. `base.lock` containing `PypiPackageData::Source` is rejected with EXIT_USAGE (2).
    let src_lock = tmp.path().join("base-pypi-source.lock");
    fs::write(
        &src_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf_trimmed}/
    indexes:
      - https://pypi.org/simple
    packages:
      linux-64:
        - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
        - pypi: ./local-pkg
packages:
  - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: ./local-pkg
    name: local-pkg
"#
        ),
    )
    .expect("write source base lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&src_lock)
        .args(["--project"])
        .arg(&proj_empty)
        .args(["--config"])
        .arg(&cfg)
        .args(["--output"])
        .arg(tmp.path().join("out-src.lock"))
        .output()
        .expect("run pypi source rejection");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr_src = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr_src.contains("unsupported PyPI source entry"),
        "expected PyPI source rejection, got: {stderr_src}"
    );

    // 6. `base.lock` containing `conda_source:` is rejected with EXIT_USAGE (2).
    let conda_src_lock = tmp.path().join("base-conda-source.lock");
    fs::write(
        &conda_src_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf_trimmed}/
    indexes:
      - https://pypi.org/simple
    packages:
      linux-64:
        - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
        - conda_source: "local-conda[12345678] @ {cf_trimmed}/local-conda"
packages:
  - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda_source: "local-conda[12345678] @ {cf_trimmed}/local-conda"
    name: local-conda
    version: "1.0.0"
    subdir: linux-64
    build: "0"
"#
        ),
    )
    .expect("write conda source base lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&conda_src_lock)
        .args(["--project"])
        .arg(&proj_empty)
        .args(["--config"])
        .arg(&cfg)
        .args(["--output"])
        .arg(tmp.path().join("out-conda-src.lock"))
        .output()
        .expect("run conda_source rejection");
    let stderr_conda_src = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_USAGE)),
        "conda_source must exit 2, stderr: {stderr_conda_src}"
    );
    assert!(
        stderr_conda_src.contains("unsupported conda source entry"),
        "expected conda_source rejection, got: {stderr_conda_src}"
    );

    // 7. `base.lock` containing PyPI entries in `tools` is rejected with EXIT_USAGE (2).
    let tools_pypi_lock = tmp.path().join("base-tools-pypi.lock");
    fs::write(
        &tools_pypi_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf_trimmed}/
    indexes:
      - https://pypi.org/simple
    packages:
      linux-64:
        - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
  tools:
    channels:
      - url: {cf_trimmed}/
      - url: {}/
    packages:
      linux-64:
        - pypi: https://files.pythonhosted.org/packages/99/61/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
packages:
  - conda: {cf_trimmed}/linux-64/core-1.0.0-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: https://files.pythonhosted.org/packages/99/61/numpy-2.1.0-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.1.0"
    sha256: "{SHA256_A}"
"#,
            bio_url.trim_end_matches('/')
        ),
    )
    .expect("write tools pypi base lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&tools_pypi_lock)
        .args(["--project"])
        .arg(&proj_empty)
        .args(["--config"])
        .arg(&cfg)
        .args(["--output"])
        .arg(tmp.path().join("out-tools-pypi.lock"))
        .output()
        .expect("run tools pypi rejection");
    let stderr_tools_pypi = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_USAGE)),
        "PyPI in tools must exit 2, stderr: {stderr_tools_pypi}"
    );
    assert!(
        stderr_tools_pypi.contains("tools") && stderr_tools_pypi.contains("PyPI"),
        "expected tools PyPI rejection, got: {stderr_tools_pypi}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_conda_python_pkg_change_resolves_pypi_without_name_overlap() {
    let tmp = TempDir::new().expect("tempdir");

    // Conda provides `packaging` 24.0 (in base.lock) and 26.4 (requested in project.toml).
    // `packaging` is NOT in `base_pypi`, but PyPI package `old-consumer` requires `packaging<25`.
    let cf_dir = tmp.path().join("conda-forge-py-change");
    write_conda_channel(
        &cf_dir,
        &[
            (
                "linux-64",
                vec![CondaPkgSpec {
                    name: "python",
                    version: "3.12.16",
                    build: "h0_0",
                    subdir: "linux-64",
                    depends: vec![],
                }],
            ),
            (
                "noarch",
                vec![
                    CondaPkgSpec {
                        name: "packaging",
                        version: "24.0",
                        build: "pyhd_0",
                        subdir: "noarch",
                        depends: vec!["python >=3.10"],
                    },
                    CondaPkgSpec {
                        name: "packaging",
                        version: "26.4",
                        build: "pyhd_0",
                        subdir: "noarch",
                        depends: vec!["python >=3.10"],
                    },
                ],
            ),
        ],
    );
    let bio_dir = tmp.path().join("bioconda-py-change");
    write_conda_channel(&bio_dir, &[("linux-64", vec![])]);
    let cf_url = file_channel_url(&cf_dir);
    let bio_url = file_channel_url(&bio_dir);

    let mut pkgs: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs.insert(
        "old-consumer",
        vec![PypiWheelEntry {
            filename: "old_consumer-1.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("old-consumer", "1.0.0", &["packaging<25.0"]),
            is_wheel: true,
        }],
    );
    pkgs.insert(
        "steady-py",
        vec![PypiWheelEntry {
            filename: "steady_py-1.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("steady-py", "1.0.0", &[]),
            is_wheel: true,
        }],
    );

    let (pypi_addr, downloads, server) = start_mock_http_server(build_pep503_routes(pkgs)).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock_yaml = format!(
        r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - conda: {cf}/noarch/packaging-24.0-pyhd_0.conda
        - pypi: {pypi_base}/files/old_consumer-1.0.0-py3-none-any.whl
        - pypi: {pypi_base}/files/steady_py-1.0.0-py3-none-any.whl
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {cf}/noarch/packaging-24.0-pyhd_0.conda
    subdir: noarch
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends:
      - python >=3.10
    purls:
      - pkg:pypi/packaging?source=compressed-mapping
  - pypi: {pypi_base}/files/old_consumer-1.0.0-py3-none-any.whl
    name: old-consumer
    version: "1.0.0"
    sha256: "{}"
    requires_dist:
      - "packaging<25.0"
    requires_python: ">=3.12"
  - pypi: {pypi_base}/files/steady_py-1.0.0-py3-none-any.whl
    name: steady-py
    version: "1.0.0"
    sha256: "{}"
    requires_python: ">=3.12"
"#,
        fake_sha256("old_consumer-1.0.0-py3-none-any.whl"),
        fake_sha256("steady_py-1.0.0-py3-none-any.whl"),
    );

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(&base_lock, base_lock_yaml).expect("write base lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");
    let project = tmp.path().join("project.toml");
    fs::write(&project, "[dependencies]\npackaging = \"==26.4\"\n").expect("write project");
    let out_lock = tmp.path().join("project.lock");

    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache"))
        .output()
        .expect("run conda packaging upgrade solve");
    // The conda layer is not a requirement of the PyPI root. The reason names the conda package, and
    // `needed_by` names its request.
    let run = solve_json(
        &base_lock,
        &project,
        &config,
        &tmp.path().join("json").join("project.lock"),
        &tmp.path().join("cache"),
    );
    server.abort();
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    let dropped = &run.doc["dropped"];
    assert_eq!(dropped.as_array().map(Vec::len), Some(1), "{dropped}");
    assert_eq!(
        (&dropped[0]["name"], &dropped[0]["ecosystem"]),
        (&"old-consumer".into(), &"pypi".into()),
        "{dropped}"
    );
    assert_eq!(
        dropped[0]["needed_by"],
        json!([requirement("packaging", "==26.4", "project")]),
        "{dropped}"
    );
    assert!(
        dropped[0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("packaging")),
        "{dropped}"
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "tier 2: dropped unused pypi catalog package(s) from `default` (linux-64): old-consumer"
        ),
        "upgrading conda packaging 24.0 -> 26.4 must re-solve PyPI and drop incompatible old-consumer, stdout: {stdout}"
    );
    let conda_vers = conda_versions_in_lock(&out_lock, "default");
    let pypi_vers = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(
        conda_vers.get("packaging").map(String::as_str),
        Some("26.4")
    );
    assert_eq!(
        pypi_vers.get("steady-py").map(String::as_str),
        Some("1.0.0")
    );
    assert!(
        !pypi_vers.contains_key("old-consumer"),
        "incompatible old-consumer must be dropped: {pypi_vers:?}"
    );
    assert!(
        !pypi_vers.contains_key("packaging"),
        "conda-provided packaging must not be duplicated in PyPI: {pypi_vers:?}"
    );
    assert_eq!(downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_pypi_patch_requires_python_and_encoded_wheel_filename() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());

    // `patch-bound` requires `Python >=3.12.1` (must match solved conda `python 3.12.16`).
    // `local-wheel` has a percent-encoded `+` local version (`2.6.0%2Bcu124`) in its URL.
    let mut routes = BTreeMap::new();
    let patch_whl = "patch_bound-1.0.0-py3-none-any.whl";
    let patch_meta =
        "Metadata-Version: 2.1\nName: patch-bound\nVersion: 1.0.0\nRequires-Python: >=3.12.1\n"
            .as_bytes()
            .to_vec();
    let patch_meta_sha: String =
        rattler_digest::compute_bytes_digest::<rattler_digest::Sha256>(&patch_meta)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    routes.insert(
        format!("/files/{patch_whl}.metadata"),
        (200, "text/plain; charset=utf-8".to_string(), patch_meta),
    );
    routes.insert(
        "/simple/patch-bound/".to_string(),
        (
            200,
            "application/vnd.pypi.simple.v1+json".to_string(),
            serde_json::to_vec(&json!({
                "meta": { "api-version": "1.1" },
                "name": "patch-bound",
                "files": [{
                    "filename": patch_whl,
                    "url": format!("/files/{patch_whl}"),
                    "hashes": { "sha256": fake_sha256(patch_whl) },
                    "requires-python": ">=3.12.1",
                    "core-metadata": { "sha256": patch_meta_sha }
                }]
            }))
            .expect("serialize patch-bound"),
        ),
    );

    let local_whl_name = "local_wheel-2.6.0+cu124-cp312-cp312-manylinux_2_28_x86_64.whl";
    let local_whl_encoded = "local_wheel-2.6.0%2Bcu124-cp312-cp312-manylinux_2_28_x86_64.whl";
    let local_meta = wheel_metadata("local-wheel", "2.6.0+cu124", &[]).into_bytes();
    let local_meta_sha: String =
        rattler_digest::compute_bytes_digest::<rattler_digest::Sha256>(&local_meta)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    routes.insert(
        format!("/files/{local_whl_encoded}.metadata"),
        (200, "text/plain; charset=utf-8".to_string(), local_meta),
    );
    routes.insert(
        "/simple/local-wheel/".to_string(),
        (
            200,
            "application/vnd.pypi.simple.v1+json".to_string(),
            serde_json::to_vec(&json!({
                "meta": { "api-version": "1.1" },
                "name": "local-wheel",
                "files": [{
                    "filename": local_whl_name,
                    "url": format!("/files/{local_whl_encoded}"),
                    "hashes": { "sha256": fake_sha256(local_whl_name) },
                    "requires-python": ">=3.12",
                    "core-metadata": { "sha256": local_meta_sha }
                }]
            }))
            .expect("serialize local-wheel"),
        ),
    );

    let (pypi_addr, downloads, server) = start_mock_http_server(routes).await;
    let pypi_base = format!("http://{pypi_addr}");
    let pypi_index = format!("{pypi_base}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - pypi: {pypi_base}/files/{local_whl_encoded}
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {pypi_base}/files/{local_whl_encoded}
    name: local-wheel
    version: "2.6.0+cu124"
    sha256: "{}"
    requires_python: ">=3.12"
"#,
            fake_sha256(local_whl_name)
        ),
    )
    .expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{pypi_index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");

    let project = tmp.path().join("project.toml");
    fs::write(&project, "[pypi-dependencies]\npatch-bound = \">=1.0\"\n").expect("write project");
    let out_lock = tmp.path().join("project.lock");

    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache"))
        .output()
        .expect("run patch-bound + encoded wheel solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "expected python 3.12.16 to satisfy >=3.12.1 and %2B wheel URL to parse; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(pypi.get("patch-bound").map(String::as_str), Some("1.0.0"));
    assert_eq!(
        pypi.get("local-wheel").map(String::as_str),
        Some("2.6.0+cu124")
    );
    assert_eq!(downloads.load(Ordering::SeqCst), 0);

    // Invalid PyPI distribution filename in `base.lock` fails with EXIT_USAGE (2).
    let bad_dist_lock = tmp.path().join("bad-dist.lock");
    fs::write(
        &bad_dist_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {pypi_index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
        - pypi: {pypi_base}/files/not-a-dist.txt
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - pypi: {pypi_base}/files/not-a-dist.txt
    name: local-wheel
    version: "1.0.0"
    sha256: "{SHA256_A}"
"#
        ),
    )
    .expect("write bad-dist.lock");
    let out_bad_dist = tmp.path().join("out-bad-dist.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&bad_dist_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_bad_dist)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-bad-dist"))
        .output()
        .expect("run bad-dist solve");
    server.abort();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_USAGE)),
        "expected EXIT_USAGE (2) for invalid PyPI filename, stderr: {stderr}"
    );
    assert!(
        stderr.contains("invalid PyPI distribution filename"),
        "expected invalid filename diagnostic, got: {stderr}"
    );
    assert!(
        !out_bad_dist.exists(),
        "failed bad-dist.lock solve must not write output lockfile"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_pypi_index_priority_credentials_markers_and_env_path_collision() {
    let tmp = TempDir::new().expect("tempdir");
    let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());

    // Two mock PEP 503 servers: `index_a` (listed first) serves `shared-pkg 1.0.0` with
    // credentials in its wheel URL; `index_b` (listed second) serves `shared-pkg 2.0.0`.
    // Declared priority requires `index_a` (`1.0.0`) to win over `index_b` (`2.0.0`).
    let whl_a = "shared_pkg-1.0.0-py3-none-any.whl";
    let meta_a = wheel_metadata("shared-pkg", "1.0.0", &[]).into_bytes();
    let meta_a_sha: String =
        rattler_digest::compute_bytes_digest::<rattler_digest::Sha256>(&meta_a)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    let mut routes_a = BTreeMap::new();
    routes_a.insert(
        format!("/files/{whl_a}.metadata"),
        (200, "text/plain; charset=utf-8".to_string(), meta_a),
    );
    let (addr_a, downloads_a, server_a) = start_mock_http_server(routes_a).await;

    // Spin up a second server for `index_a`'s simple index that returns an absolute URL
    // containing credentials pointing at `addr_a`.
    let mut simple_a_routes = BTreeMap::new();
    simple_a_routes.insert(
        "/simple/shared-pkg/".to_string(),
        (
            200,
            "application/vnd.pypi.simple.v1+json".to_string(),
            serde_json::to_vec(&json!({
                "meta": { "api-version": "1.1" },
                "name": "shared-pkg",
                "files": [{
                    "filename": whl_a,
                    "url": format!("http://whluser:whlsecret@{addr_a}/files/{whl_a}"),
                    "hashes": { "sha256": fake_sha256(whl_a) },
                    "requires-python": ">=3.12",
                    "core-metadata": { "sha256": meta_a_sha }
                }]
            }))
            .expect("serialize index_a shared-pkg"),
        ),
    );
    let (simple_a_addr, _, simple_a_server) = start_mock_http_server(simple_a_routes).await;

    let mut pkgs_b: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
    pkgs_b.insert(
        "shared-pkg",
        vec![PypiWheelEntry {
            filename: "shared_pkg-2.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("shared-pkg", "2.0.0", &[]),
            is_wheel: true,
        }],
    );
    pkgs_b.insert(
        "win-only-pkg",
        vec![PypiWheelEntry {
            filename: "win_only_pkg-1.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("win-only-pkg", "1.0.0", &[]),
            is_wheel: true,
        }],
    );
    let (addr_b, downloads_b, server_b) = start_mock_http_server(build_pep503_routes(pkgs_b)).await;

    let index_a = format!("http://idxuser:idxsecret@{simple_a_addr}/simple");
    let index_b = format!("http://{addr_b}/simple");
    let cf = cf_url.trim_end_matches('/');

    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        format!(
            r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - http://{simple_a_addr}/simple
      - {index_b}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
"#
        ),
    )
    .expect("write base.lock");

    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{index_a}\", \"{index_b}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
        ),
    )
    .expect("write config");

    // 1. Index priority & credential stripping: `index_a` (1.0.0) wins over `index_b` (2.0.0),
    //    and neither index credentials nor wheel URL credentials appear in `project.lock`.
    let project = tmp.path().join("project.toml");
    fs::write(&project, "[pypi-dependencies]\nshared-pkg = \"*\"\n").expect("write project");
    let out_lock = tmp.path().join("project.lock");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&project)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&out_lock)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-prio"))
        .output()
        .expect("run index priority solve");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pypi = pypi_versions_in_lock(&out_lock, "default");
    assert_eq!(
        pypi.get("shared-pkg").map(String::as_str),
        Some("1.0.0"),
        "pypi_indexes[0] (1.0.0) must take priority over pypi_indexes[1] (2.0.0); got: {pypi:?}"
    );
    let rendered = fs::read_to_string(&out_lock).expect("read rendered lock");
    for secret in ["idxuser", "idxsecret", "whluser", "whlsecret"] {
        assert!(
            !rendered.contains(secret),
            "credential fragment {secret:?} leaked into rendered lockfile"
        );
    }

    // 2. Named environment path collision: `--output <dir>/project.lock --envs-dir <dir>` with
    //    `[envs.project]` fails with EXIT_USAGE (2) before writing any lockfile.
    let collide_dir = tmp.path().join("collide");
    fs::create_dir_all(&collide_dir).expect("create collide dir");
    let collide_out = collide_dir.join("project.lock");
    let collide_proj = tmp.path().join("project-collide.toml");
    fs::write(&collide_proj, "[envs.project]\n").expect("write collide project");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(&base_lock)
        .args(["--project"])
        .arg(&collide_proj)
        .args(["--config"])
        .arg(&config)
        .args(["--output"])
        .arg(&collide_out)
        .args(["--envs-dir"])
        .arg(&collide_dir)
        .args(["--cache-dir"])
        .arg(tmp.path().join("cache-collide"))
        .output()
        .expect("run env collision solve");
    let collide_stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_USAGE)),
        "colliding named env path must exit 2, stderr: {collide_stderr}"
    );
    assert!(
        collide_stderr.contains("project") && collide_stderr.contains("collides"),
        "collision stderr must name the colliding environment, got: {collide_stderr}"
    );
    assert!(
        !collide_out.exists(),
        "colliding solve must not write project.lock"
    );

    // 3. Programmatic marker preservation: a Windows-only requirement passed through `SolveRequest`
    //    must not be installed on `linux-64`.
    let parsed_cfg = inflexa_pkg::config::ChannelConfig::from_file(&config).expect("load config");
    let mut manifest = inflexa_pkg::project::ProjectManifest::default();
    manifest.default_pypi.push(
        "shared-pkg>=1.0"
            .parse::<pep508_rs::Requirement>()
            .expect("parse shared-pkg req"),
    );
    manifest.default_pypi.push(
        "win-only-pkg>=1.0 ; sys_platform == 'win32'"
            .parse::<pep508_rs::Requirement>()
            .expect("parse win-only req"),
    );
    let marker_out = tmp.path().join("marker.lock");
    inflexa_pkg::solve::solve_project(inflexa_pkg::solve::SolveRequest {
        base_lock_path: base_lock.clone(),
        output_lock_path: marker_out.clone(),
        envs_dir: tmp.path().join("marker-envs"),
        config: parsed_cfg,
        manifest,
        platforms: None,
        cache_dir: Some(tmp.path().join("cache-marker")),
        installed: inflexa_pkg::solve::InstalledProject::default(),
        solves_for_holders: inflexa_pkg::solve::MAX_SOLVES_FOR_HOLDERS,
        reports_older_of: None,
        searches_for_newer: 0,
        for_conda: std::collections::BTreeSet::new(),
    })
    .await
    .expect("marker solve must succeed");
    let marker_pypi = pypi_versions_in_lock(&marker_out, "default");
    assert_eq!(
        marker_pypi.get("shared-pkg").map(String::as_str),
        Some("1.0.0")
    );
    assert!(
        !marker_pypi.contains_key("win-only-pkg"),
        "win32-marked requirement must not be installed on linux-64: {marker_pypi:?}"
    );

    server_a.abort();
    simple_a_server.abort();
    server_b.abort();
    assert_eq!(downloads_a.load(Ordering::SeqCst), 0);
    assert_eq!(downloads_b.load(Ordering::SeqCst), 0);
}

const SCANPY_NUMPY_FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/pypi-scanpy-numpy"
);

const SCANPY_PLAN: &str = include_str!("fixtures/pypi-scanpy-numpy/project.toml");

const SCANPY_BASE: &[(&str, &str)] = &[
    ("numpy", "2.5.5"),
    ("pandas", "2.3.3"),
    ("contourpy", "1.4.0"),
    ("matplotlib", "3.11.1"),
];

fn fixture_routes() -> RouteMap {
    let root = Path::new(SCANPY_NUMPY_FIXTURE);
    let mut routes = RouteMap::new();
    for entry in fs::read_dir(root.join("simple")).expect("read simple/") {
        let dir = entry.expect("simple/ entry").path();
        if !dir.is_dir() {
            continue;
        }
        let name = dir
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        routes.insert(
            format!("/simple/{name}/"),
            (
                200,
                "application/vnd.pypi.simple.v1+json".to_string(),
                fs::read(dir.join("index.json")).expect("read index.json"),
            ),
        );
    }
    for entry in fs::read_dir(root.join("files")).expect("read files/") {
        let path = entry.expect("files/ entry").path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        routes.insert(
            format!("/files/{name}"),
            (
                200,
                "text/plain; charset=utf-8".to_string(),
                fs::read(&path).expect("read metadata"),
            ),
        );
    }
    routes
}

fn fixture_wheel(name: &str, version: &str) -> (String, String) {
    let index: Value = serde_json::from_slice(
        &fs::read(Path::new(SCANPY_NUMPY_FIXTURE).join(format!("simple/{name}/index.json")))
            .expect("read index.json"),
    )
    .expect("parse index.json");
    let prefix = format!("{}-{version}-", name.replace('-', "_"));
    let file = index["files"]
        .as_array()
        .expect("files")
        .iter()
        .find(|file| {
            file["filename"]
                .as_str()
                .is_some_and(|f| f.starts_with(&prefix))
        })
        .expect("wheel in fixture");
    (
        file["filename"].as_str().expect("filename").to_string(),
        file["hashes"]["sha256"]
            .as_str()
            .expect("sha256")
            .to_string(),
    )
}

struct PypiFixture {
    tmp: TempDir,
    base_lock: std::path::PathBuf,
    config: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    downloads: Arc<AtomicUsize>,
}

impl PypiFixture {
    async fn start(catalog: &[(&str, &str)]) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let (cf_url, bio_url) = setup_local_conda_channels(tmp.path());
        let (addr, downloads, _server) = start_mock_http_server(fixture_routes()).await;
        let files = format!("http://{addr}/files");
        let index = format!("http://{addr}/simple");
        let cf = cf_url.trim_end_matches('/');
        let bio = bio_url.trim_end_matches('/');

        let mut env_lines = String::new();
        let mut pkg_blocks = String::new();
        for &(name, version) in catalog {
            let (filename, sha256) = fixture_wheel(name, version);
            env_lines.push_str(&format!("        - pypi: {files}/{filename}\n"));
            pkg_blocks.push_str(&format!(
                "  - pypi: {files}/{filename}\n    name: {name}\n    version: \"{version}\"\n    sha256: \"{sha256}\"\n"
            ));
        }
        let base_lock = tmp.path().join("pixi.lock");
        fs::write(
            &base_lock,
            format!(
                r#"version: 7
platforms:
  - name: linux-64
    virtual-packages:
      - __unix=0
      - __linux=4.18
      - __glibc=2.28
      - __archspec=0=x86_64
environments:
  default:
    channels:
      - url: {cf}/
    indexes:
      - {index}
    packages:
      linux-64:
        - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
{env_lines}  tools:
    channels:
      - url: {cf}/
      - url: {bio}/
    packages:
      linux-64:
        - conda: {bio}/linux-64/samtools-1.22.1-h0_0.conda
packages:
  - conda: {cf}/linux-64/python-3.12.16-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
  - conda: {bio}/linux-64/samtools-1.22.1-h0_0.conda
    subdir: linux-64
    sha256: "{SHA256_A}"
    md5: "{MD5_A}"
    depends: []
{pkg_blocks}"#
            ),
        )
        .expect("write base.lock");

        let config = tmp.path().join("channels.toml");
        fs::write(
            &config,
            format!(
                "[default]\nconda_channels = [\"{cf_url}\"]\npypi_indexes = [\"{index}\"]\n\n[tools]\nconda_channels = [\"{cf_url}\", \"{bio_url}\"]\n"
            ),
        )
        .expect("write channels.toml");
        let cache_dir = tmp.path().join("cache");
        Self {
            tmp,
            base_lock,
            config,
            cache_dir,
            downloads,
        }
    }

    fn solve(&self, project_toml: &str, output: &Path) -> json::JsonRun {
        let project = self.tmp.path().join("project.toml");
        fs::write(&project, project_toml).expect("write project.toml");
        solve_json(
            &self.base_lock,
            &project,
            &self.config,
            output,
            &self.cache_dir,
        )
    }
}

/// The versions of each PyPI record of `name` in `default`. A map by name would hide a second copy.
fn pypi_copies(lock_path: &Path, name: &str) -> Vec<String> {
    let raw = fs::read_to_string(lock_path).expect("read lockfile");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse lockfile");
    let env = lock.environment("default").expect("default environment");
    let platform = lock.platform("linux-64").expect("linux-64 platform");
    env.pypi_packages(platform)
        .expect("pypi packages")
        .filter(|pkg| pkg.name().as_ref() == name)
        .map(|pkg| pkg.version_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_scanpy_numpy_plan_solves_onto_one_numpy() {
    let fx = PypiFixture::start(SCANPY_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let run = fx.solve(SCANPY_PLAN, &out_lock);

    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "solved", "{}", run.doc);
    assert_eq!(run.doc["dropped"], json!([]), "{}", run.doc);
    assert_eq!(
        moves(&run.doc),
        [move_of(
            "numpy",
            "2.5.5",
            "2.5.2",
            requirement("anndata", "==0.13.2", "project"),
            Some(("anndata", "0.13.5")),
        )],
        "{}",
        run.doc
    );

    // One `numpy` record: one owner of `f2py`.
    for (name, version) in [
        ("numpy", "2.5.2"),
        ("matplotlib", "3.11.1"),
        ("anndata", "0.13.2"),
        ("scanpy", "1.12.6"),
        ("pandas", "2.3.3"),
        ("h5py", "3.16.0"),
        ("contourpy", "1.4.0"),
    ] {
        assert_eq!(pypi_copies(&out_lock, name), [version], "{name}");
    }
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

// The fixture has no extras: uv warns on the unknown extra `lazy`, and solves as without it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_scanpy_numpy_pin_keeps_the_extras_of_the_request() {
    let fx = PypiFixture::start(SCANPY_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let plan = SCANPY_PLAN.replace(
        "anndata = \"==0.13.2\"",
        "anndata = { version = \"==0.13.2\", extras = [\"lazy\"] }",
    );
    let run = fx.solve(&plan, &out_lock);

    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    let moved = run.doc["moved"].as_array().expect("moved");
    assert_eq!(moved.len(), 1, "{}", run.doc);
    assert_eq!(
        (&moved[0]["name"], &moved[0]["needed_by"], &moved[0]["pin"]),
        (
            &json!("numpy"),
            &json!([requirement("anndata", "[lazy]==0.13.2", "project")]),
            &requirement("anndata", "[lazy]==0.13.5", "project"),
        ),
        "{}",
        run.doc
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_scanpy_numpy_pinned_numpy_gives_the_chain() {
    let fx = PypiFixture::start(SCANPY_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let run = fx.solve(&format!("{SCANPY_PLAN}numpy = \"==2.5.5\"\n"), &out_lock);

    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "conflict", "{}", run.doc);
    let conflict = &run.doc["conflict"];
    assert_eq!(conflict["root"]["ecosystem"], "pypi");
    assert_eq!(conflict["solver"], "pubgrub");
    assert_eq!(
        conflict["chain"],
        json!([
            requirement("anndata", "==0.13.2", "project"),
            requirement("numpy", "==2.5.5", "project"),
        ]),
        "{conflict}"
    );
    assert_eq!(conflict["suggestion"], "relax-pin");
    assert!(run.doc.get("stale_lock").is_none(), "{}", run.doc);
    assert!(!out_lock.exists(), "a conflict must not write project.lock");
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_scanpy_numpy_resolve_keeps_no_state_from_the_earlier_lock() {
    let fx = PypiFixture::start(SCANPY_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");

    // The earlier lock differs from the base catalog where the plan leaves a choice.
    let earlier = "[pypi-dependencies]\npandas = \"==2.3.3\"\nmatplotlib = \"==3.11.2\"\n";
    let first = fx.solve(earlier, &out_lock);
    assert_eq!(first.code, i32::from(EXIT_OK), "stderr: {}", first.stderr);
    assert_eq!(pypi_copies(&out_lock, "numpy"), ["2.5.5"]);
    assert_eq!(pypi_copies(&out_lock, "matplotlib"), ["3.11.2"]);
    // The pin of `matplotlib` is the request: its move names the pin and gets no suggestion. The
    // pin of `pandas` equals its base version and moves nothing.
    assert_eq!(
        moves(&first.doc),
        [move_of(
            "matplotlib",
            "3.11.1",
            "3.11.2",
            requirement("matplotlib", "==3.11.2", "project"),
            None,
        )],
        "{}",
        first.doc
    );

    let request = format!("{SCANPY_PLAN}pandas = \"==2.3.3\"\n");
    let resolve = fx.solve(&request, &out_lock);
    assert_eq!(
        resolve.code,
        i32::from(EXIT_OK),
        "stderr: {}",
        resolve.stderr
    );
    assert_eq!(resolve.doc["outcome"], "solved", "{}", resolve.doc);
    assert_eq!(resolve.doc["dropped"], json!([]), "{}", resolve.doc);
    assert_eq!(pypi_copies(&out_lock, "numpy"), ["2.5.2"]);
    assert_eq!(pypi_copies(&out_lock, "matplotlib"), ["3.11.1"]);

    let fresh_lock = fx.tmp.path().join("fresh").join("project.lock");
    let fresh = fx.solve(&request, &fresh_lock);
    assert_eq!(fresh.code, i32::from(EXIT_OK), "stderr: {}", fresh.stderr);
    assert_eq!(
        fs::read_to_string(&out_lock).expect("read re-solved lock"),
        fs::read_to_string(&fresh_lock).expect("read fresh lock"),
        "the re-solve must equal a solve with no earlier lock"
    );
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

const INFLEXA_MDVTOOLS_BASE: &[(&str, &str)] = &[
    ("anndata", "0.13.2"),
    ("contourpy", "1.4.0"),
    ("h5py", "3.16.0"),
    ("matplotlib", "3.11.1"),
    ("numpy", "2.5.2"),
    ("pandas", "2.3.3"),
    ("scanpy", "1.12.6"),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_inflexa_mdvtools_keeps_the_base_anndata() {
    // The second copy of the incident is in the index.
    fixture_wheel("anndata", "0.13.5");
    let fx = PypiFixture::start(INFLEXA_MDVTOOLS_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let run = fx.solve("[pypi-dependencies]\ninflexa-mdvtools = \"*\"\n", &out_lock);

    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "solved", "{}", run.doc);
    assert_eq!(run.doc["dropped"], json!([]), "{}", run.doc);
    assert_eq!(run.doc["moved"], json!([]), "{}", run.doc);

    for &(name, version) in INFLEXA_MDVTOOLS_BASE {
        assert_eq!(pypi_copies(&out_lock, name), [version], "{name}");
    }
    assert_eq!(pypi_copies(&out_lock, "inflexa-mdvtools"), ["1.3.0.post1"]);
    let (wheel, sha256) = fixture_wheel("inflexa-mdvtools", "1.3.0.post1");
    let lock = fs::read_to_string(&out_lock).expect("read lockfile");
    assert!(lock.contains(&wheel), "{lock}");
    assert!(lock.contains(&sha256), "{lock}");
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

/// The fields of each move that the regressions assert, without `reason`, which each move must
/// give for its own package.
fn moves(doc: &Value) -> Vec<Value> {
    doc["moved"]
        .as_array()
        .expect("moved")
        .iter()
        .map(|entry| {
            let name = entry["name"].as_str().expect("name");
            assert!(
                entry["reason"].as_str().is_some_and(|r| r.contains(name)),
                "{entry}"
            );
            assert_eq!(
                (
                    &entry["environment"],
                    &entry["platform"],
                    &entry["ecosystem"]
                ),
                (&json!("default"), &json!("linux-64"), &json!("pypi")),
                "{entry}"
            );
            json!({
                "name": name,
                "from": entry["from"],
                "to": entry["to"],
                "needed_by": entry["needed_by"],
                "suggestion": entry["suggestion"],
                "pin": entry["pin"],
            })
        })
        .collect()
}

fn move_of(name: &str, from: &str, to: &str, needed_by: Value, pin: Option<(&str, &str)>) -> Value {
    json!({
        "name": name,
        "from": from,
        "to": to,
        "needed_by": [needed_by],
        "suggestion": pin.map(|_| "pin-base"),
        "pin": pin.map(|(name, version)| requirement(name, &format!("=={version}"), "project")),
    })
}

const MDVTOOLS_NO_PIN: &str = "[pypi-dependencies]\ninflexa-mdvtools = \"*\"\nmdvtools = \"*\"\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_mdvtools_with_no_pin_keeps_the_base() {
    // The newest `mdvtools` must be a candidate that moves the base.
    fixture_wheel("mdvtools", "1.4.0");
    let fx = PypiFixture::start(INFLEXA_MDVTOOLS_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let run = fx.solve(MDVTOOLS_NO_PIN, &out_lock);

    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "solved", "{}", run.doc);
    assert_eq!(run.doc["dropped"], json!([]), "{}", run.doc);
    for &(name, version) in INFLEXA_MDVTOOLS_BASE {
        assert_eq!(pypi_copies(&out_lock, name), [version], "{name}");
    }
    assert_eq!(pypi_copies(&out_lock, "mdvtools"), ["1.2.4"]);
    assert_eq!(pypi_copies(&out_lock, "inflexa-mdvtools"), ["1.3.0.post1"]);
    assert_eq!(run.doc["moved"], json!([]), "{}", run.doc);
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_mdvtools_pin_reports_each_move() {
    let fx = PypiFixture::start(INFLEXA_MDVTOOLS_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let run = fx.solve(
        "[pypi-dependencies]\ninflexa-mdvtools = \"*\"\nmdvtools = \"==1.4.0\"\n",
        &out_lock,
    );

    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "solved", "{}", run.doc);
    assert_eq!(run.doc["dropped"], json!([]), "{}", run.doc);
    let pin = requirement("mdvtools", "==1.4.0", "project");
    let keep = Some(("mdvtools", "1.2.4"));
    assert_eq!(
        moves(&run.doc),
        [
            move_of("anndata", "0.13.2", "0.12.2", pin.clone(), keep),
            move_of("numpy", "2.5.2", "2.2.6", pin.clone(), keep),
            move_of("pandas", "2.3.3", "2.3.2", pin.clone(), keep),
            move_of("scanpy", "1.12.6", "1.11.4", pin, keep),
        ],
        "{}",
        run.doc
    );
    assert_eq!(pypi_copies(&out_lock, "anndata"), ["0.12.2"]);
    assert!(
        run.stderr.contains(
            "moved pypi base package `anndata` in `default` (linux-64): 0.13.2 -> 0.12.2, needed by mdvtools ==1.4.0; pin `mdvtools ==1.2.4` keeps `anndata` at 0.13.2\n"
        ),
        "{}",
        run.stderr
    );
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

/// Each PyPI record of `default` by name, with its version, location, and hashes.
fn pypi_records_in_lock(lock_path: &Path) -> BTreeMap<String, PypiPackageData> {
    let raw = fs::read_to_string(lock_path).expect("read lockfile");
    let lock = LockFile::from_str_with_base_directory(&raw, None).expect("parse lockfile");
    let env = lock.environment("default").expect("default environment");
    let platform = lock.platform("linux-64").expect("linux-64 platform");
    env.pypi_packages(platform)
        .expect("pypi packages")
        .map(|pkg| (pkg.name().to_string(), pkg.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn regression_mdvtools_resolve_without_mdvtools_changes_nothing_else() {
    let fx = PypiFixture::start(INFLEXA_MDVTOOLS_BASE).await;
    let out_lock = fx.tmp.path().join("project.lock");
    let first = fx.solve(MDVTOOLS_NO_PIN, &out_lock);
    assert_eq!(first.code, i32::from(EXIT_OK), "stderr: {}", first.stderr);
    assert_eq!(pypi_copies(&out_lock, "mdvtools"), ["1.2.4"]);
    let mut earlier = pypi_records_in_lock(&out_lock);
    assert!(earlier.remove("mdvtools").is_some());

    let run = fx.solve("[pypi-dependencies]\ninflexa-mdvtools = \"*\"\n", &out_lock);
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "solved", "{}", run.doc);
    assert_eq!(run.doc["moved"], json!([]), "{}", run.doc);
    assert_eq!(pypi_records_in_lock(&out_lock), earlier);
    assert_eq!(fx.downloads.load(Ordering::SeqCst), 0);
}

/// Scenario: The reason names the package of the platform that fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_reason_names_the_conda_package_of_the_failed_platform() {
    let tmp = TempDir::new().expect("tempdir");
    let forge = tmp.path().join("conda-forge");
    let versions = [("linux-64", "2.0.0"), ("linux-aarch64", "1.0.0")];
    let mut channel = vec![("noarch", vec![])];
    let (mut env, mut packages) = (String::new(), String::new());
    let url = file_channel_url(&forge);
    let url = url.trim_end_matches('/');
    for (subdir, lib) in versions {
        let package = |name, version, depends| CondaPkgSpec {
            name,
            version,
            build: "h0_0",
            subdir,
            depends,
        };
        channel.push((
            subdir,
            vec![
                package("python", "3.12.16", vec![]),
                package("conda-lib", lib, vec!["python"]),
                package("r-user", "1.0.0", vec!["conda-lib"]),
            ],
        ));
        env.push_str(&format!(
            "      {subdir}:\n      - conda: {url}/{subdir}/python-3.12.16-h0_0.conda\n      - conda: {url}/{subdir}/conda-lib-{lib}-h0_0.conda\n      - conda: {url}/{subdir}/r-user-1.0.0-h0_0.conda\n"
        ));
        packages.push_str(&format!(
            "- conda: {url}/{subdir}/python-3.12.16-h0_0.conda\n  subdir: {subdir}\n  sha256: {SHA256_A}\n  md5: {MD5_A}\n- conda: {url}/{subdir}/conda-lib-{lib}-h0_0.conda\n  subdir: {subdir}\n  sha256: {SHA256_A}\n  md5: {MD5_A}\n  depends:\n  - python\n  purls:\n  - pkg:pypi/lib\n- conda: {url}/{subdir}/r-user-1.0.0-h0_0.conda\n  subdir: {subdir}\n  sha256: {SHA256_A}\n  md5: {MD5_A}\n  depends:\n  - conda-lib\n"
        ));
    }
    write_conda_channel(&forge, &channel);
    let wheels = BTreeMap::from([(
        "lib",
        vec![PypiWheelEntry {
            filename: "lib-2.0.0-py3-none-any.whl".to_string(),
            metadata: wheel_metadata("lib", "2.0.0", &[]),
            is_wheel: true,
        }],
    )]);
    let (address, _, server) = start_mock_http_server(build_pep503_routes(wheels)).await;
    let index = format!("http://{address}/simple");
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        format!(
            "version: 7\nplatforms:\n- name: linux-64\n- name: linux-aarch64\nenvironments:\n  default:\n    channels:\n    - url: {url}/\n    indexes:\n    - {index}\n    packages:\n{env}packages:\n{packages}"
        ),
    )
    .expect("write base lock");
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{url}\"]\npypi_indexes = [\"{index}\"]\n\n[tools]\nconda_channels = [\"{url}\"]\n"
        ),
    )
    .expect("write config");
    let project = tmp.path().join("project.toml");
    fs::write(&project, "[pypi-dependencies]\nlib = \">=2\"\n").expect("write project");
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--json", "--base-lock"])
        .arg(&base_lock)
        .arg("--project")
        .arg(&project)
        .arg("--config")
        .arg(&config)
        .arg("--output")
        .arg(tmp.path().join("project.lock"))
        .arg("--cache-dir")
        .arg(tmp.path().join("cache"))
        .output()
        .expect("run solve");
    server.abort();
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_CONFLICT)),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let conflict = &doc["conflict"];
    assert_eq!(conflict["root"]["platform"], "linux-aarch64");
    let reason = conflict["reason"].as_str().expect("reason");
    assert_eq!(
        reason.lines().last(),
        Some(
            "The environment has the conda package `conda-lib` 1.0.0, and no wheel can replace it: `r-user` 1.0.0 requires `conda-lib` and is not a Python package."
        ),
        "{reason}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conflict_names_the_way_out() {
    let tmp = TempDir::new().expect("tempdir");
    let package = |name, version, depends| CondaPkgSpec {
        name,
        version,
        build: "h0_0",
        subdir: "linux-64",
        depends,
    };
    let forge = tmp.path().join("conda-forge");
    write_conda_channel(
        &forge,
        &[
            (
                "linux-64",
                vec![
                    package("python", "3.12.16", vec![]),
                    package("numpy", "2.1.0", vec!["python"]),
                    package("numpy", "2.3.0", vec!["python"]),
                    package("numpy", "2.4.0", vec!["python"]),
                    package("scipy", "1.5.0", vec!["python", "numpy"]),
                    package("scipy", "1.16.0", vec!["python", "numpy <2.4"]),
                    package("shared", "1.0.0", vec![]),
                    package("shared", "2.0.0", vec![]),
                    package("ztool", "1.0.0", vec!["r-base"]),
                    package("ztool", "2.0.0", vec!["shared ==2.0.0"]),
                    package("r-base", "4.5.3", vec![]),
                    package("demo", "1.0.0", vec![]),
                    package("aaa", "1.0.0", vec![]),
                    package("dist", "1.0.0", vec!["python"]),
                    package("dist", "2.0.0", vec!["python"]),
                    package("no-wheel", "1.0.0", vec!["python"]),
                    package("no-python", "1.0.0", vec![]),
                    package("needs-drop", "1.0.0", vec!["python", "shared ==2.0.0"]),
                    package("base-only", "1.0.0", vec!["shared ==1.0.0"]),
                    package("conda-lib", "1.0.0", vec!["python"]),
                    package("conda-lib", "2.0.0", vec!["python"]),
                    package("lib", "2.0.0", vec!["python"]),
                    package("core", "1.0.0", vec![]),
                    package("core", "2.0.0", vec![]),
                    package("old-only", "1.0.0", vec!["core <2.0.0"]),
                    package("r-user", "1.0.0", vec!["numpy", "conda-lib"]),
                ],
            ),
            ("noarch", vec![]),
        ],
    );
    let second = tmp.path().join("second");
    write_conda_channel(
        &second,
        &[
            (
                "linux-64",
                vec![
                    package("demo", "2.0.0", vec![]),
                    package("aaa", "2.0.0", vec![]),
                    package("needs-aaa", "1.0.0", vec!["aaa >=2.0.0", "core <2.0.0"]),
                    package("needs-demo", "1.0.0", vec!["demo >=2.0.0", "core <2.0.0"]),
                ],
            ),
            ("noarch", vec![]),
        ],
    );
    // `dist 2.0.0` of conda gives another Python package than `dist`.
    let index = forge.join("linux-64/repodata.json");
    let mut repodata: Value =
        serde_json::from_str(&fs::read_to_string(&index).expect("read repodata.json"))
            .expect("parse repodata.json");
    repodata["packages.conda"]["dist-2.0.0-h0_0.conda"]["purls"] = json!(["pkg:pypi/other-dist"]);
    fs::write(&index, repodata.to_string()).expect("write repodata.json");
    let bio = tmp.path().join("bioconda");
    write_conda_channel(
        &bio,
        &[
            (
                "linux-64",
                vec![
                    package("seqkit", "2.13.0", vec![]),
                    package("atool", "1.0.0", vec![]),
                    package("atool", "2.0.0", vec!["shared ==1.0.0"]),
                    package("bioconductor-limma", "3.60.0", vec![]),
                    package("pysam", "0.23.0", vec!["python"]),
                    package("tool-with-r", "1.0.0", vec!["r-base"]),
                    package("wrapper", "1.0.0", vec!["pysam"]),
                ],
            ),
            ("noarch", vec![]),
        ],
    );
    let (forge, second, bio) = (
        file_channel_url(&forge),
        file_channel_url(&second),
        file_channel_url(&bio),
    );
    let wheel = |name: &str, version: &str, requires: &[&str]| PypiWheelEntry {
        filename: format!("{name}-{version}-py3-none-any.whl"),
        metadata: wheel_metadata(name, version, requires),
        is_wheel: true,
    };
    let mut wheels = standard_local_pypi_packages();
    wheels.insert(
        "helper",
        vec![wheel("helper", "1.0.0", &[]), wheel("helper", "2.0.0", &[])],
    );
    wheels.insert("oldtool", vec![wheel("oldtool", "1.0.0", &["helper<2"])]);
    for name in ["no-wheel", "no-python", "needs-drop", "only-source"] {
        let source = PypiWheelEntry {
            filename: format!("{name}-1.0.0.tar.gz"),
            metadata: String::new(),
            is_wheel: false,
        };
        wheels.insert(name, vec![source]);
    }
    wheels.insert("scanpy", vec![wheel("scanpy", "1.11.4", &["scipy>=1.8"])]);
    let (pypi, _, server) = start_mock_http_server(build_pep503_routes(wheels)).await;
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!(
            "[default]\nconda_channels = [\"{forge}\", \"{second}\"]\npypi_indexes = [\"http://{pypi}/simple\"]\n\n[tools]\nconda_channels = [\"{forge}\", \"{bio}\"]\n"
        ),
    )
    .expect("write channels.toml");
    let root = forge.trim_end_matches('/');
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        format!(
            r#"version: 6
environments:
  default:
    channels:
    - url: {root}/
    packages:
      linux-64:
      - conda: {root}/linux-64/conda-lib-1.0.0-h0_0.conda
      - conda: {root}/linux-64/dist-1.0.0-h0_0.conda
      - conda: {root}/linux-64/numpy-2.1.0-h0_0.conda
      - conda: {root}/linux-64/python-3.12.16-h0_0.conda
      - conda: {root}/linux-64/base-only-1.0.0-h0_0.conda
      - conda: {root}/linux-64/r-user-1.0.0-h0_0.conda
      - conda: {root}/linux-64/shared-1.0.0-h0_0.conda
packages:
- conda: {root}/linux-64/r-user-1.0.0-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
  depends:
  - numpy
  - conda-lib
- conda: {root}/linux-64/base-only-1.0.0-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
  depends:
  - shared ==1.0.0
- conda: {root}/linux-64/shared-1.0.0-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
- conda: {root}/linux-64/conda-lib-1.0.0-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
  depends:
  - python
  purls:
  - pkg:pypi/lib
- conda: {root}/linux-64/dist-1.0.0-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
  depends:
  - python
- conda: {root}/linux-64/numpy-2.1.0-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
  depends:
  - python
- conda: {root}/linux-64/python-3.12.16-h0_0.conda
  subdir: linux-64
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write base lock");

    struct Case {
        manifest: &'static str,
        chain: &'static [(&'static str, &'static str)],
        /// The hint, and the manifest that obeys it.
        way_out: Option<(&'static str, &'static str)>,
    }
    let case = |manifest, chain, way_out| Case {
        manifest,
        chain,
        way_out,
    };
    let cases = [
        case(
            "[dependencies]\nseqkit = '*'",
            &[("seqkit", "*")],
            Some((
                "`seqkit` solves in `tools`: request it in `[tools.dependencies]`",
                "[tools.dependencies]\nseqkit = '*'",
            )),
        ),
        case(
            "[envs.other.dependencies]\nseqkit = '>=2'",
            &[("seqkit", ">=2")],
            Some((
                "`seqkit >=2` solves in `tools`: request it in `[tools.dependencies]`",
                "[tools.dependencies]\nseqkit = '>=2'",
            )),
        ),
        case(
            "[dependencies]\nseqkit = '*'\n[tools.dependencies]\ncore = '>=2.0'",
            &[("seqkit", "*")],
            Some((
                "`seqkit` solves in `tools`: request it in `[tools.dependencies]`",
                "[tools.dependencies]\ncore = '>=2.0'\nseqkit = '*'",
            )),
        ),
        // The order of the requests selects the versions. As the first request, `atool` gets its
        // newest version, and `ztool` then needs R.
        case(
            "[dependencies]\natool = '*'\n[tools.dependencies]\nztool = '*'",
            &[("atool", "*")],
            None,
        ),
        // As the first request, `numpy` gets 2.4.0, and `scipy` is then too old for `scanpy`.
        case(
            "[dependencies]\nscipy = '*'\n[pypi-dependencies]\nnumpy = '>=2.3'\nscanpy = '*'",
            &[("numpy", ">=2.3")],
            None,
        ),
        case(
            "[dependencies]\nseqkit = '>=99'",
            &[("seqkit", ">=99")],
            None,
        ),
        case(
            "[dependencies]\nbioconductor-limma = '*'",
            &[("bioconductor-limma", "*")],
            None,
        ),
        // Python of `/opt/env` does not see a library of `/opt/tools`.
        case("[dependencies]\npysam = '*'", &[("pysam", "*")], None),
        // A command can use Python of `/opt/tools` through another package.
        case(
            "[dependencies]\nwrapper = '*'",
            &[("wrapper", "*")],
            Some((
                "`wrapper` solves in `tools`: request it in `[tools.dependencies]`",
                "[tools.dependencies]\nwrapper = '*'",
            )),
        ),
        // `tools` refuses each R package.
        case(
            "[dependencies]\ntool-with-r = '*'",
            &[("tool-with-r", "*")],
            None,
        ),
        case(
            "[pypi-dependencies]\nnumpy = '>=2.3'",
            &[("numpy", ">=2.3")],
            Some((
                "the conda package `numpy` gives `numpy`: request `numpy >=2.3` in `[dependencies]`, not from PyPI",
                "[dependencies]\nnumpy = '>=2.3'",
            )),
        ),
        case(
            "[envs.other.pypi-dependencies]\nnumpy = '>=2.3'",
            &[("numpy", ">=2.3")],
            Some((
                "the conda package `numpy` gives `numpy`: request `numpy >=2.3` in `[envs.other.dependencies]`, not from PyPI",
                "[envs.other.dependencies]\nnumpy = '>=2.3'",
            )),
        ),
        case(
            "[envs.'a.b'.pypi-dependencies]\nnumpy = '>=2.3'",
            &[("numpy", ">=2.3")],
            Some((
                "the conda package `numpy` gives `numpy`: request `numpy >=2.3` in `[envs.\"a.b\".dependencies]`, not from PyPI",
                "[envs.\"a.b\".dependencies]\nnumpy = '>=2.3'",
            )),
        ),
        case(
            "[pypi-dependencies]\nnumpy = '>=2.5'",
            &[("numpy", ">=2.5")],
            None,
        ),
        case(
            "[pypi-dependencies]\ndist = '>=2'",
            &[("dist", ">=2")],
            None,
        ),
        case(
            "[pypi-dependencies]\nno-wheel = '*'",
            &[("no-wheel", "*")],
            Some((
                "conda has a Python package `no-wheel`: request `no-wheel` in `[dependencies]`, not from PyPI",
                "[dependencies]\nno-wheel = '*'",
            )),
        ),
        case(
            "[pypi-dependencies]\nno-wheel = '>=2'",
            &[("no-wheel", ">=2")],
            None,
        ),
        // The base has `lib` from `conda-lib`, thus the package `lib` of the channel is not the way out.
        case(
            "[pypi-dependencies]\nlib = '>=2'",
            &[("lib", ">=2")],
            Some((
                "the conda package `conda-lib` gives `lib`: request `conda-lib >=2` in `[dependencies]`, not from PyPI",
                "[dependencies]\nconda-lib = '>=2'",
            )),
        ),
        // `needs-drop` of conda solves only without `base-only` of the base.
        case(
            "[pypi-dependencies]\nneeds-drop = '*'",
            &[("needs-drop", "*")],
            None,
        ),
        // Conda has no extras.
        case(
            "[pypi-dependencies]\nno-wheel = {version = '*', extras = ['more']}",
            &[("no-wheel", "[more]")],
            None,
        ),
        // The conda package has the same name, but it is no Python package.
        case(
            "[pypi-dependencies]\nno-python = '*'",
            &[("no-python", "*")],
            None,
        ),
        case(
            "[pypi-dependencies]\nonly-source = '*'",
            &[("only-source", "*")],
            None,
        ),
        // Conda has 2.4.0, but the project also asks conda for another version.
        case(
            "[dependencies]\nnumpy = '<2.4'\n[pypi-dependencies]\nnumpy = '>=2.3'",
            &[("numpy", ">=2.3")],
            None,
        ),
        case(
            "[dependencies]\ncore = '>=2.0'\nold-only = '==1.0.0'",
            &[("core", ">=2.0"), ("old-only", "==1.0.0")],
            Some((
                "`old-only ==1.0.0` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`",
                "[dependencies]\ncore = '>=2.0'\n[envs.old.dependencies]\nold-only = '==1.0.0'",
            )),
        ),
        case(
            "[dependencies]\ncore = '>=2.0'\nold-only = '>=1.0'",
            &[("core", ">=2.0"), ("old-only", ">=1.0")],
            Some((
                "`core >=2.0` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`",
                "[dependencies]\nold-only = '>=1.0'\n[envs.new.dependencies]\ncore = '>=2.0'",
            )),
        ),
        // The first channel has only an older `demo`, which has no part in the conflict.
        case(
            "[dependencies]\ncore = '>=2.0'\ndemo = '>=2.0'\nold-only = '==1.0.0'",
            &[("core", ">=2.0"), ("old-only", "==1.0.0")],
            Some((
                "`old-only ==1.0.0` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`",
                "[dependencies]\ncore = '>=2.0'\ndemo = '>=2.0'\n[envs.old.dependencies]\nold-only = '==1.0.0'",
            )),
        ),
        // The pin does not solve alone, because the first channel then hides `aaa 2.0.0`.
        case(
            "[dependencies]\naaa = '>=2.0'\ncore = '>=2.0'\nneeds-aaa = '==1.0.0'",
            &[("core", ">=2.0"), ("needs-aaa", "==1.0.0")],
            Some((
                "`core >=2.0` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`",
                "[dependencies]\naaa = '>=2.0'\nneeds-aaa = '==1.0.0'\n[envs.new.dependencies]\ncore = '>=2.0'",
            )),
        ),
        case(
            "[dependencies]\ncore = '>=2.0'\ndemo = '>=2.0'\nneeds-demo = '==1.0.0'",
            &[("core", ">=2.0"), ("needs-demo", "==1.0.0")],
            Some((
                "`core >=2.0` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`",
                "[dependencies]\ndemo = '>=2.0'\nneeds-demo = '==1.0.0'\n[envs.new.dependencies]\ncore = '>=2.0'",
            )),
        ),
        case("[dependencies]\ncore = '>=99'", &[("core", ">=99")], None),
        case(
            "[tools.dependencies]\ncore = '>=2.0'\nold-only = '>=1.0'",
            &[("core", ">=2.0"), ("old-only", ">=1.0")],
            None,
        ),
        case(
            "[pypi-dependencies]\nhelper = '>=2'\noldtool = '*'",
            &[("helper", ">=2"), ("oldtool", "*")],
            Some((
                "`helper >=2` solves alone: request it in an environment of its own, `[envs.<name>.pypi-dependencies]`",
                "[pypi-dependencies]\noldtool = '*'\n[envs.new.pypi-dependencies]\nhelper = '>=2'",
            )),
        ),
        case(
            "[dependencies]\ncore = '>=2.0'\n[pypi-dependencies]\nhelper = '>=2'\noldtool = '*'",
            &[("helper", ">=2"), ("oldtool", "*")],
            Some((
                "`helper >=2` solves alone: request it in an environment of its own, `[envs.<name>.pypi-dependencies]`",
                "[dependencies]\ncore = '>=2.0'\n[pypi-dependencies]\noldtool = '*'\n[envs.new.pypi-dependencies]\nhelper = '>=2'",
            )),
        ),
    ];
    let project = tmp.path().join("project.toml");
    let output = tmp.path().join("project.lock");
    let solve = |manifest: &str| {
        fs::write(&project, manifest).expect("write project.toml");
        solve_json(
            &base_lock,
            &project,
            &config,
            &output,
            &tmp.path().join("cache"),
        )
    };
    let mut wrong = Vec::new();
    for Case {
        manifest,
        chain,
        way_out,
    } in cases
    {
        let run = solve(manifest);
        assert_eq!(
            run.code,
            i32::from(EXIT_CONFLICT),
            "{manifest}: {}",
            run.stderr
        );
        let conflict = &run.doc["conflict"];
        let reason = conflict["reason"].as_str().expect("reason");
        if chain.len() > 1
            && (reason.contains("no candidates were found")
                || chain.iter().any(|(name, _)| !reason.contains(name)))
        {
            wrong.push(format!(
                "{manifest}: a false or incomplete reason: {reason}"
            ));
        }
        let hint = way_out.map(|(hint, _)| hint);
        let chain: Vec<Value> = chain
            .iter()
            .map(|(name, specifier)| requirement(name, specifier, "project"))
            .collect();
        if conflict["hint"] != json!(hint) || conflict["chain"] != json!(chain) {
            wrong.push(format!("{manifest}:\n{conflict:#}"));
        }
        match hint {
            Some(hint) if !run.stderr.ends_with(&format!("\nhint: {hint}\n")) => {
                wrong.push(format!("{manifest}: no hint at the end: {}", run.stderr));
            }
            None if run.stderr.contains("hint:") => {
                wrong.push(format!("{manifest}: a hint: {}", run.stderr));
            }
            Some(_) | None => {}
        }
        if let Some((_, obeyed)) = way_out {
            let run = solve(obeyed);
            if run.code != i32::from(EXIT_OK) {
                wrong.push(format!("{obeyed}: {}", run.stderr));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    // Scenario: The reason names the conda package that holds the version.
    for (manifest, holder) in [
        (
            "numpy = '>=2.5'",
            Some(
                "`numpy` 2.1.0, and no wheel can replace it: `r-user` 1.0.0 requires `numpy` and is not a Python package",
            ),
        ),
        (
            "lib = '>=3'",
            Some(
                "`conda-lib` 1.0.0, and no wheel can replace it: `r-user` 1.0.0 requires `conda-lib` and is not a Python package",
            ),
        ),
        ("only-source = '*'", None),
        // The conda request moves `numpy` away from the version of the base.
        (
            "numpy = '<2.2'\n[dependencies]\nnumpy = '>=2.3'",
            Some("`numpy` 2.4.0, and no wheel can replace it: `numpy` is also a conda request"),
        ),
        // The conda solve fails, and it knows nothing about wheels.
        ("core = '>=99'\n[dependencies]\ncore = '>=99'", None),
        ("numpy = '>=99'\n[dependencies]\nnumpy = '>=99'", None),
    ] {
        let run = solve(&format!("[pypi-dependencies]\n{manifest}"));
        assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{manifest}");
        let reason = run.doc["conflict"]["reason"].as_str().expect("reason");
        let note = reason
            .lines()
            .last()
            .filter(|line| line.contains("The environment has"));
        let expected =
            holder.map(|holder| format!("The environment has the conda package {holder}."));
        assert_eq!(note, expected.as_deref(), "{manifest}: {reason}");
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_failed_query_of_the_explanation_keeps_the_conflict() {
    let tmp = TempDir::new().expect("tempdir");
    let package = |name, version, depends| CondaPkgSpec {
        name,
        version,
        build: "h0_0",
        subdir: "linux-64",
        depends,
    };
    let forge = tmp.path().join("conda-forge");
    write_conda_channel(
        &forge,
        &[
            (
                "linux-64",
                vec![
                    // Only the query of each version of `core` gets to `broken`.
                    package("core", "1.0.0", vec!["broken"]),
                    package("core", "2.0.0", vec![]),
                    package("old-only", "1.0.0", vec!["core <2.0.0"]),
                    package("broken", "1.0.0", vec![]),
                ],
            ),
            ("noarch", vec![]),
        ],
    );
    let index = forge.join("linux-64/repodata.json");
    let mut repodata: Value =
        serde_json::from_str(&fs::read_to_string(&index).expect("read repodata.json"))
            .expect("parse repodata.json");
    repodata["packages.conda"]["broken-1.0.0-h0_0.conda"]["depends"] = json!(7);
    fs::write(&index, repodata.to_string()).expect("write repodata.json");
    let forge = file_channel_url(&forge);
    let config = tmp.path().join("channels.toml");
    fs::write(
        &config,
        format!("[default]\nconda_channels = [\"{forge}\"]\npypi_indexes = [\"https://pypi.org/simple\"]\n\n[tools]\nconda_channels = [\"{forge}\"]\n"),
    )
    .expect("write channels.toml");
    let base_lock = tmp.path().join("pixi.lock");
    fs::write(
        &base_lock,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: {forge}\n    packages:\n      linux-64: []\npackages: []\n"
        ),
    )
    .expect("write base lock");
    let project = tmp.path().join("project.toml");
    let solve = |manifest: &str| {
        fs::write(&project, manifest).expect("write project.toml");
        solve_json(
            &base_lock,
            &project,
            &config,
            &tmp.path().join("project.lock"),
            &tmp.path().join("cache"),
        )
    };
    let broken = solve("[dependencies]\nbroken = '*'");
    assert_eq!(broken.code, i32::from(EXIT_NETWORK), "{}", broken.stderr);

    let run = solve("[dependencies]\ncore = '>=2.0'\nold-only = '==1.0.0'");
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
    assert_eq!(run.doc["outcome"], "conflict", "{}", run.doc);
    let conflict = &run.doc["conflict"];
    assert_eq!(
        conflict["chain"],
        json!([
            requirement("core", ">=2.0", "project"),
            requirement("old-only", "==1.0.0", "project")
        ]),
        "{conflict}"
    );
    let reason = conflict["reason"].as_str().expect("reason");
    assert!(
        reason.contains("the chain has each request of the project and is not minimal"),
        "{reason}"
    );
    // `old-only` alone needs the broken index entry, and `core` does not.
    assert_eq!(
        conflict["hint"],
        "`core >=2.0` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`"
    );
}

/// A project with a base lock, a conda channel, and a package index of its own.
struct LocalProject {
    tmp: TempDir,
    server: tokio::task::JoinHandle<()>,
}

/// `(name, version, build, depends)`.
type CondaRow = (&'static str, &'static str, &'static str, Vec<&'static str>);
/// `(name, version, requires_dist)`.
type WheelRow<'a> = (&'a str, &'a str, &'a [&'a str]);

impl LocalProject {
    /// `edit` changes the repodata of the channel. The base has `conda` and `wheels`, which are names
    /// and versions of the channel and of the index.
    async fn new(
        channel: &[CondaRow],
        index: &[WheelRow<'_>],
        base_conda: &[(&str, &str, &str)],
        base_wheels: &[(&str, &str)],
        edit: impl FnOnce(&mut Value),
    ) -> Self {
        Self::with_index(channel, index, base_conda, base_wheels, edit, |_| {}).await
    }

    /// `edit_index` changes the answers of the index.
    async fn with_index(
        channel: &[CondaRow],
        index: &[WheelRow<'_>],
        base_conda: &[(&str, &str, &str)],
        base_wheels: &[(&str, &str)],
        edit: impl FnOnce(&mut Value),
        edit_index: impl FnOnce(&mut RouteMap),
    ) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let forge = tmp.path().join("conda-forge");
        let packages = channel
            .iter()
            .map(|(name, version, build, depends)| CondaPkgSpec {
                name,
                version,
                build,
                subdir: "linux-64",
                depends: depends.clone(),
            })
            .collect();
        write_conda_channel(&forge, &[("linux-64", packages), ("noarch", vec![])]);
        let repodata_path = forge.join("linux-64/repodata.json");
        let mut repodata: Value =
            serde_json::from_str(&fs::read_to_string(&repodata_path).expect("read repodata.json"))
                .expect("parse repodata.json");
        let records = repodata["packages.conda"].as_object_mut();
        for (file, record) in records.expect("records") {
            // The solver knows an archive of the base in a channel by its digest.
            record["sha256"] = json!(fake_sha256(file));
        }
        edit(&mut repodata);
        fs::write(&repodata_path, repodata.to_string()).expect("write repodata.json");

        let mut wheels: BTreeMap<&str, Vec<PypiWheelEntry>> = BTreeMap::new();
        for (name, version, requires) in index {
            wheels.entry(name).or_default().push(PypiWheelEntry {
                filename: format!("{}-{version}-py3-none-any.whl", name.replace('-', "_")),
                metadata: wheel_metadata(name, version, requires),
                is_wheel: true,
            });
        }
        let mut routes = build_pep503_routes(wheels);
        edit_index(&mut routes);
        let (pypi, _, server) = start_mock_http_server(routes).await;
        let forge = file_channel_url(&forge);
        fs::write(
            tmp.path().join("channels.toml"),
            format!(
                "[default]\nconda_channels = [\"{forge}\"]\npypi_indexes = [\"http://{pypi}/simple\"]\n\n[tools]\nconda_channels = [\"{forge}\"]\n"
            ),
        )
        .expect("write channels.toml");

        let mut lock = format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: {forge}\n    indexes:\n    - http://{pypi}/simple\n    packages:\n      linux-64:\n"
        );
        let mut packages = String::from("packages:\n");
        for (name, version, build) in base_conda {
            let file = format!("{name}-{version}-{build}.conda");
            let record = &repodata["packages.conda"][&file];
            let depends = &record["depends"];
            assert!(depends.is_array(), "the channel has no {file}");
            lock.push_str(&format!("      - conda: {forge}linux-64/{file}\n"));
            packages.push_str(&format!(
                "- conda: {forge}linux-64/{file}\n  subdir: linux-64\n  sha256: {}\n  depends: {depends}\n",
                fake_sha256(&file)
            ));
            for field in ["constrains", "purls"] {
                if record[field].is_array() {
                    packages.push_str(&format!("  {field}: {}\n", record[field]));
                }
            }
        }
        for (name, version) in base_wheels {
            let file = format!("{}-{version}-py3-none-any.whl", name.replace('-', "_"));
            let url = format!("http://{pypi}/files/{file}");
            lock.push_str(&format!("      - pypi: {url}\n"));
            let row = index.iter().find(|row| (row.0, row.1) == (*name, *version));
            let requires = json!(row.expect("a wheel of the index").2);
            packages.push_str(&format!(
                "- pypi: {url}\n  name: {name}\n  version: '{version}'\n  sha256: {}\n  requires_dist: {requires}\n  requires_python: '>=3.12'\n",
                fake_sha256(&file)
            ));
        }
        fs::write(tmp.path().join("pixi.lock"), lock + &packages).expect("write base lock");
        Self { tmp, server }
    }

    fn solve(&self, manifest: &str) -> json::JsonRun {
        let path = |name: &str| self.tmp.path().join(name);
        fs::write(path("project.toml"), manifest).expect("write project.toml");
        solve_json(
            &path("pixi.lock"),
            &path("project.toml"),
            &path("channels.toml"),
            &self.lock(),
            &path("cache"),
        )
    }

    fn lock(&self) -> std::path::PathBuf {
        self.tmp.path().join("project.lock")
    }
}

impl Drop for LocalProject {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Packages of Python code only.
fn noarch(names: &[&str]) -> impl FnOnce(&mut Value) {
    move |repodata| {
        let records = repodata["packages.conda"].as_object_mut();
        for record in records.expect("records").values_mut() {
            if names.iter().any(|name| record["name"] == *name) {
                record["subdir"] = json!("noarch");
            }
        }
    }
}

/// As `snakemake-minimal` with `docutils` and `sphinx`: the base has the wheels `docs` and `book`, which
/// needs `docs <23`. The channel has `docs` in two versions.
async fn project_with_wheels(more: &[CondaRow], index: &[WheelRow<'_>]) -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("python", "3.13.0", "h0_0", vec![]),
        ("docs", "22.4", "h0_0", vec!["python"]),
        ("docs", "23.2", "h0_0", vec!["python"]),
    ];
    let wheels: [WheelRow; 4] = [
        ("docs", "22.4", &[]),
        ("docs", "23.2", &[]),
        ("book", "9.1", &["docs<23"]),
        ("book", "3.5", &[]),
    ];
    LocalProject::new(
        &[&channel, more].concat(),
        &[&wheels, index].concat(),
        &[("python", "3.12.16", "h0_0")],
        &[("docs", "22.4"), ("book", "9.1")],
        noarch(&["docs", "book"]),
    )
    .await
}

/// The packages of `default`: of conda, and of PyPI.
fn locked_in_default(project: &LocalProject) -> [BTreeMap<String, String>; 2] {
    let lock = project.lock();
    [
        conda_versions_in_lock(&lock, "default"),
        pypi_versions_in_lock(&lock, "default"),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_uses_a_wheel_of_the_base() {
    for depends in ["docs", "docs >=20", "docs 22.*", "docs >=20,<23.0a0"] {
        let snake = ("snake", "1.0", "h0_0", vec!["python", depends]);
        let project = project_with_wheels(&[snake], &[]).await;
        for (place, environment) in [("", "default"), ("envs.x.", "x")] {
            let run = project.solve(&format!("[{place}dependencies]\nsnake = '*'"));
            assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
            assert_eq!(run.doc["moved"], json!([]), "{depends}");
            let lock = match environment {
                "default" => project.lock(),
                _ => project.tmp.path().join("envs/x.lock"),
            };
            let conda = conda_versions_in_lock(&lock, environment);
            assert_eq!(names(&conda), ["python", "snake"], "{depends}");
            let pypi = pypi_versions_in_lock(&lock, environment);
            assert_eq!([&pypi["docs"], &pypi["book"]], ["22.4", "9.1"]);
        }
    }
}

/// As `stopit`, which needs `setuptools <82`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_excludes_a_wheel_of_the_base() {
    let snake = ("snake", "1.0", "h0_0", vec!["python", "docs >=23"]);
    let project = project_with_wheels(&[snake], &[]).await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "moved"), ["book", "docs"]);
    let docs = entry(&run.doc, "moved", "docs");
    assert_eq!([&docs["from"], &docs["to"]], ["22.4", "23.2"]);
    assert_eq!(
        [&docs["ecosystem"], &docs["to_ecosystem"]],
        ["pypi", "conda"]
    );
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(conda["docs"], "23.2");
    assert!(!pypi.contains_key("docs"));
}

/// As `igraph` and `symengine`: conda has a library of this name, which is not the package of the wheel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_library_has_the_name_of_a_wheel_of_the_base() {
    for base in [&[][..], &[("graph", "0.9", "h0_0")]] {
        let project = LocalProject::new(
            &[
                ("python", "3.12.16", "h0_0", vec![]),
                ("graph", "1.0", "h0_0", vec![]),
                ("graph", "0.10", "h0_0", vec![]),
                ("graph", "0.9", "h0_0", vec![]),
                ("snake", "1.0", "h0_0", vec!["python", "graph"]),
            ],
            &[("graph", "0.10", &[])],
            &[&[("python", "3.12.16", "h0_0")], base].concat(),
            &[("graph", "0.10")],
            |_| {},
        )
        .await;
        let run = project.solve("[dependencies]\nsnake = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        assert_eq!(run.doc["moved"], json!([]), "{base:?}");
        let [conda, pypi] = locked_in_default(&project);
        let library = if base.is_empty() { "1.0" } else { "0.9" };
        assert_eq!([&conda["graph"], &pypi["graph"]], [library, "0.10"]);
    }
}

/// As `bioservices`, whose newest version excludes the wheel `setuptools`, and whose older one permits it
/// and does not load.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_wheel_of_the_base_costs_a_request_its_newest_version() {
    let more = [
        ("snake", "1.0", "h0_0", vec!["python", "docs"]),
        ("snake", "2.0", "h0_0", vec!["python", "docs >=23"]),
    ];
    let project = project_with_wheels(&more, &[]).await;
    for (place, environment) in [("", "default"), ("envs.x.", "x")] {
        for version in ["*", ">=1.0"] {
            let run = project.solve(&format!("[{place}dependencies]\nsnake = '{version}'"));
            assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
            assert_eq!(names_of(&run.doc, "moved"), ["book", "docs"]);
            assert_eq!(run.doc["older"], json!([]));
            let docs = entry(&run.doc, "moved", "docs");
            assert_eq!(docs["environment"], environment);
            assert_eq!([&docs["from"], &docs["to"]], ["22.4", "23.2"]);
        }
    }
    let run = project.solve("[dependencies]\nsnake = '<2'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(run.doc["moved"], json!([]));
}

/// The wheel is not why the request is older than the newest version.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_another_package_holds_the_request_down() {
    let more = [
        ("snake", "1.0", "h0_0", vec!["python", "docs"]),
        ("snake", "2.0", "h0_0", vec!["python", "docs", "absent"]),
    ];
    let project = project_with_wheels(&more, &[]).await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(run.doc["moved"], json!([]));
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!([&conda["snake"], &pypi["docs"]], ["1.0", "22.4"]);
    let snake = entry(&run.doc, "older", "snake");
    assert_eq!([&snake["version"], &snake["newest"]], ["1.0", "2.0"]);
    assert!(snake["because"].is_null());
}

/// The trial of the request knows no wheel, and its version is also the one of the result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_trial_of_a_newer_version_has_no_wheel() {
    let more = [
        ("python", "3.12.17", "h0_0", vec![]),
        ("snake", "1.0", "h0_0", vec!["python", "docs"]),
        (
            "snake",
            "2.0",
            "h0_0",
            vec!["python >=3.12.17,<3.13", "docs"],
        ),
    ];
    let project = project_with_wheels(&more, &[]).await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let request = &entry(&run.doc, "older", "snake")["request"];
    assert_eq!(*request, requirement("snake", ">=2.0", "project"));
    let run = project.solve("[dependencies]\nsnake = '>=2.0'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!([&conda["snake"], &pypi["docs"]], ["2.0", "22.4"]);
}

/// A program does not find a wheel, and a build of conda names its libraries.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_package_needs_the_conda_package_itself() {
    for (depends, needs) in [
        (vec!["docs"], "no Python"),
        (vec!["python", "docs * h0_*"], "a build"),
    ] {
        let snake = ("snake", "1.0", "h0_0", depends);
        let other = ("other", "1.0", "h0_0", vec!["python", "docs"]);
        let project = project_with_wheels(&[snake, other], &[]).await;
        let run = project.solve("[dependencies]\nsnake = '*'\nother = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let [conda, pypi] = locked_in_default(&project);
        assert_eq!(conda["docs"], "23.2", "{needs}");
        assert!(!pypi.contains_key("docs"), "{needs}");
        // `other` alone can use the wheel.
        let docs = entry(&run.doc, "moved", "docs");
        let snake = json!([requirement("snake", "*", "project")]);
        assert_eq!(docs["needed_by"], snake, "{needs}");
    }
}

/// `dask` and `dask-core` give one Python package.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_another_conda_package_gives_the_wheel_of_the_base() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("dask-core", "2026.3.0", "h0_0", vec!["python"]),
            ("dask", "2026.3.0", "h0_0", vec!["python", "dask-core"]),
            (
                "snake",
                "1.0",
                "h0_0",
                vec!["python", "dask", "dask-core * h0_*"],
            ),
        ],
        &[("dask", "2026.3.0", &[])],
        &[("python", "3.12.16", "h0_0")],
        &[("dask", "2026.3.0")],
        noarch(&["dask", "dask-core"]),
    )
    .await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(names(&conda), ["dask", "dask-core", "python", "snake"]);
    assert!(pypi.is_empty(), "{pypi:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_gives_more_than_the_wheel() {
    for more in [&[][..], &["pkg:pypi/extra"]] {
        let project = LocalProject::new(
            &[
                ("python", "3.12.16", "h0_0", vec![]),
                ("docs", "22.4", "h0_0", vec!["python"]),
                ("snake", "1.0", "h0_0", vec!["python", "docs"]),
            ],
            &[("docs", "22.4", &[])],
            &[("python", "3.12.16", "h0_0")],
            &[("docs", "22.4")],
            |repodata| {
                noarch(&["docs"])(repodata);
                let names = [&["pkg:pypi/docs"][..], more].concat();
                repodata["packages.conda"]["docs-22.4-h0_0.conda"]["purls"] = json!(names);
            },
        )
        .await;
        let run = project.solve("[dependencies]\nsnake = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let [conda, pypi] = locked_in_default(&project);
        assert_eq!(conda.contains_key("docs"), !more.is_empty());
        assert_eq!(pypi.contains_key("docs"), more.is_empty());
    }
}

/// A later removal finds the wheel of a conda package only through the list of the names, and the list does
/// not know this package.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_list_of_names_does_not_know_the_conda_package() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("docs-of-conda", "22.4", "h0_0", vec!["python"]),
            ("snake", "1.0", "h0_0", vec!["python", "docs-of-conda"]),
        ],
        &[("docs", "22.4", &[])],
        &[("python", "3.12.16", "h0_0")],
        &[("docs", "22.4")],
        |repodata| {
            noarch(&["docs-of-conda"])(repodata);
            repodata["packages.conda"]["docs-of-conda-22.4-h0_0.conda"]["purls"] =
                json!(["pkg:pypi/docs"]);
        },
    )
    .await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(names(&conda), ["docs-of-conda", "python", "snake"]);
    assert!(pypi.is_empty(), "{pypi:?}");
}

/// The conda package `book` needs a build of `docs`, and it leaves for its wheel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_that_leaves_needs_nothing() {
    let book = ("book", "9.2", "h0_0", vec!["python", "docs * h0_*"]);
    let snake = ("snake", "1.0", "h0_0", vec!["python", "docs", "book"]);
    let project = project_with_wheels(&[book, snake], &[]).await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(names(&conda), ["python", "snake"]);
    assert_eq!([&pypi["docs"], &pypi["book"]], ["22.4", "9.1"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_one_wheel_stays_and_another_one_leaves() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("tools", "84.2", "h0_0", vec!["python"]),
            ("book", "9.2", "h0_0", vec!["python"]),
            ("snake", "1.0", "h0_0", vec!["python", "tools", "book"]),
            ("snake", "2.0", "h0_0", vec!["python", "tools >=84", "book"]),
        ],
        &[("tools", "81.0", &[]), ("book", "9.1", &[])],
        &[("python", "3.12.16", "h0_0")],
        &[("tools", "81.0"), ("book", "9.1")],
        noarch(&["tools", "book"]),
    )
    .await;
    for requests in ["snake = '*'", "snake = '<2'\ntools = '*'"] {
        let run = project.solve(&format!("[dependencies]\n{requests}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let [conda, pypi] = locked_in_default(&project);
        assert_eq!(names(&conda), ["python", "snake", "tools"], "{requests}");
        assert_eq!(names(&pypi), ["book"], "{requests}");
    }
}

/// A PyPI request moves the wheel only in the limits of `snake`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_pypi_request_obeys_the_users_of_a_wheel() {
    let index: [WheelRow; 3] = [
        ("docs", "22.6", &[]),
        ("docs", "22.8", &[]),
        ("tool", "1.0", &["docs!=22.4"]),
    ];
    let more = [
        ("snake", "1.0", "h0_0", vec!["python", "docs >=20,<22.7"]),
        ("docs", "22.6", "h0_0", vec!["python"]),
    ];
    let project = project_with_wheels(&more, &index).await;
    let run = project.solve("[dependencies]\nsnake = '*'\n[pypi-dependencies]\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(names(&conda), ["python", "snake"]);
    assert_eq!([&pypi["docs"], &pypi["book"]], ["22.6", "9.1"]);
    assert_eq!(run.doc["dropped"], json!([]));
    assert_eq!(names_of(&run.doc, "moved"), ["docs"]);
}

/// Only conda has the version that the two requests need. Without the wheel the project solves, as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_only_the_conda_package_solves_with_a_pypi_request() {
    let snake = ("snake", "1.0", "h0_0", vec!["python", "docs"]);
    let newest = ("docs", "24.0", "h0_0", vec!["python"]);
    let index: [WheelRow; 1] = [("tool", "1.0", &["docs>=24"])];
    let project = project_with_wheels(&[snake, newest], &index).await;
    let run = project.solve("[dependencies]\nsnake = '*'\n[pypi-dependencies]\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(conda["docs"], "24.0");
    assert_eq!(pypi["tool"], "1.0");
}

/// A wheel is for the Python of the base.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_moves_python_and_a_wheel_has_a_conda_user() {
    let snake = ("snake", "1.0", "h0_0", vec!["python", "docs"]);
    let project = project_with_wheels(&[snake], &[]).await;
    let run = project.solve("[dependencies]\nsnake = '*'\npython = '3.13.*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(conda["docs"], "23.2");
    assert_eq!(names(&pypi), ["book"]);
}

/// As `pyramid`, whose newest version knows that it cannot use the wheel `setuptools`, and whose older one
/// permits it and does not load. The wheel `book` stays, because each wheel is judged alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_wheel_is_too_new_for_a_package() {
    for limit in [
        "tools <82",
        "tools !=84.2",
        "tools <84.2",
        "tools <=83|>=90",
    ] {
        let project = LocalProject::new(
            &[
                ("python", "3.12.16", "h0_0", vec![]),
                ("tools", "84.2", "h0_0", vec!["python"]),
                ("tools", "81.0", "h0_0", vec!["python"]),
                ("book", "9.2", "h0_0", vec!["python"]),
                ("web", "2.1", "h0_0", vec!["python", limit]),
                ("web", "2.0", "h0_0", vec!["python", "tools"]),
                ("snake", "1.0", "h0_0", vec!["python", "web", "book"]),
            ],
            &[("tools", "84.2", &[]), ("book", "9.1", &[])],
            &[("python", "3.12.16", "h0_0")],
            &[("tools", "84.2"), ("book", "9.1")],
            noarch(&["tools", "book"]),
        )
        .await;
        let run = project.solve("[dependencies]\nsnake = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let [conda, pypi] = locked_in_default(&project);
        assert_eq!([&conda["web"], &conda["tools"]], ["2.1", "81.0"], "{limit}");
        assert_eq!(names(&pypi), ["book"], "{limit}");
        assert_eq!(pypi["book"], "9.1");
        assert_eq!(names_of(&run.doc, "moved"), ["tools"], "{limit}");
        assert_eq!(run.doc["older"], json!([]), "{limit}");
    }
}

/// As `boto3`, whose newest version needs a newer `botocore` than the wheel of the base. Nobody requested
/// it, thus the base stays, and the result names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_wheel_is_too_old_for_a_package_without_a_request() {
    let more = [
        ("boto", "2.0", "h0_0", vec!["python", "docs >=23"]),
        ("boto", "1.0", "h0_0", vec!["python", "docs"]),
        ("snake", "1.0", "h0_0", vec!["python", "boto"]),
    ];
    let project = project_with_wheels(&more, &[]).await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(run.doc["moved"], json!([]));
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!([&conda["boto"], &pypi["docs"]], ["1.0", "22.4"]);
    let because = json!({ "name": "docs", "version": "22.4" });
    let boto = json!([{
        "name": "boto",
        "version": "1.0",
        "newest": "2.0",
        "ecosystem": "conda",
        "environment": "default",
        "platform": "linux-64",
        "request": null,
        "searched": false,
        "hint": null,
        "because": [because],
    }]);
    assert_eq!(run.doc["older"], boto);

    // A request for the package comes before the wheel.
    let run = project.solve("[dependencies]\nboto = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, _] = locked_in_default(&project);
    assert_eq!([&conda["boto"], &conda["docs"]], ["2.0", "23.2"]);
}

/// As `rdchiral_cpp`, which is linked to `librdkit` and names only `rdkit`, and `louvain`, which also names
/// the library `igraph`. The wheel has its own copy of the library, in its own version.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_compiled_package_needs_the_library_of_a_conda_package() {
    for (of_docs, of_snake, stays) in [
        ("linux-64", "linux-64", false),
        ("linux-64", "noarch", true),
        ("noarch", "linux-64", true),
    ] {
        let project = LocalProject::new(
            &[
                ("python", "3.12.16", "h0_0", vec![]),
                ("docs", "22.4", "h0_0", vec!["python", "helper"]),
                ("helper", "1.0", "h0_0", vec![]),
                ("snake", "1.0", "h0_0", vec!["python", "docs", "helper"]),
            ],
            &[("docs", "22.4", &[])],
            &[("python", "3.12.16", "h0_0")],
            &[("docs", "22.4")],
            |repodata| {
                repodata["packages.conda"]["docs-22.4-h0_0.conda"]["subdir"] = json!(of_docs);
                repodata["packages.conda"]["snake-1.0-h0_0.conda"]["subdir"] = json!(of_snake);
            },
        )
        .await;
        let run = project.solve("[dependencies]\nsnake = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let [conda, pypi] = locked_in_default(&project);
        let found = [conda, pypi].map(|of| of.contains_key("docs"));
        assert_eq!(found, [!stays, stays], "{of_docs} {of_snake}");
    }
}

/// As `pandas`, which is compiled and limits the version of `pyarrow` with `constrains`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_compiled_package_only_limits_a_conda_package() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("docs", "23.2", "h0_0", vec!["python"]),
            ("frames", "1.0", "h0_0", vec!["python"]),
            ("snake", "1.0", "h0_0", vec!["python", "docs", "frames"]),
        ],
        &[("docs", "22.4", &[])],
        &[("python", "3.12.16", "h0_0")],
        &[("docs", "22.4")],
        |repodata| {
            noarch(&["snake"])(repodata);
            repodata["packages.conda"]["frames-1.0-h0_0.conda"]["constrains"] =
                json!(["docs >=20"]);
        },
    )
    .await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!(names(&conda), ["frames", "python", "snake"]);
    assert_eq!(pypi["docs"], "22.4");
}

/// The conda package `web` comes back for its library, and it excludes the wheel `tools`. Its old release
/// permits the wheel only because nobody knew it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_that_comes_back_excludes_another_wheel() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("helper", "1.0", "h0_0", vec![]),
            ("tools", "84.2", "h0_0", vec!["python"]),
            ("tools", "81.0", "h0_0", vec!["python"]),
            ("book", "9.2", "h0_0", vec!["python"]),
            ("web", "2.1", "h0_0", vec!["python", "helper", "tools <82"]),
            ("web", "2.0", "h0_0", vec!["python", "helper", "tools"]),
            (
                "snake",
                "1.0",
                "h0_0",
                vec!["python", "web", "tools", "book"],
            ),
        ],
        &[
            ("web", "2.1", &[]),
            ("tools", "84.2", &[]),
            ("book", "9.1", &[]),
        ],
        &[("python", "3.12.16", "h0_0")],
        &[("web", "2.1"), ("tools", "84.2"), ("book", "9.1")],
        noarch(&["tools", "book"]),
    )
    .await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!([&conda["web"], &conda["tools"]], ["2.1", "81.0"]);
    assert_eq!(names(&pypi), ["book"]);
}

/// The conda package `web` is newer than the wheel of the base, and the wheel `tools` would put it below.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_wheel_puts_no_package_of_the_base_below_its_version() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("tools", "84.2", "h0_0", vec!["python"]),
            ("web", "2.2", "h0_0", vec!["python", "tools >=84"]),
            ("web", "1.0", "h0_0", vec!["python", "tools"]),
            ("snake", "1.0", "h0_0", vec!["python", "web * h0_*"]),
        ],
        &[("web", "2.1", &[]), ("tools", "81.0", &[])],
        &[("python", "3.12.16", "h0_0")],
        &[("web", "2.1"), ("tools", "81.0")],
        noarch(&["tools"]),
    )
    .await;
    let run = project.solve("[dependencies]\nsnake = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, _] = locked_in_default(&project);
    assert_eq!([&conda["web"], &conda["tools"]], ["2.2", "84.2"]);
}

/// The kept wheel would give the PyPI request a lower version than the solution without it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_kept_wheel_costs_a_pypi_request_its_version() {
    let snake = ("snake", "1.0", "h0_0", vec!["python", "docs"]);
    let index: [WheelRow; 2] = [("tool", "2.0", &["docs>=23"]), ("tool", "1.0", &[])];
    let project = project_with_wheels(&[snake], &index).await;
    let run = project.solve("[dependencies]\nsnake = '*'\n[pypi-dependencies]\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    assert_eq!([&conda["docs"], &pypi["tool"]], ["23.2", "2.0"]);
}

/// The base has the wheel, thus the request keeps it, with a conda package beside it and without one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_pypi_request_names_the_wheel_that_a_conda_package_uses() {
    let snake = ("snake", "1.0", "h0_0", vec!["python", "docs"]);
    let project = project_with_wheels(&[snake], &[]).await;
    for dependencies in ["", "[dependencies]\nsnake = '*'\n"] {
        let run = project.solve(&format!("{dependencies}[pypi-dependencies]\ndocs = '*'"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        assert_eq!(run.doc["moved"], json!([]), "{dependencies}");
        let [conda, pypi] = locked_in_default(&project);
        assert!(!conda.contains_key("docs"), "{dependencies}");
        assert_eq!([&pypi["docs"], &pypi["book"]], ["22.4", "9.1"]);
        assert_eq!(names_of(&run.doc, "older"), ["docs"], "{dependencies}");
        let docs = entry(&run.doc, "older", "docs");
        assert_eq!([&docs["version"], &docs["newest"]], ["22.4", "23.2"]);
        assert!(docs["because"].is_null(), "{docs}");
    }
    // The request moves the wheel, and `snake` uses the new one.
    let run = project.solve("[dependencies]\nsnake = '*'\n[pypi-dependencies]\ndocs = '>=23'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [conda, pypi] = locked_in_default(&project);
    let docs = [conda, pypi].map(|of| of.get("docs").cloned());
    assert_eq!(docs, [None, Some("23.2".to_string())]);
}

/// The index does not give the package list of `docs`. Only the solution with the wheel needs it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_second_solve_has_an_error() {
    for is_down in [false, true] {
        let project = LocalProject::with_index(
            &[
                ("python", "3.12.16", "h0_0", vec![]),
                ("docs", "22.4", "h0_0", vec!["python"]),
                ("snake", "1.0", "h0_0", vec!["python", "docs"]),
            ],
            &[("array", "1.0", &[]), ("docs", "22.4", &[])],
            &[("python", "3.12.16", "h0_0")],
            &[("array", "1.0"), ("docs", "22.4")],
            noarch(&["docs"]),
            |routes| {
                let of_docs = routes.iter_mut().filter(|(path, _)| path.contains("docs"));
                for (_, route) in of_docs.filter(|_| is_down) {
                    route.0 = 403;
                }
            },
        )
        .await;
        let run = project.solve("[dependencies]\nsnake = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let [conda, _] = locked_in_default(&project);
        assert_eq!(conda.contains_key("docs"), is_down);
    }
}

fn names(packages: &BTreeMap<String, String>) -> Vec<&str> {
    packages.keys().map(String::as_str).collect()
}

/// A base with R, the wheels `cvxpy-base`, `msgpack`, and `torch`, and the build `base_build` of
/// `libopenblas`. The channel has the real requirements of `pytorch` of conda-forge.
async fn openblas_project(base_build: &str) -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("libopenblas", "0.3.34", "pthreads_h0_2", vec![]),
        ("libopenblas", "0.3.34", "openmp_h0_2", vec![]),
        (
            "r-base",
            "4.6.2",
            "h0_0",
            vec!["libopenblas >=0.3.34,<1.0a0"],
        ),
        ("msgpack-python", "1.2.4", "py312_0", vec!["python"]),
        (
            "librosa",
            "0.11.0",
            "h0_0",
            vec!["python", "msgpack-python"],
        ),
        ("cvxpy-base", "1.9.4", "h0_0", vec!["python"]),
        ("cvxpy", "1.9.4", "h0_0", vec!["cvxpy-base"]),
        ("libtorch", "2.15.0", "h0_0", vec!["libopenblas"]),
        (
            "pytorch",
            "2.15.0",
            "h0_0",
            vec!["python", "libtorch 2.15.0"],
        ),
        ("timm", "1.0.0", "h0_0", vec!["python", "pytorch"]),
        ("pytorch-cpu", "2.15.0", "h0_0", vec!["pytorch 2.15.0"]),
        ("libtorch", "2.14.0", "h0_0", vec!["libopenblas"]),
        ("torch-legacy", "1.0.0", "h0_0", vec!["libtorch 2.14.0"]),
        ("plumed", "2.9.0", "h0_0", vec!["libopenblas * *openmp*"]),
    ];
    LocalProject::new(
        &channel,
        &[
            ("cvxpy-base", "1.9.4", &[]),
            ("msgpack", "1.2.4", &[]),
            ("torch", "2.15.0", &[]),
        ],
        &[
            ("libopenblas", "0.3.34", base_build),
            ("python", "3.12.16", "h0_0"),
            ("r-base", "4.6.2", "h0_0"),
        ],
        &[
            ("cvxpy-base", "1.9.4"),
            ("msgpack", "1.2.4"),
            ("torch", "2.15.0"),
        ],
        |repodata| {
            noarch(&["librosa"])(repodata);
            repodata["packages.conda"]["libtorch-2.15.0-h0_0.conda"]["constrains"] =
                json!(["libopenblas * openmp_*", "pytorch 2.15.0"]);
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_with_another_python_name_replaces_the_wheel() {
    let project = openblas_project("pthreads_h0_2").await;
    // The row of the conda package `cvxpy-base` has only `cvxpy`, and PyPI has the two names.
    for (requests, python_packages) in [
        ("librosa = '*'", &["cvxpy-base", "msgpack", "torch"][..]),
        (
            "librosa = '*'\nmsgpack-python = '*'",
            &["cvxpy-base", "torch"],
        ),
        ("cvxpy = '*'", &["msgpack", "torch"]),
    ] {
        let run = project.solve(&format!("[dependencies]\n{requests}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let wheels = pypi_versions_in_lock(&project.lock(), "default");
        assert_eq!(names(&wheels), python_packages, "{requests}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_that_changes_openblas_to_openmp_stops() {
    let project = openblas_project("pthreads_h0_2").await;
    let crash = "`libopenblas` of the base has the pthreads build, and the solution has the OpenMP build. With that build, a forked R process (`parallel::mclapply`) crashes after a BLAS call.";
    for (manifest, environment, chain, reason, hint) in [
        (
            "[dependencies]\npytorch = '==2.15.0'",
            "default",
            &[("pytorch", "==2.15.0")][..],
            "\n- `pytorch` needs `libtorch`, which permits only `libopenblas * openmp_*`\nA wheel does not change `libopenblas`. A package of PyPI can replace the one of conda, in `[pypi-dependencies]`, if PyPI has it: `torch` for `pytorch`.",
            None,
        ),
        (
            "[envs.deep.dependencies]\ntimm = '>=1'",
            "deep",
            &[("timm", ">=1")],
            "\n- `timm` needs `pytorch`, which needs `libtorch`, which permits only `libopenblas * openmp_*`\nA wheel does not change `libopenblas`. A package of PyPI can replace the one of conda, in `[envs.deep.pypi-dependencies]`, if PyPI has it: `timm` for `timm`.",
            None,
        ),
        // `librosa` has no part in it.
        (
            "[dependencies]\nlibrosa = '*'\npytorch = '*'\ntimm = '*'",
            "default",
            &[("pytorch", "*")],
            "\n- `pytorch` needs `libtorch`, which permits only `libopenblas * openmp_*`\n- `timm` needs `pytorch`, which needs `libtorch`, which permits only `libopenblas * openmp_*`\nA wheel does not change `libopenblas`. A package of PyPI can replace the one of conda, in `[pypi-dependencies]`, if PyPI has it: `timm` for `timm`, `torch` for `pytorch`.",
            None,
        ),
        // It gives no Python package itself, and it needs Python only through `pytorch`.
        (
            "[dependencies]\npytorch-cpu = '*'",
            "default",
            &[("pytorch-cpu", "*")],
            "\n- `pytorch-cpu` needs `pytorch`, which needs `libtorch`, which permits only `libopenblas * openmp_*`\nA wheel does not change `libopenblas`. A package of PyPI can replace the one of conda, in `[pypi-dependencies]`, if PyPI has it: `torch` for `pytorch`.",
            None,
        ),
        (
            "[dependencies]\nplumed = '*'",
            "default",
            &[("plumed", "*")],
            "\n- `plumed` permits only `libopenblas * *openmp*`",
            Some("`plumed` solves in `tools`: request it in `[tools.dependencies]`"),
        ),
        (
            "[dependencies]\nlibopenblas = '* openmp_*'\nr-base = '*'",
            "default",
            &[],
            "",
            None,
        ),
    ] {
        let run = project.solve(manifest);
        assert_eq!(
            run.code,
            i32::from(EXIT_CONFLICT),
            "{manifest}: {}",
            run.stderr
        );
        let conflict = &run.doc["conflict"];
        let chain: Vec<Value> = chain
            .iter()
            .map(|(name, specifier)| requirement(name, specifier, "project"))
            .collect();
        assert_eq!(conflict["chain"], json!(chain), "{manifest}");
        assert_eq!(conflict["root"]["environment"], environment, "{manifest}");
        assert_eq!(conflict["reason"], format!("{crash}{reason}"), "{manifest}");
        assert_eq!(conflict["hint"], json!(hint), "{manifest}");
        // The newest version of `pytorch` needs the same build, thus `relax-pin` is false.
        let suggestion = (!chain.is_empty()).then_some("replace-or-remove");
        assert_eq!(conflict["suggestion"], json!(suggestion), "{manifest}");
        assert!(!project.lock().exists(), "{manifest}");
    }
    // `pytorch` alone solves with the OpenMP build, thus no hint names it.
    let run = project.solve("[dependencies]\npytorch = '*'\ntorch-legacy = '*'");
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
    assert_eq!(
        run.doc["conflict"]["hint"],
        "`torch-legacy` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`"
    );
    // The way out that the first message names.
    let run = project.solve("[pypi-dependencies]\ntorch = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_base_with_openmp_does_not_stop() {
    let project = openblas_project("openmp_h0_2").await;
    let run = project.solve("[dependencies]\npytorch = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let wheels = pypi_versions_in_lock(&project.lock(), "default");
    assert_eq!(wheels.keys().collect::<Vec<_>>(), ["cvxpy-base", "msgpack"]);
}

/// A base with R 4.6.2, R packages for it, and the wheel `helper`. The conda package of `forecast` needs
/// an older R, as `prophet` of conda-forge does.
async fn r_project() -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("r-base", "4.5.3", "h0_0", vec![]),
        ("r-base", "4.6.2", "h0_0", vec![]),
        ("r-dplyr", "1.0.0", "h0_0", vec!["r-base ==4.6.2"]),
        ("r-zoo", "1.0.0", "h0_0", vec!["r-base ==4.6.2"]),
        (
            "forecast",
            "1.1.0",
            "py312_0",
            vec!["python", "r-base <4.6"],
        ),
        (
            "forecast",
            "1.2.0",
            "py312_0",
            vec!["python", "r-base <4.6"],
        ),
        ("no-wheel", "1.0.0", "h0_0", vec!["python", "r-base <4.6"]),
        (
            "moves-helper",
            "1.0.0",
            "h0_0",
            vec!["python", "r-base <4.6"],
        ),
        ("other", "1.0.0", "h0_0", vec![]),
        // Only the query of each version of `new-only` gets to `broken`.
        ("new-only", "1.0.0", "h0_0", vec!["broken"]),
        ("new-only", "2.0.0", "h0_0", vec!["r-base <4.6"]),
        ("broken", "1.0.0", "h0_0", vec![]),
        // `left` and `right` each solve with R 4.6.2, but not together.
        ("link", "1.0.0", "h0_0", vec!["r-base <4.6"]),
        ("link", "2.0.0", "h0_0", vec!["slot ==2.0.0"]),
        ("slot", "1.0.0", "h0_0", vec![]),
        ("slot", "2.0.0", "h0_0", vec![]),
        ("left", "1.0.0", "h0_0", vec!["link"]),
        ("right", "1.0.0", "h0_0", vec!["slot ==1.0.0"]),
    ];
    LocalProject::new(
        &channel,
        &[
            ("helper", "1.0.0", &["pinned ==1.0"]),
            ("pinned", "1.0", &[]),
            ("pinned", "2.0", &[]),
            ("forecast", "1.1.0", &[]),
            ("forecast", "1.2.0", &[]),
            ("moves-helper", "1.0.0", &["pinned ==2.0"]),
        ],
        &[
            ("python", "3.12.16", "h0_0"),
            ("r-base", "4.6.2", "h0_0"),
            ("r-dplyr", "1.0.0", "h0_0"),
            ("r-zoo", "1.0.0", "h0_0"),
        ],
        &[("helper", "1.0.0"), ("pinned", "1.0")],
        |repodata| {
            repodata["packages.conda"]["broken-1.0.0-h0_0.conda"]["depends"] = json!(7);
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_that_needs_another_r_stops() {
    let project = r_project().await;
    for (manifest, environment, chain, suggestion, hint) in [
        (
            "[dependencies]\nr-base = '<4.6'",
            "default",
            &[("r-base", "<4.6")][..],
            "replace-or-remove",
            None,
        ),
        (
            "[dependencies]\nr-base = '==4.5.3'",
            "default",
            &[("r-base", "==4.5.3")],
            "relax-pin",
            None,
        ),
        (
            "[dependencies]\nforecast = '*'",
            "default",
            &[("forecast", "*")],
            "replace-or-remove",
            Some(
                "PyPI has a package `forecast`: request `forecast` in `[pypi-dependencies]`, not from conda",
            ),
        ),
        (
            "[dependencies]\nforecast = '1.1.*'\nother = '*'",
            "default",
            &[("forecast", "1.1.*")],
            "replace-or-remove",
            Some(
                "PyPI has a package `forecast`: request `forecast ==1.1.*` in `[pypi-dependencies]`, not from conda",
            ),
        ),
        (
            "[envs.fc.dependencies]\nforecast = '*'",
            "fc",
            &[("forecast", "*")],
            "replace-or-remove",
            Some(
                "PyPI has a package `forecast`: request `forecast` in `[envs.fc.pypi-dependencies]`, not from conda",
            ),
        ),
        // PyPI has no such form of the request.
        (
            "[dependencies]\nforecast = '>=1 py312_0'",
            "default",
            &[("forecast", ">=1 py312_0")],
            "replace-or-remove",
            None,
        ),
        (
            "[dependencies]\nno-wheel = '*'",
            "default",
            &[("no-wheel", "*")],
            "replace-or-remove",
            None,
        ),
        (
            "[dependencies]\nleft = '*'\nother = '*'\nright = '*'",
            "default",
            &[("left", "*"), ("right", "*")],
            "named-environment",
            Some(
                "`left` solves alone: request it in an environment of its own, `[envs.<name>.dependencies]`",
            ),
        ),
        // The search for a minimal chain fails.
        (
            "[dependencies]\nnew-only = '>=2'",
            "default",
            &[("new-only", ">=2")],
            "replace-or-remove",
            None,
        ),
        // The wheel needs the drop of `helper`.
        (
            "[dependencies]\nmoves-helper = '*'",
            "default",
            &[("moves-helper", "*")],
            "replace-or-remove",
            None,
        ),
    ] {
        let run = project.solve(manifest);
        assert_eq!(
            run.code,
            i32::from(EXIT_CONFLICT),
            "{manifest}: {}",
            run.stderr
        );
        let conflict = &run.doc["conflict"];
        let mut chain: Vec<Value> = chain
            .iter()
            .map(|(name, specifier)| requirement(name, specifier, "project"))
            .collect();
        chain.push(requirement("r-base", "==4.6.2", "base.lock"));
        assert_eq!(conflict["chain"], json!(chain), "{manifest}");
        assert_eq!(conflict["root"]["environment"], environment, "{manifest}");
        assert!(
            text(&conflict["reason"]).ends_with(
                "\nThe base has R 4.6.2 and packages for it. `solve` drops no package of the base for another version of R."
            ),
            "{manifest}: {}",
            conflict["reason"]
        );
        assert_eq!(
            text(&conflict["reason"])
                .contains("the chain has each request of the project and is not minimal"),
            manifest.contains("new-only"),
            "{manifest}"
        );
        assert_eq!(conflict["suggestion"], suggestion, "{manifest}");
        assert_eq!(conflict["hint"], json!(hint), "{manifest}");
        assert!(!project.lock().exists(), "{manifest}");
    }
    // The ways out that the hints name.
    for manifest in [
        "[pypi-dependencies]\nforecast = '==1.1.*'",
        "[envs.fc.pypi-dependencies]\nforecast = '*'",
        "[dependencies]\nright = '*'\n[envs.new.dependencies]\nleft = '*'",
    ] {
        let run = project.solve(manifest);
        assert_eq!(run.code, i32::from(EXIT_OK), "{manifest}: {}", run.stderr);
        assert_eq!(run.doc["dropped"], json!([]), "{manifest}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_hint_names_the_python_package_of_the_record_that_conda_takes() {
    let old_r = || vec!["python", "r-base <4.6"];
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("r-base", "4.5.3", "h0_0", vec![]),
        ("r-base", "4.6.2", "h0_0", vec![]),
        ("r-zoo", "1.0.0", "h0_0", vec!["r-base ==4.6.2"]),
        ("another", "1.0.0", "h0_0", vec!["python"]),
        ("renamed", "1.0.0", "h0_0", old_r()),
        ("renamed", "2.0.0", "h0_0", old_r()),
        ("program", "1.0.0", "h0_0", vec!["r-base <4.6"]),
    ];
    let wheels = ["new-name", "old-name", "program"].map(|name| (name, "3.0.0", &[][..]));
    let project = LocalProject::new(
        &channel,
        &wheels,
        &[
            ("python", "3.12.16", "h0_0"),
            ("r-base", "4.6.2", "h0_0"),
            ("r-zoo", "1.0.0", "h0_0"),
        ],
        &[],
        |repodata| {
            for (version, name) in [("1.0.0", "old-name"), ("2.0.0", "new-name")] {
                repodata["packages.conda"][format!("renamed-{version}-h0_0.conda")]["purls"] =
                    json!([format!("pkg:pypi/{name}")]);
            }
        },
    )
    .await;
    // Strict priority excludes this channel for `program`.
    let other = project.tmp.path().join("other");
    let python = CondaPkgSpec {
        name: "program",
        version: "2.0.0",
        build: "h0_0",
        subdir: "linux-64",
        depends: vec!["python"],
    };
    write_conda_channel(&other, &[("linux-64", vec![python]), ("noarch", vec![])]);
    let config = project.tmp.path().join("channels.toml");
    let text = fs::read_to_string(&config).expect("read channels.toml");
    let text = text.replacen("\"]", &format!("\", \"{}\"]", file_channel_url(&other)), 1);
    fs::write(&config, text).expect("write channels.toml");

    let hints = ["renamed", "program"].map(|request| {
        let run = project.solve(&format!("[dependencies]\nanother = '*'\n{request} = '*'"));
        assert_eq!(
            run.code,
            i32::from(EXIT_CONFLICT),
            "{request}: {}",
            run.stderr
        );
        run.doc["conflict"]["hint"].clone()
    });
    assert_eq!(
        hints,
        [
            json!(
                "PyPI has a package `new-name`: request `new-name` in `[pypi-dependencies]`, not from conda"
            ),
            json!(null),
        ]
    );
}

/// A base with `lib` 1 and 21 R packages that need `lib <3`.
async fn drops_project() -> LocalProject {
    const NAMES: [&str; 21] = [
        "r-a", "r-b", "r-c", "r-d", "r-e", "r-f", "r-g", "r-h", "r-i", "r-j", "r-k", "r-l", "r-m",
        "r-n", "r-o", "r-p", "r-q", "r-r", "r-s", "r-t", "r-u",
    ];
    let mut channel: Vec<CondaRow> = vec![
        ("python", "3.12.16", "h0_0", vec![]),
        ("r-base", "4.6.2", "h0_0", vec![]),
        ("lib", "1.0.0", "h0_0", vec![]),
        ("lib", "2.0.0", "h0_0", vec![]),
        ("lib", "3.0.0", "h0_0", vec![]),
        ("atool", "1.0.0", "h0_0", vec!["lib ==2.0.0"]),
        ("atool", "2.0.0", "h0_0", vec!["lib >=3"]),
        ("new-lib", "1.0.0", "h0_0", vec!["python", "lib >=3"]),
        ("r-new", "1.0.0", "h0_0", vec!["r-base", "lib >=3"]),
        ("r-base", "4.6.2", "h1_1", vec!["lib >=3"]),
        // `new-core` drops the R packages only because `aaa` stays.
        ("aaa", "1.0.0", "h0_0", vec!["core <2"]),
        ("aaa", "2.0.0", "h0_0", vec!["lib >=3"]),
        ("core", "1.0.0", "h0_0", vec![]),
        ("core", "2.0.0", "h0_0", vec![]),
        ("new-core", "1.0.0", "h0_0", vec!["broken"]),
        ("new-core", "2.0.0", "h0_0", vec!["core >=2"]),
        ("broken", "1.0.0", "h0_0", vec![]),
    ];
    channel.extend(NAMES.map(|name| (name, "1.0.0", "h0_0", vec!["r-base ==4.6.2", "lib <3"])));
    let mut base = vec![
        ("aaa", "1.0.0", "h0_0"),
        ("core", "1.0.0", "h0_0"),
        ("lib", "1.0.0", "h0_0"),
        ("python", "3.12.16", "h0_0"),
        ("r-base", "4.6.2", "h0_0"),
    ];
    base.extend(NAMES.map(|name| (name, "1.0.0", "h0_0")));
    LocalProject::new(
        &channel,
        &[("new-lib", "1.0.0", &[])],
        &base,
        &[],
        |repodata| {
            repodata["packages.conda"]["broken-1.0.0-h0_0.conda"]["depends"] = json!(7);
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_that_drops_many_r_packages_stops() {
    let project = drops_project().await;
    for (manifest, environment, name, specifier, hint) in [
        // `atool` has no part in it, because `atool` alone solves with `lib` 2.
        (
            "[dependencies]\natool = '*'\nlib = '>=3'",
            "default",
            "lib",
            ">=3",
            Some("`lib >=3` solves in `tools`: request it in `[tools.dependencies]`"),
        ),
        (
            "[dependencies]\nnew-lib = '*'",
            "default",
            "new-lib",
            "*",
            Some(
                "PyPI has a package `new-lib`: request `new-lib` in `[pypi-dependencies]`, not from conda",
            ),
        ),
        (
            "[envs.x.dependencies]\nnew-lib = '*'",
            "x",
            "new-lib",
            "*",
            Some(
                "PyPI has a package `new-lib`: request `new-lib` in `[envs.x.pypi-dependencies]`, not from conda",
            ),
        ),
        ("[dependencies]\nr-new = '*'", "default", "r-new", "*", None),
        (
            "[dependencies]\nr-base = '>=4.6 h1_1'",
            "default",
            "r-base",
            ">=4.6 h1_1",
            None,
        ),
    ] {
        let run = project.solve(manifest);
        assert_eq!(
            run.code,
            i32::from(EXIT_CONFLICT),
            "{manifest}: {}",
            run.stderr
        );
        let conflict = &run.doc["conflict"];
        assert_eq!(
            conflict["chain"],
            json!([
                requirement(name, specifier, "project"),
                requirement("r-a", "*", "base.lock")
            ]),
            "{manifest}"
        );
        assert_eq!(conflict["root"]["environment"], environment, "{manifest}");
        let reason = text(&conflict["reason"]);
        assert!(
            reason.contains("\n`solve` drops at most 20 R packages of the base, and this project needs the drop of more. Among them are `r-a`, "),
            "{manifest}: {reason}"
        );
        assert_eq!(conflict["suggestion"], "replace-or-remove", "{manifest}");
        assert!(!reason.contains("--"), "{manifest}: {reason}");
        assert_eq!(conflict["hint"], json!(hint), "{manifest}");
        assert!(!project.lock().exists(), "{manifest}");
    }
    let run = project.solve("[dependencies]\natool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(run.doc["dropped"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_failed_query_of_the_explanation_keeps_the_kept_packages_in_the_chain() {
    let project = drops_project().await;
    let run = project.solve("[dependencies]\natool = '*'\nnew-core = '>=2'");
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
    let conflict = &run.doc["conflict"];
    let reason = text(&conflict["reason"]);
    assert!(
        reason.contains("the chain has each request of the project and is not minimal"),
        "{reason}"
    );
    assert_eq!(
        conflict["chain"],
        json!([
            requirement("atool", "*", "project"),
            requirement("new-core", ">=2", "project"),
            requirement("aaa", "*", "base.lock"),
            requirement("r-a", "*", "base.lock"),
        ])
    );
}

/// A base whose wheels a conda request can replace.
async fn replaced_project() -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("python", "3.13.2", "h0_0", vec![]),
        ("fsspec", "2026.9.0", "h0_0", vec!["python"]),
        ("fsspec", "2022.11.0", "h0_0", vec!["python"]),
        (
            "s3fs",
            "2022.11.0",
            "h0_0",
            vec!["python", "fsspec 2022.11.0"],
        ),
        ("reader", "1.0", "h0_0", vec!["python", "fsspec >=0.6"]),
        ("msgpack-python", "1.3.0", "h0_0", vec!["python"]),
        (
            "librosa",
            "0.11.0",
            "h0_0",
            vec!["python", "msgpack-python"],
        ),
        ("tables", "2.0", "h0_0", vec!["python"]),
        ("tables", "1.0", "h0_0", vec!["python", "codecs >=3"]),
        ("codecs", "3.0", "h0_0", vec!["python"]),
        ("old-array", "1.0", "h0_0", vec!["tables <2"]),
        ("rdkit", "2026.09.3", "h0_0", vec!["python"]),
        ("rpy2", "3.6.9", "h0_0", vec!["python"]),
        ("numlib", "2.0", "h0_0", vec![]),
        ("numlib", "1.0", "h0_0", vec![]),
        ("flowio", "1.4.0", "h0_0", vec!["python", "numlib >=2"]),
    ];
    let index: [WheelRow; 17] = [
        ("fsspec", "2026.9.0", &[]),
        ("gcsfs", "2026.9.0", &["fsspec>=2026.9.0"]),
        ("gcsfs", "2022.11.0", &["fsspec==2022.11.0"]),
        ("strictfs", "1.0", &["fsspec>=2026"]),
        ("msgpack", "1.2.4", &[]),
        ("codecs", "2.5", &[]),
        ("rdkit", "2026.9.3", &[]),
        ("rpy2", "3.6.9", &[]),
        ("rpy2-rinterface", "3.6.7", &[]),
        ("flowio", "0.9.13", &[]),
        ("flowkit", "1.0", &["flowio>=0.9"]),
        ("free", "1.43", &[]),
        ("free", "1.27", &[]),
        ("app", "1.0", &["free<1.40"]),
        ("epoch", "1!1.0", &[]),
        ("epoch", "2.0", &[]),
        ("old-epoch", "1.0", &["epoch<1!0"]),
    ];
    LocalProject::new(
        &channel,
        &index,
        &[
            ("python", "3.12.16", "h0_0"),
            ("tables", "2.0", "h0_0"),
            ("numlib", "2.0", "h0_0"),
            ("flowio", "1.4.0", "h0_0"),
        ],
        &[
            ("fsspec", "2026.9.0"),
            ("gcsfs", "2026.9.0"),
            ("strictfs", "1.0"),
            ("msgpack", "1.2.4"),
            ("codecs", "2.5"),
            ("rdkit", "2026.9.3"),
            ("rpy2", "3.6.9"),
            ("rpy2-rinterface", "3.6.7"),
            ("flowkit", "1.0"),
            ("free", "1.43"),
            ("epoch", "1!1.0"),
        ],
        |_| {},
    )
    .await
}

fn entry<'a>(doc: &'a Value, list: &str, name: &str) -> &'a Value {
    let mut entries = doc[list].as_array().expect("a list").iter();
    entries
        .find(|of| of["name"] == name)
        .unwrap_or_else(|| panic!("no `{name}` in `{list}`: {doc}"))
}

fn names_of(doc: &Value, list: &str) -> Vec<String> {
    let entries = doc[list].as_array().expect("a list").iter();
    let mut names: Vec<String> = entries
        .map(|of| of["name"].as_str().expect("name").to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_replaces_a_wheel_with_an_older_version() {
    let project = replaced_project().await;
    // `reader` permits the version of the base, thus it is not a cause.
    let run = project.solve("[dependencies]\ns3fs = '==2022.11.0'\nreader = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "moved"), ["fsspec", "gcsfs"]);
    assert_eq!(names_of(&run.doc, "dropped"), ["strictfs"]);
    let request = json!([requirement("s3fs", "==2022.11.0", "project")]);
    let fsspec = entry(&run.doc, "moved", "fsspec");
    assert_eq!(
        *fsspec,
        json!({
            "name": "fsspec", "from": "2026.9.0", "to": "2022.11.0",
            "ecosystem": "pypi", "to_ecosystem": "conda", "to_package": "fsspec",
            "environment": "default", "platform": "linux-64",
            "reason": "conda gives `fsspec` 2022.11.0 in place of the package of the base\n`s3fs` 2022.11.0 requires `fsspec 2022.11.0`",
            "needed_by": request, "suggestion": null, "pin": null,
            "warning": "`fsspec` goes to a lower major version in `default` (linux-64): 2026.9.0 -> 2022.11.0",
        })
    );
    assert_eq!(entry(&run.doc, "moved", "gcsfs")["needed_by"], request);
    assert_eq!(entry(&run.doc, "dropped", "strictfs")["needed_by"], request);
    assert!(
        run.stderr.contains(
            "moved pypi base package `fsspec` in `default` (linux-64): 2026.9.0 -> 2022.11.0 of conda `fsspec`, needed by s3fs ==2022.11.0\n"
        ),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains(
            "warning: `fsspec` goes to a lower major version in `default` (linux-64): 2026.9.0 -> 2022.11.0\n"
        ),
        "{}",
        run.stderr
    );

    // Without `--json`, the report is on stdout and the warnings are on stderr.
    let path = |name: &str| project.tmp.path().join(name);
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--base-lock"])
        .arg(path("pixi.lock"))
        .arg("--project")
        .arg(path("project.toml"))
        .arg("--config")
        .arg(path("channels.toml"))
        .arg("--output")
        .arg(project.lock())
        .arg("--cache-dir")
        .arg(path("cache"))
        .output()
        .expect("run solve");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_OK)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let warned: Vec<&str> = stderr.lines().collect();
    assert_eq!(warned.len(), 2, "{stderr}");
    assert!(warned.iter().all(|line| line.starts_with("warning: ")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_each_request_that_brings_the_conda_package_is_named() {
    let project = replaced_project().await;
    // `librosa` alone uses the wheel of the base, thus it is not a cause.
    let run = project.solve(
        "[dependencies]\nlibrosa = '*'\nmsgpack-python = '*'\nreader = '*'\n[envs.other.dependencies]\nmsgpack-python = '>=1'",
    );
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "moved"), ["msgpack", "msgpack"]);
    let moved = &run.doc["moved"];
    assert_eq!(moved[0]["to_package"], "msgpack-python");
    assert_eq!(
        moved[0]["needed_by"],
        json!([requirement("msgpack-python", "*", "project")])
    );
    assert_eq!(moved[1]["environment"], "other");
    assert_eq!(
        moved[1]["needed_by"],
        json!([requirement("msgpack-python", ">=1", "project")])
    );
    assert!(moved[0]["warning"].is_null(), "{moved}");
    assert!(!run.stderr.contains("warning"), "{}", run.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_package_of_the_base_that_moved_brings_the_conda_package() {
    let project = replaced_project().await;
    let run = project.solve("[dependencies]\nold-array = '*'\nreader = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "moved"), ["codecs", "tables"]);
    let codecs = entry(&run.doc, "moved", "codecs");
    assert_eq!(
        codecs["needed_by"],
        json!([requirement("old-array", "*", "project")])
    );
    assert_eq!(
        codecs["reason"],
        "conda gives `codecs` 3.0 in place of the package of the base\n`tables` moved from 2.0 to 1.0\n`tables` 1.0 requires `codecs >=3`"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_replacement_with_the_same_version_is_no_move() {
    let project = replaced_project().await;
    // The second Python package of `rpy2` has a version that the channel does not tell.
    let run = project.solve("[dependencies]\nrdkit = '*'\nrpy2 = '*'\nfsspec = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let wheels = pypi_versions_in_lock(&project.lock(), "default");
    for name in ["rdkit", "rpy2", "rpy2-rinterface", "fsspec"] {
        assert!(!wheels.contains_key(name), "{wheels:?}");
    }
    assert_eq!(run.doc["moved"], json!([]));
    assert_eq!(run.doc["dropped"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_wheel_takes_the_place_of_a_dropped_conda_package() {
    let project = replaced_project().await;
    let run = project.solve("[dependencies]\nnumlib = '<2'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "dropped"), ["flowio"]);
    let dropped = entry(&run.doc, "dropped", "flowio");
    let moved = entry(&run.doc, "moved", "flowio");
    for (key, value) in [
        ("ecosystem", "conda"),
        ("from", "1.4.0"),
        ("to_ecosystem", "pypi"),
        ("to", "0.9.13"),
        ("to_package", "flowio"),
    ] {
        assert_eq!(moved[key], value, "{moved}");
    }
    assert_eq!(moved["needed_by"], dropped["needed_by"]);
    assert_eq!(moved["reason"], dropped["reason"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conflict_of_pypi_alone_names_no_conda_request() {
    let project = replaced_project().await;
    let run = project.solve(
        "[dependencies]\npython = '3.13.*'\n[pypi-dependencies]\napp = '*'\nold-epoch = '*'",
    );
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let free = entry(&run.doc, "moved", "free");
    assert_eq!(
        free["needed_by"],
        json!([requirement("app", "*", "project")])
    );
    // 1.43 -> 1.27 keeps the major version, and the epoch is a part of it.
    assert!(free["warning"].is_null(), "{free}");
    let epoch = entry(&run.doc, "moved", "epoch");
    assert_eq!(epoch["from"], "1!1.0");
    assert!(epoch["warning"].is_string(), "{epoch}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_move_can_name_a_request_of_each_source() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("fsspec", "2022.11.0", "h0_0", vec!["python"]),
        ],
        &[
            ("fsspec", "2026.9.0", &[]),
            ("engine", "1.0", &["fsspec>=2026"]),
            ("engine", "2.0", &[]),
            ("engine", "3.0", &[]),
            ("writer", "1.0", &["engine<3"]),
            ("writer", "2.0", &[]),
            ("picky", "1.0", &["engine!=2.0"]),
        ],
        &[("python", "3.12.16", "h0_0")],
        &[("fsspec", "2026.9.0"), ("engine", "1.0"), ("writer", "1.0")],
        |_| {},
    )
    .await;
    let run = project.solve("[dependencies]\nfsspec = '*'\n[pypi-dependencies]\npicky = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(
        entry(&run.doc, "moved", "writer")["needed_by"],
        json!([
            requirement("picky", "*", "project"),
            requirement("fsspec", "*", "project")
        ])
    );
}

/// `numcodecs` as in `conda-forge`, and some packages that hold another one down.
async fn held_down_project() -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("numpy", "2.0", "h0_0", vec!["python"]),
        ("numpy", "1.26", "h0_0", vec!["python"]),
        ("numcodecs", "0.18.0", "h0_0", vec!["python", "numpy >=2"]),
        ("numcodecs", "0.17.1", "h0_0", vec!["python", "numpy >=2"]),
        ("numcodecs", "0.16.6", "h0_0", vec!["python", "numpy"]),
        ("fsspec", "2026.9.0", "h0_0", vec!["python"]),
        ("fsspec", "2022.11.0", "h0_0", vec!["python"]),
        ("reader", "1.0", "h0_0", vec!["python", "fsspec >=0.6"]),
        ("strict", "1.0", "h0_0", vec!["python"]),
        ("zstd", "2.0", "h0_0", vec![]),
        ("zstd", "1.0", "h0_0", vec![]),
        ("codecs", "2.0", "h0_0", vec!["python", "zstd >=2"]),
        ("codecs", "1.0", "h0_0", vec!["python"]),
        ("filters", "2.0", "h0_0", vec!["python", "zstd >=2"]),
        ("filters", "1.0", "h0_0", vec!["python"]),
        ("chain", "1.0", "h0_0", vec!["python", "middle >=1,<2"]),
        ("middle", "1.0", "h0_0", vec!["python", "leaf >=1,<2"]),
        ("leaf", "1.0", "h0_0", vec!["python"]),
        ("user", "1.0", "h0_0", vec!["middle >=1"]),
        ("viewer", "1.0", "h0_0", vec!["python", "store"]),
        ("store", "3.0", "h0_0", vec!["python", "numpy >=2"]),
        ("store", "2.0", "h0_0", vec!["python", "tree"]),
        ("tree", "0.3", "h0_0", vec!["python"]),
    ];
    let wheels = [
        ("numcodecs", "0.17.1"),
        ("fsspec", "2026.9.0"),
        ("codecs", "2.0"),
        ("filters", "2.0"),
        ("middle", "2.0"),
        ("leaf", "2.0"),
        ("store", "3.0"),
        ("tree", "1.0"),
    ];
    LocalProject::new(
        &channel,
        &wheels.map(|(name, version)| {
            let requires: &[&str] = if name == "store" { &["numpy>=2"] } else { &[] };
            (name, version, requires)
        }),
        &[
            ("python", "3.12.16", "h0_0"),
            ("numpy", "2.0", "h0_0"),
            ("zstd", "1.0", "h0_0"),
        ],
        &wheels,
        |repodata| {
            repodata["packages.conda"]["strict-1.0-h0_0.conda"]["constrains"] =
                json!(["fsspec <2023"]);
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_that_holds_the_version_down_is_named() {
    let project = held_down_project().await;
    let run = project.solve("[dependencies]\nnumcodecs = '*'\nnumpy = '<2'\nchain = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let numcodecs = entry(&run.doc, "moved", "numcodecs");
    assert_eq!(numcodecs["to"], "0.16.6");
    assert_eq!(
        numcodecs["needed_by"],
        json!([
            requirement("numcodecs", "*", "project"),
            requirement("numpy", "<2", "project")
        ])
    );
    assert!(
        !text(&numcodecs["reason"]).contains("can hold"),
        "{numcodecs}"
    );

    let run = project.solve("[dependencies]\nnumcodecs = '*'\nchain = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let numcodecs = entry(&run.doc, "moved", "numcodecs");
    assert_eq!(numcodecs["to"], "0.18.0");
    assert_eq!(
        numcodecs["needed_by"],
        json!([requirement("numcodecs", "*", "project")])
    );

    // `strict` only constrains `fsspec`, and does not bring it.
    let run = project.solve("[dependencies]\nreader = '*'\nstrict = '*'\nchain = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(
        entry(&run.doc, "moved", "fsspec")["needed_by"],
        json!([
            requirement("reader", "*", "project"),
            requirement("strict", "*", "project")
        ])
    );
}

/// Only the base has `numpy` 2.0, and the request for `numpy` keeps `numcodecs` from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_is_named_when_only_the_base_has_the_other_version() {
    let project = held_down_project().await;
    let index = project
        .tmp
        .path()
        .join("conda-forge/linux-64/repodata.json");
    let mut repodata: Value =
        serde_json::from_slice(&fs::read(&index).expect("read index")).expect("parse index");
    let records = repodata["packages.conda"].as_object_mut().expect("records");
    assert!(records.remove("numpy-2.0-h0_0.conda").is_some());
    fs::write(&index, repodata.to_string()).expect("write index");
    let run = project.solve("[dependencies]\nnumcodecs = '*'\nnumpy = '<2'\nchain = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(
        entry(&run.doc, "moved", "numcodecs")["needed_by"],
        json!([
            requirement("numcodecs", "*", "project"),
            requirement("numpy", "<2", "project")
        ])
    );
}

/// `old` 2.0 solves with the conda packages alone. It brings a version of `fsspec` that the wheel does
/// not permit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_version_that_a_wheel_excludes_has_no_request() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("lib", "2.0", "h0_0", vec![]),
            ("lib", "1.0", "h0_0", vec![]),
            ("fsspec", "2022.11.0", "h0_0", vec!["python"]),
            ("old", "1.0", "h0_0", vec![]),
            ("old", "2.0", "h0_0", vec!["lib <2", "fsspec"]),
        ],
        &[
            ("fsspec", "2026.9.0", &[]),
            ("engine", "1.0", &["fsspec>=2026"]),
        ],
        &[("python", "3.12.16", "h0_0"), ("lib", "2.0", "h0_0")],
        &[],
        |_| {},
    )
    .await;
    for (wheels, request) in [
        ("", requirement("old", ">=2.0", "project")),
        ("[pypi-dependencies]\nengine = '*'", Value::Null),
    ] {
        let run = project.solve(&format!("[dependencies]\nold = '*'\n{wheels}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let old = entry(&run.doc, "older", "old");
        assert_eq!(old["newest"], "2.0");
        assert_eq!(old["request"], request, "{wheels}");
        let line = "`old` in `default` (linux-64) has the version 1.0, and the channel has 2.0";
        let line = if request.is_null() {
            format!("{line}. The solve found no newer version that fits.\n")
        } else {
            format!("{line}. Request `old >=2.0` for a newer one.\n")
        };
        assert!(run.stderr.contains(&line), "{}", run.stderr);
        let packages = conda_versions_in_lock(&project.lock(), "default");
        assert_eq!(packages["old"], "1.0");
        assert_eq!(packages["lib"], "2.0");
    }
}

/// A project with Python and the wheel `lib` 2.0 in its base.
async fn project_of_index(
    index: &[WheelRow<'_>],
    edit_index: impl FnOnce(&mut RouteMap),
) -> LocalProject {
    LocalProject::with_index(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("numlib", "1.0", "h0_0", vec!["python"]),
        ],
        index,
        &[("python", "3.12.16", "h0_0"), ("numlib", "1.0", "h0_0")],
        &[("lib", "2.0")],
        |_| {},
        edit_index,
    )
    .await
}

fn older_of(name: &str, version: &str, newest: &str) -> Value {
    json!({
        "name": name,
        "version": version,
        "newest": newest,
        "ecosystem": "pypi",
        "environment": "default",
        "platform": "linux-64",
        "request": null,
        "searched": true,
        "hint": null,
        "because": null,
    })
}

/// As `starfish`: each version after the first placeholder needs a package that has no wheel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_only_an_old_version_of_pypi_fits() {
    let index: [WheelRow; 3] = [
        ("lib", "2.0", &[]),
        ("fish", "0.0.0a0", &[]),
        ("fish", "0.5.0", &["absent"]),
    ];
    let project = project_of_index(&index, |_| {}).await;
    let run = project.solve("[pypi-dependencies]\nfish = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let locked = pypi_versions_in_lock(&project.lock(), "default");
    assert_eq!(locked["fish"], "0.0.0a0");
    let older = json!([older_of("fish", "0.0.0a0", "0.5.0")]);
    assert_eq!(run.doc["older"], older);
    assert_eq!(
        run.stderr.lines().next(),
        Some(
            "`fish` in `default` (linux-64) has the version 0.0.0a0, and PyPI has 0.5.0. The solve found no newer version that fits."
        )
    );
}

/// As `pybids`: PyPI has no newer version that fits, and conda has one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_conda_has_a_newer_version_than_pypi_gives() {
    let index: [WheelRow; 3] = [
        ("lib", "2.0", &[]),
        ("fish", "1.0", &[]),
        ("fish", "1.5", &["absent"]),
    ];
    let hint = "conda has a Python package `fish` 1.4: request `fish >1.0` in";
    for (version, depends, expected) in [
        ("1.4", vec!["python"], Some(hint)),
        ("1.0", vec!["python"], None),
        ("1.4", vec![], None),
        ("1.4", vec!["python", "aux <2"], None),
    ] {
        let base = [("python", "3.12.16", "h0_0"), ("aux", "2.0", "h0_0")];
        let project = LocalProject::new(
            &[
                ("python", "3.12.16", "h0_0", vec![]),
                ("aux", "2.0", "h0_0", vec![]),
                ("fish", version, "h0_0", depends.clone()),
            ],
            &index,
            &base,
            &[("lib", "2.0")],
            |_| {},
        )
        .await;
        for (place, environment) in [("", "default"), ("envs.x.", "x")] {
            let hint =
                expected.map(|hint| format!("{hint} `[{place}dependencies]`, not from PyPI"));
            let run = project.solve(&format!("[{place}pypi-dependencies]\nfish = '*'"));
            assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
            let mut fish = older_of("fish", "1.0", "1.5");
            fish["hint"] = json!(hint);
            fish["environment"] = json!(environment);
            assert_eq!(run.doc["older"], json!([fish]), "{version} {depends:?}");
            let mut line = format!(
                "`fish` in `{environment}` (linux-64) has the version 1.0, and PyPI has 1.5. The solve found no newer version that fits."
            );
            if let Some(hint) = hint {
                line.push_str(&format!(" Hint: {hint}."));
                let run = project.solve(&format!("[{place}dependencies]\nfish = '>1.0'"));
                assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
            }
            assert_eq!(run.stderr.lines().next(), Some(line.as_str()));
        }
    }
}

/// `numlib` 2.0 of conda solves only without `user`, a package of the base.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_newer_version_of_conda_that_drops_a_package_of_the_base_is_no_hint() {
    let base = [
        ("python", "3.12.16", "h0_0"),
        ("numlib", "1.0", "h0_0"),
        ("user", "1.0", "h0_0"),
    ];
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("numlib", "1.0", "h0_0", vec!["python"]),
            ("numlib", "2.0", "h0_0", vec!["python"]),
            ("user", "1.0", "h0_0", vec!["numlib <2"]),
        ],
        &[("numlib", "1.5", &["absent"])],
        &base,
        &[],
        |_| {},
    )
    .await;
    let run = project.solve("[pypi-dependencies]\nnumlib = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(run.doc["older"], json!([older_of("numlib", "1.0", "1.5")]));
    let run = project.solve("[dependencies]\nnumlib = '>1.0'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let dropped = entry(&run.doc, "dropped", "user");
    assert_eq!(dropped["version"], "1.0");
}

/// As `rpy2` 3.6.9, which has `rpy2-rinterface` 3.6.7: the channel does not tell the version of the second
/// Python package.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_python_package_of_a_conda_package_gets_no_hint() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("rpy2", "3.6.9", "h0_0", vec!["python"]),
            ("rpy2", "3.7.0", "h0_0", vec!["python"]),
        ],
        &[("rpy2-rinterface", "3.8.0", &["absent"])],
        &[("python", "3.12.16", "h0_0"), ("rpy2", "3.6.9", "h0_0")],
        &[],
        |_| {},
    )
    .await;
    let run = project.solve("[pypi-dependencies]\nrpy2-rinterface = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let older = json!([older_of("rpy2-rinterface", "3.6.9", "3.8.0")]);
    assert_eq!(run.doc["older"], older);
}

/// As `plotly >=7` with `anndata`: `big` drops `user` of the base, thus each search that drops nothing
/// fails, and a newer `old` solves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_another_request_drops_a_package_of_the_base() {
    let project = LocalProject::new(
        &[
            ("python", "3.12.16", "h0_0", vec![]),
            ("lib", "1.0", "h0_0", vec![]),
            ("lib", "2.0", "h0_0", vec![]),
            ("aux", "1.0", "h0_0", vec![]),
            ("aux", "2.0", "h0_0", vec![]),
            ("user", "1.0", "h0_0", vec!["lib <2"]),
            ("big", "1.0", "h0_0", vec!["lib >=2"]),
            ("old", "1.0", "h0_0", vec![]),
            ("old", "2.0", "h0_0", vec!["aux <2"]),
        ],
        &[
            ("wheel", "2.0", &[]),
            ("wheel", "1.0", &[]),
            ("fish", "1.0", &[]),
            ("fish", "2.0", &["wheel<2"]),
        ],
        &[
            ("python", "3.12.16", "h0_0"),
            ("lib", "1.0", "h0_0"),
            ("aux", "2.0", "h0_0"),
            ("user", "1.0", "h0_0"),
        ],
        &[("wheel", "2.0")],
        |_| {},
    )
    .await;
    let solve = |old: &str, fish: &str| {
        let run = project.solve(&format!(
            "[dependencies]\nbig = '*'\nold = '{old}'\n[pypi-dependencies]\nfish = '{fish}'"
        ));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        assert_eq!(names_of(&run.doc, "dropped"), ["user"]);
        run
    };
    let run = solve("*", "*");
    for name in ["old", "fish"] {
        let of = entry(&run.doc, "older", name);
        assert_eq!([&of["version"], &of["newest"]], ["1.0", "2.0"]);
        assert!(of["request"].is_null(), "{of}");
        assert_eq!(of["searched"], false, "{of}");
    }
    assert!(!run.stderr.contains("found no newer"), "{}", run.stderr);
    solve(">=2.0", ">=2.0");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_newer_version_of_pypi_moves_a_wheel_of_the_base() {
    let index: [WheelRow; 5] = [
        ("lib", "2.0", &[]),
        ("lib", "1.0", &[]),
        ("tool", "1.0", &[]),
        ("tool", "2.0", &["lib<2"]),
        ("tool", "3.0", &["absent"]),
    ];
    let project = project_of_index(&index, |_| {}).await;
    for (place, environment) in [("", "default"), ("envs.x.", "x")] {
        let solve = |request: &str| {
            let run = project.solve(&format!("[{place}pypi-dependencies]\ntool = '{request}'"));
            assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
            run
        };
        let run = solve("*");
        let tool = entry(&run.doc, "older", "tool");
        assert_eq!(tool["environment"], environment);
        assert_eq!([&tool["version"], &tool["newest"]], ["1.0", "3.0"]);
        assert_eq!(tool["request"], requirement("tool", ">=2.0", "project"));
        assert_eq!(tool["searched"], true);
        let line = format!(
            "`tool` in `{environment}` (linux-64) has the version 1.0, and PyPI has 3.0. Request `tool >=2.0` for a newer one."
        );
        assert_eq!(run.stderr.lines().next(), Some(line.as_str()));

        let run = solve(">=2.0");
        assert_eq!(run.doc["older"], json!([]), "a request with a version");
        let lib = entry(&run.doc, "moved", "lib");
        assert_eq!([&lib["from"], &lib["to"]], ["2.0", "1.0"]);
    }
}

/// The newest version is the newest release that a person can get from the index with this Python, also
/// when it has no wheel.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_newest_version_of_pypi_is_a_release_for_this_python() {
    let file = |name: &str, more: Value| {
        let mut file = json!({
            "filename": name,
            "url": format!("/files/{name}"),
            "hashes": { "sha256": fake_sha256(name) },
            "requires-python": ">=3.8",
        });
        let fields = file.as_object_mut().expect("a file");
        fields.extend(more.as_object().expect("fields").clone());
        file
    };
    for (more, newest) in [
        (file("old-2.0.tar.gz", json!({})), Some("2.0")),
        (file("old-2.0.tar.gz", json!({ "yanked": true })), None),
        (
            file("old-2.0.tar.gz", json!({ "yanked": "a broken file" })),
            None,
        ),
        (
            file("old-2.0.tar.gz", json!({ "requires-python": ">=3.13" })),
            None,
        ),
        (file("old-2.0rc1.tar.gz", json!({})), None),
        (file("old-1.0.0.tar.gz", json!({})), None),
        (file("old-1.0.post1.tar.gz", json!({})), Some("1.0.post1")),
    ] {
        let index: [WheelRow; 2] = [("lib", "2.0", &[]), ("old", "1.0", &[])];
        let project = project_of_index(&index, |routes| {
            let (_, _, body) = routes.get_mut("/simple/old/").expect("the list of old");
            let mut list: Value = serde_json::from_slice(body).expect("the list parses");
            list["files"]
                .as_array_mut()
                .expect("files")
                .push(more.clone());
            *body = list.to_string().into_bytes();
        })
        .await;
        let run = project.solve("[pypi-dependencies]\nold = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let expected = newest.map(|newest| older_of("old", "1.0", newest));
        let expected: Vec<Value> = expected.into_iter().collect();
        assert_eq!(run.doc["older"], json!(expected), "{more}");
    }
}

/// `>1.0` of PEP 440 does not permit `1.0.post1`, and a limit can have no local part.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_newer_version_of_pypi_counts_in_the_search() {
    for (version, newer, request) in [
        ("1.0", "1.0.post1", ">=1.0.post1"),
        ("1.0+cpu", "1.1+cpu", ">=1.1"),
    ] {
        let index: [WheelRow; 4] = [
            ("lib", "2.0", &[]),
            ("lib", "1.0", &[]),
            ("old", version, &[]),
            ("old", newer, &["lib<2"]),
        ];
        let project = project_of_index(&index, |_| {}).await;
        let run = project.solve("[pypi-dependencies]\nold = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let old = entry(&run.doc, "older", "old");
        assert_eq!([&old["version"], &old["newest"]], [version, newer]);
        assert_eq!(old["request"], requirement("old", request, "project"));
    }
}

/// A PyPI request for a package that conda gives in the base takes the one of conda.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_a_conda_package_of_the_base_gives_names_the_newest_one_of_pypi() {
    let index: [WheelRow; 2] = [("lib", "2.0", &[]), ("numlib", "1.5", &[])];
    let project = project_of_index(&index, |_| {}).await;
    let run = project.solve("[pypi-dependencies]\nnumlib = '*'\nlib = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let mut numlib = older_of("numlib", "1.0", "1.5");
    numlib["request"] = requirement("numlib", ">=1.5", "project");
    assert_eq!(run.doc["older"], json!([numlib]));

    // Only conda has it, thus there is nothing to compare.
    let project = project_of_index(&index[..1], |_| {}).await;
    let run = project.solve("[pypi-dependencies]\nnumlib = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(run.doc["older"], json!([]));
}

type PlatformRow = (&'static str, &'static str, Vec<&'static str>);

/// Solves `requests` for each platform of `channel`. The base has `lib` 2.0 on each one.
fn solve_on_platforms(
    channel: &[(&'static str, Vec<PlatformRow>)],
    requests: &[&str],
) -> json::JsonRun {
    let tmp = TempDir::new().expect("tempdir");
    let forge = tmp.path().join("conda-forge");
    let url = file_channel_url(&forge);
    let mut rows = vec![("noarch", vec![])];
    let (mut env, mut packages) = (String::new(), String::new());
    for (subdir, more) in channel {
        let libs = [("lib", "1.0", vec![]), ("lib", "2.0", vec![])];
        let specs = libs.iter().chain(more);
        let specs = specs.map(|(name, version, depends)| CondaPkgSpec {
            name,
            version,
            build: "h0_0",
            subdir,
            depends: depends.clone(),
        });
        rows.push((*subdir, specs.collect()));
        let lib = format!("{url}{subdir}/lib-2.0-h0_0.conda");
        env.push_str(&format!("      {subdir}:\n      - conda: {lib}\n"));
        packages.push_str(&format!(
            "- conda: {lib}\n  subdir: {subdir}\n  sha256: {SHA256_A}\n  md5: {MD5_A}\n"
        ));
    }
    write_conda_channel(&forge, &rows);
    let path = |name: &str| tmp.path().join(name);
    fs::write(
        path("pixi.lock"),
        format!(
            "version: 7\nplatforms:\n- name: linux-64\n- name: linux-aarch64\nenvironments:\n  default:\n    channels:\n    - url: {url}\n    packages:\n{env}packages:\n{packages}"
        ),
    )
    .expect("write base lock");
    fs::write(
        path("channels.toml"),
        format!("[default]\nconda_channels = [\"{url}\"]\npypi_indexes = [\"http://127.0.0.1:1/simple\"]\n\n[tools]\nconda_channels = [\"{url}\"]\n"),
    )
    .expect("write channels.toml");
    let requests = requests.iter().map(|name| format!("{name} = '*'\n"));
    let requests: String = requests.collect();
    fs::write(path("project.toml"), format!("[dependencies]\n{requests}"))
        .expect("write project.toml");
    let run = solve_json(
        &path("pixi.lock"),
        &path("project.toml"),
        &path("channels.toml"),
        &path("project.lock"),
        &path("cache"),
    );
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    run
}

/// One project has one request for all platforms, thus one search is sufficient for them.
#[test]
fn one_request_for_a_newer_version_is_for_each_platform() {
    let names = [
        "old-10", "old-11", "old-12", "old-13", "old-14", "old-15", "old-16", "old-17", "old-18",
        "old-19", "old-20",
    ];
    let platforms = [("linux-64", "2.0"), ("linux-aarch64", "3.0")];
    let channel = platforms.map(|(subdir, newest)| {
        let rows = names
            .iter()
            .flat_map(|name| [(*name, "1.0", vec![]), (*name, newest, vec!["lib <2"])]);
        (subdir, rows.collect())
    });
    let run = solve_on_platforms(&channel, &names);
    let older = run.doc["older"].as_array().expect("older");
    assert_eq!(older.len(), 22);
    for of in older {
        let platform = text(&of["platform"]);
        let (_, newest) = platforms
            .iter()
            .find(|of| of.0 == platform)
            .expect("platform");
        assert_eq!(of["newest"], *newest);
        let request = if of["name"] == "old-20" {
            Value::Null
        } else {
            requirement(text(&of["name"]), ">=2.0", "project")
        };
        assert_eq!(of["request"], request, "{of}");
        assert_eq!(of["searched"], of["name"] != "old-20", "{of}");
    }
}

/// The query of the channel does not answer with `lib` 3.0, because the request excludes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reason_of_a_drop_has_each_version_of_the_base_one_time() {
    let project = LocalProject::new(
        &[
            ("lib", "3.0", "h0_0", vec![]),
            ("lib", "1.2", "h0_0", vec![]),
            ("lib", "1.1", "h0_0", vec![]),
            ("lib", "1.0", "h0_0", vec![]),
            ("reader", "2.0", "h0_0", vec!["lib >=2", "lib >=1.2,<4"]),
            ("reader", "1.0", "h0_0", vec!["lib >=2", "lib >=1.1,<4"]),
        ],
        &[],
        &[("lib", "3.0", "h0_0"), ("reader", "2.0", "h0_0")],
        &[],
        |_| {},
    )
    .await;
    let run = project.solve("[dependencies]\nlib = '<2'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(
        text(&entry(&run.doc, "dropped", "reader")["reason"]),
        "The following packages are incompatible because they require conflicting versions of lib
├─ (A) lib <2 can be installed with any of the following options:
│  └─ lib >=1.0,<=1.2
└─ reader * cannot be installed because there are no viable options:
   └─ reader 1.0 | 2.0 would require
      └─ lib >=2, which cannot be installed because there are no viable options:
         └─ lib 3.0, which conflicts with lib <2 (A)
The conflict comes from these requested packages:
└─ reader * conflicts with lib <2
"
    );
}

/// As `napari` with `s3fs ==2022.11.0`: only the old `zarr` needs `asciitree`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_an_old_version_brings_another_package() {
    let project = held_down_project().await;
    let run = project.solve("[dependencies]\nviewer = '*'\nnumpy = '<2'\nchain = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    for name in ["store", "tree"] {
        let moved = entry(&run.doc, "moved", name);
        assert_eq!(
            moved["needed_by"],
            json!([
                requirement("numpy", "<2", "project"),
                requirement("viewer", "*", "project")
            ]),
            "{moved}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_solver_does_not_find_what_holds_the_version_down() {
    let project = held_down_project().await;
    // `zstd` of the base holds `codecs` down, and no request does.
    let run = project.solve("[dependencies]\ncodecs = '*'\nreader = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let codecs = entry(&run.doc, "moved", "codecs");
    assert_eq!(
        codecs["needed_by"],
        json!([requirement("codecs", "*", "project")])
    );
    let fallback = "the requests bring `codecs`, and a different request or a package of the base can hold its version down";
    assert!(text(&codecs["reason"]).ends_with(fallback), "{codecs}");
}

impl LocalProject {
    /// The entries of `solve` with a limit of its own for the solves that find who holds a version
    /// down.
    async fn moved_with_limit(&self, manifest: &str, solves_for_holders: usize) -> Value {
        let path = |name: &str| self.tmp.path().join(name);
        fs::write(path("project.toml"), manifest).expect("write project.toml");
        let summary = inflexa_pkg::solve::solve_project(inflexa_pkg::solve::SolveRequest {
            base_lock_path: path("pixi.lock"),
            output_lock_path: self.lock(),
            envs_dir: path("envs"),
            config: inflexa_pkg::config::ChannelConfig::from_file(&path("channels.toml"))
                .expect("channels.toml"),
            manifest: inflexa_pkg::project::ProjectManifest::from_file(&path("project.toml"))
                .expect("project.toml"),
            platforms: None,
            cache_dir: Some(path("cache")),
            installed: inflexa_pkg::solve::InstalledProject::default(),
            solves_for_holders,
            reports_older_of: None,
            searches_for_newer: 0,
            for_conda: std::collections::BTreeSet::new(),
        })
        .await
        .expect("the limit stops only the explanation");
        json!({ "moved": summary.moved })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_one_limit_counts_for_each_environment() {
    let project = held_down_project().await;
    let limit_text = "can hold its version down (solve error: the limit of solves of this explanation is reached)";
    let held = "numcodecs = '*'\nnumpy = '<2'";
    let alone = json!([requirement("numcodecs", "*", "project")]);
    let both = json!([
        requirement("numcodecs", "*", "project"),
        requirement("numpy", "<2", "project")
    ]);
    for limit in [0, 1] {
        let doc = project
            .moved_with_limit(&format!("[dependencies]\n{held}"), limit)
            .await;
        let numcodecs = entry(&doc, "moved", "numcodecs");
        assert_eq!(numcodecs["needed_by"], alone);
        assert!(
            text(&numcodecs["reason"]).ends_with(limit_text),
            "{numcodecs}"
        );
    }

    // `numcodecs` needs four solves, thus the second environment has one left.
    let manifest = format!("[dependencies]\n{held}\n[envs.other.dependencies]\n{held}");
    let doc = project.moved_with_limit(&manifest, 5).await;
    let of = |environment: &str| {
        let mut entries = doc["moved"].as_array().expect("moved").iter();
        entries
            .find(|of| of["name"] == "numcodecs" && of["environment"] == environment)
            .expect("numcodecs")
    };
    assert_eq!(of("default")["needed_by"], both);
    assert_eq!(of("other")["needed_by"], alone);
    assert!(text(&of("other")["reason"]).ends_with(limit_text));

    // The search of one of them finished before the limit, thus its text does not name the limit.
    let doc = project
        .moved_with_limit(
            "[dependencies]\ncodecs = '*'\nfilters = '*'\nreader = '*'",
            1,
        )
        .await;
    let stopped = ["codecs", "filters"].map(|name| {
        let reason = text(&entry(&doc, "moved", name)["reason"]);
        assert!(reason.contains("can hold its version down"), "{reason}");
        reason.ends_with(limit_text)
    });
    assert_eq!(stopped.iter().filter(|stopped| **stopped).count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_way_goes_through_other_new_packages() {
    let project = held_down_project().await;
    // `user` permits the version of `middle` in the base, thus it is no cause of `leaf`.
    let run = project.solve("[dependencies]\nchain = '*'\nuser = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let leaf = entry(&run.doc, "moved", "leaf");
    assert_eq!(
        leaf["needed_by"],
        json!([requirement("chain", "*", "project")])
    );
    assert_eq!(
        leaf["reason"],
        "conda gives `leaf` 1.0 in place of the package of the base\n`chain` 1.0 requires `middle >=1,<2`\n`middle` 1.0 requires `leaf >=1,<2`"
    );
}

/// The changes of the base that have no direct request.
async fn rebuilt_project() -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("python", "3.13.2", "h0_0", vec![]),
        ("numlib", "2.0", "h0_0", vec![]),
        ("numlib", "1.0", "h0_0", vec![]),
        ("keep", "1.0", "py312_0", vec!["python 3.12.*"]),
        (
            "keep",
            "1.0",
            "py313_0",
            vec!["python 3.13.*", "codecs >=3"],
        ),
        ("tool", "1.0", "h0_0", vec!["keep"]),
        ("codecs", "3.0", "h0_0", vec!["python"]),
        ("store", "1.0", "h2_0", vec!["numlib >=2"]),
        ("store", "1.0", "h1_0", vec!["numlib <2", "tables >=2"]),
        ("tables", "3.0", "h0_0", vec!["python"]),
        ("my-duo", "1.0", "py312_0", vec!["python 3.12.*"]),
        (
            "my-duo",
            "1.0",
            "py313_0",
            vec!["python 3.13.*", "my_duo >=2"],
        ),
        ("my_duo", "2.0", "h0_0", vec!["python"]),
        ("flowio", "1.4.0", "h0_0", vec!["python", "numlib >=2"]),
        ("two-names", "1.0", "h0_0", vec!["python", "numlib >=2"]),
        ("two_names", "1.5", "h0_0", vec!["python"]),
        ("weird", "1.0_r5x", "h0_0", vec!["python"]),
        ("silent", "1.0", "h1_0", vec![]),
        ("silent", "1.0", "h2_0", vec!["extra >=2"]),
        ("strict", "1.0", "h0_0", vec!["silent 1.0 h2_0"]),
        ("extra", "3.0", "h0_0", vec!["python"]),
    ];
    let wheels: [WheelRow; 11] = [
        ("codecs", "2.5", &[]),
        ("extra", "2.5", &[]),
        ("flowduo", "1.0", &["two-names<1.5"]),
        ("flowduo", "0.5", &[]),
        ("tables", "2.5", &[]),
        ("weird", "1.0", &[]),
        ("limited", "1.0", &[]),
        ("limited", "2.0", &[]),
        ("newer", "1.0", &["limited>=2; python_version>='3.13'"]),
        ("flowkit", "1.0", &["flowio>=1"]),
        ("flowkit", "0.5", &[]),
    ];
    LocalProject::new(
        &channel,
        &[&wheels[..], &[("flowio", "0.9.13", &[])]].concat(),
        &[
            ("python", "3.12.16", "h0_0"),
            ("numlib", "2.0", "h0_0"),
            ("keep", "1.0", "py312_0"),
            ("store", "1.0", "h2_0"),
            ("my-duo", "1.0", "py312_0"),
            ("flowio", "1.4.0", "h0_0"),
            ("two-names", "1.0", "h0_0"),
            ("two_names", "1.5", "h0_0"),
            ("silent", "1.0", "h1_0"),
        ],
        &[
            ("codecs", "2.5"),
            ("extra", "2.5"),
            ("flowduo", "1.0"),
            ("tables", "2.5"),
            ("weird", "1.0"),
            ("limited", "1.0"),
            ("newer", "1.0"),
            ("flowkit", "1.0"),
        ],
        |repodata| {
            repodata["packages.conda"]["my-duo-1.0-py313_0.conda"]["purls"] = json!([]);
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_only_the_new_python_is_the_cause() {
    let project = rebuilt_project().await;
    let run = project.solve("[dependencies]\npython = '3.13.*'\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let python = json!([requirement("python", "3.13.*", "project")]);
    // `tool` needs `keep`, but only the new build of `keep` needs `codecs`.
    let codecs = entry(&run.doc, "moved", "codecs");
    assert_eq!(codecs["needed_by"], python, "{codecs}");
    // The build of `my-duo` for the new Python gives no Python package, and `my_duo` does.
    let duo = entry(&run.doc, "moved", "my-duo");
    assert_eq!(
        (&duo["to_package"], &duo["to"]),
        (&json!("my_duo"), &json!("2.0"))
    );
    assert_eq!(duo["needed_by"], python, "{duo}");
    // `newer` of the base excludes `limited` 1.0 only for the new Python.
    assert_eq!(
        entry(&run.doc, "moved", "limited")["needed_by"],
        json!([
            requirement("newer", "==1.0", "base.lock"),
            requirement("python", "3.13.*", "project")
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_dropped_conda_package_changes_a_wheel() {
    let project = rebuilt_project().await;
    let run = project.solve("[dependencies]\nnumlib = '<2'\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "dropped"), ["flowio", "two-names"]);
    let numlib = json!([requirement("numlib", "<2", "project")]);
    assert_eq!(entry(&run.doc, "moved", "flowkit")["needed_by"], numlib);
    // Another package of the base already gives the name, in another version.
    let two = entry(&run.doc, "moved", "two-names");
    assert_eq!(
        (&two["to_package"], &two["to"]),
        (&json!("two_names"), &json!("1.5"))
    );
    assert_eq!(two["needed_by"], numlib);
    // The build of `store` in the base needs `numlib >=2`.
    assert_eq!(entry(&run.doc, "moved", "tables")["needed_by"], numlib);
    // `flowduo` needs `two_names`, which gives the name of the dropped `two-names`.
    assert_eq!(entry(&run.doc, "moved", "flowduo")["needed_by"], numlib);

    // Python does not change `store`, and `numlib` does not change `keep`.
    let run = project.solve("[dependencies]\npython = '3.13.*'\nnumlib = '<2'\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tables = entry(&run.doc, "moved", "tables");
    assert_eq!(tables["needed_by"], numlib, "{tables}");
    assert_eq!(
        entry(&run.doc, "moved", "codecs")["needed_by"],
        json!([requirement("python", "3.13.*", "project")])
    );
}

/// The build of `silent` in the base is not in the channel, and its record does not tell why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_each_request_is_named_when_no_dependency_tells_the_cause() {
    let project = rebuilt_project().await;
    let run = project.solve("[dependencies]\nstrict = '*'\ntool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let extra = entry(&run.doc, "moved", "extra");
    assert_eq!(
        extra["needed_by"],
        json!([
            requirement("strict", "*", "project"),
            requirement("tool", "*", "project")
        ])
    );
    assert!(
        text(&extra["reason"])
            .contains("`silent` has another build than in the base, and any request can cause it"),
        "{extra}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_version_that_pypi_does_not_know_replaces_no_wheel() {
    let project = rebuilt_project().await;
    let run = project.solve("[dependencies]\nweird = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let wheels = pypi_versions_in_lock(&project.lock(), "default");
    assert_eq!(wheels.get("weird").map(String::as_str), Some("1.0"));
    assert_eq!(run.doc["moved"], json!([]));
}

fn text(value: &Value) -> &str {
    value.as_str().expect("a text")
}

/// Most requirements are the ones of the real base: `macs3` needs `hmmlearn`, and `r-nloptr` needs
/// the library in `nlopt`. `boost` and `boost-core` stand for `xgboost` and `py-xgboost`.
async fn another_version_project() -> LocalProject {
    let channel = [
        ("python", "3.12.16", "h0_0", vec![]),
        ("pybigwig", "0.3.30", "h0_0", vec!["python"]),
        ("hmmlearn", "0.3.3", "h0_0", vec!["python"]),
        ("macs3", "3.0.5", "h0_0", vec!["python", "hmmlearn >=0.3.2"]),
        ("nlopt", "2.11.0", "h0_0", vec!["python"]),
        (
            "r-nloptr",
            "2.2.1",
            "h0_0",
            vec!["nlopt >=2.11.0,<2.12.0a0"],
        ),
        ("boost-core", "3.4.2", "cpu_0", vec!["python"]),
        (
            "boost",
            "3.4.2",
            "h0_0",
            vec!["python", "boost-core 3.4.2 cpu_0"],
        ),
        ("pair", "2.0", "h0_0", vec!["python"]),
        ("llvmlite", "0.50.0", "h0_0", vec!["python"]),
        (
            "numba",
            "0.68.1",
            "h0_0",
            vec!["python", "llvmlite >=0.50.0,<0.51.0a0"],
        ),
        ("airr", "2.0.0", "h0_0", vec!["python"]),
        ("numexpr", "2.14.2", "h0_0", vec!["python"]),
        ("pandas", "2.3.3", "h0_0", vec!["python"]),
        ("tbb", "2023.2.0", "h0_0", vec![]),
        ("twin", "2.0", "h0_0", vec!["python"]),
        ("twin-base", "2.0", "h0_0", vec!["python"]),
        ("qdldl", "0.1.7.post0", "h0_0", vec!["python"]),
        ("zarr", "3.0", "h0_0", vec!["python"]),
    ];
    let index: [WheelRow; 31] = [
        ("qdldl", "0.1.7", &[]),
        ("cvxpy", "1.9.4", &["qdldl>=0.1.7.post0"]),
        ("zarr", "2.0", &[]),
        ("viewer", "2.0", &["zarr>=3; extra == 'plot'"]),
        ("viewer", "1.0", &[]),
        ("helper", "1.0", &["viewer[plot]"]),
        ("reader", "2.0", &["pybigwig>=0.3.30; extra == 'full'"]),
        ("reader", "1.0", &[]),
        ("numexpr", "2.8.4rc1", &[]),
        ("free", "3.0", &[]),
        ("twin", "1.0", &[]),
        ("pybigwig", "0.3.24", &[]),
        ("pybigwig", "0.3.30", &[]),
        ("hmmlearn", "0.3.0", &[]),
        ("hmmlearn", "0.3.2", &[]),
        ("hmmlearn", "0.3.3", &[]),
        ("nlopt", "2.11.1", &[]),
        ("boost-core", "3.4.1", &[]),
        ("pair", "1.0", &[]),
        ("llvmlite", "0.49.0", &[]),
        ("numba", "0.67.0", &["llvmlite<0.50"]),
        ("airr", "1.5.0", &[]),
        ("airr", "1.7.0", &[]),
        (
            "scirpy",
            "0.23.0",
            &["airr>=1.6.1", "nlopt; extra == 'fit'"],
        ),
        ("scirpy", "0.12.0", &[]),
        ("dandelion", "1.0", &["airr>=1.8; sys_platform == 'win32'"]),
        ("numexpr", "2.7.0", &[]),
        ("numexpr", "2.9.0", &[]),
        ("tbb", "2023.1.0", &[]),
        ("free", "1.0", &[]),
        ("free", "2.0", &[]),
    ];
    let base: Vec<_> = channel.iter().map(|row| (row.0, row.1, row.2)).collect();
    let mut channel = channel.to_vec();
    channel.push(("numexpr", "2.13.0", "h0_0", vec!["python"]));
    channel.push(("picker", "1.0", "h0_0", vec!["python", "numexpr <2.14"]));
    channel.push(("free", "3.0", "h0_0", vec!["python"]));
    channel.push(("freer", "1.0", "h0_0", vec!["python", "free"]));
    channel.push(("viewer", "3.0", "h0_0", vec!["python"]));
    channel.push(("gallery", "1.0", "h0_0", vec!["python", "viewer"]));
    LocalProject::new(
        &channel,
        &index,
        &base,
        &[
            ("scirpy", "0.23.0"),
            ("dandelion", "1.0"),
            ("free", "1.0"),
            ("cvxpy", "1.9.4"),
            ("viewer", "2.0"),
            ("helper", "1.0"),
            ("reader", "2.0"),
        ],
        |repodata| {
            let packages = &mut repodata["packages.conda"];
            packages["pair-2.0-h0_0.conda"]["purls"] =
                json!(["pkg:pypi/pair", "pkg:pypi/pair-core"]);
            packages["tbb-2023.2.0-h0_0.conda"]["purls"] = json!(["pkg:pypi/tbb"]);
            packages["twin-base-2.0-h0_0.conda"]["purls"] = json!(["pkg:pypi/twin"]);
            packages["pandas-2.3.3-h0_0.conda"]["constrains"] = json!(["numexpr >=2.8.4"]);
            packages["tbb-2023.2.0-h0_0.conda"]["constrains"] = json!(["numexpr >=2.0"]);
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_pypi_request_replaces_a_conda_package_that_nothing_needs() {
    let project = another_version_project().await;
    let base = conda_versions_in_lock(&project.tmp.path().join("pixi.lock"), "default");
    let run = project.solve("[pypi-dependencies]\npyBigWig = '==0.3.24'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let mut expected = base.clone();
    assert!(expected.remove("pybigwig").is_some());
    assert_eq!(conda_versions_in_lock(&project.lock(), "default"), expected);
    let wheels = pypi_versions_in_lock(&project.lock(), "default");
    assert_eq!(wheels.get("pybigwig").map(String::as_str), Some("0.3.24"));
    assert_eq!(
        run.doc["moved"],
        json!([{
            "name": "pybigwig", "from": "0.3.30", "to": "0.3.24",
            "ecosystem": "conda", "to_ecosystem": "pypi", "to_package": "pybigwig",
            "environment": "default", "platform": "linux-64",
            "reason": "the wheel `pybigwig` 0.3.24 replaces the conda package `pybigwig` 0.3.30, because the project requests `pybigwig ==0.3.24` from PyPI",
            "needed_by": [requirement("pybigwig", "==0.3.24", "project")],
            "suggestion": null, "pin": null, "warning": null,
        }])
    );
    assert_eq!(run.doc["dropped"], json!([]));

    // Scenario: The request leaves.
    let run = project.solve("[pypi-dependencies]\nfree = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(conda_versions_in_lock(&project.lock(), "default"), base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_the_requirement_of_another_package_is_a_bound() {
    let project = another_version_project().await;
    // `numexpr 2.9.0` is in the bound of `constrains` of `pandas`. The requirement of `dandelion` on
    // `airr` is for another platform.
    for (request, name, version) in [
        ("hmmlearn = '<0.3.3'", "hmmlearn", "0.3.2"),
        ("hmmlearn = '==0.3.2'", "hmmlearn", "0.3.2"),
        ("numexpr = '<2.14'", "numexpr", "2.9.0"),
        ("airr = '<2'", "airr", "1.7.0"),
    ] {
        let run = project.solve(&format!("[pypi-dependencies]\n{request}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{request}: {}", run.stderr);
        let wheels = pypi_versions_in_lock(&project.lock(), "default");
        assert_eq!(
            wheels.get(name).map(String::as_str),
            Some(version),
            "{request}"
        );
        assert_eq!(wheels["scirpy"], "0.23.0");
        let conda = conda_versions_in_lock(&project.lock(), "default");
        assert!(!conda.contains_key(name), "{request}: {conda:?}");
        assert_eq!(conda["macs3"], "3.0.5");
        assert_eq!(names_of(&run.doc, "moved"), [name]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_that_cannot_replace_the_conda_package_names_the_cause() {
    let project = another_version_project().await;
    let mut wrong = Vec::new();
    for (manifest, name, line) in [
        // Scenario: Another package of the base needs the version of the base.
        (
            "[pypi-dependencies]\nhmmlearn = '==0.3.0'",
            "hmmlearn",
            "The wheel `hmmlearn` can replace the conda package `hmmlearn` 0.3.3 only in a version that these packages of the environment permit: `macs3` 3.0.5 requires `hmmlearn >=0.3.2`.",
        ),
        (
            "[pypi-dependencies]\nairr = '==1.5.0'",
            "airr",
            "The wheel `airr` can replace the conda package `airr` 2.0.0 only in a version that these packages of the environment permit: `scirpy` 0.23.0 requires `airr >=1.6.1`.",
        ),
        // PyPI has 1.5.0 and 1.7.0. The bound excludes only a part of the request.
        (
            "[pypi-dependencies]\nairr = '<1.9,!=1.7.0'",
            "airr",
            "The wheel `airr` can replace the conda package `airr` 2.0.0 only in a version that these packages of the environment permit: `scirpy` 0.23.0 requires `airr >=1.6.1`.",
        ),
        // `tbb` permits this version.
        (
            "[pypi-dependencies]\nnumexpr = '==2.7.0'",
            "numexpr",
            "The wheel `numexpr` can replace the conda package `numexpr` 2.14.2 only in a version that these packages of the environment permit: `pandas` 2.3.3 permits only `numexpr >=2.8.4`.",
        ),
        // `numexpr 2.8.4rc1` is lower than 2.8.4, and `qdldl 0.1.7` is lower than its post release.
        (
            "[pypi-dependencies]\nnumexpr = '==2.8.4rc1'",
            "numexpr",
            "The wheel `numexpr` can replace the conda package `numexpr` 2.14.2 only in a version that these packages of the environment permit: `pandas` 2.3.3 permits only `numexpr >=2.8.4`.",
        ),
        (
            "[pypi-dependencies]\nqdldl = '==0.1.7'",
            "qdldl",
            "The wheel `qdldl` can replace the conda package `qdldl` 0.1.7.post0 only in a version that these packages of the environment permit: `cvxpy` 1.9.4 requires `qdldl >=0.1.7.post0`.",
        ),
        // A request, or `helper` of the base, asks for the extra that has the requirement.
        (
            "[pypi-dependencies]\npybigwig = '==0.3.24'\nreader = { extras = ['full'] }",
            "pybigwig",
            "The wheel `pybigwig` can replace the conda package `pybigwig` 0.3.30 only in a version that these packages of the environment permit: `reader` 2.0 requires `pybigwig >=0.3.30 ; extra == 'full'`.",
        ),
        (
            "[pypi-dependencies]\nzarr = '==2.0'",
            "zarr",
            "The wheel `zarr` can replace the conda package `zarr` 3.0 only in a version that these packages of the environment permit: `viewer` 2.0 requires `zarr >=3 ; extra == 'plot'`.",
        ),
        // Scenario: Something needs the conda package itself.
        (
            "[pypi-dependencies]\nnlopt = '==2.11.1'",
            "nlopt",
            "The environment has the conda package `nlopt` 2.11.0, and no wheel can replace it: `r-nloptr` 2.2.1 requires `nlopt >=2.11.0,<2.12.0a0` and is not a Python package.",
        ),
        (
            "[pypi-dependencies]\nboost-core = '==3.4.1'",
            "boost-core",
            "The environment has the conda package `boost-core` 3.4.2, and no wheel can replace it: `boost` 3.4.2 requires `boost-core 3.4.2 cpu_0`.",
        ),
        (
            "[pypi-dependencies]\npair = '==1.0'",
            "pair",
            "The environment has the conda package `pair` 2.0, and no wheel can replace it: it also gives the Python package `pair-core`.",
        ),
        (
            "[pypi-dependencies]\ntbb = '==2023.1.0'",
            "tbb",
            "The environment has the conda package `tbb` 2023.2.0, and no wheel can replace it: it is not a Python package.",
        ),
        (
            "[pypi-dependencies]\ntwin = '==1.0'",
            "twin",
            "The environment has the conda package `twin` 2.0, and no wheel can replace it: the conda package `twin-base` 2.0 also gives `twin`.",
        ),
        (
            "[dependencies]\npybigwig = '*'\n[pypi-dependencies]\npybigwig = '==0.3.24'",
            "pybigwig",
            "The environment has the conda package `pybigwig` 0.3.30, and no wheel can replace it: `pybigwig` is also a conda request.",
        ),
    ] {
        fs::remove_file(project.lock()).ok();
        let run = project.solve(manifest);
        assert_eq!(
            run.code,
            i32::from(EXIT_CONFLICT),
            "{manifest}: {}",
            run.stderr
        );
        assert!(!project.lock().exists());
        let conflict = &run.doc["conflict"];
        assert_eq!(conflict["chain"].as_array().expect("chain").len(), 1);
        assert_eq!(conflict["chain"][0]["name"], name);
        let reason = text(&conflict["reason"]);
        if reason.lines().last() != Some(line) {
            wrong.push(format!("{manifest}: {reason}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_two_requests_replace_a_package_and_the_one_that_it_needs() {
    let project = another_version_project().await;
    let run = project.solve("[pypi-dependencies]\nllvmlite = '==0.49.0'\nnumba = '==0.67.0'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let conda = conda_versions_in_lock(&project.lock(), "default");
    assert!(!conda.contains_key("numba") && !conda.contains_key("llvmlite"));
    assert_eq!(names_of(&run.doc, "moved"), ["llvmlite", "numba"]);

    // `numba` stays, thus its requirement is a bound.
    let run = project.solve("[pypi-dependencies]\nllvmlite = '==0.49.0'");
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
    let reason = text(&run.doc["conflict"]["reason"]);
    assert!(
        reason.ends_with("`numba` 0.68.1 requires `llvmlite >=0.50.0,<0.51.0a0`."),
        "{reason}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_request_that_the_base_satisfies_moves_nothing() {
    let project = another_version_project().await;
    let base = conda_versions_in_lock(&project.tmp.path().join("pixi.lock"), "default");
    for request in [
        "pybigwig = '*'",
        "pybigwig = '>=0.3.24'",
        "pybigwig = '==0.3.30'",
    ] {
        let run = project.solve(&format!("[pypi-dependencies]\n{request}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{request}: {}", run.stderr);
        assert_eq!(run.doc["moved"], json!([]), "{request}");
        assert_eq!(
            conda_versions_in_lock(&project.lock(), "default"),
            base,
            "{request}"
        );
        let wheels = pypi_versions_in_lock(&project.lock(), "default");
        assert!(!wheels.contains_key("pybigwig"), "{request}: {wheels:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wheel_that_a_request_moves_sets_no_bound() {
    let project = another_version_project().await;
    let run = project.solve("[pypi-dependencies]\nairr = '==1.5.0'\nscirpy = '<0.20'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let wheels = pypi_versions_in_lock(&project.lock(), "default");
    assert_eq!((&*wheels["airr"], &*wheels["scirpy"]), ("1.5.0", "0.12.0"));
    assert_eq!(names_of(&run.doc, "moved"), ["airr", "scirpy"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conda_copy_of_a_wheel_of_the_base_that_leaves_is_in_no_entry() {
    let project = another_version_project().await;
    let manifest = |version: &str| {
        format!("[dependencies]\nfreer = '*'\n[pypi-dependencies]\nfree = '=={version}'")
    };
    for version in ["1.0", "2.0"] {
        let run = project.solve(&manifest(version));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let conda = conda_versions_in_lock(&project.lock(), "default");
        assert!(conda.contains_key("freer") && !conda.contains_key("free"));
        let wheels = pypi_versions_in_lock(&project.lock(), "default");
        assert_eq!(wheels["free"], version);
        if version == "1.0" {
            assert_eq!(run.doc["moved"], json!([]));
        } else {
            assert_eq!(names_of(&run.doc, "moved"), ["free"]);
            let moved = &run.doc["moved"][0];
            assert_eq!(
                (&moved["from"], &moved["to"], &moved["to_ecosystem"]),
                (&json!("1.0"), &json!("2.0"), &json!("pypi"))
            );
            let request = requirement("free", "==2.0", "project");
            assert_eq!(moved["needed_by"], json!([request]));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wheel_of_the_base_whose_conda_copy_leaves_sets_its_bounds() {
    let project = another_version_project().await;
    let run = project
        .solve("[dependencies]\ngallery = '*'\n[pypi-dependencies]\nviewer = '<3'\nzarr = '==2.0'");
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
    let reason = text(&run.doc["conflict"]["reason"]);
    assert!(
        reason.ends_with("`viewer` 2.0 requires `zarr >=3 ; extra == 'plot'`."),
        "{reason}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conflict_explains_only_the_requests_of_its_chain() {
    let project = another_version_project().await;
    let run = project.solve("[pypi-dependencies]\nhmmlearn = '==0.3.0'\nnlopt = '==2.11.1'");
    assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
    let conflict = &run.doc["conflict"];
    assert_eq!(names_of(conflict, "chain"), ["hmmlearn"]);
    let reason = text(&conflict["reason"]);
    assert!(
        reason.contains("`macs3`") && !reason.contains("nlopt"),
        "{reason}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wheel_replaces_a_conda_package_in_a_named_environment_only() {
    let project = another_version_project().await;
    let run = project.solve("[envs.legacy.pypi-dependencies]\npybigwig = '==0.3.24'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "moved"), ["pybigwig"]);
    assert_eq!(run.doc["moved"][0]["environment"], "legacy");
    let conda = conda_versions_in_lock(&project.lock(), "default");
    assert_eq!(conda["pybigwig"], "0.3.30");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_package_that_conda_also_moves_has_one_entry() {
    let project = another_version_project().await;
    let run =
        project.solve("[dependencies]\npicker = '*'\n[pypi-dependencies]\nnumexpr = '==2.9.0'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(names_of(&run.doc, "moved"), ["numexpr"]);
    let moved = &run.doc["moved"][0];
    assert_eq!(
        (&moved["from"], &moved["to"], &moved["to_ecosystem"]),
        (&json!("2.14.2"), &json!("2.9.0"), &json!("pypi"))
    );
    let conda = conda_versions_in_lock(&project.lock(), "default");
    assert!(conda.contains_key("picker") && !conda.contains_key("numexpr"));
}

const BOTH_PLATFORMS: [&str; 2] = ["linux-64", "linux-aarch64"];

/// `(name, version, depends)`. The version can have a build: `1.0-h1_1`.
type ToolRow = (&'static str, &'static str, Vec<&'static str>);

/// A base on two platforms, with one channel for `default` and another one for `tools`.
struct ToolsProject {
    tmp: TempDir,
}

impl ToolsProject {
    /// The base has the packages of `default` and `tools`, which are names and versions of the
    /// two channels.
    fn new(
        forge: &[ToolRow],
        bio: &[ToolRow],
        default: &[(&str, &str)],
        tools: &[(&str, &str)],
    ) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let mut envs = String::new();
        let mut packages = String::new();
        let mut urls = Vec::new();
        for (env, dir, rows, base) in [
            ("default", "conda-forge", forge, default),
            ("tools", "bioconda", bio, tools),
        ] {
            let dir = tmp.path().join(dir);
            let url = file_channel_url(&dir);
            let rows_of = |subdir| {
                let row = |(name, version, depends): &ToolRow| {
                    let (version, build) = version.split_once('-').unwrap_or((version, "h0_0"));
                    CondaPkgSpec {
                        name,
                        version,
                        build,
                        subdir,
                        depends: depends.clone(),
                    }
                };
                (subdir, rows.iter().map(row).collect())
            };
            let mut channel = vec![("noarch", vec![])];
            channel.extend(BOTH_PLATFORMS.map(rows_of));
            write_conda_channel(&dir, &channel);
            envs.push_str(&format!(
                "  {env}:\n    channels:\n    - url: {url}\n    packages:\n"
            ));
            for subdir in BOTH_PLATFORMS {
                envs.push_str(&format!("      {subdir}:"));
                envs.push_str(if base.is_empty() { " []\n" } else { "\n" });
                for (name, version) in base {
                    let row = rows.iter().find(|row| (row.0, row.1) == (*name, *version));
                    let (depends, constrains) =
                        split_constrains(&row.expect("a package of the channel").2);
                    let (depends, constrains) = (json!(depends), json!(constrains));
                    let file = format!("{url}{subdir}/{name}-{version}-h0_0.conda");
                    envs.push_str(&format!("      - conda: {file}\n"));
                    packages.push_str(&format!(
                        "- conda: {file}\n  subdir: {subdir}\n  sha256: {SHA256_A}\n  md5: {MD5_A}\n  depends: {depends}\n  constrains: {constrains}\n"
                    ));
                }
            }
            urls.push(url);
        }
        fs::write(
            tmp.path().join("pixi.lock"),
            format!(
                "version: 7\nplatforms:\n- name: linux-64\n- name: linux-aarch64\nenvironments:\n{envs}packages:\n{packages}"
            ),
        )
        .expect("write base lock");
        fs::write(
            tmp.path().join("channels.toml"),
            format!(
                "[default]\nconda_channels = [\"{}\"]\npypi_indexes = [\"http://127.0.0.1:1/simple\"]\n\n[tools]\nconda_channels = [\"{}\"]\n",
                urls[0], urls[1]
            ),
        )
        .expect("write channels.toml");
        Self { tmp }
    }

    fn solve(&self, manifest: &str) -> json::JsonRun {
        let path = |name: &str| self.tmp.path().join(name);
        fs::write(path("project.toml"), manifest).expect("write project.toml");
        solve_json(
            &path("pixi.lock"),
            &path("project.toml"),
            &path("channels.toml"),
            &path("project.lock"),
            &path("cache"),
        )
    }

    fn replace_in(&self, file: &str, from: &str, to: &str) {
        let path = self.tmp.path().join(file);
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains(from), "{file} has no {from}");
        fs::write(path, text.replace(from, to)).expect("write");
    }

    /// The channel of `tools` does not list `file` any more, and the base still has it.
    fn withdraw(&self, file: &str) {
        for platform in BOTH_PLATFORMS {
            let repodata = format!("bioconda/{platform}/repodata.json");
            let path = self.tmp.path().join(&repodata);
            let mut doc: Value =
                serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
            let packages = doc["packages.conda"].as_object_mut().expect("packages");
            packages.remove(file).expect("an archive of the channel");
            fs::write(&path, doc.to_string()).expect("write");
            let of_lock = |sha256: &str| {
                format!("/{platform}/{file}\n  subdir: {platform}\n  sha256: {sha256}")
            };
            let own = of_lock(&fake_sha256(file));
            self.replace_in("pixi.lock", &of_lock(SHA256_A), &own);
        }
    }

    /// The packages of `tools` and of `default`, which are the same ones on each platform.
    fn locked(&self) -> [Vec<(String, String)>; 2] {
        ["tools", "default"].map(|env| {
            let lock = self.tmp.path().join("project.lock");
            let [first, second] = BOTH_PLATFORMS.map(|platform| {
                let versions = conda_versions_on(&lock, env, platform);
                versions.into_iter().collect::<Vec<_>>()
            });
            assert_eq!(first, second, "{env}");
            first
        })
    }

    fn conflict(&self, manifest: &str) -> Value {
        let run = self.solve(manifest);
        assert_eq!(run.code, i32::from(EXIT_CONFLICT), "{}", run.stderr);
        assert!(!self.tmp.path().join("project.lock").exists());
        run.doc["conflict"].clone()
    }
}

fn versions(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    let rows = rows.iter();
    rows.map(|(name, version)| (name.to_string(), version.to_string()))
        .collect()
}

/// `default` has R 4.6.2 and an R package.
fn project_with_r(bio: &[ToolRow]) -> ToolsProject {
    let forge = [
        ("r-base", "4.6.2", vec![]),
        ("r-ggplot2", "4.0.4", vec!["r-base >=4.6,<4.7.0a0"]),
    ];
    ToolsProject::new(&forge, bio, &BASE_WITH_R, &[])
}

const BASE_WITH_R: [(&str, &str); 2] = [("r-base", "4.6.2"), ("r-ggplot2", "4.0.4")];

#[test]
fn scenario_a_tool_that_needs_r_installs_with_no_r_in_tools() {
    let project = project_with_r(&[
        ("r-base", "4.3.3", vec![]),
        ("openjdk", "25.0.1", vec![]),
        ("picard", "2.20.4", vec!["openjdk"]),
        ("picard", "3.5.0", vec!["openjdk >=17", "r-base"]),
    ]);
    let run = project.solve("[tools.dependencies]\npicard = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("openjdk", "25.0.1"), ("picard", "3.5.0")]);
    assert_eq!(project.locked(), [tools, versions(&BASE_WITH_R)]);
    assert_eq!(run.doc["older"], json!([]));
}

#[test]
fn scenario_the_channel_has_a_newer_r_than_the_project() {
    let project = project_with_r(&[
        ("r-base", "4.6.2", vec![]),
        ("r-base", "4.6.3", vec![]),
        ("r-base", "4.7.0", vec![]),
        ("picard", "3.5.0", vec!["r-base"]),
        ("samtools", "1.22.1", vec![]),
    ]);
    for (name, version) in [("picard", "3.5.0"), ("samtools", "1.22.1")] {
        let run = project.solve(&format!("[tools.dependencies]\n{name} = '*'"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{name}: {}", run.stderr);
        let tools = versions(&[(name, version)]);
        assert_eq!(project.locked(), [tools, versions(&BASE_WITH_R)]);
    }
}

#[test]
fn scenario_a_tool_needs_another_version_of_r() {
    for (r, needs) in [
        ("4.4.3", "r-base >=4.4,<4.5.0a0"),
        ("4.7.0", "r-base >=4.7"),
    ] {
        let project = project_with_r(&[("r-base", r, vec![]), ("faqcs", "2.0", vec![needs])]);
        let conflict = project.conflict("[tools.dependencies]\nfaqcs = '*'");
        assert_eq!(
            conflict["reason"],
            format!(
                "resolved `tools` environment contains forbidden R package \"r-base\" {r}; `tools` must contain zero R packages\n{R_OF_DEFAULT}"
            )
        );
    }
}

const R_OF_DEFAULT: &str = "`tools` uses the R of `default`, which is 4.6.2.";

#[test]
fn scenario_a_tool_needs_a_version_of_r_that_tools_cannot_get() {
    let project = project_with_r(&[
        ("r-base", "4.6.5", vec![]),
        ("old", "2.0", vec!["r-base >=4.4,<4.5.0a0"]),
        ("new", "2.0", vec!["r-base >=4.7"]),
        ("other", "2.0", vec!["r-basement"]),
    ]);
    for name in ["old", "new"] {
        let conflict = project.conflict(&format!("[tools.dependencies]\n{name} = '*'"));
        assert_eq!(names_of(&conflict, "chain"), [name]);
        let reason = text(&conflict["reason"]);
        assert!(reason.contains("r-base >=4."), "{reason}");
        assert_eq!(reason.lines().last(), Some(R_OF_DEFAULT), "{reason}");
    }
    let conflict = project.conflict("[tools.dependencies]\nother = '*'");
    assert!(!text(&conflict["reason"]).contains(R_OF_DEFAULT));
}

#[test]
fn scenario_the_newest_version_of_a_tool_cannot_use_the_r_of_default() {
    for (needs, named) in [
        ("r-base >=4.4,<4.5.0a0", "\"r-base\" 4.4.3"),
        ("r-base >=4.7", "\"r-base\" 4.7.0"),
        ("r-abc", "\"r-abc\" 1.0"),
    ] {
        let project = project_with_r(&[
            ("r-base", "4.4.3", vec![]),
            ("r-base", "4.7.0", vec![]),
            ("r-abc", "1.0", vec!["r-base >=4.4,<4.5.0a0"]),
            ("demo", "1.0", vec![]),
            ("demo", "2.0", vec![needs]),
        ]);
        for request in ["*", ">=1.0"] {
            let conflict = project.conflict(&format!("[tools.dependencies]\ndemo = '{request}'"));
            let reason = text(&conflict["reason"]);
            assert!(reason.contains(named), "{needs}, {request}: {reason}");
        }
        let run = project.solve("[tools.dependencies]\ndemo = '==1.0'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{needs}: {}", run.stderr);
        let tools = versions(&[("demo", "1.0")]);
        assert_eq!(project.locked(), [tools, versions(&BASE_WITH_R)]);
    }
}

#[test]
fn scenario_the_newest_build_of_a_tool_needs_an_r_package() {
    // `1.0` and `1.0.0` are the same version, thus the build number decides.
    for old in ["1.0", "1.0.0"] {
        let project = project_with_r(&[
            ("r-base", "4.4.3", vec![]),
            ("r-abc", "1.0", vec!["r-base >=4.4,<4.5.0a0"]),
            ("demo", old, vec![]),
            ("demo", "1.0-h1_1", vec!["r-abc"]),
            ("atool", "1.0", vec![]),
        ]);
        for other in ["", "atool = '*'"] {
            let conflict =
                project.conflict(&format!("[tools.dependencies]\ndemo = '==1.0'\n{other}"));
            let reason = text(&conflict["reason"]);
            assert!(reason.contains("\"r-abc\" 1.0"), "{old}: {reason}");
        }
    }
}

#[test]
fn scenario_a_tool_that_installs_without_the_r_of_default_also_installs_with_it() {
    // Without the R of `default`, no R solves for `r-abc`, thus the solver takes `demo` 1.0.
    let project = project_with_r(&[
        ("r-abc", "1.0", vec!["r-base >=4.6,<4.7.0a0"]),
        ("demo", "1.0", vec![]),
        ("demo", "2.0", vec!["r-abc"]),
    ]);
    let run = project.solve("[tools.dependencies]\ndemo = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("demo", "1.0")]);
    assert_eq!(project.locked(), [tools, versions(&BASE_WITH_R)]);
    let older = &run.doc["older"][0];
    let found = (&older["version"], &older["newest"], &older["request"]);
    assert_eq!(found, (&json!("1.0"), &json!("2.0"), &Value::Null));
}

#[test]
fn a_tool_that_keeps_the_base_can_use_the_r_of_default() {
    // The newest `demo` cannot use the R of `default`, but the base holds `demo` at 2.0, which can.
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-base", "4.3.3", vec![]),
            ("lib", "2.0", vec![]),
            ("lib", "1.0", vec![]),
            ("keeper", "1.0", vec!["lib >=2"]),
            ("leaver", "1.0", vec!["lib2 >=2"]),
            ("lib2", "1.0", vec![]),
            ("lib2", "2.0", vec![]),
            ("demo", "1.0", vec!["lib2 <2"]),
            ("demo", "2.0", vec!["lib2 <2", "r-base"]),
            ("demo", "3.0", vec!["lib2 <2", "lib <2", "r-base <4.4"]),
        ],
        &[("r-base", "4.6.2")],
        &[
            ("keeper", "1.0"),
            ("leaver", "1.0"),
            ("lib", "2.0"),
            ("lib2", "2.0"),
        ],
    );
    let run = project.solve("[tools.dependencies]\ndemo = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let [tools, _] = project.locked();
    assert!(
        tools.contains(&("demo".to_string(), "2.0".to_string())),
        "{tools:?}"
    );
}

#[test]
fn scenario_a_newer_tool_that_can_use_the_r_of_default_stops_nothing() {
    // Without the R of `default`, `r-base` 4.3.3 takes `lib` 1.0 into `tools`, thus `atool` is newer.
    for (manifest, atool) in [
        ("atool = '*'\npicard = '*'", vec!["lib <2"]),
        ("atool = '*'", vec!["lib <2", "r-base"]),
    ] {
        let project = ToolsProject::new(
            &[("r-base", "4.6.2", vec![])],
            &[
                ("r-base", "4.3.3", vec!["lib <2"]),
                ("lib", "1.0", vec![]),
                ("lib", "2.0", vec![]),
                ("atool", "1.0", vec!["r-base"]),
                ("atool", "2.0", atool),
                ("picard", "3.5.0", vec!["r-base"]),
            ],
            &[("r-base", "4.6.2")],
            &[("lib", "2.0")],
        );
        let run = project.solve(&format!("[tools.dependencies]\n{manifest}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{manifest}: {}", run.stderr);
        let [tools, _] = project.locked();
        for package in versions(&[("atool", "1.0"), ("lib", "2.0")]) {
            assert!(tools.contains(&package), "{tools:?}");
        }
        let older = &run.doc["older"][0];
        let request = requirement("atool", ">=2.0", "project");
        assert_eq!(
            (&older["name"], &older["request"]),
            (&json!("atool"), &request)
        );
    }
}

#[test]
fn scenario_a_newer_tool_does_not_take_a_tool_that_needs_r_back() {
    // Without the R of `default`, `picard` 2.20.4 moves `openjdk`, and then `atool` 2.0 comes too.
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("openjdk", "11.0", vec![]),
            ("openjdk", "25.0", vec![]),
            ("picard", "2.20.4", vec!["openjdk <17"]),
            ("picard", "3.5.0", vec!["openjdk >=17", "r-base"]),
            ("atool", "1.0", vec!["openjdk"]),
            ("atool", "2.0", vec!["openjdk <17"]),
        ],
        &[("r-base", "4.6.2")],
        &[("openjdk", "25.0")],
    );
    let run = project.solve("[tools.dependencies]\npicard = '*'\natool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("atool", "1.0"), ("openjdk", "25.0"), ("picard", "3.5.0")]);
    assert_eq!(project.locked(), [tools, versions(&[("r-base", "4.6.2")])]);
    assert_eq!(names_of(&run.doc, "older"), ["atool"; 2]);
}

#[test]
fn scenario_a_dependency_with_an_r_package_gives_way_to_an_older_one() {
    let project = project_with_r(&[
        ("r-base", "4.3.3", vec![]),
        ("r-abc", "1.0", vec!["r-base"]),
        ("helper", "1.0", vec![]),
        ("helper", "2.0", vec!["r-abc"]),
        ("demo", "1.0", vec!["r-base", "helper"]),
    ]);
    let run = project.solve("[tools.dependencies]\ndemo = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("demo", "1.0"), ("helper", "1.0")]);
    assert_eq!(project.locked(), [tools, versions(&BASE_WITH_R)]);
}

#[test]
fn scenario_a_tool_that_only_excludes_the_r_of_default_installs() {
    let excludes = vec!["constrains r-base <4.5"];
    for demo in [
        vec![("demo", "2.0", excludes.clone())],
        vec![("demo", "1.0", vec![]), ("demo", "2.0", excludes.clone())],
    ] {
        let project = project_with_r(&demo);
        let run = project.solve("[tools.dependencies]\ndemo = '*'");
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let tools = versions(&[("demo", "2.0")]);
        assert_eq!(project.locked(), [tools, versions(&BASE_WITH_R)]);
        assert_eq!(run.doc["older"], json!([]));
    }
}

#[test]
fn a_tool_that_only_excludes_the_r_of_default_can_drop_the_base_when_each_version_does() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("lib", "1.0", vec![]),
            ("lib", "2.0", vec![]),
            ("keeper", "1.0", vec!["lib >=2"]),
            ("demo", "1.0", vec!["lib <2"]),
            ("demo", "2.0", vec!["lib <2", "constrains r-base <4.5"]),
        ],
        &[("r-base", "4.6.2")],
        &[("lib", "2.0"), ("keeper", "1.0")],
    );
    let run = project.solve("[tools.dependencies]\ndemo = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("demo", "2.0"), ("lib", "1.0")]);
    assert_eq!(project.locked()[0], tools);
}

#[test]
fn scenario_a_withdrawn_tool_cannot_use_the_moved_r() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![]), ("r-base", "4.7.0", vec![])],
        &[
            ("r-base", "4.6.2", vec![]),
            ("demo", "1.0", vec![]),
            ("demo", "2.0", vec!["r-base >=4.6,<4.7.0a0"]),
        ],
        &[("r-base", "4.6.2")],
        &[("demo", "2.0")],
    );
    project.withdraw("demo-2.0-h0_0.conda");
    let demo = "[tools.dependencies]\ndemo = '*'";
    let run = project.solve(demo);
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    assert_eq!(project.locked()[0], versions(&[("demo", "2.0")]));
    fs::remove_file(project.tmp.path().join("project.lock")).expect("remove");
    let conflict = project.conflict(&format!("[dependencies]\nr-base = '>=4.7'\n{demo}"));
    let reason = text(&conflict["reason"]);
    assert!(reason.contains("\"r-base\" 4.6.2"), "{reason}");
}

#[test]
fn a_withdrawn_tool_of_the_project_can_use_the_r_of_default() {
    // `other` moves `lib`, thus `keeper` leaves. `helper` 2.0 needs an R package.
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-abc", "1.0", vec![]),
            ("lib", "1.0", vec![]),
            ("lib", "2.0", vec![]),
            ("keeper", "1.0", vec!["lib >=2"]),
            ("helper", "1.0", vec![]),
            ("helper", "2.0", vec!["r-abc"]),
            ("other", "1.0", vec!["lib <2", "helper"]),
            ("demo", "1.0", vec!["r-base"]),
        ],
        &[("r-base", "4.6.2")],
        &[("lib", "2.0"), ("keeper", "1.0"), ("demo", "1.0")],
    );
    project.withdraw("demo-1.0-h0_0.conda");
    let run = project.solve("[tools.dependencies]\ndemo = '*'\nother = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = [
        ("demo", "1.0"),
        ("helper", "1.0"),
        ("lib", "1.0"),
        ("other", "1.0"),
    ];
    assert_eq!(project.locked()[0], versions(&tools));
}

#[test]
fn an_older_withdrawn_tool_is_no_answer_for_a_newer_one() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-base", "4.3.3", vec![]),
            ("demo", "1.0", vec!["constrains r-base >=4.6"]),
            ("demo", "2.0", vec!["r-base <4.4"]),
            ("picard", "3.5.0", vec!["r-base"]),
        ],
        &[("r-base", "4.6.2")],
        &[("demo", "1.0")],
    );
    project.withdraw("demo-1.0-h0_0.conda");
    let conflict = project.conflict("[tools.dependencies]\ndemo = '*'\npicard = '*'");
    let reason = text(&conflict["reason"]);
    assert!(reason.contains("\"r-base\" 4.3.3"), "{reason}");
}

#[test]
fn scenario_two_tools_that_exclude_each_other_in_their_newest_versions() {
    // Without the R of `default`, the solver takes `first` back to a version that cannot use this R.
    let r = ("r-base", "4.3.3", vec!["lib <2"]);
    let abc = ("r-abc", "1.0", vec![]);
    for (rows, first, base) in [
        (
            vec![
                r.clone(),
                ("picard", "2.0", vec!["lib <2", "r-base <4.4"]),
                ("picard", "3.0", vec!["lib >=2", "r-base"]),
                ("atool", "1.0", vec![]),
                ("atool", "2.0", vec!["lib <2"]),
            ],
            ("picard", "3.0"),
            &[("lib", "2.0")][..],
        ),
        (
            vec![
                r,
                abc,
                ("old", "1.0", vec!["lib", "r-abc"]),
                ("old", "2.0", vec!["lib >=2"]),
                ("atool", "1.0", vec!["lib >=2"]),
                ("atool", "2.0", vec!["lib <2"]),
            ],
            ("old", "2.0"),
            &[],
        ),
        // The newest version of one tool needs an old version of the other one.
        (
            vec![
                ("r-abc", "1.0", vec![]),
                ("tree", "1.0", vec!["r-abc"]),
                ("tree", "2.0", vec!["atool <2"]),
                ("atool", "1.0", vec![]),
                ("atool", "2.0", vec![]),
            ],
            ("tree", "2.0"),
            &[("lib", "2.0")],
        ),
    ] {
        let lib = [("lib", "1.0", vec![]), ("lib", "2.0", vec![])];
        let project = ToolsProject::new(
            &[("r-base", "4.6.2", vec![])],
            &[&lib[..], &rows].concat(),
            &[("r-base", "4.6.2")],
            base,
        );
        let run = project.solve(&format!(
            "[tools.dependencies]\n{} = '*'\natool = '*'",
            first.0
        ));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let tools = versions(&[("atool", "1.0"), ("lib", "2.0"), first]);
        assert_eq!(project.locked()[0], tools);
    }
}

#[test]
fn scenario_the_version_of_another_request_leaves_only_an_old_version_of_a_tool() {
    let project = project_with_r(&[
        ("r-abc", "1.0", vec![]),
        ("tree", "0.5", vec![]),
        ("tree", "1.0", vec!["r-abc"]),
        ("tree", "2.0", vec!["atool <2"]),
        ("atool", "1.0", vec![]),
        ("atool", "2.0", vec![]),
    ]);
    let conflict = project.conflict("[tools.dependencies]\ntree = '*'\natool = '>=2.0'");
    let reason = text(&conflict["reason"]);
    assert!(reason.contains("\"r-abc\" 1.0"), "{reason}");
}

#[test]
fn scenario_the_need_of_another_request_leaves_only_an_old_version_of_a_tool() {
    // `hmftools-sage` and `trimmomatic` of 2026-12-31.
    let project = project_with_r(&[
        ("r-abc", "1.0", vec![]),
        ("openjdk", "21.0", vec![]),
        ("openjdk", "25.0", vec![]),
        ("sage", "2.2", vec!["openjdk >=8"]),
        ("sage", "4.0", vec!["openjdk >=9", "r-abc"]),
        ("sage", "5.0", vec!["openjdk >=9,<=21"]),
        ("trimmomatic", "0.40", vec!["openjdk"]),
        ("trimmomatic", "0.42", vec!["openjdk >=25"]),
    ]);
    let conflict = project.conflict("[tools.dependencies]\nsage = '*'\ntrimmomatic = '>=0.42'");
    let reason = text(&conflict["reason"]);
    assert!(reason.contains("\"r-abc\" 1.0"), "{reason}");
    let run = project.solve("[tools.dependencies]\nsage = '*'\ntrimmomatic = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = [
        ("openjdk", "21.0"),
        ("sage", "5.0"),
        ("trimmomatic", "0.40"),
    ];
    assert_eq!(project.locked()[0], versions(&tools));
}

#[test]
fn a_tool_can_use_the_r_with_an_older_version_of_another_tool() {
    // Alone, `first` 2.0 can use the R with `other` 1.0, which the project excludes.
    let project = project_with_r(&[
        ("r-abc", "1.0", vec![]),
        ("first", "1.0", vec![]),
        ("first", "2.0", vec!["other"]),
        ("other", "1.0", vec![]),
        ("other", "2.0", vec!["r-abc"]),
        ("other", "3.0", vec!["first <2"]),
    ]);
    let run = project.solve("[tools.dependencies]\nfirst = '*'\nother = '>=2.0'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = [("first", "1.0"), ("other", "3.0")];
    assert_eq!(project.locked()[0], versions(&tools));
    let older = &run.doc["older"][0];
    assert_eq!([&older["name"], &older["newest"]], ["first", "2.0"]);
}

#[test]
fn scenario_the_version_of_another_request_selects_the_channel_of_a_dependency() {
    let project = project_with_r(&[
        ("r-abc", "1.0", vec![]),
        ("zzz", "1.0", vec![]),
        ("lib", "1.0", vec![]),
        ("lib", "2.0", vec![]),
        ("bold", "1.0", vec!["lib", "r-abc"]),
        ("bold", "2.0", vec!["lib >=2", "zzz >=2"]),
        ("atool", "1.0", vec!["lib >=2"]),
        ("atool", "2.0", vec!["lib <2"]),
    ]);
    let second = project.tmp.path().join("second");
    let zzz = |subdir| {
        let spec = CondaPkgSpec {
            name: "zzz",
            version: "2.0",
            build: "h0_0",
            subdir,
            depends: vec![],
        };
        (subdir, vec![spec])
    };
    let mut channel = vec![("noarch", vec![])];
    channel.extend(BOTH_PLATFORMS.map(zzz));
    write_conda_channel(&second, &channel);
    let first = file_channel_url(&project.tmp.path().join("bioconda"));
    let both = format!("\"{first}\", \"{}\"", file_channel_url(&second));
    project.replace_in("channels.toml", &format!("\"{first}\""), &both);
    let run = project.solve("[tools.dependencies]\nzzz = '>=2.0'\nbold = '*'\natool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = [
        ("atool", "1.0"),
        ("bold", "2.0"),
        ("lib", "2.0"),
        ("zzz", "2.0"),
    ];
    assert_eq!(project.locked()[0], versions(&tools));
}

#[test]
fn scenario_a_newer_version_that_cannot_use_the_r_needs_a_drop() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-base", "4.3.3", vec!["lib <2"]),
            ("r-abc", "1.0", vec![]),
            ("lib", "1.0", vec![]),
            ("lib", "2.0", vec![]),
            ("lib2", "1.0", vec![]),
            ("lib2", "2.0", vec![]),
            ("keeper", "1.0", vec!["lib >=2"]),
            ("demo", "1.0", vec![]),
            ("demo", "2.0", vec!["r-base", "lib2 <2"]),
            ("demo", "3.0", vec!["r-abc", "lib <2"]),
        ],
        &[("r-base", "4.6.2")],
        &[("lib", "2.0"), ("lib2", "2.0"), ("keeper", "1.0")],
    );
    let run = project.solve("[tools.dependencies]\ndemo = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let older = &run.doc["older"][0];
    assert_eq!(
        [&older["version"], &older["newest"]],
        [&json!("1.0"), &json!("3.0")]
    );
    assert_eq!(older["request"], Value::Null);
    fs::remove_file(project.tmp.path().join("project.lock")).expect("remove");
    let conflict = project.conflict("[tools.dependencies]\ndemo = '>=2.0'");
    let reason = text(&conflict["reason"]);
    assert!(reason.contains("\"r-abc\" 1.0"), "{reason}");
}

#[test]
fn scenario_a_newer_tool_that_needs_no_r_does_not_drop_the_base() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-base", "4.3.3", vec!["lib <2"]),
            ("lib", "1.0", vec![]),
            ("lib", "2.0", vec![]),
            ("keeper", "1.0", vec!["lib >=2"]),
            ("picard", "3.5.0", vec!["r-base"]),
            ("picard", "3.6.0", vec!["lib <2"]),
        ],
        &[("r-base", "4.6.2")],
        &[("lib", "2.0"), ("keeper", "1.0")],
    );
    let run = project.solve("[tools.dependencies]\npicard = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = [("keeper", "1.0"), ("lib", "2.0"), ("picard", "3.5.0")];
    assert_eq!(project.locked()[0], versions(&tools));
    assert_eq!(run.doc["dropped"], json!([]));
    assert_eq!(run.doc["older"][0]["newest"], json!("3.6.0"));
}

#[test]
fn a_conflict_names_the_r_package_of_the_newer_tool() {
    // `demo` 2.0 solves only with the R of `default`, or only without it. `demo` 1.0 then has another
    // R package.
    for r_of_abc in ["r-base >=4.6,<4.7.0a0", "r-base >=4.3,<4.4.0a0"] {
        let project = project_with_r(&[
            ("r-base", "4.3.3", vec![]),
            ("r-abc", "1.0", vec![r_of_abc]),
            ("r-old", "1.0", vec![]),
            ("demo", "1.0", vec!["r-old"]),
            ("demo", "2.0", vec!["r-abc"]),
        ]);
        let conflict = project.conflict("[tools.dependencies]\ndemo = '*'");
        let reason = text(&conflict["reason"]);
        assert!(reason.contains("\"r-abc\" 1.0"), "{r_of_abc}: {reason}");
    }
}

#[test]
fn an_old_tool_for_another_reason_does_not_stop_a_tool_that_needs_r() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-base", "4.3.3", vec![]),
            ("lib", "1.0", vec![]),
            ("lib", "2.0", vec![]),
            ("atool", "1.0", vec![]),
            ("atool", "2.0", vec!["lib <2"]),
            ("picard", "3.5.0", vec!["r-base"]),
        ],
        &[("r-base", "4.6.2")],
        &[("lib", "2.0")],
    );
    let run = project.solve("[tools.dependencies]\natool = '*'\npicard = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("atool", "1.0"), ("lib", "2.0"), ("picard", "3.5.0")]);
    assert_eq!(project.locked(), [tools, versions(&[("r-base", "4.6.2")])]);
}

#[test]
fn scenario_a_tool_needs_r_packages_through_another_package() {
    let project = project_with_r(&[
        ("r-base", "4.3.3", vec![]),
        ("r-recommended", "4.3", vec!["r-base >=4.3,<4.4.0a0"]),
        ("r-abc", "1.0", vec![]),
        // The solver selects a package with one candidate first, thus `r-abc` before this one.
        ("r-direct", "0.9", vec![]),
        ("r-direct", "1.0", vec![]),
        ("helper", "1.0", vec!["r-abc"]),
        ("indirect", "1.0", vec!["helper", "r-recommended"]),
        ("direct", "1.0", vec!["helper", "r-recommended", "r-direct"]),
    ]);
    for (tool, named) in [("indirect", "r-abc"), ("direct", "r-direct")] {
        let conflict = project.conflict(&format!("[tools.dependencies]\n{tool} = '*'"));
        let named = format!("contains forbidden R package \"{named}\" 1.0;");
        assert!(text(&conflict["reason"]).contains(&named), "{conflict}");
    }
}

#[test]
fn scenario_the_two_platforms_have_another_r() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![]), ("r-base", "4.6.3", vec![])],
        &[
            ("demo", "1.0", vec!["r-base ==4.6.2"]),
            ("demo", "2.0", vec!["r-base ==4.6.3"]),
        ],
        &[("r-base", "4.6.2")],
        &[],
    );
    let [first, second] = ["4.6.2", "4.6.3"].map(|r| format!("linux-aarch64/r-base-{r}-"));
    project.replace_in("pixi.lock", &first, &second);
    let run = project.solve("[tools.dependencies]\ndemo = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let lock = project.tmp.path().join("project.lock");
    let found = BOTH_PLATFORMS.map(|platform| conda_versions_on(&lock, "tools", platform));
    let found = found.map(|of| of.into_iter().collect::<Vec<_>>());
    let expected = ["1.0", "2.0"].map(|version| versions(&[("demo", version)]));
    assert_eq!(found, expected);
}

#[test]
fn a_tool_gets_the_build_of_r_too() {
    let project = project_with_r(&[
        ("good", "1.0", vec!["r-base 4.6.2 h0_0"]),
        ("bad", "1.0", vec!["r-base 4.6.2 h1_0"]),
    ]);
    let conflict = project.conflict("[tools.dependencies]\nbad = '*'");
    assert_eq!(names_of(&conflict, "chain"), ["bad"]);
    let run = project.solve("[tools.dependencies]\ngood = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
}

#[test]
fn scenario_a_tool_needs_an_r_package() {
    let project = project_with_r(&[
        ("_r-mutex", "1.0.1", vec![]),
        ("r-base", "4.3.3", vec!["_r-mutex"]),
        ("r-ggplot2", "4.0.4", vec!["r-base >=4.3,<4.4.0a0"]),
        ("r-ggplot2", "4.0.5", vec!["r-base >=4.6,<4.7.0a0"]),
        ("old", "1.0", vec!["r-base", "r-ggplot2 ==4.0.4"]),
        ("new", "1.0", vec!["r-base", "r-ggplot2 ==4.0.5"]),
        ("mixed", "1.0", vec!["r-ggplot2 ==4.0.4", "r-base <4.4"]),
    ]);
    for (tool, version) in [("old", "4.0.4"), ("new", "4.0.5"), ("mixed", "4.0.4")] {
        let conflict = project.conflict(&format!("[tools.dependencies]\n{tool} = '*'"));
        let named = format!("contains forbidden R package \"r-ggplot2\" {version};");
        assert!(text(&conflict["reason"]).contains(&named), "{conflict}");
    }
}

#[test]
fn scenario_a_request_moves_r_in_default() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![]), ("r-base", "4.6.3", vec![])],
        &[("atool", "1.0", vec!["r-base >=4.6.3"])],
        &[("r-base", "4.6.2")],
        &[],
    );
    let run =
        project.solve("[dependencies]\nr-base = '>=4.6.3'\n[tools.dependencies]\natool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let default = versions(&[("r-base", "4.6.3")]);
    assert_eq!(project.locked(), [versions(&[("atool", "1.0")]), default]);
}

#[test]
fn scenario_a_tool_that_needs_r_is_in_the_wrong_section() {
    let bio = [
        ("r-base", "4.3.3", vec![]),
        ("picard", "3.5.0", vec!["r-base"]),
        ("rsem", "1.3.3", vec!["r-base", "r-abc"]),
        ("r-abc", "1.0", vec![]),
    ];
    let conflict = project_with_r(&bio).conflict("[dependencies]\nrsem = '*'");
    assert_eq!(conflict["hint"], Value::Null);
    let conflict = project_with_r(&bio).conflict("[dependencies]\npicard = '*'");
    assert_eq!(
        conflict["hint"],
        "`picard` solves in `tools`: request it in `[tools.dependencies]`"
    );
    let without_r = ToolsProject::new(&[("lib", "1.0", vec![])], &bio, &[("lib", "1.0")], &[]);
    let conflict = without_r.conflict("[dependencies]\npicard = '*'");
    assert_eq!(conflict["hint"], Value::Null);
}

#[test]
fn scenario_the_newer_version_of_an_old_tool_needs_r() {
    let project = ToolsProject::new(
        &[("r-base", "4.6.2", vec![])],
        &[
            ("r-base", "4.3.3", vec![]),
            ("lib", "1.0", vec![]),
            ("lib", "2.0", vec![]),
            ("atool", "1.0", vec![]),
            ("atool", "2.0", vec!["r-base", "lib <2"]),
        ],
        &[("r-base", "4.6.2")],
        &[("lib", "2.0")],
    );
    let run = project.solve("[tools.dependencies]\natool = '*'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let older = &run.doc["older"][0];
    assert_eq!(
        (&older["version"], &older["newest"], &older["request"]),
        (
            &json!("1.0"),
            &json!("2.0"),
            &requirement("atool", ">=2.0", "project")
        )
    );
    let run = project.solve("[tools.dependencies]\natool = '>=2.0'");
    assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
    let tools = versions(&[("atool", "2.0"), ("lib", "1.0")]);
    assert_eq!(project.locked(), [tools, versions(&[("r-base", "4.6.2")])]);
}

/// `default` has only R 4.6.2, thus a request can move it to 4.7.0.
/// The base of `tools` has `keeper`, which needs `lib` 2.0.
fn project_with_movable_r(forge: &[ToolRow], bio: &[ToolRow]) -> ToolsProject {
    let r = [
        ("python", "3.12.16", vec![]),
        ("r-base", "4.6.2", vec![]),
        ("r-base", "4.7.0", vec![]),
    ];
    let base = [("python", "3.12.16"), ("r-base", "4.6.2")];
    let tools = [
        ("lib", "1.0", vec![]),
        ("lib", "2.0", vec![]),
        ("keeper", "1.0", vec!["lib >=2"]),
    ];
    ToolsProject::new(
        &[&r[..], forge].concat(),
        &[&tools[..], bio].concat(),
        &base,
        &[("lib", "2.0"), ("keeper", "1.0")],
    )
}

#[test]
fn scenario_another_request_moves_r_and_a_tool_is_in_the_wrong_section() {
    let project = project_with_movable_r(
        &[],
        &[
            ("old", "1.0", vec!["r-base >=4.6,<4.7.0a0"]),
            ("new", "1.0", vec!["r-base >=4.7"]),
        ],
    );
    for (tool, hint) in [
        ("old", Value::Null),
        (
            "new",
            json!("`new` solves in `tools`: request it in `[tools.dependencies]`"),
        ),
    ] {
        let conflict = project.conflict(&format!("[dependencies]\nr-base = '>=4.7'\n{tool} = '*'"));
        assert_eq!(conflict["hint"], hint, "{tool}: {conflict}");
    }
}

#[test]
fn scenario_a_newer_version_in_default_moves_r_away_from_a_tool() {
    let project = project_with_movable_r(
        &[
            ("demo", "1.0", vec![]),
            ("demo", "2.0", vec!["r-base >=4.7"]),
        ],
        &[("atool", "1.0", vec!["r-base >=4.6,<4.7.0a0"])],
    );
    for (tools, request) in [
        ("", requirement("demo", ">=2.0", "project")),
        ("[tools.dependencies]\natool = '*'", Value::Null),
    ] {
        let run = project.solve(&format!("[dependencies]\ndemo = '*'\n{tools}"));
        assert_eq!(run.code, i32::from(EXIT_OK), "{}", run.stderr);
        let older = &run.doc["older"][0];
        assert_eq!(
            (&older["name"], &older["newest"]),
            (&json!("demo"), &json!("2.0"))
        );
        assert_eq!(older["request"], request);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scenario_a_conda_package_in_place_of_a_pypi_one_moves_r_away_from_a_tool() {
    let project = project_with_movable_r(
        &[
            ("no-wheel", "1.0", vec!["python", "r-base >=4.7"]),
            ("other", "1.0", vec!["python"]),
        ],
        &[
            ("atool", "1.0", vec!["r-base >=4.6,<4.7.0a0"]),
            ("btool", "1.0", vec!["r-base <4.6"]),
            ("ctool", "1.0", vec!["lib <2"]),
        ],
    );
    let source = |name: &str| PypiWheelEntry {
        filename: format!("{name}-1.0.tar.gz"),
        metadata: String::new(),
        is_wheel: false,
    };
    let sources = ["no-wheel", "other"].map(|name| (name, vec![source(name)]));
    let routes = build_pep503_routes(BTreeMap::from(sources));
    let (pypi, _, server) = start_mock_http_server(routes).await;
    project.replace_in("channels.toml", "127.0.0.1:1/", &format!("{pypi}/"));
    let hint_for = |name: &str| {
        json!(format!(
            "conda has a Python package `{name}`: request `{name}` in `[dependencies]`, not from PyPI"
        ))
    };
    for (name, tools, hint) in [
        ("no-wheel", "", hint_for("no-wheel")),
        ("no-wheel", "atool = '*'", Value::Null),
        ("other", "atool = '*'", hint_for("other")),
        // `ctool` drops `keeper` with each `default`.
        ("other", "ctool = '*'", hint_for("other")),
        // `btool` cannot use the R of the base.
        ("other", "btool = '*'", Value::Null),
    ] {
        let conflict = project.conflict(&format!(
            "[pypi-dependencies]\n{name} = '*'\n[tools.dependencies]\n{tools}"
        ));
        assert_eq!(conflict["hint"], hint, "{conflict}");
    }
    server.abort();
}
