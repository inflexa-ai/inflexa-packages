mod json;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cyclonedx_bom::models::bom::{Bom, SpecVersion};
use cyclonedx_bom::validation::Validate;
use inflexa_pkg::error::{EXIT_ERROR, EXIT_NETWORK, EXIT_OK, EXIT_USAGE};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SHA256_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA256_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA256_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA256_D: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SHA256_E: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const MD5_A: &str = "a1111111111111111111111111111111";

type RouteMap = BTreeMap<String, (u16, &'static str, Vec<u8>)>;

async fn start_test_server(routes: RouteMap) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local test HTTP server");
    let addr = listener.local_addr().expect("local addr");
    let routes = Arc::new(routes);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, content_type, body) = routes
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| (404, "text/plain", b"not found".to_vec()));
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
                if socket.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                if socket.write_all(&body).await.is_err() {
                    return;
                }
                if socket.shutdown().await.is_err() {}
            });
        }
    });

    (addr, handle)
}

fn run_sbom_cli(args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    Command::new(bin)
        .arg("sbom")
        .args(args)
        .output()
        .expect("run inflexa-pkg sbom")
}

async fn run_sbom_cli_async(args: &[&str]) -> std::process::Output {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        run_sbom_cli(&refs)
    })
    .await
    .expect("join sbom CLI task")
}

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
}

#[tokio::test]
async fn scenario_two_runs_produce_identical_bytes_without_clock_fields() {
    let mut routes: RouteMap = BTreeMap::new();
    routes.insert(
        "/packages/alpha-1.2.3-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.4\nName: Alpha\nVersion: 1.2.3\nLicense-Expression: LicenseRef-NVIDIA-Proprietary\n".to_vec(),
        ),
    );
    routes.insert(
        "/packages/beta-0.5.0-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.1\nName: beta\nVersion: 0.5.0\nLicense: MIT License\nClassifier: License :: OSI Approved :: MIT License\n".to_vec(),
        ),
    );
    routes.insert(
        "/packages/gamma-2.0.0-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.1\nName: gamma\nVersion: 2.0.0\nLicense: BSD 3-Clause License\n        \n        Copyright (c) 2025 Example Contributors\n        Redistribution and use in source and binary forms, with or without modification, are permitted provided that the conditions of the license are met.\n".to_vec(),
        ),
    );
    routes.insert(
        "/pypi/delta/3.1.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "name": "Delta",
                    "version": "3.1.0",
                    "license_expression": null,
                    "license": "Apache-2.0",
                    "classifiers": null
                }
            }))
            .expect("serialize delta json"),
        ),
    );
    // Wheel without PEP 658 `.metadata` (returns 404) falls back to PyPI JSON API.
    routes.insert(
        "/pypi/epsilon/0.9.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "name": "epsilon",
                    "version": "0.9.0",
                    "license_expression": null,
                    "license": "",
                    "classifiers": ["License :: OSI Approved :: ISC License (ISCL)"]
                }
            }))
            .expect("serialize epsilon json"),
        ),
    );

    let (addr, server) = start_test_server(routes).await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");
    let lock_path = tmp.path().join("project.lock");
    let lock_yaml = format!(
        r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
- name: linux-aarch64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - file:///non-http-local-index/simple
    - {base_url}/simple
    packages:
      linux-64:
      - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
      - conda: https://user:secret@conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-hb9d3cd8_2.conda?token=condaquery#frag
      - conda: https://packages.inflexa.dev/linux-64/r-example-1.0_0-r46h1234_0.conda
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?token=pypiquery#sha256={SHA256_A}
      - pypi: {base_url}/packages/beta-0.5.0-py3-none-any.whl
      - pypi: {base_url}/packages/gamma-2.0.0-py3-none-any.whl
      - pypi: {base_url}/packages/delta-3.1.0.tar.gz
      - pypi: {base_url}/packages/epsilon-0.9.0-py3-none-any.whl
      linux-aarch64:
      - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    - url: https://conda.anaconda.org/bioconda/
    packages:
      linux-64:
      - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
      - conda: https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.conda
packages:
- conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
  sha256: {SHA256_A}
  md5: {MD5_A}
  license: LicenseRef-Public-Domain
- conda: https://user:secret@conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-hb9d3cd8_2.conda?token=condaquery#frag
  sha256: {SHA256_B}
  license: Zlib
- conda: https://packages.inflexa.dev/linux-64/r-example-1.0_0-r46h1234_0.conda
  sha256: {SHA256_D}
  license: GPL-3.0-or-later
- conda: https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.conda
  sha256: {SHA256_C}
  license: MIT AND BSD-3-Clause
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?token=pypiquery#sha256={SHA256_A}
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/packages/beta-0.5.0-py3-none-any.whl
  name: beta
  version: 0.5.0
  sha256: {SHA256_B}
- pypi: {base_url}/packages/gamma-2.0.0-py3-none-any.whl
  name: gamma
  version: 2.0.0
  sha256: {SHA256_C}
- pypi: {base_url}/packages/delta-3.1.0.tar.gz
  name: delta
  version: 3.1.0
  sha256: {SHA256_D}
- pypi: {base_url}/packages/epsilon-0.9.0-py3-none-any.whl
  name: epsilon
  version: 0.9.0
  sha256: {SHA256_E}
"#
    );
    fs::write(&lock_path, &lock_yaml).expect("write lockfile");

    let out_a = tmp.path().join("sbom-a.cdx.json");
    let out_b = tmp.path().join("sbom-b.cdx.json");

    let run_a = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8 path"),
        "--output",
        out_a.to_str().expect("utf8 path"),
    ])
    .await;
    assert_eq!(
        run_a.status.code(),
        Some(i32::from(EXIT_OK)),
        "run A failed: {}",
        String::from_utf8_lossy(&run_a.stderr)
    );

    let run_b = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8 path"),
        "--output",
        out_b.to_str().expect("utf8 path"),
    ])
    .await;
    assert_eq!(
        run_b.status.code(),
        Some(i32::from(EXIT_OK)),
        "run B failed: {}",
        String::from_utf8_lossy(&run_b.stderr)
    );

    let bytes_a = fs::read(&out_a).expect("read sbom A");
    let bytes_b = fs::read(&out_b).expect("read sbom B");
    assert_eq!(
        bytes_a, bytes_b,
        "two sbom runs must produce identical bytes"
    );

    let text = String::from_utf8(bytes_a.clone()).expect("utf8 JSON");
    assert!(
        !text.contains("user:secret"),
        "URL credentials must be stripped from SBOM: {text}"
    );
    assert!(
        !text.contains("condaquery") && !text.contains("pypiquery"),
        "URL query tokens must be stripped from SBOM: {text}"
    );

    let parsed_bom = Bom::parse_from_json_with_version(bytes_a.as_slice(), SpecVersion::V1_6)
        .expect("parse CycloneDX 1.6 JSON");
    let validation = parsed_bom.validate_version(SpecVersion::V1_6);
    assert!(
        validation.passed(),
        "CycloneDX 1.6 validation failed: {validation:?}"
    );

    let doc: Value = serde_json::from_slice(&bytes_a).expect("parse JSON value");
    assert_eq!(doc["bomFormat"], "CycloneDX");
    assert_eq!(doc["specVersion"], "1.6");
    assert_eq!(doc["version"], 1);
    assert!(
        doc.get("serialNumber").is_none(),
        "serialNumber must be omitted for determinism"
    );
    assert!(
        doc["metadata"].get("timestamp").is_none(),
        "metadata.timestamp must be omitted for determinism"
    );
    assert_eq!(
        doc["metadata"]["tools"]["components"][0]["name"],
        "inflexa-pkg"
    );

    let components = doc["components"].as_array().expect("components array");
    assert_eq!(components.len(), 9);

    let names: Vec<&str> = components
        .iter()
        .map(|c| c["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        vec![
            "r-example",
            "samtools",
            "tzdata",
            "zlib",
            "alpha",
            "beta",
            "delta",
            "epsilon",
            "gamma"
        ]
    );

    let r_example = &components[0];
    assert!(
        r_example["purl"]
            .as_str()
            .expect("purl")
            .contains("channel=https://packages.inflexa.dev"),
        "got purl: {}",
        r_example["purl"]
    );

    let tzdata = &components[2];
    assert_eq!(
        tzdata["bom-ref"],
        "conda/noarch/tzdata-2025b-h78e105d_0.conda"
    );
    assert_eq!(
        tzdata["licenses"][0]["expression"],
        "LicenseRef-Public-Domain"
    );
    assert_eq!(tzdata["hashes"][0]["alg"], "SHA-256");
    assert_eq!(tzdata["hashes"][1]["alg"], "MD5");
    let tz_props = tzdata["properties"].as_array().expect("tzdata props");
    let tz_envs: Vec<&str> = tz_props
        .iter()
        .filter(|p| p["name"] == "inflexa:environment")
        .map(|p| p["value"].as_str().expect("val"))
        .collect();
    assert_eq!(tz_envs, vec!["default", "tools"]);
    let tz_plats: Vec<&str> = tz_props
        .iter()
        .filter(|p| p["name"] == "inflexa:platform")
        .map(|p| p["value"].as_str().expect("val"))
        .collect();
    assert_eq!(tz_plats, vec!["linux-64", "linux-aarch64"]);

    let zlib = &components[3];
    assert_eq!(
        zlib["externalReferences"][0]["url"],
        "https://conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-hb9d3cd8_2.conda"
    );

    let alpha = &components[4];
    assert_eq!(
        alpha["externalReferences"][0]["url"],
        format!("{base_url}/packages/alpha-1.2.3-py3-none-any.whl")
    );
    assert_eq!(
        alpha["licenses"][0]["expression"],
        "LicenseRef-NVIDIA-Proprietary"
    );
    let beta = &components[5];
    assert_eq!(beta["licenses"][0]["license"]["id"], "MIT");
    let delta = &components[6];
    assert_eq!(delta["licenses"][0]["license"]["id"], "Apache-2.0");
    let epsilon = &components[7];
    assert_eq!(epsilon["licenses"][0]["license"]["id"], "ISC");
    let gamma = &components[8];
    assert!(
        gamma["licenses"][0]["license"]["name"]
            .as_str()
            .expect("gamma license name")
            .starts_with("BSD 3-Clause License"),
        "got name: {}",
        gamma["licenses"][0]["license"]["name"]
    );
    assert!(
        gamma["licenses"][0]["license"]["text"]["content"]
            .as_str()
            .expect("license text")
            .contains("Copyright (c) 2025 Example Contributors")
    );

    server.abort();
}

