mod json;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use cyclonedx_bom::models::bom::{Bom, SpecVersion};
use cyclonedx_bom::validation::Validate;
use inflexa_pkg::error::{EXIT_NETWORK, EXIT_OK, EXIT_USAGE};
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
        format!("  - pypi no-meta-lic 1.0.0 ({base_url}/packages/no_meta_lic-1.0.0-py3-none-any.whl)"),
        format!("  - pypi null-info-sdist 0.3.0 ({base_url}/packages/null-info-sdist-0.3.0.tar.gz)"),
        format!("  - pypi placeholder-pkg 0.1.0 ({base_url}/packages/placeholder_pkg-0.1.0-py3-none-any.whl)"),
    ];
    let actual_lines: Vec<String> = stderr.lines().map(ToString::to_string).collect();
    assert_eq!(
        actual_lines, expected_lines,
        "offending packages must appear in exact deterministic sorted order"
    );

    server.abort();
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