#[tokio::test]
async fn scenario_platform_and_environment_filters_and_bom_ref_uniqueness() {
    let mut routes: RouteMap = BTreeMap::new();
    let whl_meta =
        b"Metadata-Version: 2.4\nName: dup\nVersion: 1.0.0\nLicense-Expression: MIT\n".to_vec();
    routes.insert(
        "/mirror-a/dup-1.0.0-py3-none-any.whl.metadata".to_string(),
        (200, "text/plain", whl_meta.clone()),
    );
    routes.insert(
        "/mirror-b/dup-1.0.0-py3-none-any.whl.metadata".to_string(),
        (200, "text/plain", whl_meta),
    );

    let (addr, server) = start_test_server(routes).await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");
    let lock_path = tmp.path().join("multi.lock");
    let lock_yaml = format!(
        r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
- name: linux-aarch64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-a/dup-1.0.0-py3-none-any.whl
      linux-aarch64:
      - pypi: {base_url}/mirror-b/dup-1.0.0-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/bioconda/
    packages:
      linux-64:
      - conda: https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.conda
      linux-aarch64:
      - conda: https://conda.anaconda.org/bioconda/linux-aarch64/samtools-1.22.1-h1234567_0.conda
  empty:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64: []
      linux-aarch64: []
packages:
- conda: https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.conda
  sha256: {SHA256_A}
  license: MIT
- conda: https://conda.anaconda.org/bioconda/linux-aarch64/samtools-1.22.1-h1234567_0.conda
  sha256: {SHA256_B}
  license: MIT
- pypi: {base_url}/mirror-a/dup-1.0.0-py3-none-any.whl
  name: dup
  version: 1.0.0
  sha256: {SHA256_C}
- pypi: {base_url}/mirror-b/dup-1.0.0-py3-none-any.whl
  name: dup
  version: 1.0.0
  sha256: {SHA256_C}
"#
    );
    fs::write(&lock_path, &lock_yaml).expect("write multi lock");

    let all_out = tmp.path().join("all.cdx.json");
    let all_run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8"),
        "--output",
        all_out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        all_run.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&all_run.stderr)
    );
    let all_bytes = fs::read(&all_out).expect("read all.cdx.json");
    let bom = Bom::parse_from_json_with_version(all_bytes.as_slice(), SpecVersion::V1_6)
        .expect("parse 1.6 BOM");
    assert!(bom.validate_version(SpecVersion::V1_6).passed());
    let doc: Value = serde_json::from_slice(&all_bytes).expect("parse json");
    let comps = doc["components"].as_array().expect("components");
    assert_eq!(comps.len(), 4);
    let dup_refs: BTreeSet<&str> = comps
        .iter()
        .filter(|c| c["name"] == "dup")
        .map(|c| c["bom-ref"].as_str().expect("bom-ref"))
        .collect();
    assert_eq!(
        dup_refs.len(),
        2,
        "distinct URLs with same filename and SHA-256 must have unique bom-refs: {dup_refs:?}"
    );
    assert!(
        dup_refs
            .iter()
            .all(|r| r.starts_with("pypi/dup-1.0.0-py3-none-any.whl#"))
    );

    // Single-platform + single-environment filter excludes unselected platforms and environments.
    let filtered_out = tmp.path().join("tools-linux64.cdx.json");
    let filtered_run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8"),
        "--output",
        filtered_out.to_str().expect("utf8"),
        "--environment",
        "tools",
        "--platform",
        "linux-64",
    ])
    .await;
    assert_eq!(
        filtered_run.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&filtered_run.stderr)
    );
    let filtered_doc: Value =
        serde_json::from_slice(&fs::read(&filtered_out).expect("read filtered"))
            .expect("parse json");
    let filtered_comps = filtered_doc["components"].as_array().expect("comps");
    assert_eq!(
        filtered_comps.len(),
        1,
        "platform filter must exclude linux-aarch64: {filtered_comps:?}"
    );
    assert_eq!(
        filtered_comps[0]["bom-ref"],
        "conda/linux-64/samtools-1.22.1-h96c455f_0.conda"
    );
    let filtered_plats: Vec<&str> = filtered_comps[0]["properties"]
        .as_array()
        .expect("props")
        .iter()
        .filter(|p| p["name"] == "inflexa:platform")
        .map(|p| p["value"].as_str().expect("val"))
        .collect();
    assert_eq!(filtered_plats, vec!["linux-64"]);

    // Repeatable `--platform` and `--environment` flags deduplicate cleanly.
    let rep_out = tmp.path().join("repeatable.cdx.json");
    let rep_run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8"),
        "--output",
        rep_out.to_str().expect("utf8"),
        "--environment",
        "tools",
        "--environment",
        "tools",
        "--platform",
        "linux-64",
        "--platform",
        "linux-aarch64",
        "--platform",
        "linux-64",
    ])
    .await;
    assert_eq!(rep_run.status.code(), Some(i32::from(EXIT_OK)));
    let rep_doc: Value =
        serde_json::from_slice(&fs::read(&rep_out).expect("read repeatable")).expect("parse json");
    assert_eq!(rep_doc["components"].as_array().expect("comps").len(), 2);

    // Empty environment emits a valid CycloneDX 1.6 BOM with zero components.
    let empty_out = tmp.path().join("empty.cdx.json");
    let empty_run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8"),
        "--output",
        empty_out.to_str().expect("utf8"),
        "--environment",
        "empty",
    ])
    .await;
    assert_eq!(empty_run.status.code(), Some(i32::from(EXIT_OK)));
    let empty_bytes = fs::read(&empty_out).expect("read empty.cdx.json");
    let empty_bom = Bom::parse_from_json_with_version(empty_bytes.as_slice(), SpecVersion::V1_6)
        .expect("parse empty BOM");
    assert!(empty_bom.validate_version(SpecVersion::V1_6).passed());

    // Unknown environment (including with ANSI escape bytes) and absent platform fail with EXIT_USAGE.
    for (extra_args, expected_err) in [
        (vec!["--environment", "nonexistent"], "nonexistent"),
        (vec!["--environment", "\x1b[31mFAKE\x1b[0m"], "\\u{1b}"),
        (vec!["--platform", "osx-arm64"], "osx-arm64"),
        (vec!["--platform", "win-64"], "unsupported"),
    ] {
        let bad_out = tmp.path().join("should-not-exist.cdx.json");
        let mut args = vec![
            "--lockfile",
            lock_path.to_str().expect("utf8"),
            "--output",
            bad_out.to_str().expect("utf8"),
        ];
        args.extend(extra_args);
        let run = run_sbom_cli_async(&args).await;
        assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains(expected_err),
            "expected {expected_err:?} in stderr: {stderr}"
        );
        assert!(!stderr.contains('\x1b'), "raw ESC leaked: {stderr:?}");
        assert!(!bad_out.exists(), "failed run must not write output file");
    }

    server.abort();
}

#[tokio::test]
async fn scenario_missing_or_placeholder_licenses_fail_and_name_every_offending_package() {
    let mut routes: RouteMap = BTreeMap::new();
    // HTTP 200 `.metadata` with NO license headers must NOT fall back to JSON API even when JSON API has a license.
    routes.insert(
        "/packages/no_meta_lic-1.0.0-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.1\nName: no-meta-lic\nVersion: 1.0.0\nLicense-File: LICENSE\n"
                .to_vec(),
        ),
    );
    routes.insert(
        "/pypi/no-meta-lic/1.0.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "name": "no-meta-lic",
                    "version": "1.0.0",
                    "license_expression": "MIT",
                    "license": "MIT",
                    "classifiers": ["License :: OSI Approved :: MIT License"]
                }
            }))
            .expect("serialize json"),
        ),
    );
    routes.insert(
        "/packages/placeholder_pkg-0.1.0-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.1\nName: placeholder-pkg\nVersion: 0.1.0\nLicense: UNKNOWN\nClassifier: License :: OSI Approved\n".to_vec(),
        ),
    );
    // Sdist whose JSON API returns `"info": null` must also be treated as missing license.
    routes.insert(
        "/pypi/null-info-sdist/0.3.0/json".to_string(),
        (200, "application/json", b"{\"info\": null}".to_vec()),
    );

    let (addr, server) = start_test_server(routes).await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");
    let lock_path = tmp.path().join("missing-lic.lock");
    let lock_yaml = format!(
        r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - conda: https://conda.anaconda.org/conda-forge/linux-64/good-1.0.0-0.conda
      - conda: https://conda.anaconda.org/conda-forge/linux-64/unknown-conda-2.0.0-0.conda
      - conda: https://conda.anaconda.org/conda-forge/linux-64/missing-conda-1.0.0-0.conda
      - pypi: {base_url}/packages/placeholder_pkg-0.1.0-py3-none-any.whl
      - pypi: {base_url}/packages/no_meta_lic-1.0.0-py3-none-any.whl
      - pypi: {base_url}/packages/null-info-sdist-0.3.0.tar.gz
      - pypi: {base_url}/packages/missing-sdist-0.2.0.tar.gz
packages:
- conda: https://conda.anaconda.org/conda-forge/linux-64/good-1.0.0-0.conda
  sha256: {SHA256_A}
  license: MIT
- conda: https://conda.anaconda.org/conda-forge/linux-64/unknown-conda-2.0.0-0.conda
  sha256: {SHA256_C}
  license: UNKNOWN
- conda: https://conda.anaconda.org/conda-forge/linux-64/missing-conda-1.0.0-0.conda
  sha256: {SHA256_B}
- pypi: {base_url}/packages/placeholder_pkg-0.1.0-py3-none-any.whl
  name: placeholder-pkg
  version: 0.1.0
  sha256: {SHA256_B}
- pypi: {base_url}/packages/no_meta_lic-1.0.0-py3-none-any.whl
  name: no-meta-lic
  version: 1.0.0
  sha256: {SHA256_A}
- pypi: {base_url}/packages/null-info-sdist-0.3.0.tar.gz
  name: null-info-sdist
  version: 0.3.0
  sha256: {SHA256_D}
- pypi: {base_url}/packages/missing-sdist-0.2.0.tar.gz
  name: missing-sdist
  version: 0.2.0
  sha256: {SHA256_C}
"#
    );
    fs::write(&lock_path, &lock_yaml).expect("write missing-lic.lock");

    // Pre-populate output file to prove failed runs never truncate or overwrite existing files.
    let out_path = tmp.path().join("sbom.cdx.json");
    let sentinel = "{\"sentinel\": \"untouched\"}\n";
    fs::write(&out_path, sentinel).expect("write sentinel");

    let run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8"),
        "--output",
        out_path.to_str().expect("utf8"),
    ])
    .await;

    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    assert_eq!(
        fs::read_to_string(&out_path).expect("read sentinel"),
        sentinel,
        "failed sbom run must preserve existing output file"
    );

    let stderr = String::from_utf8_lossy(&run.stderr);
    let expected_lines = vec![
        "missing resolved license for 6 packages:".to_string(),
        "  - conda missing-conda 1.0.0 (https://conda.anaconda.org/conda-forge/linux-64/missing-conda-1.0.0-0.conda)".to_string(),
        "  - conda unknown-conda 2.0.0 (https://conda.anaconda.org/conda-forge/linux-64/unknown-conda-2.0.0-0.conda)".to_string(),
        format!("  - pypi missing-sdist 0.2.0 ({base_url}/packages/missing-sdist-0.2.0.tar.gz)"),
        format!("  - pypi no-meta-lic 1.0.0 ({base_url}/packages/no_meta_lic-1.0.0-py3-none-any.whl; `--pkg-cache` also reads the license files of a wheel)"),
        format!("  - pypi null-info-sdist 0.3.0 ({base_url}/packages/null-info-sdist-0.3.0.tar.gz)"),
        format!("  - pypi placeholder-pkg 0.1.0 ({base_url}/packages/placeholder_pkg-0.1.0-py3-none-any.whl; `--pkg-cache` also reads the license files of a wheel)"),
    ];
    let actual_lines: Vec<String> = stderr.lines().map(ToString::to_string).collect();
    assert_eq!(
        actual_lines, expected_lines,
        "offending packages must appear in exact deterministic sorted order"
    );

    server.abort();
}

#[test]
fn scenario_the_sbom_names_the_claims_of_a_person() {
    let tmp = TempDir::new().expect("tempdir");
    let place = "https://conda.anaconda.org/conda-forge/linux-64";
    let mut lock = "version: 7\nplatforms:\n- name: linux-64\n  virtual-packages:\n  - __unix=0\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:\n".to_string();
    let packages = [
        ("limited", "  license: LicenseRef-Vendor\n"),
        ("open", "  license: MIT\n"),
        ("silent", ""),
    ];
    for (name, _) in packages {
        lock.push_str(&format!("      - conda: {place}/{name}-1.0-0.conda\n"));
    }
    lock.push_str("packages:\n");
    for (name, license) in packages {
        lock.push_str(&format!(
            "- conda: {place}/{name}-1.0-0.conda\n  sha256: {SHA256_A}\n{license}"
        ));
    }
    let path = |name: &str| tmp.path().join(name).display().to_string();
    fs::write(path("lock"), lock).expect("write lock");
    let claim = |name: &str| {
        json!({
            "ecosystem": "conda", "name": name, "license_sha256": SHA256_B,
            "claim": "owner", "person": "user-17", "date": "2026-12-29",
        })
    };
    let (limited, silent) = (claim("limited"), claim("silent"));
    let claims = json!({ "schema": 1, "attestations": [limited, silent, claim("absent")] });
    fs::write(path("claims"), claims.to_string()).expect("write claims");

    let args = ["--lockfile", &path("lock"), "--output", &path("bom")];
    let run = run_sbom_cli(&args);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(String::from_utf8_lossy(&run.stderr).contains("conda silent 1.0"));

    let wrong = claims.to_string().replace("owner", "agent");
    fs::write(path("wrong"), wrong).expect("write claims");
    let run = run_sbom_cli(&[&args[..], &["--attestations", &path("wrong")]].concat());
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(String::from_utf8_lossy(&run.stderr).contains("unknown variant `agent`"));
    assert!(!tmp.path().join("bom").exists());

    let run = run_sbom_cli(&[&args[..], &["--attestations", &path("claims")]].concat());
    assert_eq!(run.status.code(), Some(i32::from(EXIT_OK)), "{run:?}");
    let bom: Value = serde_json::from_slice(&fs::read(path("bom")).expect("read")).expect("JSON");
    let components = bom["components"].as_array().expect("components").iter();
    let found: Vec<_> = components
        .map(|of| {
            let properties = of["properties"].as_array().expect("properties").iter();
            let claims = properties.filter(|of| of["name"] == "inflexa:attestation");
            let claims = claims.map(|of| of["value"].as_str().expect("a text"));
            let claims = claims.map(|text| serde_json::from_str::<Value>(text).expect("a claim"));
            (
                of["name"].clone(),
                of["licenses"].is_null(),
                claims.collect::<Vec<_>>(),
            )
        })
        .collect();
    let expected = [
        (json!("limited"), false, vec![limited]),
        (json!("open"), false, vec![]),
        (json!("silent"), true, vec![silent]),
    ];
    assert_eq!(found, expected);
}

#[tokio::test]
async fn scenario_the_sbom_names_the_claim_for_a_wheel() {
    let metadata = b"Metadata-Version: 2.1\nName: silent\nVersion: 1.0\n".to_vec();
    let wheel = "/packages/silent-1.0-py3-none-any.whl";
    let routes = BTreeMap::from([(format!("{wheel}.metadata"), (200, "text/plain", metadata))]);
    let (addr, server) = start_test_server(routes).await;
    let url = format!("http://{addr}{wheel}");
    let tmp = TempDir::new().expect("tempdir");
    let path = |name: &str| tmp.path().join(name).display().to_string();
    let lock = format!(
        "version: 7\nplatforms:\n- name: linux-64\n  virtual-packages:\n  - __unix=0\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    indexes:\n    - http://{addr}/simple\n    packages:\n      linux-64:\n      - pypi: {url}\npackages:\n- pypi: {url}\n  name: silent\n  version: '1.0'\n  sha256: {SHA256_A}\n"
    );
    fs::write(path("lock"), lock).expect("write lock");
    let args = ["--lockfile", &path("lock"), "--output", &path("bom")];
    for (ecosystem, code) in [("conda", EXIT_USAGE), ("pypi", EXIT_OK)] {
        let claim = json!({
            "ecosystem": ecosystem, "name": "silent", "license_sha256": SHA256_B,
            "claim": "owner", "person": "user-17", "date": "2026-12-29",
        });
        let claims = json!({ "schema": 1, "attestations": [claim] });
        fs::write(path("claims"), claims.to_string()).expect("write claims");
        let run =
            run_sbom_cli_async(&[&args[..], &["--attestations", &path("claims")]].concat()).await;
        assert_eq!(run.status.code(), Some(i32::from(code)), "{run:?}");
    }
    server.abort();
    let bom = fs::read_to_string(path("bom")).expect("read");
    assert!(bom.contains("inflexa:attestation"), "{bom}");
}

#[tokio::test]
async fn scenario_non_404_corrupt_mismatched_and_oversize_pypi_responses_fail_with_network_code() {
    let mut routes: RouteMap = BTreeMap::new();
    routes.insert(
        "/packages/http500-1.0.0-py3-none-any.whl.metadata".to_string(),
        (500, "text/plain", b"internal server error".to_vec()),
    );
    routes.insert(
        "/pypi/sdist500/1.0.0/json".to_string(),
        (500, "text/plain", b"upstream error".to_vec()),
    );
    routes.insert(
        "/pypi/badjson/1.0.0/json".to_string(),
        (200, "application/json", b"{not valid json".to_vec()),
    );
    routes.insert(
        "/packages/wrongmeta-1.0.0-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.4\nName: other-package\nVersion: 1.0.0\nLicense-Expression: MIT\n".to_vec(),
        ),
    );
    routes.insert(
        "/pypi/wrongver/1.0.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "name": "wrongver",
                    "version": "9.9.9",
                    "license": "MIT"
                }
            }))
            .expect("serialize json"),
        ),
    );
    routes.insert(
        "/pypi/noname/1.0.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "version": "1.0.0",
                    "license": "MIT"
                }
            }))
            .expect("serialize json"),
        ),
    );
    routes.insert(
        "/pypi/nullver/1.0.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "name": "nullver",
                    "version": null,
                    "license": "MIT"
                }
            }))
            .expect("serialize json"),
        ),
    );
    routes.insert(
        "/packages/huge-1.0.0-py3-none-any.whl.metadata".to_string(),
        (200, "text/plain", vec![b'A'; 2 * 1024 * 1024 + 64]),
    );

    let (addr, server) = start_test_server(routes).await;
    let base_url = format!("http://{addr}");
    let tmp = TempDir::new().expect("tempdir");

    let cases = [
        ("http500", "http500-1.0.0-py3-none-any.whl", "500"),
        ("sdist500", "sdist500-1.0.0.tar.gz", "500"),
        (
            "badjson",
            "badjson-1.0.0.tar.gz",
            "failed to parse PyPI JSON",
        ),
        (
            "wrongmeta",
            "wrongmeta-1.0.0-py3-none-any.whl",
            "does not match locked package",
        ),
        (
            "wrongver",
            "wrongver-1.0.0.tar.gz",
            "does not match locked version",
        ),
        ("noname", "noname-1.0.0.tar.gz", "missing `info.name`"),
        ("nullver", "nullver-1.0.0.tar.gz", "missing `info.version`"),
        (
            "huge",
            "huge-1.0.0-py3-none-any.whl",
            "exceeds maximum size",
        ),
    ];

    for (name, filename, expected_msg) in cases {
        let lock_path = tmp.path().join(format!("{name}.lock"));
        let out_path = tmp.path().join(format!("{name}.cdx.json"));
        let lock_yaml = format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/{filename}
packages:
- pypi: {base_url}/packages/{filename}
  name: {name}
  version: 1.0.0
  sha256: {SHA256_A}
"#
        );
        fs::write(&lock_path, &lock_yaml).expect("write lock");

        let run = run_sbom_cli_async(&[
            "--lockfile",
            lock_path.to_str().expect("utf8"),
            "--output",
            out_path.to_str().expect("utf8"),
        ])
        .await;

        assert_eq!(
            run.status.code(),
            Some(i32::from(EXIT_NETWORK)),
            "case {name} stderr: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(!out_path.exists());
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains(expected_msg),
            "case {name} missing {expected_msg:?}: {stderr}"
        );
    }

    server.abort();
}

#[test]
fn scenario_lockfile_rejects_conflicts_bad_schemes_and_redacts_credentials() {
    let tmp = TempDir::new().expect("tempdir");

    // Conflicting conda entries sharing credential-stripped URL must fail closed.
    let conflict_conda = tmp.path().join("conflict-conda.lock");
    fs::write(
        &conflict_conda,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - conda: https://a:b@conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-0.conda
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - conda: https://c:d@conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-0.conda
packages:
- conda: https://a:b@conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-0.conda
  sha256: {SHA256_A}
  license: MIT
- conda: https://c:d@conda.anaconda.org/conda-forge/linux-64/zlib-1.3.1-0.conda
  sha256: {SHA256_B}
"#
        ),
    )
    .expect("write conflict conda lock");

    let out = tmp.path().join("out.cdx.json");
    let run = run_sbom_cli(&[
        "--lockfile",
        conflict_conda.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ]);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("conflicting conda lockfile entries"),
        "got: {stderr}"
    );
    assert!(!stderr.contains("c:d"), "credentials leaked: {stderr}");
    assert!(!out.exists());

    // Unsupported PyPI URL scheme and local path fail with redacted credentials.
    let bad_pypi_scheme = tmp.path().join("bad-pypi-scheme.lock");
    fs::write(
        &bad_pypi_scheme,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - pypi: ftp://user:topsecret@example.invalid/pkg-1.0.0-py3-none-any.whl?sig=secret
packages:
- pypi: ftp://user:topsecret@example.invalid/pkg-1.0.0-py3-none-any.whl?sig=secret
  name: pkg
  version: 1.0.0
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write bad pypi scheme lock");

    let run = run_sbom_cli(&[
        "--lockfile",
        bad_pypi_scheme.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ]);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("unsupported PyPI URL scheme"),
        "got: {stderr}"
    );
    assert!(!stderr.contains("topsecret"), "userinfo leaked: {stderr}");
    assert!(!stderr.contains("sig=secret"), "query leaked: {stderr}");

    // Unsupported conda URL scheme fails with redacted credentials.
    let bad_conda_scheme = tmp.path().join("bad-conda-scheme.lock");
    fs::write(
        &bad_conda_scheme,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - conda: ftp://user:topsecret@example.invalid/linux-64/zlib-1.3.1-0.conda?token=abc
packages:
- conda: ftp://user:topsecret@example.invalid/linux-64/zlib-1.3.1-0.conda?token=abc
  subdir: linux-64
  sha256: {SHA256_A}
  license: MIT
"#
        ),
    )
    .expect("write bad conda scheme lock");

    let run = run_sbom_cli(&[
        "--lockfile",
        bad_conda_scheme.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ]);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("unsupported conda URL scheme"),
        "got: {stderr}"
    );
    assert!(!stderr.contains("topsecret"), "userinfo leaked: {stderr}");
    assert!(!stderr.contains("token=abc"), "query leaked: {stderr}");

    // Local PyPI path fails cleanly with EXIT_USAGE.
    let local_pypi = tmp.path().join("local-pypi.lock");
    fs::write(
        &local_pypi,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - pypi: ./wheels/local-1.0.0-py3-none-any.whl
packages:
- pypi: ./wheels/local-1.0.0-py3-none-any.whl
  name: local
  version: 1.0.0
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write local pypi lock");

    let run = run_sbom_cli(&[
        "--lockfile",
        local_pypi.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ]);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("unsupported local PyPI path"),
        "got: {stderr}"
    );

    // Conflicting PyPI entries sharing credential-stripped URL must fail closed without leaking credentials.
    let conflict_pypi = tmp.path().join("conflict-pypi.lock");
    fs::write(
        &conflict_pypi,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - pypi: https://a:b@files.example.invalid/pkg-1.0.0-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - pypi: https://c:d@files.example.invalid/pkg-1.0.0-py3-none-any.whl
packages:
- pypi: https://a:b@files.example.invalid/pkg-1.0.0-py3-none-any.whl
  name: pkg
  version: 1.0.0
  sha256: {SHA256_A}
- pypi: https://c:d@files.example.invalid/pkg-1.0.0-py3-none-any.whl
  name: pkg
  version: 1.0.0
  sha256: {SHA256_B}
"#
        ),
    )
    .expect("write conflict pypi lock");

    let run = run_sbom_cli(&[
        "--lockfile",
        conflict_pypi.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ]);
    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        stderr.contains("conflicting PyPI lockfile entries"),
        "got: {stderr}"
    );
    assert!(!stderr.contains("c:d"), "credentials leaked: {stderr}");
    assert!(!out.exists());

    // Local `file://` conda channel package succeeds without emitting a `file://` distribution externalReference.
    let file_conda = tmp.path().join("file-conda.lock");
    fs::write(
        &file_conda,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: file:///opt/custom-pkgs/
    packages:
      linux-64:
      - conda: file:///opt/custom-pkgs/linux-64/localpkg-1.0.0-0.conda
packages:
- conda: file:///opt/custom-pkgs/linux-64/localpkg-1.0.0-0.conda
  channel: file:///opt/custom-pkgs/
  subdir: linux-64
  sha256: {SHA256_A}
  license: MIT
"#
        ),
    )
    .expect("write file conda lock");

    let file_out = tmp.path().join("file-conda.cdx.json");
    let run = run_sbom_cli(&[
        "--lockfile",
        file_conda.to_str().expect("utf8"),
        "--output",
        file_out.to_str().expect("utf8"),
    ]);
    assert_eq!(
        run.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let doc: Value =
        serde_json::from_slice(&fs::read(&file_out).expect("read file-conda sbom")).expect("json");
    let comp = &doc["components"][0];
    assert_eq!(comp["name"], "localpkg");
    assert!(
        comp.get("externalReferences").is_none(),
        "file:// URLs must not be emitted into externalReferences: {comp}"
    );
    let purl = comp["purl"].as_str().expect("purl");
    assert!(
        !purl.contains("file:") && !purl.contains("custom-pkgs"),
        "file:// channel must not leak host path into PURL: {purl}"
    );
}

#[tokio::test]
async fn scenario_shared_pypi_artifact_across_environments_with_distinct_indexes_succeeds() {
    let mut routes: RouteMap = BTreeMap::new();
    routes.insert(
        "/packages/shared-1.0.0-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.4\nName: shared\nVersion: 1.0.0\nLicense-Expression: MIT\n"
                .to_vec(),
        ),
    );
    routes.insert(
        "/pypi/shared-sdist/2.0.0/json".to_string(),
        (
            200,
            "application/json",
            serde_json::to_vec(&json!({
                "info": {
                    "name": "shared-sdist",
                    "version": "2.0.0",
                    "license": "Apache-2.0"
                }
            }))
            .expect("serialize shared-sdist json"),
        ),
    );

    let (addr, server) = start_test_server(routes).await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");
    let lock_path = tmp.path().join("shared-pypi.lock");
    let lock_yaml = format!(
        r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  alpha:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - file:///non-http-local-index/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/shared-1.0.0-py3-none-any.whl?sig=secret#sha256={SHA256_A}
      - pypi: {base_url}/packages/shared-sdist-2.0.0.tar.gz
  beta:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/shared-1.0.0-py3-none-any.whl
      - pypi: {base_url}/packages/shared-sdist-2.0.0.tar.gz
  gamma:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - https://other-mirror.invalid/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/shared-1.0.0-py3-none-any.whl
      - pypi: {base_url}/packages/shared-sdist-2.0.0.tar.gz
  delta:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - pypi: {base_url}/packages/shared-1.0.0-py3-none-any.whl
      - pypi: {base_url}/packages/shared-sdist-2.0.0.tar.gz
packages:
- pypi: {base_url}/packages/shared-1.0.0-py3-none-any.whl?sig=secret#sha256={SHA256_A}
  name: shared
  version: 1.0.0
  sha256: {SHA256_A}
- pypi: {base_url}/packages/shared-1.0.0-py3-none-any.whl
  name: shared
  version: 1.0.0
  sha256: {SHA256_A}
- pypi: {base_url}/packages/shared-sdist-2.0.0.tar.gz
  name: shared-sdist
  version: 2.0.0
  sha256: {SHA256_B}
"#
    );
    fs::write(&lock_path, &lock_yaml).expect("write shared-pypi lock");

    let out_path = tmp.path().join("shared.cdx.json");
    let run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8"),
        "--output",
        out_path.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run.status.code(),
        Some(i32::from(EXIT_OK)),
        "shared PyPI artifact across envs with different indexes must succeed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    let raw_sbom = fs::read(&out_path).expect("read shared sbom");
    let raw_text = String::from_utf8(raw_sbom.clone()).expect("utf8");
    assert!(
        !raw_text.contains("sig=secret"),
        "query token leaked: {raw_text}"
    );
    let doc: Value = serde_json::from_slice(&raw_sbom).expect("json");
    let comps = doc["components"].as_array().expect("components");
    assert_eq!(comps.len(), 2);

    let wheel_envs: Vec<&str> = comps[0]["properties"]
        .as_array()
        .expect("props")
        .iter()
        .filter(|p| p["name"] == "inflexa:environment")
        .map(|p| p["value"].as_str().expect("val"))
        .collect();
    assert_eq!(wheel_envs, vec!["alpha", "beta", "delta", "gamma"]);

    let sdist_envs: Vec<&str> = comps[1]["properties"]
        .as_array()
        .expect("props")
        .iter()
        .filter(|p| p["name"] == "inflexa:environment")
        .map(|p| p["value"].as_str().expect("val"))
        .collect();
    assert_eq!(sdist_envs, vec!["alpha", "beta", "delta", "gamma"]);
    assert_eq!(comps[1]["licenses"][0]["license"]["id"], "Apache-2.0");

    server.abort();
}

#[test]
fn scenario_real_pixi_lock_tools_environment_emits_valid_deterministic_sbom() {
    let pixi_lock = repo_root().join("pixi.lock");
    assert!(pixi_lock.exists(), "repo pixi.lock must exist");

    let tmp = TempDir::new().expect("tempdir");
    let out_a = tmp.path().join("tools-a.cdx.json");
    let out_b = tmp.path().join("tools-b.cdx.json");

    let run_a = run_sbom_cli(&[
        "--lockfile",
        pixi_lock.to_str().expect("utf8"),
        "--environment",
        "tools",
        "--output",
        out_a.to_str().expect("utf8"),
    ]);
    assert_eq!(
        run_a.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run_a.stderr)
    );

    let run_b = run_sbom_cli(&[
        "--lockfile",
        pixi_lock.to_str().expect("utf8"),
        "--environment",
        "tools",
        "--output",
        out_b.to_str().expect("utf8"),
    ]);
    assert_eq!(run_b.status.code(), Some(i32::from(EXIT_OK)));

    let bytes_a = fs::read(&out_a).expect("read tools A");
    let bytes_b = fs::read(&out_b).expect("read tools B");
    assert_eq!(
        bytes_a, bytes_b,
        "real pixi.lock tools SBOM must be byte-identical"
    );

    let bom = Bom::parse_from_json_with_version(bytes_a.as_slice(), SpecVersion::V1_6)
        .expect("parse real tools BOM");
    let validation = bom.validate_version(SpecVersion::V1_6);
    assert!(
        validation.passed(),
        "real pixi.lock tools BOM failed 1.6 validation: {validation:?}"
    );

    let doc: Value = serde_json::from_slice(&bytes_a).expect("parse json");
    let comps = doc["components"].as_array().expect("components");
    assert!(
        comps.len() > 20,
        "expected real tools components, got {}",
        comps.len()
    );
    assert!(
        comps.iter().any(|c| c["name"] == "samtools"),
        "expected samtools in tools SBOM"
    );

    let out_c = tmp.path().join("tools-c.cdx.json");
    let run = json::run_json(
        "sbom",
        [
            "--lockfile".as_ref(),
            pixi_lock.as_os_str(),
            "--environment".as_ref(),
            "tools".as_ref(),
            "--output".as_ref(),
            out_c.as_os_str(),
        ],
    );
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "written", "{}", run.doc);
    assert_eq!(run.doc["output"], out_c.display().to_string());
    assert_eq!(run.doc["components"], comps.len(), "{}", run.doc);
    assert_eq!(
        run.doc["conda"].as_u64().unwrap_or_default()
            + run.doc["pypi"].as_u64().unwrap_or_default(),
        comps.len() as u64,
        "{}",
        run.doc
    );
    assert!(
        run.stderr.starts_with("wrote CycloneDX 1.6 SBOM"),
        "{}",
        run.stderr
    );
    assert_eq!(fs::read(&out_c).expect("read tools C"), bytes_a);
}

#[test]
fn scenario_missing_license_diagnostic_escapes_control_characters() {
    let err = inflexa_pkg::error::PkgError::MissingLicense(vec![
        "conda evil\x1b[31m\nfake-line 1.0.0 (https://example.invalid/a)".to_string(),
    ]);
    let rendered = err.to_string();
    assert!(!rendered.contains('\x1b'), "raw ESC leaked: {rendered:?}");
    assert!(
        rendered.contains("\\u{1b}"),
        "escaped ESC missing: {rendered}"
    );
    assert!(
        rendered.contains("\\nfake-line"),
        "newline inside entry must be escaped so it cannot spoof a line: {rendered}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_verify_release_binary_script_enforces_linux_and_darwin_contracts() {
    use std::os::unix::fs::PermissionsExt;

    let script = repo_root().join("scripts/verify-release-binary.sh");
    let tmp = TempDir::new().expect("tempdir");

    let write_exec = |path: &Path, body: &str| {
        fs::write(path, body).expect("write fake executable");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    };

    let fake_bin_dir = tmp.path().join("fake-tools");
    fs::create_dir_all(&fake_bin_dir).expect("mkdir fake-tools");
    let fake_target = tmp.path().join("inflexa-pkg");
    write_exec(
        &fake_target,
        "#!/usr/bin/env bash\necho \"inflexa-pkg 0.1.0\"\n",
    );

    let system_path = std::env::var("PATH").unwrap_or_default();
    let test_path = format!("{}:{system_path}", fake_bin_dir.display());

    // Linux static-pie linked binary without INTERP passes, including via bare filename in cwd.
    write_exec(
        &fake_bin_dir.join("file"),
        "#!/usr/bin/env bash\necho 'ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), static-pie linked, stripped'\n",
    );
    write_exec(
        &fake_bin_dir.join("readelf"),
        "#!/usr/bin/env bash\necho '  LOAD 0x0 0x0 0x0 0x1 0x1 R 0x1000'\n",
    );
    let ok_linux = Command::new("bash")
        .arg(&script)
        .args(["linux", "inflexa-pkg", "0.1.0"])
        .current_dir(tmp.path())
        .env("PATH", &test_path)
        .output()
        .expect("run verify script linux pass");
    assert_eq!(
        ok_linux.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_linux.stderr)
    );

    // Linux dynamically linked binary must fail `file` check.
    write_exec(
        &fake_bin_dir.join("file"),
        "#!/usr/bin/env bash\necho 'ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), dynamically linked, interpreter /lib64/ld-linux-x86-64.so.2'\n",
    );
    let bad_dynamic = Command::new("bash")
        .arg(&script)
        .args(["linux", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script linux dynamically linked");
    assert_eq!(bad_dynamic.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_dynamic.stderr).contains("not statically linked"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_dynamic.stderr)
    );

    // Restore static `file` output before testing ELF INTERP and readelf failure branches.
    write_exec(
        &fake_bin_dir.join("file"),
        "#!/usr/bin/env bash\necho 'ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), static-pie linked, stripped'\n",
    );

    // Linux binary with INTERP program header must fail.
    write_exec(
        &fake_bin_dir.join("readelf"),
        "#!/usr/bin/env bash\necho '  INTERP 0x000238 0x000238 0x000238 0x1c 0x1c R 0x1'\n",
    );
    let bad_interp = Command::new("bash")
        .arg(&script)
        .args(["linux", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script linux INTERP");
    assert_eq!(bad_interp.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_interp.stderr).contains("INTERP"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_interp.stderr)
    );

    // Linux check must fail closed if readelf exits non-zero.
    write_exec(
        &fake_bin_dir.join("readelf"),
        "#!/usr/bin/env bash\nexit 1\n",
    );
    let bad_readelf = Command::new("bash")
        .arg(&script)
        .args(["linux", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script readelf error");
    assert_ne!(bad_readelf.status.code(), Some(0));

    // macOS binary linking only system libraries passes; non-system and `..` traversal paths fail.
    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n\\t/System/Library/Frameworks/Security.framework/Versions/A/Security (compatibility version 1.0.0)\\n\\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\\n'\n",
    );
    let ok_darwin = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script darwin pass");
    assert_eq!(
        ok_darwin.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_darwin.stderr)
    );

    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n\\t/usr/lib/../../opt/homebrew/lib/libssl.dylib (compatibility version 1.0.0)\\n'\n",
    );
    let bad_traversal = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script darwin traversal");
    assert_eq!(bad_traversal.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_traversal.stderr).contains(".."),
        "stderr: {}",
        String::from_utf8_lossy(&bad_traversal.stderr)
    );

    // Direct non-system macOS library must fail the allowlist branch.
    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n\\t/opt/homebrew/lib/libssl.3.dylib (compatibility version 3.0.0)\\n'\n",
    );
    let bad_nonsystem = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script darwin non-system lib");
    assert_eq!(bad_nonsystem.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_nonsystem.stderr).contains("non-system library"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_nonsystem.stderr)
    );

    // Library path containing ` (` before `/../` must not bypass traversal check via greedy truncation.
    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n\\t/usr/lib/foo (bar)/../../opt/homebrew/lib/libssl.dylib (compatibility version 1.0.0)\\n'\n",
    );
    let bad_paren = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script darwin paren path");
    assert_eq!(bad_paren.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_paren.stderr).contains(".."),
        "stderr: {}",
        String::from_utf8_lossy(&bad_paren.stderr)
    );

    // Malformed otool -L line lacking `(compatibility version ...)` must fail closed.
    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n\\t/usr/lib/libSystem.B.dylib\\n'\n",
    );
    let bad_malformed = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script darwin malformed otool line");
    assert_eq!(bad_malformed.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_malformed.stderr).contains("unexpected otool -L output line"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_malformed.stderr)
    );

    // Zero linked libraries reported by otool -L must fail closed.
    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n'\n",
    );
    let bad_zero_libs = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script darwin zero libs");
    assert_eq!(bad_zero_libs.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_zero_libs.stderr).contains("zero linked libraries"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_zero_libs.stderr)
    );

    // Restore valid otool output before version-mismatch check.
    write_exec(
        &fake_bin_dir.join("otool"),
        "#!/usr/bin/env bash\nprintf 'inflexa-pkg:\\n\\t/System/Library/Frameworks/Security.framework/Versions/A/Security (compatibility version 1.0.0)\\n\\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\\n'\n",
    );

    // Wrong version and directory paths fail cleanly.
    let bad_ver = Command::new("bash")
        .arg(&script)
        .args(["darwin", fake_target.to_str().expect("utf8"), "9.9.9"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script wrong version");
    assert_eq!(bad_ver.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_ver.stderr).contains("expected --version output"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_ver.stderr)
    );

    let dir_target = Command::new("bash")
        .arg(&script)
        .args(["darwin", tmp.path().to_str().expect("utf8"), "0.1.0"])
        .env("PATH", &test_path)
        .output()
        .expect("run verify script directory");
    assert_eq!(dir_target.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&dir_target.stderr).contains("not a regular file"),
        "stderr: {}",
        String::from_utf8_lossy(&dir_target.stderr)
    );

    // Real compiled binary passes on macOS host.
    #[cfg(target_os = "macos")]
    {
        let real_bin = env!("CARGO_BIN_EXE_inflexa-pkg");
        let real_ver = env!("CARGO_PKG_VERSION");
        let real_ok = Command::new("bash")
            .arg(&script)
            .args(["darwin", real_bin, real_ver])
            .output()
            .expect("run verify script on real macOS binary");
        assert_eq!(
            real_ok.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&real_ok.stderr)
        );
    }
}

async fn start_counting_fail_server() -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>)
{
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind counting fail HTTP server");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            hits_clone.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                if socket.read(&mut buf).await.is_err() {
                    return;
                }
                let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 10\r\nConnection: close\r\n\r\nunexpected";
                if socket.write_all(resp.as_bytes()).await.is_err() {
                    return;
                }
                if socket.shutdown().await.is_err() {}
            });
        }
    });

    (addr, hits, handle)
}

fn write_unpacked_wheel_metadata(wheel_dir: &Path, dist_info_name: &str, metadata_bytes: &[u8]) {
    let dist_info = wheel_dir.join(dist_info_name);
    fs::create_dir_all(&dist_info).expect("create dist-info dir");
    fs::write(dist_info.join("METADATA"), metadata_bytes).expect("write METADATA");
}

#[tokio::test]
async fn scenario_offline_pkg_cache_resolves_local_wheels_deterministically_with_zero_network_requests()
 {
    let (addr, hits, server) = start_counting_fail_server().await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");
    let pkg_cache = tmp.path().join("pkg-cache");
    // Unpacked under `pkg-cache/wheels/<stem>/` (base-catalog build.sh layout).
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        b"Metadata-Version: 2.4\nName: Alpha\nVersion: 1.2.3\nLicense-Expression: LicenseRef-NVIDIA-Proprietary\n",
    );
    // Unpacked directly under `pkg-cache/<stem>/` (materialize cache layout).
    write_unpacked_wheel_metadata(
        &pkg_cache.join("beta-0.5.0-py3-none-any"),
        "beta-0.5.0.dist-info",
        b"Metadata-Version: 2.1\nName: beta\nVersion: 0.5.0\nLicense: MIT License\nClassifier: License :: OSI Approved :: MIT License\n",
    );
    // Build tag, local version, non-normalized PEP 427 names, and second index unpacked under
    // the URL basename without `.whl` (matching `scripts/base-catalog/lock-packages.py`).
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/buildtag-1.0.0-2-py3-none-any"),
        "buildtag-1.0.0.dist-info",
        b"Metadata-Version: 2.1\nName: buildtag\nVersion: 1.0.0\nLicense: Apache-2.0\n",
    );
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/gamma-02.0.0+Local_1-py3-none-any"),
        "gamma-2.0.0+local.1.dist-info",
        b"Metadata-Version: 2.1\nName: gamma\nVersion: 2.0.0+local.1\nClassifier: License :: OSI Approved :: ISC License (ISCL)\n",
    );
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/PyYAML-6.0.2-py3-none-any"),
        "PyYAML-6.0.2.dist-info",
        b"Metadata-Version: 2.1\nName: PyYAML\nVersion: 6.0.2\nLicense: MIT\n",
    );
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/ruamel.yaml-0.18.6-py3-none-any"),
        "ruamel.yaml-0.18.6.dist-info",
        b"Metadata-Version: 2.1\nName: ruamel.yaml\nVersion: 0.18.6\nLicense: MIT\n",
    );
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/secondpkg-1.0.0-py3-none-any"),
        "secondpkg-1.0.0.dist-info",
        b"Metadata-Version: 2.1\nName: secondpkg\nVersion: 1.0.0\nLicense: BSD-3-Clause\n",
    );

    let lock_path = tmp.path().join("pixi.lock");
    let lock_yaml = format!(
        r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
- name: linux-aarch64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    - {base_url}/second-index/simple
    packages:
      linux-64:
      - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
      - pypi: {base_url}/packages/beta-0.5.0-py3-none-any.whl
      - pypi: {base_url}/packages/buildtag-1.0.0-2-py3-none-any.whl
      - pypi: {base_url}/packages/gamma-02.0.0+Local_1-py3-none-any.whl
      - pypi: {base_url}/packages/PyYAML-6.0.2-py3-none-any.whl
      - pypi: {base_url}/packages/ruamel.yaml-0.18.6-py3-none-any.whl
      - pypi: {base_url}/second-index/packages/secondpkg-1.0.0-py3-none-any.whl
      linux-aarch64:
      - pypi: {base_url}/packages/unselected_arch-1.0.0-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - pypi: {base_url}/packages/unselected_env-1.0.0-py3-none-any.whl
packages:
- conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
  sha256: {SHA256_A}
  license: LicenseRef-Public-Domain
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/packages/beta-0.5.0-py3-none-any.whl
  name: beta
  version: 0.5.0
  sha256: {SHA256_B}
- pypi: {base_url}/packages/buildtag-1.0.0-2-py3-none-any.whl
  name: buildtag
  version: 1.0.0
  sha256: {SHA256_C}
- pypi: {base_url}/packages/gamma-02.0.0+Local_1-py3-none-any.whl
  name: gamma
  version: 2.0.0+local.1
  sha256: {SHA256_C}
- pypi: {base_url}/packages/PyYAML-6.0.2-py3-none-any.whl
  name: pyyaml
  version: 6.0.2
  sha256: {SHA256_D}
- pypi: {base_url}/packages/ruamel.yaml-0.18.6-py3-none-any.whl
  name: ruamel-yaml
  version: 0.18.6
  sha256: {SHA256_E}
- pypi: {base_url}/second-index/packages/secondpkg-1.0.0-py3-none-any.whl
  name: secondpkg
  version: 1.0.0
  sha256: {SHA256_A}
- pypi: {base_url}/packages/unselected_arch-1.0.0-py3-none-any.whl
  name: unselected-arch
  version: 1.0.0
  sha256: {SHA256_D}
- pypi: {base_url}/packages/unselected_env-1.0.0-py3-none-any.whl
  name: unselected-env
  version: 1.0.0
  sha256: {SHA256_E}
"#
    );
    fs::write(&lock_path, &lock_yaml).expect("write lockfile");

    let out1 = tmp.path().join("sbom1.cdx.json");
    let out2 = tmp.path().join("sbom2.cdx.json");
    let lock_str = lock_path.to_str().expect("utf8 lock");
    let cache_str = pkg_cache.to_str().expect("utf8 cache");

    let run1 = run_sbom_cli_async(&[
        "--lockfile",
        lock_str,
        "--platform",
        "linux-64",
        "--environment",
        "default",
        "--pkg-cache",
        cache_str,
        "--output",
        out1.to_str().expect("utf8 out1"),
    ])
    .await;
    assert_eq!(
        run1.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run1.stderr)
    );

    let run2 = run_sbom_cli_async(&[
        "--lockfile",
        lock_str,
        "--platform",
        "linux-64",
        "--environment",
        "default",
        "--pkg-cache",
        cache_str,
        "--output",
        out2.to_str().expect("utf8 out2"),
    ])
    .await;
    assert_eq!(
        run2.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run2.stderr)
    );

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "offline --pkg-cache mode must make zero network requests"
    );

    let bytes1 = fs::read(&out1).expect("read out1");
    let bytes2 = fs::read(&out2).expect("read out2");
    assert_eq!(bytes1, bytes2, "two offline runs must emit identical bytes");

    let parsed_bom = Bom::parse_from_json_with_version(bytes1.as_slice(), SpecVersion::V1_6)
        .expect("parse CycloneDX 1.6 JSON");
    assert!(
        parsed_bom.validate_version(SpecVersion::V1_6).passed(),
        "SBOM must pass CycloneDX 1.6 validation"
    );

    let doc: Value = serde_json::from_slice(&bytes1).expect("parse JSON");
    assert!(doc.get("serialNumber").is_none());
    assert!(doc["metadata"].get("timestamp").is_none());

    let components = doc["components"].as_array().expect("components array");
    let by_name: BTreeMap<&str, &Value> = components
        .iter()
        .map(|c| (c["name"].as_str().expect("name"), c))
        .collect();
    assert_eq!(
        by_name.keys().copied().collect::<Vec<_>>(),
        vec![
            "alpha",
            "beta",
            "buildtag",
            "gamma",
            "pyyaml",
            "ruamel-yaml",
            "secondpkg",
            "tzdata",
        ]
    );
    assert_eq!(
        by_name["alpha"]["licenses"][0]["expression"],
        "LicenseRef-NVIDIA-Proprietary"
    );
    assert_eq!(by_name["beta"]["licenses"][0]["license"]["id"], "MIT");
    assert_eq!(
        by_name["buildtag"]["licenses"][0]["license"]["id"],
        "Apache-2.0"
    );
    assert_eq!(by_name["gamma"]["licenses"][0]["license"]["id"], "ISC");
    assert_eq!(by_name["pyyaml"]["licenses"][0]["license"]["id"], "MIT");
    assert_eq!(
        by_name["ruamel-yaml"]["licenses"][0]["license"]["id"],
        "MIT"
    );
    assert_eq!(
        by_name["secondpkg"]["licenses"][0]["license"]["id"],
        "BSD-3-Clause"
    );
    assert_eq!(
        by_name["tzdata"]["licenses"][0]["expression"],
        "LicenseRef-Public-Domain"
    );

    // Offline `--json` output conforms to the `SbomResult` schema.
    let out_json = tmp.path().join("sbom-json.cdx.json");
    let json_run = tokio::task::spawn_blocking({
        let lock_path = lock_path.clone();
        let pkg_cache = pkg_cache.clone();
        let out_json = out_json.clone();
        move || {
            json::run_json(
                "sbom",
                [
                    "--lockfile".as_ref(),
                    lock_path.as_os_str(),
                    "--platform".as_ref(),
                    "linux-64".as_ref(),
                    "--environment".as_ref(),
                    "default".as_ref(),
                    "--pkg-cache".as_ref(),
                    pkg_cache.as_os_str(),
                    "--output".as_ref(),
                    out_json.as_os_str(),
                ],
            )
        }
    })
    .await
    .expect("join json sbom task");
    assert_eq!(
        json_run.code,
        i32::from(EXIT_OK),
        "stderr: {}",
        json_run.stderr
    );
    assert_eq!(json_run.doc["outcome"], "written", "{}", json_run.doc);
    assert_eq!(json_run.doc["conda"], 1, "{}", json_run.doc);
    assert_eq!(json_run.doc["pypi"], 7, "{}", json_run.doc);
    assert_eq!(json_run.doc["components"], 8, "{}", json_run.doc);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    server.abort();
}

#[tokio::test]
async fn scenario_offline_pkg_cache_absent_or_placeholder_license_fails_with_usage_code() {
    let (addr, hits, server) = start_counting_fail_server().await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");
    let pkg_cache = tmp.path().join("pkg-cache");
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/no_license-1.0.0-py3-none-any"),
        "no_license-1.0.0.dist-info",
        b"Metadata-Version: 2.1\nName: no-license\nVersion: 1.0.0\n",
    );
    write_unpacked_wheel_metadata(
        &pkg_cache.join("wheels/placeholder_pkg-2.0.0-py3-none-any"),
        "placeholder_pkg-2.0.0.dist-info",
        b"Metadata-Version: 2.1\nName: placeholder-pkg\nVersion: 2.0.0\nLicense: UNKNOWN\nClassifier: License :: OSI Approved\n",
    );

    let lock_path = tmp.path().join("pixi.lock");
    let lock_yaml = format!(
        r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/placeholder_pkg-2.0.0-py3-none-any.whl
      - pypi: {base_url}/packages/no_license-1.0.0-py3-none-any.whl
packages:
- pypi: {base_url}/packages/placeholder_pkg-2.0.0-py3-none-any.whl
  name: placeholder-pkg
  version: 2.0.0
  sha256: {SHA256_A}
- pypi: {base_url}/packages/no_license-1.0.0-py3-none-any.whl
  name: no-license
  version: 1.0.0
  sha256: {SHA256_B}
"#
    );
    fs::write(&lock_path, &lock_yaml).expect("write lockfile");

    let out = tmp.path().join("sbom.cdx.json");
    let run = run_sbom_cli_async(&[
        "--lockfile",
        lock_path.to_str().expect("utf8 lock"),
        "--pkg-cache",
        pkg_cache.to_str().expect("utf8 cache"),
        "--output",
        out.to_str().expect("utf8 out"),
    ])
    .await;

    assert_eq!(run.status.code(), Some(i32::from(EXIT_USAGE)));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(!out.exists(), "no output file must be written on failure");

    let stderr = String::from_utf8_lossy(&run.stderr);
    let pos_no_license = stderr
        .find("pypi no-license 1.0.0")
        .unwrap_or_else(|| panic!("stderr missing no-license: {stderr}"));
    let pos_placeholder = stderr
        .find("pypi placeholder-pkg 2.0.0")
        .unwrap_or_else(|| panic!("stderr missing placeholder-pkg: {stderr}"));
    assert!(
        pos_no_license < pos_placeholder,
        "offending packages must be sorted: {stderr}"
    );

    server.abort();
}

#[test]
fn scenario_offline_wheel_without_license_metadata_takes_its_license_files() {
    const MIT: &str = "MIT License\r\n\r\nCopyright (c) 2019 A\r\n";
    const BSD: &str = "\n\nBSD 3-Clause License\n\nCopyright (c) 2022 B\n";
    let sbom_of = |headers: &str, files: &[(&str, &[u8])], link: Option<&str>| {
        let tmp = TempDir::new().expect("tempdir");
        let wheel = tmp.path().join("cache/wheels/demo-1.0-py3-none-any");
        let metadata = format!("Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n{headers}");
        write_unpacked_wheel_metadata(&wheel, "demo-1.0.dist-info", metadata.as_bytes());
        let dist_info = wheel.join("demo-1.0.dist-info");
        for (name, content) in files {
            let path = dist_info.join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, content).expect("write license file");
        }
        if let Some(name) = link {
            let outside = tmp.path().join("outside");
            fs::create_dir(&outside).expect("mkdir");
            fs::write(outside.join("LICENSE"), MIT).expect("write outside");
            let target = if name == "licenses" {
                outside
            } else {
                outside.join("LICENSE")
            };
            std::os::unix::fs::symlink(target, dist_info.join(name)).expect("symlink");
        }
        let url = "https://files.pythonhosted.org/packages/demo-1.0-py3-none-any.whl";
        let lock = tmp.path().join("pixi.lock");
        fs::write(
            &lock,
            format!(
                r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - https://pypi.org/simple
    packages:
      linux-64:
      - pypi: {url}
packages:
- pypi: {url}
  name: demo
  version: '1.0'
  sha256: {SHA256_A}
"#
            ),
        )
        .expect("write lockfile");
        let out = tmp.path().join("sbom.json");
        let run = run_sbom_cli(&[
            "--lockfile",
            lock.to_str().expect("utf8"),
            "--pkg-cache",
            tmp.path().join("cache").to_str().expect("utf8"),
            "--output",
            out.to_str().expect("utf8"),
        ]);
        let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
        let licenses = fs::read(&out).ok().map(|bytes| {
            let bom: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
            bom["components"][0]["licenses"].clone()
        });
        (run.status.code(), stderr, licenses)
    };
    let text = |name: &str, content: &str| {
        serde_json::json!({"license": {
            "name": name,
            "text": {"contentType": "text/plain", "content": content},
        }})
    };
    let mit = text("MIT License", "MIT License\n\nCopyright (c) 2019 A");
    let bsd = text(
        "BSD 3-Clause License",
        "BSD 3-Clause License\n\nCopyright (c) 2022 B",
    );

    for (headers, files, expected) in [
        ("", vec![("LICENSE", MIT)], vec![&mit]),
        (
            "License: UNKNOWN\n",
            vec![("licenses/LICENSE.txt", MIT)],
            vec![&mit],
        ),
        (
            "",
            vec![("licence.md", MIT), ("COPYING", BSD), ("NOTICE", "notice")],
            vec![&bsd, &mit],
        ),
    ] {
        let files: Vec<_> = files.iter().map(|(n, c)| (*n, c.as_bytes())).collect();
        let (code, stderr, licenses) = sbom_of(headers, &files, None);
        assert_eq!(code, Some(0), "{files:?}: {stderr}");
        assert_eq!(licenses, Some(serde_json::json!(expected)), "{files:?}");
    }

    let (code, stderr, licenses) = sbom_of("License: MIT\n", &[("LICENSE", BSD.as_bytes())], None);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        licenses,
        Some(serde_json::json!([{"license": {"id": "MIT"}}])),
        "the metadata wins over the files"
    );

    for (files, link) in [
        (vec![("LICENSE", "  \n")], None),
        (vec![("NOTICE", MIT), ("other/LICENSE", MIT)], None),
        (vec![], Some("LICENSE")),
        (vec![], Some("licenses")),
    ] {
        let files: Vec<_> = files.iter().map(|(n, c)| (*n, c.as_bytes())).collect();
        let (code, stderr, licenses) = sbom_of("", &files, link);
        assert_eq!(code, Some(i32::from(EXIT_USAGE)), "{files:?} {link:?}");
        assert!(stderr.contains("  - pypi demo 1.0 ("), "{stderr}");
        assert_eq!(licenses, None, "{files:?} {link:?}");
    }

    let huge = vec![b'x'; 2 * 1024 * 1024 + 1];
    let (code, stderr, _) = sbom_of("", &[("LICENSE", &huge)], None);
    assert_eq!(code, Some(i32::from(EXIT_USAGE)), "{stderr}");
    assert!(stderr.contains("LICENSE` exceeds maximum size"), "{stderr}");

    for (count, expected) in [(64, 0), (65, i32::from(EXIT_USAGE))] {
        let names: Vec<_> = (0..count)
            .map(|i| format!("licenses/LICENSE.{i}"))
            .collect();
        let files: Vec<_> = names.iter().map(|n| (n.as_str(), MIT.as_bytes())).collect();
        let (code, stderr, _) = sbom_of("", &files, None);
        assert_eq!(code, Some(expected), "{count}: {stderr}");
        let refused = stderr.contains("demo-1.0.dist-info` has more than 64 license files");
        assert_eq!(refused, expected != 0, "{count}: {stderr}");
    }
}

#[tokio::test]
async fn scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata()
 {
    let (addr, hits, server) = start_counting_fail_server().await;
    let base_url = format!("http://{addr}");

    let tmp = TempDir::new().expect("tempdir");

    // 1 & 2: Invalid --pkg-cache on a Conda-only lockfile must still fail upfront.
    let conda_only_lock = tmp.path().join("conda-only.lock");
    fs::write(
        &conda_only_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    packages:
      linux-64:
      - conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
packages:
- conda: https://conda.anaconda.org/conda-forge/noarch/tzdata-2025b-h78e105d_0.conda
  sha256: {SHA256_A}
  license: LicenseRef-Public-Domain
"#
        ),
    )
    .expect("write conda-only lock");

    let out = tmp.path().join("sbom.cdx.json");
    let missing_cache = tmp.path().join("does-not-exist");
    let run_missing_cache = run_sbom_cli_async(&[
        "--lockfile",
        conda_only_lock.to_str().expect("utf8"),
        "--pkg-cache",
        missing_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_missing_cache.status.code(), Some(i32::from(EXIT_ERROR)));
    let missing_cache_stderr = String::from_utf8_lossy(&run_missing_cache.stderr);
    assert!(
        missing_cache_stderr.contains("does-not-exist")
            && missing_cache_stderr.contains("failed to access"),
        "stderr: {missing_cache_stderr}"
    );
    assert!(!out.exists());

    // Valid --pkg-cache on a Conda-only lockfile succeeds offline.
    let valid_conda_cache = tmp.path().join("valid-conda-cache");
    fs::create_dir_all(&valid_conda_cache).expect("create valid conda cache");
    let conda_out = tmp.path().join("conda-only.cdx.json");
    let run_conda_ok = run_sbom_cli_async(&[
        "--lockfile",
        conda_only_lock.to_str().expect("utf8"),
        "--pkg-cache",
        valid_conda_cache.to_str().expect("utf8"),
        "--output",
        conda_out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run_conda_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run_conda_ok.stderr)
    );
    assert!(conda_out.exists());

    // Offline `--json` error conforms to the `SbomResult` schema.
    let json_err = tokio::task::spawn_blocking({
        let conda_only_lock = conda_only_lock.clone();
        let missing_cache = missing_cache.clone();
        let out = out.clone();
        move || {
            json::run_json(
                "sbom",
                [
                    "--lockfile".as_ref(),
                    conda_only_lock.as_os_str(),
                    "--pkg-cache".as_ref(),
                    missing_cache.as_os_str(),
                    "--output".as_ref(),
                    out.as_os_str(),
                ],
            )
        }
    })
    .await
    .expect("join json error task");
    assert_eq!(json_err.code, i32::from(EXIT_ERROR));
    assert_eq!(json_err.doc["outcome"], "error", "{}", json_err.doc);
    assert_eq!(json_err.doc["error"]["class"], "io", "{}", json_err.doc);
    assert!(
        json_err.doc["error"]["target"]
            .as_str()
            .is_some_and(|t| t.contains("does-not-exist")),
        "{}",
        json_err.doc
    );
    assert!(!out.exists());

    let file_as_cache = tmp.path().join("not-a-dir");
    fs::write(&file_as_cache, b"hello").expect("write file");
    let run_file_cache = run_sbom_cli_async(&[
        "--lockfile",
        conda_only_lock.to_str().expect("utf8"),
        "--pkg-cache",
        file_as_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_file_cache.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_file_cache.stderr).contains("is not a directory"),
        "stderr: {}",
        String::from_utf8_lossy(&run_file_cache.stderr)
    );
    assert!(!out.exists());

    // Helper for single-wheel lockfile.
    let wheel_lock = tmp.path().join("wheel.lock");
    fs::write(
        &wheel_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write wheel lock");

    // 3: Missing unpacked wheel in --pkg-cache.
    let empty_cache = tmp.path().join("empty-cache");
    fs::create_dir_all(&empty_cache).expect("create empty cache");
    let run_missing_wheel = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        empty_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_missing_wheel.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_missing_wheel.stderr).contains("absent from `--pkg-cache`"),
        "stderr: {}",
        String::from_utf8_lossy(&run_missing_wheel.stderr)
    );
    assert!(!out.exists());

    // Offline `--json` error for `PkgError::Lock` (cache does not satisfy the lock).
    let json_lock_err = tokio::task::spawn_blocking({
        let wheel_lock = wheel_lock.clone();
        let empty_cache = empty_cache.clone();
        let out = out.clone();
        move || {
            json::run_json(
                "sbom",
                [
                    "--lockfile".as_ref(),
                    wheel_lock.as_os_str(),
                    "--pkg-cache".as_ref(),
                    empty_cache.as_os_str(),
                    "--output".as_ref(),
                    out.as_os_str(),
                ],
            )
        }
    })
    .await
    .expect("join json lock error task");
    assert_eq!(json_lock_err.code, i32::from(EXIT_USAGE));
    assert_eq!(
        json_lock_err.doc["outcome"], "error",
        "{}",
        json_lock_err.doc
    );
    assert_eq!(
        json_lock_err.doc["error"]["class"], "usage",
        "{}",
        json_lock_err.doc
    );
    assert!(
        json_lock_err.doc["error"].get("target").is_none(),
        "{}",
        json_lock_err.doc
    );
    assert!(!out.exists());

    // 3b: Unreadable `--pkg-cache` or `<pkg-cache>/wheels` fails with EXIT_ERROR (`PkgError::Io`).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let unreadable_cache = tmp.path().join("unreadable-cache");
        fs::create_dir_all(&unreadable_cache).expect("create unreadable cache");
        fs::set_permissions(&unreadable_cache, fs::Permissions::from_mode(0o000))
            .expect("chmod 000 cache");
        let enforces_chmod = fs::read_dir(&unreadable_cache).is_err();
        if enforces_chmod {
            for lock_path in [&conda_only_lock, &wheel_lock] {
                let run_unreadable = run_sbom_cli_async(&[
                    "--lockfile",
                    lock_path.to_str().expect("utf8"),
                    "--pkg-cache",
                    unreadable_cache.to_str().expect("utf8"),
                    "--output",
                    out.to_str().expect("utf8"),
                ])
                .await;
                assert_eq!(
                    run_unreadable.status.code(),
                    Some(i32::from(EXIT_ERROR)),
                    "lock={}, stderr: {}",
                    lock_path.display(),
                    String::from_utf8_lossy(&run_unreadable.stderr)
                );
                assert!(
                    String::from_utf8_lossy(&run_unreadable.stderr).contains("failed to access"),
                    "stderr: {}",
                    String::from_utf8_lossy(&run_unreadable.stderr)
                );
                assert!(!out.exists());
            }
        }
        fs::set_permissions(&unreadable_cache, fs::Permissions::from_mode(0o755))
            .expect("restore cache perms");

        let unreadable_wheels_cache = tmp.path().join("unreadable-wheels-cache");
        let unreadable_wheels_dir = unreadable_wheels_cache.join("wheels");
        fs::create_dir_all(&unreadable_wheels_dir).expect("create unreadable wheels");
        fs::set_permissions(&unreadable_wheels_dir, fs::Permissions::from_mode(0o000))
            .expect("chmod 000 wheels");
        if enforces_chmod {
            let run_unreadable_wheels = run_sbom_cli_async(&[
                "--lockfile",
                wheel_lock.to_str().expect("utf8"),
                "--pkg-cache",
                unreadable_wheels_cache.to_str().expect("utf8"),
                "--output",
                out.to_str().expect("utf8"),
            ])
            .await;
            assert_eq!(
                run_unreadable_wheels.status.code(),
                Some(i32::from(EXIT_ERROR)),
                "stderr: {}",
                String::from_utf8_lossy(&run_unreadable_wheels.stderr)
            );
            assert!(
                String::from_utf8_lossy(&run_unreadable_wheels.stderr).contains("failed to access"),
                "stderr: {}",
                String::from_utf8_lossy(&run_unreadable_wheels.stderr)
            );
            assert!(!out.exists());
        }
        fs::set_permissions(&unreadable_wheels_dir, fs::Permissions::from_mode(0o755))
            .expect("restore wheels perms");
    }

    // 4: Non-wheel sdist entry with --pkg-cache.
    let sdist_lock = tmp.path().join("sdist.lock");
    fs::write(
        &sdist_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/delta-3.1.0.tar.gz
packages:
- pypi: {base_url}/packages/delta-3.1.0.tar.gz
  name: delta
  version: 3.1.0
  sha256: {SHA256_D}
"#
        ),
    )
    .expect("write sdist lock");
    let run_sdist = run_sbom_cli_async(&[
        "--lockfile",
        sdist_lock.to_str().expect("utf8"),
        "--pkg-cache",
        empty_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_sdist.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_sdist.stderr).contains("non-wheel"),
        "stderr: {}",
        String::from_utf8_lossy(&run_sdist.stderr)
    );
    assert!(!out.exists());

    // 6: Wheel directory missing *.dist-info.
    let no_dist_info_cache = tmp.path().join("no-dist-info-cache");
    fs::create_dir_all(no_dist_info_cache.join("wheels/alpha-1.2.3-py3-none-any"))
        .expect("create wheel dir");
    let run_no_dist = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        no_dist_info_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_no_dist.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_no_dist.stderr).contains("missing a `*.dist-info`"),
        "stderr: {}",
        String::from_utf8_lossy(&run_no_dist.stderr)
    );
    assert!(!out.exists());

    // 7: Wheel directory with two *.dist-info directories.
    let multi_dist_cache = tmp.path().join("multi-dist-cache");
    let multi_wheel = multi_dist_cache.join("wheels/alpha-1.2.3-py3-none-any");
    write_unpacked_wheel_metadata(
        &multi_wheel,
        "alpha-1.2.3.dist-info",
        b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
    );
    write_unpacked_wheel_metadata(
        &multi_wheel,
        "extra-1.2.3.dist-info",
        b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
    );
    let run_multi_dist = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        multi_dist_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_multi_dist.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_multi_dist.stderr)
            .contains("must contain exactly one `*.dist-info`"),
        "stderr: {}",
        String::from_utf8_lossy(&run_multi_dist.stderr)
    );
    assert!(!out.exists());

    // 8: Symlinked METADATA file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_meta_cache = tmp.path().join("sym-meta-cache");
        let real_meta = tmp.path().join("real-metadata");
        fs::write(
            &real_meta,
            b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
        )
        .expect("write real metadata");
        let dist_info =
            sym_meta_cache.join("wheels/alpha-1.2.3-py3-none-any/alpha-1.2.3.dist-info");
        fs::create_dir_all(&dist_info).expect("create dist-info");
        symlink(&real_meta, dist_info.join("METADATA")).expect("symlink METADATA");
        let run_sym_meta = run_sbom_cli_async(&[
            "--lockfile",
            wheel_lock.to_str().expect("utf8"),
            "--pkg-cache",
            sym_meta_cache.to_str().expect("utf8"),
            "--output",
            out.to_str().expect("utf8"),
        ])
        .await;
        assert_eq!(run_sym_meta.status.code(), Some(i32::from(EXIT_USAGE)));
        assert!(
            String::from_utf8_lossy(&run_sym_meta.stderr).contains("not a regular file"),
            "stderr: {}",
            String::from_utf8_lossy(&run_sym_meta.stderr)
        );
        assert!(!out.exists());
    }

    // 9: Corrupt METADATA.
    let corrupt_cache = tmp.path().join("corrupt-cache");
    write_unpacked_wheel_metadata(
        &corrupt_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        b"not valid core metadata\n",
    );
    let run_corrupt = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        corrupt_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_corrupt.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_corrupt.stderr).contains("failed to parse wheel METADATA"),
        "stderr: {}",
        String::from_utf8_lossy(&run_corrupt.stderr)
    );
    assert!(!out.exists());

    // 10: Exact 2 MiB METADATA passes; 2 MiB + 1 byte fails.
    let exact_limit_cache = tmp.path().join("exact-limit-cache");
    let mut exact =
        b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n\n".to_vec();
    exact.resize(2 * 1024 * 1024, b'x');
    write_unpacked_wheel_metadata(
        &exact_limit_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        &exact,
    );
    let exact_out = tmp.path().join("exact-limit.cdx.json");
    let run_exact = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        exact_limit_cache.to_str().expect("utf8"),
        "--output",
        exact_out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run_exact.status.code(),
        Some(i32::from(EXIT_OK)),
        "exact 2 MiB METADATA must pass; stderr: {}",
        String::from_utf8_lossy(&run_exact.stderr)
    );

    let oversize_cache = tmp.path().join("oversize-cache");
    let mut huge = b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n\n".to_vec();
    huge.resize(2 * 1024 * 1024 + 1, b'x');
    write_unpacked_wheel_metadata(
        &oversize_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        &huge,
    );
    let run_oversize = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        oversize_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_oversize.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_oversize.stderr).contains("exceeds maximum size"),
        "stderr: {}",
        String::from_utf8_lossy(&run_oversize.stderr)
    );
    assert!(!out.exists());

    // 11: Name mismatch in METADATA.
    let bad_name_cache = tmp.path().join("bad-name-cache");
    write_unpacked_wheel_metadata(
        &bad_name_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        b"Metadata-Version: 2.1\nName: other-pkg\nVersion: 1.2.3\nLicense: MIT\n",
    );
    let run_bad_name = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        bad_name_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_bad_name.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_bad_name.stderr).contains("does not match locked package"),
        "stderr: {}",
        String::from_utf8_lossy(&run_bad_name.stderr)
    );
    assert!(!out.exists());

    // 12: Version mismatch in METADATA.
    let bad_ver_cache = tmp.path().join("bad-ver-cache");
    write_unpacked_wheel_metadata(
        &bad_ver_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        b"Metadata-Version: 2.1\nName: alpha\nVersion: 9.9.9\nLicense: MIT\n",
    );
    let run_bad_ver = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        bad_ver_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_bad_ver.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_bad_ver.stderr).contains("does not match locked version"),
        "stderr: {}",
        String::from_utf8_lossy(&run_bad_ver.stderr)
    );
    assert!(!out.exists());

    // 13: Literal `.dist-info` directory (empty prefix) is rejected.
    let bare_dist_cache = tmp.path().join("bare-dist-cache");
    write_unpacked_wheel_metadata(
        &bare_dist_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        ".dist-info",
        b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
    );
    let run_bare_dist = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        bare_dist_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_bare_dist.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_bare_dist.stderr).contains("missing a `*.dist-info`"),
        "stderr: {}",
        String::from_utf8_lossy(&run_bare_dist.stderr)
    );
    assert!(!out.exists());

    // 14: Regular file as `*.dist-info` and symlinked `*.dist-info` are rejected.
    let file_dist_cache = tmp.path().join("file-dist-cache");
    let file_dist_wheel = file_dist_cache.join("wheels/alpha-1.2.3-py3-none-any");
    fs::create_dir_all(&file_dist_wheel).expect("create wheel dir");
    fs::write(file_dist_wheel.join("alpha-1.2.3.dist-info"), b"not a dir")
        .expect("write file dist-info");
    let run_file_dist = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        file_dist_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_file_dist.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_file_dist.stderr).contains("non-directory `.dist-info`"),
        "stderr: {}",
        String::from_utf8_lossy(&run_file_dist.stderr)
    );
    assert!(!out.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_dist_cache = tmp.path().join("sym-dist-cache");
        let real_dist = tmp.path().join("real-dist-info");
        fs::create_dir_all(&real_dist).expect("create real dist-info");
        fs::write(
            real_dist.join("METADATA"),
            b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
        )
        .expect("write real METADATA");
        let sym_dist_wheel = sym_dist_cache.join("wheels/alpha-1.2.3-py3-none-any");
        fs::create_dir_all(&sym_dist_wheel).expect("create sym-dist wheel");
        symlink(&real_dist, sym_dist_wheel.join("alpha-1.2.3.dist-info"))
            .expect("symlink dist-info");
        let run_sym_dist = run_sbom_cli_async(&[
            "--lockfile",
            wheel_lock.to_str().expect("utf8"),
            "--pkg-cache",
            sym_dist_cache.to_str().expect("utf8"),
            "--output",
            out.to_str().expect("utf8"),
        ])
        .await;
        assert_eq!(run_sym_dist.status.code(), Some(i32::from(EXIT_USAGE)));
        assert!(
            String::from_utf8_lossy(&run_sym_dist.stderr).contains("non-directory `.dist-info`"),
            "stderr: {}",
            String::from_utf8_lossy(&run_sym_dist.stderr)
        );
        assert!(!out.exists());
    }

    #[cfg(target_os = "linux")]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let non_utf8_cache = tmp.path().join("non-utf8-dist-cache");
        let non_utf8_wheel = non_utf8_cache.join("wheels/alpha-1.2.3-py3-none-any");
        write_unpacked_wheel_metadata(
            &non_utf8_wheel,
            "alpha-1.2.3.dist-info",
            b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
        );
        let bad_name = OsStr::from_bytes(b"\xffbad.dist-info");
        fs::create_dir_all(non_utf8_wheel.join(bad_name)).expect("create non-utf8 dist-info");
        let run_non_utf8 = run_sbom_cli_async(&[
            "--lockfile",
            wheel_lock.to_str().expect("utf8"),
            "--pkg-cache",
            non_utf8_cache.to_str().expect("utf8"),
            "--output",
            out.to_str().expect("utf8"),
        ])
        .await;
        assert_eq!(run_non_utf8.status.code(), Some(i32::from(EXIT_USAGE)));
        assert!(
            String::from_utf8_lossy(&run_non_utf8.stderr)
                .contains("must contain exactly one `*.dist-info`"),
            "stderr: {}",
            String::from_utf8_lossy(&run_non_utf8.stderr)
        );
        assert!(!out.exists());
    }

    // 15: Missing METADATA and directory METADATA are rejected.
    let missing_meta_cache = tmp.path().join("missing-meta-cache");
    fs::create_dir_all(
        missing_meta_cache.join("wheels/alpha-1.2.3-py3-none-any/alpha-1.2.3.dist-info"),
    )
    .expect("create empty dist-info");
    let run_missing_meta = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        missing_meta_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_missing_meta.status.code(), Some(i32::from(EXIT_USAGE)));
    let missing_meta_stderr = String::from_utf8_lossy(&run_missing_meta.stderr);
    assert!(
        missing_meta_stderr.contains("METADATA") && missing_meta_stderr.contains("is missing"),
        "stderr: {missing_meta_stderr}"
    );
    assert!(!out.exists());

    let dir_meta_cache = tmp.path().join("dir-meta-cache");
    fs::create_dir_all(
        dir_meta_cache.join("wheels/alpha-1.2.3-py3-none-any/alpha-1.2.3.dist-info/METADATA"),
    )
    .expect("create METADATA dir");
    let run_dir_meta = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        dir_meta_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_dir_meta.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_dir_meta.stderr).contains("not a regular file"),
        "stderr: {}",
        String::from_utf8_lossy(&run_dir_meta.stderr)
    );
    assert!(!out.exists());

    // 16: Non-directory cached wheel path is treated as absent.
    let file_wheel_cache = tmp.path().join("file-wheel-cache");
    fs::create_dir_all(file_wheel_cache.join("wheels")).expect("create wheels");
    fs::write(
        file_wheel_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        b"not a dir",
    )
    .expect("write file wheel");
    let run_file_wheel = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        file_wheel_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_file_wheel.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_file_wheel.stderr).contains("absent from `--pkg-cache`"),
        "stderr: {}",
        String::from_utf8_lossy(&run_file_wheel.stderr)
    );
    assert!(!out.exists());

    // 17: Uppercase `.WHL` is rejected as non-wheel.
    let upper_whl_lock = tmp.path().join("upper-whl.lock");
    fs::write(
        &upper_whl_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.WHL
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.WHL
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write upper-whl lock");
    let run_upper_whl = run_sbom_cli_async(&[
        "--lockfile",
        upper_whl_lock.to_str().expect("utf8"),
        "--pkg-cache",
        empty_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_upper_whl.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_upper_whl.stderr).contains("non-wheel"),
        "stderr: {}",
        String::from_utf8_lossy(&run_upper_whl.stderr)
    );
    assert!(!out.exists());

    // 18: Shared folder, shared identity:
    // (a) distinct URLs with different sha256 fail with EXIT_USAGE (`PkgError::Lock`)
    // (b) distinct URLs with absent sha256 (including MD5-only) fail with EXIT_USAGE
    // (c) distinct URLs with identical sha256 succeed and emit both components
    // (d) hashless URLs differing only by query string fail with EXIT_USAGE
    let conflict_cache = tmp.path().join("conflict-cache");
    write_unpacked_wheel_metadata(
        &conflict_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
    );

    let conflict_lock = tmp.path().join("conflict-hash.lock");
    fs::write(
        &conflict_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_B}
"#
        ),
    )
    .expect("write conflict lock");
    let run_conflict = run_sbom_cli_async(&[
        "--lockfile",
        conflict_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_conflict.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_conflict.stderr).contains("conflicting PyPI lockfile entries"),
        "stderr: {}",
        String::from_utf8_lossy(&run_conflict.stderr)
    );
    assert!(!out.exists());

    let md5_only_lock = tmp.path().join("md5-only-conflict.lock");
    fs::write(
        &md5_only_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  md5: {MD5_A}
- pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  md5: {MD5_A}
"#
        ),
    )
    .expect("write md5-only conflict lock");
    let run_md5_only = run_sbom_cli_async(&[
        "--lockfile",
        md5_only_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_md5_only.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_md5_only.stderr).contains("conflicting PyPI lockfile entries"),
        "stderr: {}",
        String::from_utf8_lossy(&run_md5_only.stderr)
    );
    assert!(!out.exists());

    let same_sha_lock = tmp.path().join("same-sha-mirrors.lock");
    fs::write(
        &same_sha_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write same-sha lock");
    let same_sha_out = tmp.path().join("same-sha.cdx.json");
    let run_same_sha = run_sbom_cli_async(&[
        "--lockfile",
        same_sha_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        same_sha_out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run_same_sha.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run_same_sha.stderr)
    );
    let same_sha_doc: Value =
        serde_json::from_slice(&fs::read(&same_sha_out).expect("read same-sha")).expect("json");
    assert_eq!(
        same_sha_doc["components"]
            .as_array()
            .expect("components")
            .len(),
        2
    );

    let query_conflict_lock = tmp.path().join("query-conflict.lock");
    fs::write(
        &query_conflict_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=a
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=b
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=a
  name: alpha
  version: 1.2.3
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=b
  name: alpha
  version: 1.2.3
"#
        ),
    )
    .expect("write query-conflict lock");
    let run_query_conflict = run_sbom_cli_async(&[
        "--lockfile",
        query_conflict_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run_query_conflict.status.code(),
        Some(i32::from(EXIT_USAGE))
    );
    assert!(
        String::from_utf8_lossy(&run_query_conflict.stderr)
            .contains("conflicting PyPI lockfile entries"),
        "stderr: {}",
        String::from_utf8_lossy(&run_query_conflict.stderr)
    );
    assert!(!out.exists());

    // (e) Conflicting mirrors with differing locked version fail with EXIT_USAGE BEFORE reading METADATA.
    let conflict_ver_lock = tmp.path().join("conflict-ver.lock");
    fs::write(
        &conflict_ver_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/mirror-a/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 2.0.0
  sha256: {SHA256_A}
- pypi: {base_url}/mirror-b/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_B}
"#
        ),
    )
    .expect("write conflict-ver lock");
    let run_conflict_ver = run_sbom_cli_async(&[
        "--lockfile",
        conflict_ver_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_conflict_ver.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_conflict_ver.stderr)
            .contains("conflicting PyPI lockfile entries"),
        "stderr: {}",
        String::from_utf8_lossy(&run_conflict_ver.stderr)
    );
    assert!(!out.exists());

    // (f) Differing query strings with identical sha256 succeed offline; with MD5-only fail with EXIT_USAGE.
    let same_sha_query_lock = tmp.path().join("same-sha-query.lock");
    fs::write(
        &same_sha_query_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?token=one
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?token=two
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?token=one
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?token=two
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
"#
        ),
    )
    .expect("write same-sha-query lock");
    let same_sha_query_out = tmp.path().join("same-sha-query.cdx.json");
    let run_same_sha_query = run_sbom_cli_async(&[
        "--lockfile",
        same_sha_query_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        same_sha_query_out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run_same_sha_query.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run_same_sha_query.stderr)
    );
    let same_sha_doc: Value = serde_json::from_str(
        &fs::read_to_string(&same_sha_query_out).expect("read same-sha-query SBOM"),
    )
    .expect("parse same-sha-query SBOM");
    let same_sha_components = same_sha_doc["components"]
        .as_array()
        .expect("components array");
    assert_eq!(same_sha_components.len(), 1);
    let same_sha_envs: Vec<&str> = same_sha_components[0]["properties"]
        .as_array()
        .expect("properties")
        .iter()
        .filter(|p| p["name"] == "inflexa:environment")
        .filter_map(|p| p["value"].as_str())
        .collect();
    assert_eq!(same_sha_envs, vec!["default", "tools"]);

    let md5_query_lock = tmp.path().join("md5-query-conflict.lock");
    fs::write(
        &md5_query_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=a
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=b
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=a
  name: alpha
  version: 1.2.3
  md5: {MD5_A}
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl?build=b
  name: alpha
  version: 1.2.3
  md5: {MD5_A}
"#
        ),
    )
    .expect("write md5-query lock");
    let run_md5_query = run_sbom_cli_async(&[
        "--lockfile",
        md5_query_lock.to_str().expect("utf8"),
        "--pkg-cache",
        conflict_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_md5_query.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&run_md5_query.stderr)
            .contains("conflicting PyPI lockfile entries"),
        "stderr: {}",
        String::from_utf8_lossy(&run_md5_query.stderr)
    );
    assert!(!out.exists());

    // (g) Directory alias (`seen_by_id`, Pass 2):
    //     - two distinct present wheel names for the same installed directory with identical
    //       sha256 succeed and emit both components
    //     - the same two present wheel names with different sha256 fail with EXIT_USAGE
    //       (`PkgError::Lock`), both when METADATA is valid and when METADATA is corrupt
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let alias_valid_cache = tmp.path().join("alias-valid-cache");
        let valid_dir_a = alias_valid_cache.join("wheels/alpha-1.2.3-py3-none-any");
        write_unpacked_wheel_metadata(
            &valid_dir_a,
            "alpha-1.2.3.dist-info",
            b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n",
        );
        symlink(
            &valid_dir_a,
            alias_valid_cache.join("wheels/alpha_alias-1.2.3-py3-none-any"),
        )
        .expect("symlink valid alias wheel dir");

        let alias_same_sha_lock = tmp.path().join("alias-same-sha.lock");
        fs::write(
            &alias_same_sha_lock,
            format!(
                r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha_alias-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/packages/alpha_alias-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
"#
            ),
        )
        .expect("write alias-same-sha lock");
        let alias_same_out = tmp.path().join("alias-same-sha.cdx.json");
        let run_alias_same = run_sbom_cli_async(&[
            "--lockfile",
            alias_same_sha_lock.to_str().expect("utf8"),
            "--pkg-cache",
            alias_valid_cache.to_str().expect("utf8"),
            "--output",
            alias_same_out.to_str().expect("utf8"),
        ])
        .await;
        assert_eq!(
            run_alias_same.status.code(),
            Some(i32::from(EXIT_OK)),
            "stderr: {}",
            String::from_utf8_lossy(&run_alias_same.stderr)
        );
        let alias_same_doc: Value =
            serde_json::from_slice(&fs::read(&alias_same_out).expect("read alias-same-sha SBOM"))
                .expect("parse alias-same-sha SBOM");
        assert_eq!(
            alias_same_doc["components"]
                .as_array()
                .expect("components")
                .len(),
            2
        );

        let alias_cache = tmp.path().join("alias-cache");
        let dir_a = alias_cache.join("wheels/alpha-1.2.3-py3-none-any");
        write_unpacked_wheel_metadata(&dir_a, "alpha-1.2.3.dist-info", b"corrupt metadata\n");
        symlink(
            &dir_a,
            alias_cache.join("wheels/alpha_alias-1.2.3-py3-none-any"),
        )
        .expect("symlink alias wheel dir");
        let alias_lock = tmp.path().join("alias-conflict.lock");
        fs::write(
            &alias_lock,
            format!(
                r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/alpha_alias-1.2.3-py3-none-any.whl
packages:
- pypi: {base_url}/packages/alpha-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_A}
- pypi: {base_url}/packages/alpha_alias-1.2.3-py3-none-any.whl
  name: alpha
  version: 1.2.3
  sha256: {SHA256_B}
"#
            ),
        )
        .expect("write alias lock");
        for cache_dir in [&alias_valid_cache, &alias_cache] {
            let run_alias = run_sbom_cli_async(&[
                "--lockfile",
                alias_lock.to_str().expect("utf8"),
                "--pkg-cache",
                cache_dir.to_str().expect("utf8"),
                "--output",
                out.to_str().expect("utf8"),
            ])
            .await;
            assert_eq!(run_alias.status.code(), Some(i32::from(EXIT_USAGE)));
            assert!(
                String::from_utf8_lossy(&run_alias.stderr)
                    .contains("conflicting PyPI lockfile entries"),
                "stderr: {}",
                String::from_utf8_lossy(&run_alias.stderr)
            );
            assert!(!out.exists());
        }
    }

    // (i) Offline path and parser diagnostics escape embedded newlines and control characters.
    let newline_cache = tmp.path().join("bad\nFORGED");
    let run_newline = run_sbom_cli_async(&[
        "--lockfile",
        conda_only_lock.to_str().expect("utf8"),
        "--pkg-cache",
        newline_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_newline.status.code(), Some(i32::from(EXIT_ERROR)));
    let newline_stderr = String::from_utf8_lossy(&run_newline.stderr);
    assert!(
        newline_stderr.contains("\\nFORGED") && !newline_stderr.contains("\nFORGED"),
        "stderr must escape embedded newline: {newline_stderr:?}"
    );

    let rfc2047_cache = tmp.path().join("rfc2047-newline-cache");
    write_unpacked_wheel_metadata(
        &rfc2047_cache.join("wheels/alpha-1.2.3-py3-none-any"),
        "alpha-1.2.3.dist-info",
        b"Metadata-Version: 2.1\nName: =?utf-8?q?bad=0AFORGED?=\nVersion: 1.2.3\nLicense: MIT\n",
    );
    let run_rfc2047 = run_sbom_cli_async(&[
        "--lockfile",
        wheel_lock.to_str().expect("utf8"),
        "--pkg-cache",
        rfc2047_cache.to_str().expect("utf8"),
        "--output",
        out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(run_rfc2047.status.code(), Some(i32::from(EXIT_USAGE)));
    let rfc2047_stderr = String::from_utf8_lossy(&run_rfc2047.stderr);
    assert!(
        rfc2047_stderr.contains("invalid package Name")
            && rfc2047_stderr.contains("\\nFORGED")
            && !rfc2047_stderr.contains("\nFORGED"),
        "stderr must escape parser newline: {rfc2047_stderr:?}"
    );

    // (j) Reserved `wheels` container directory is skipped (both exact `wheels.whl` and case-variant `Wheels.whl`).
    for wheel_file in ["wheels.whl", "Wheels.whl"] {
        let stem = wheel_file.strip_suffix(".whl").expect("whl");
        let wheels_name_cache = tmp.path().join(format!("wheels-name-cache-{stem}"));
        write_unpacked_wheel_metadata(
            &wheels_name_cache.join("wheels").join(stem),
            "wheels-1.0.0.dist-info",
            b"Metadata-Version: 2.1\nName: wheels\nVersion: 1.0.0\nLicense: MIT\n",
        );
        let wheels_name_lock = tmp.path().join(format!("wheels-name-{stem}.lock"));
        fs::write(
            &wheels_name_lock,
            format!(
                r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {base_url}/simple
    packages:
      linux-64:
      - pypi: {base_url}/packages/{wheel_file}
packages:
- pypi: {base_url}/packages/{wheel_file}
  name: wheels
  version: 1.0.0
  sha256: {SHA256_A}
"#
            ),
        )
        .expect("write wheels-name lock");
        let wheels_name_out = tmp.path().join(format!("wheels-name-{stem}.cdx.json"));
        let run_wheels_name = run_sbom_cli_async(&[
            "--lockfile",
            wheels_name_lock.to_str().expect("utf8"),
            "--pkg-cache",
            wheels_name_cache.to_str().expect("utf8"),
            "--output",
            wheels_name_out.to_str().expect("utf8"),
        ])
        .await;
        assert_eq!(
            run_wheels_name.status.code(),
            Some(i32::from(EXIT_OK)),
            "wheel_file={wheel_file}, stderr: {}",
            String::from_utf8_lossy(&run_wheels_name.stderr)
        );
    }

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "none of the offline failure paths may make network requests"
    );

    server.abort();
}

#[tokio::test]
async fn scenario_online_hashless_query_urls_still_deduplicate_into_one_component() {
    let tmp = TempDir::new().expect("tempdir");
    let mut online_routes: RouteMap = BTreeMap::new();
    online_routes.insert(
        "/packages/alpha-1.2.3-py3-none-any.whl.metadata".to_string(),
        (
            200,
            "text/plain",
            b"Metadata-Version: 2.1\nName: alpha\nVersion: 1.2.3\nLicense: MIT\n".to_vec(),
        ),
    );
    let (online_addr, online_server) = start_test_server(online_routes).await;
    let online_base = format!("http://{online_addr}");
    let online_query_lock = tmp.path().join("online-query-dedup.lock");
    fs::write(
        &online_query_lock,
        format!(
            r#"version: 7
platforms:
- name: linux-64
  virtual-packages:
  - __unix=0
environments:
  default:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {online_base}/simple
    packages:
      linux-64:
      - pypi: {online_base}/packages/alpha-1.2.3-py3-none-any.whl?build=a
  tools:
    channels:
    - url: https://conda.anaconda.org/conda-forge/
    indexes:
    - {online_base}/simple
    packages:
      linux-64:
      - pypi: {online_base}/packages/alpha-1.2.3-py3-none-any.whl?build=b
packages:
- pypi: {online_base}/packages/alpha-1.2.3-py3-none-any.whl?build=a
  name: alpha
  version: 1.2.3
- pypi: {online_base}/packages/alpha-1.2.3-py3-none-any.whl?build=b
  name: alpha
  version: 1.2.3
"#
        ),
    )
    .expect("write online-query-dedup lock");
    let online_out = tmp.path().join("online-query.cdx.json");
    let run_online_dedup = run_sbom_cli_async(&[
        "--lockfile",
        online_query_lock.to_str().expect("utf8"),
        "--output",
        online_out.to_str().expect("utf8"),
    ])
    .await;
    assert_eq!(
        run_online_dedup.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&run_online_dedup.stderr)
    );
    let online_doc: Value =
        serde_json::from_str(&fs::read_to_string(&online_out).expect("read online SBOM"))
            .expect("parse online SBOM");
    let components = online_doc["components"]
        .as_array()
        .expect("components array");
    assert_eq!(components.len(), 1);
    let envs: Vec<&str> = components[0]["properties"]
        .as_array()
        .expect("properties")
        .iter()
        .filter(|p| p["name"] == "inflexa:environment")
        .filter_map(|p| p["value"].as_str())
        .collect();
    assert_eq!(envs, vec!["default", "tools"]);
    online_server.abort();
}
