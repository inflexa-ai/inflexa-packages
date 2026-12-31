use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use inflexa_catalog::build_channels::BuildChannels;
use inflexa_catalog::cache_prep::{
    BuiltCondaResult, FailureStatus, RecipeFailure, check_build_complete, check_built_environments,
    check_gate_json, check_local_lock, check_smoke_lock, collect_wave, eval_recipe_condition,
    fetch_locked_archives, find_built_conda, prepare_recipes_with_r_source_cache, skipped_recipes,
    verify_built_conda,
};
use inflexa_catalog::conda_names::{CondaNamesSource, write_conda_names};
use inflexa_catalog::dag_common::{
    build_http_client, is_safe_filename, is_valid_conda_pkg_name, normalize_channel_url,
    parse_conda_archive_filename, parse_conda_version, redact_channel_url, sanitize_branch_slug,
    sha256_bytes, sha256_file, validate_smoke_channel_url, validate_test_prefix,
};
use inflexa_catalog::dag_plan::{
    BuildOrder, check_plan_dir, compute_plan, load_recipes, read_build_order, write_plan_outputs,
};
use inflexa_catalog::lock::{RuntimePackage, gate_requirements, write_lock_channel};
use inflexa_catalog::manifest::{
    parse_archive_entry, parse_manifest_line, select_smoke_target, verify_manifests, write_manifest,
};
use inflexa_catalog::output_key::{BuildInputs, output_keys};
use inflexa_catalog::precheck::{PrecheckOptions, PrecheckStage, precheck};
use inflexa_catalog::repodata::{
    LiveArchiveRecord, LiveChannelIndex, ReconcileOutcome, fetch_channel_index, probe_channel,
    reconcile_archive_against_published, validate_repodata_file,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn repodata_json_with(subdir: &str, entries: &[(&str, &str, &str, Option<&str>)]) -> String {
    let mut conda_map = serde_json::Map::new();
    for (filename, name, version, sha256) in entries {
        let mut rec = serde_json::Map::new();
        rec.insert("build".into(), serde_json::json!("h0_0"));
        rec.insert("build_number".into(), serde_json::json!(0));
        rec.insert("depends".into(), serde_json::json!([]));
        rec.insert("name".into(), serde_json::json!(name));
        rec.insert("subdir".into(), serde_json::json!(subdir));
        rec.insert("version".into(), serde_json::json!(version));
        if subdir == "noarch" {
            rec.insert("noarch".into(), serde_json::json!("generic"));
        }
        if let Some(sha) = sha256 {
            rec.insert("sha256".into(), serde_json::json!(sha));
        }
        conda_map.insert((*filename).to_string(), serde_json::Value::Object(rec));
    }
    serde_json::json!({
        "info": { "subdir": subdir },
        "packages": {},
        "packages.conda": conda_map,
        "repodata_version": 1,
    })
    .to_string()
}

fn write_repodata(chan_dir: &Path, subdir: &str, entries: &[(&str, &str, &str, Option<&str>)]) {
    let sd = chan_dir.join(subdir);
    fs::create_dir_all(&sd).expect("mkdir subdir");
    fs::write(
        sd.join("repodata.json"),
        repodata_json_with(subdir, entries),
    )
    .expect("write repodata.json");
}

fn write_recipe(recipes_dir: &Path, folder: &str, yaml: &str) {
    let dir = recipes_dir.join(folder);
    fs::create_dir_all(&dir).expect("mkdir recipe");
    fs::write(dir.join("recipe.yaml"), yaml).expect("write recipe.yaml");
}

/// Plan `recipes` against the channel directory `chan`, and return the output of `dag-plan`,
/// which holds one `recipes-<target>` directory for each target.
async fn staged_plan(tmp: &Path, recipes: &Path, chan: &Path) -> PathBuf {
    let (plan, loaded) = compute_plan(recipes, &format!("file://{}", chan.display()), None, None)
        .await
        .expect("plan");
    let out = tmp.join("staged-plan");
    write_plan_outputs(&out, &plan, &loaded).expect("write plan");
    out
}

async fn spawn_http_server(
    routes: BTreeMap<String, (u16, Vec<u8>)>,
) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_str.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let (status, body) = routes
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| (404, b"not found".to_vec()));
                let reason = match status {
                    200 => "OK",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Error",
                };
                let hdr = format!(
                    "HTTP/1.1 {status} {reason}\r\nDate: Fri, 25 Dec 2026 12:00:00 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if sock.write_all(hdr.as_bytes()).await.is_ok() && method != "HEAD" {
                    drop(sock.write_all(&body).await);
                }
            });
        }
    });
    (port, handle)
}

#[test]
fn dag_common_versions_names_prefixes_and_urls() {
    assert_eq!(
        parse_conda_version("1.18-4").expect("v1"),
        parse_conda_version("1.18_4").expect("v2")
    );
    assert_eq!(
        parse_conda_version("1.0").expect("v1"),
        parse_conda_version("1.0.0").expect("v2")
    );
    assert_ne!(
        parse_conda_version("1!1.0").expect("v1"),
        parse_conda_version("1.0").expect("v2")
    );
    for (bad, expected_sub) in [
        ("", "empty package version"),
        ("bad!1.0", "invalid conda version"),
        ("1.0+local", "invalid conda version"),
    ] {
        let err = parse_conda_version(bad).expect_err("invalid conda version must fail");
        assert!(
            err.to_string().contains(expected_sub),
            "version {bad:?} expected `{expected_sub}`, got: {err}"
        );
    }

    assert!(is_valid_conda_pkg_name("_openmp_mutex"));
    assert!(is_valid_conda_pkg_name("r-data.table"));
    assert!(!is_valid_conda_pkg_name("../escape"));
    assert!(!is_valid_conda_pkg_name("BadName"));
    assert!(is_safe_filename("_openmp_mutex-4.5-20_gnu.conda"));
    assert!(!is_safe_filename("../evil.conda"));

    // TF13 branch cache slugs
    assert_eq!(sanitize_branch_slug("main"), "main");
    assert_eq!(sanitize_branch_slug("refs/heads/main"), "main");
    assert_eq!(sanitize_branch_slug(""), "local");
    let s1 = sanitize_branch_slug("refs/heads/feat/a-b");
    let s2 = sanitize_branch_slug("refs/heads/feat/a_b");
    assert!(s1.starts_with("branch-feat-a-b-"));
    assert_ne!(s1, s2);

    // KF27 test prefix validation
    assert_eq!(
        validate_test_prefix("ci-smoke/run-1.0").expect("valid prefix"),
        "ci-smoke/run-1.0"
    );
    for (bad, expected_sub) in [
        ("", "must not be empty"),
        ("/leading", "invalid format"),
        ("trailing/", "invalid format"),
        ("ci//bad", "invalid format"),
        ("ci/.", "dot or empty segment"),
        ("ci/./run1", "dot or empty segment"),
        ("ci/../escape", "invalid format"),
        ("noarch/sub", "reserved"),
        ("linux-64", "reserved"),
        ("linux-aarch64/x", "reserved"),
        ("_smoke-write-probe/x", "invalid format"),
        ("production", "reserved"),
        ("UPPER", "invalid format"),
    ] {
        let err = validate_test_prefix(bad).expect_err("invalid prefix must fail");
        assert!(
            err.to_string().to_ascii_lowercase().contains(expected_sub),
            "prefix {bad:?} expected `{expected_sub}`, got: {err}"
        );
    }

    // Channel URL normalization & redaction
    assert_eq!(
        normalize_channel_url("https://packages.inflexa.dev/").expect("https"),
        "https://packages.inflexa.dev"
    );
    assert_eq!(
        normalize_channel_url("file:///tmp/my-chan/").expect("file"),
        "file:///tmp/my-chan"
    );
    assert_eq!(
        redact_channel_url("https://user:secret@packages.inflexa.dev:8443/tok?k=v"),
        "https://packages.inflexa.dev:8443"
    );
    for (bad, expected_sub) in [
        ("", "empty"),
        ("ftp://example.com/chan", "https://, http://, or file://"),
        ("https://packages.inflexa.dev/?token=1", "query or fragment"),
        ("file://remote.example/tmp/chan", "remote host"),
        ("file:///tmp/../etc", "non-root absolute path"),
        ("file:///tmp//chan", "empty path segments"),
        ("file:///", "non-root absolute path"),
        ("http://127.0.0.1:99999/chan", "invalid channel url"),
    ] {
        let err = normalize_channel_url(bad).expect_err("invalid channel URL must fail");
        assert!(
            err.to_string().to_ascii_lowercase().contains(expected_sub),
            "channel URL {bad:?} expected `{expected_sub}`, got: {err}"
        );
    }

    // Smoke URL validation (KF27, KF37)
    let prod = validate_smoke_channel_url("https://packages.inflexa.dev/", false, false, true)
        .expect("prod");
    assert_eq!(prod.mode, "https");
    assert_eq!(prod.channel_url, "https://packages.inflexa.dev");

    let lin = validate_smoke_channel_url("http://127.0.0.1:9000/b/p", true, false, true)
        .expect("linux local http");
    assert_eq!(lin.docker_url, "http://127.0.0.1:9000/b/p");

    let mac = validate_smoke_channel_url("http://[::1]:9000/b/p", true, false, false)
        .expect("mac ipv6 local http");
    assert_eq!(mac.docker_url, "http://host.docker.internal:9000/b/p");

    for (bad, expected_sub) in [
        ("https://packages.inflexa.dev/ci//", "invalid prefix"),
        ("https://packages.inflexa.dev/ci/.", "dot or empty segment"),
        ("https://packages.inflexa.dev:443/ci", "invalid prefix"),
        ("https://evil.example/chan", "disallowed channel url"),
        ("http://127.0.0.1:9000/b/p", "disallowed channel url"),
        ("file:///tmp/chan//", "double slash"),
    ] {
        let err = validate_smoke_channel_url(bad, false, false, true)
            .expect_err("invalid smoke URL must fail");
        assert!(
            err.to_string().to_ascii_lowercase().contains(expected_sub),
            "smoke URL {bad:?} expected `{expected_sub}`, got: {err}"
        );
    }
}

#[tokio::test]
async fn probe_channel_handles_cold_partial_500_and_closed_port() {
    let tmp = TempDir::new().expect("tempdir");
    let chan = tmp.path().join("chan");
    fs::create_dir_all(&chan).expect("mkdir");
    let client = build_http_client(10).expect("client");

    assert_eq!(
        probe_channel(&client, &format!("file://{}", chan.display()), "linux-64")
            .await
            .expect("empty file chan"),
        "empty"
    );
    write_repodata(&chan, "noarch", &[]);
    assert_eq!(
        probe_channel(&client, &format!("file://{}", chan.display()), "linux-64")
            .await
            .expect("ready file chan"),
        "ready"
    );

    // KF12: HTTP noarch 200 + arch 404 => ready
    let mut routes = BTreeMap::new();
    routes.insert("/noarch/repodata.json".to_string(), (200, b"{}".to_vec()));
    let (port, srv) = spawn_http_server(routes).await;
    assert_eq!(
        probe_channel(&client, &format!("http://127.0.0.1:{port}"), "linux-64")
            .await
            .expect("partial ready"),
        "ready"
    );
    srv.abort();

    // HTTP 500 fails closed without leaking credentials
    let mut routes500 = BTreeMap::new();
    routes500.insert(
        "/tok/noarch/repodata.json".to_string(),
        (500, b"boom".to_vec()),
    );
    let (port500, srv500) = spawn_http_server(routes500).await;
    let err = probe_channel(
        &client,
        &format!("http://user:secretpass@127.0.0.1:{port500}/tok"),
        "linux-64",
    )
    .await
    .expect_err("500 must fail");
    let msg = err.to_string();
    assert!(msg.contains("HTTP 500"), "{msg}");
    assert!(
        !msg.contains("secretpass") && !msg.contains("/tok"),
        "{msg}"
    );
    srv500.abort();

    // KF28: real closed TCP port transport error
    let closed_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let closed_port = closed_listener.local_addr().expect("addr").port();
    drop(closed_listener);
    let err = probe_channel(
        &client,
        &format!("http://user:secretpass@127.0.0.1:{closed_port}/secret"),
        "linux-64",
    )
    .await
    .expect_err("closed port must fail");
    let msg = err.to_string();
    assert!(
        !msg.contains("secretpass") && !msg.contains("/secret"),
        "{msg}"
    );
}

#[tokio::test]
async fn dag_plan_cold_incremental_partial_cycles_nulls_and_lock_checks() {
    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    let chan = tmp.path().join("chan");
    fs::create_dir_all(&chan).expect("mkdir");

    write_recipe(
        &recipes,
        "r-base-pkg",
        "package:\n  name: r-base-pkg\n  version: \"1.0-0\"\nbuild:\n  number: 0\n",
    );
    write_recipe(
        &recipes,
        "r-mid-noarch",
        "context:\n  ver: \"2.0.0\"\npackage:\n  name: r-mid-noarch\n  version: ${{ ver }}\nbuild:\n  noarch: generic\nrequirements:\n  run:\n  - r-base-pkg ==1.0_0\n",
    );
    write_recipe(
        &recipes,
        "r-top-pkg",
        "package:\n  name: r-top-pkg\n  version: \"3.0.0\"\nbuild:\n  number: 0\nrequirements:\n  host:\n  - r-mid-noarch\n",
    );

    // 1. Cold bootstrap
    let chan_url = format!("file://{}", chan.display());
    let (plan, loaded) = compute_plan(&recipes, &chan_url, None, None)
        .await
        .expect("cold plan");
    assert_eq!(plan.absent_noarch, vec!["r-mid-noarch"]);
    assert_eq!(
        plan.targets.linux_64,
        vec!["r-base-pkg", "r-mid-noarch", "r-top-pkg"]
    );
    assert_eq!(plan.targets.linux_aarch64, vec!["r-base-pkg", "r-top-pkg"]);
    assert!(plan.has_work);

    let plan_out = tmp.path().join("plan-out");
    write_plan_outputs(&plan_out, &plan, &loaded).expect("write plan");
    assert_eq!(
        check_plan_dir(
            &plan_out.join("plan.json"),
            "linux-64",
            &plan_out.join("recipes-linux-64")
        )
        .expect("check x64"),
        3
    );
    assert_eq!(
        check_plan_dir(
            &plan_out.join("plan.json"),
            "linux-aarch64",
            &plan_out.join("recipes-linux-aarch64")
        )
        .expect("check arm64"),
        2
    );

    // 2. Partial-arch presence: r-base-pkg live on linux-64 only, r-mid-noarch live in noarch
    let base_sha = "a111111111111111111111111111111111111111111111111111111111111111";
    let mid_sha = "b222222222222222222222222222222222222222222222222222222222222222";
    let top_sha = "c333333333333333333333333333333333333333333333333333333333333333";
    write_repodata(
        &chan,
        "noarch",
        &[(
            "r-mid-noarch-2.0.0-h0_0.conda",
            "r-mid-noarch",
            "2.0.0",
            Some(mid_sha),
        )],
    );
    write_repodata(
        &chan,
        "linux-64",
        &[(
            "r-base-pkg-1.0_0-h0_0.conda",
            "r-base-pkg",
            "1.0_0",
            Some(base_sha),
        )],
    );
    write_repodata(&chan, "linux-aarch64", &[]);

    let (partial, _) = compute_plan(&recipes, &chan_url, None, None)
        .await
        .expect("partial plan");
    assert!(partial.absent_noarch.is_empty());
    assert_eq!(partial.targets.linux_64, vec!["r-top-pkg"]);
    assert_eq!(
        partial.targets.linux_aarch64,
        vec!["r-base-pkg", "r-top-pkg"]
    );

    // 3. Lockfile check: matching live + planned absent populates planned_locked_archives (CF12)
    let lock_ok = tmp.path().join("ok.lock");
    fs::write(
        &lock_ok,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: {chan_url}\n    packages:\n      linux-64:\n      - conda: {chan_url}/noarch/r-mid-noarch-2.0.0-h0_0.conda\n      - conda: {chan_url}/linux-64/r-top-pkg-3.0.0-h0_0.conda\npackages:\n- conda: {chan_url}/noarch/r-mid-noarch-2.0.0-h0_0.conda\n  subdir: noarch\n  sha256: {mid_sha}\n- conda: {chan_url}/linux-64/r-top-pkg-3.0.0-h0_0.conda\n  subdir: linux-64\n  sha256: {top_sha}\n"
        ),
    )
    .expect("write lock");
    let (plan_lock, _) = compute_plan(&recipes, &chan_url, Some(&lock_ok), None)
        .await
        .expect("lock plan");
    assert_eq!(plan_lock.lock_records_checked, 2);
    assert_eq!(plan_lock.planned_locked_archives.len(), 1);
    assert_eq!(
        plan_lock.planned_locked_archives[0].filename,
        "r-top-pkg-3.0.0-h0_0.conda"
    );

    // 4. KF4/CF03: absent locked build hash whose (name, version) IS already live under a different build MUST fail!
    let lock_kf4 = tmp.path().join("kf4.lock");
    fs::write(
        &lock_kf4,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: {chan_url}\n    packages:\n      linux-64:\n      - conda: {chan_url}/linux-64/r-base-pkg-1.0_0-hDIFFERENT_1.conda\npackages:\n- conda: {chan_url}/linux-64/r-base-pkg-1.0_0-hDIFFERENT_1.conda\n  subdir: linux-64\n  sha256: {base_sha}\n"
        ),
    )
    .expect("write kf4 lock");
    let err = compute_plan(&recipes, &chan_url, Some(&lock_kf4), None)
        .await
        .expect_err("KF4 must fail");
    assert!(
        err.to_string().contains("different build or subdir"),
        "{err}"
    );

    // 5. KF26: self-cycle fails closed
    let self_cycle_dir = tmp.path().join("self-cycle");
    write_recipe(
        &self_cycle_dir,
        "r-self",
        "package:\n  name: r-self\n  version: \"1.0.0\"\nrequirements:\n  run:\n  - r-self\n",
    );
    let err = compute_plan(&self_cycle_dir, &chan_url, None, None)
        .await
        .expect_err("self-cycle must fail");
    assert!(err.to_string().contains("dependency cycle"), "{err}");

    // 6. KF41: YAML null package.name fails closed
    let null_dir = tmp.path().join("null-recipe");
    write_recipe(
        &null_dir,
        "r-null",
        "package:\n  name: null\n  version: \"1.0.0\"\n",
    );
    let err = compute_plan(&null_dir, &chan_url, None, None)
        .await
        .expect_err("null name must fail");
    assert!(err.to_string().contains("invalid package.name"), "{err}");

    // 7. CF02: empty plan allows missing dropped recipes directory
    let empty_plan = tmp.path().join("empty-plan.json");
    fs::write(
        &empty_plan,
        r#"{"targets":{"linux-64":[],"linux-aarch64":[]}}"#,
    )
    .expect("write empty plan");
    assert_eq!(
        check_plan_dir(&empty_plan, "linux-aarch64", &tmp.path().join("dropped"))
            .expect("dropped empty dir"),
        0
    );

    // 8. Real repo pixi.lock parses cleanly with dag-plan!
    let (real_plan, _) = compute_plan(
        &recipes,
        &chan_url,
        Some(&repo_root().join("pixi.lock")),
        None,
    )
    .await
    .expect("real pixi.lock");
    assert_eq!(real_plan.lock_records_checked, 0);
}

/// Scenario: A package without a recipe is not in the channel.
#[tokio::test]
async fn a_package_without_a_recipe_must_be_in_the_channel() {
    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    write_recipe(
        &recipes,
        "r-new",
        "package:\n  name: r-new\n  version: \"1.0\"\nrequirements:\n  run:\n  - r-old\n",
    );
    let r_lock = tmp.path().join("r-lock.json");
    let sha256 = "a".repeat(64);
    let row = |name: &str, version: &str| {
        serde_json::json!({
            "name": name, "version": version, "published": null,
            "source": {"cran": {"sha256": sha256}}
        })
    };
    let lock = serde_json::json!({
        "bioconductor": "3.24", "packages": [row("new", "1.0"), row("Old", "2.0-1")]
    });
    fs::write(&r_lock, lock.to_string()).expect("write r-lock.json");

    for (case, version, subdirs, planned) in [
        ("absent", "2.0_1", &[][..], false),
        ("a different version", "2.0", &["noarch"], false),
        ("linux-64 only", "2.0_1", &["linux-64"], false),
        ("linux-aarch64 only", "2.0_1", &["linux-aarch64"], false),
        ("noarch", "2.0_1", &["noarch"], true),
        ("compiled", "2.0_1", &["linux-64", "linux-aarch64"], true),
    ] {
        let chan = tmp.path().join(case.replace(' ', "-"));
        let file = format!("r-old-{version}-r46_0.conda");
        for subdir in subdirs {
            let record = (file.as_str(), "r-old", version, Some(sha256.as_str()));
            write_repodata(&chan, subdir, &[record]);
        }
        let url = format!("file://{}", chan.display());
        match compute_plan(&recipes, &url, None, Some(&r_lock)).await {
            Ok((plan, _)) => {
                assert!(planned, "{case}");
                assert_eq!(plan.targets.linux_64, ["r-new"], "{case}");

                // `pixi.lock` names a different build of the published version.
                let archive = format!("{url}/{}/r-old-2.0_1-other_1.conda", subdirs[0]);
                let lock = tmp.path().join("pixi.lock");
                fs::write(
                    &lock,
                    format!(
                        "version: 6\nenvironments:\n  default:\n    channels:\n    - url: {url}\n    packages:\n      linux-64:\n      - conda: {archive}\npackages:\n- conda: {archive}\n  subdir: {}\n  sha256: {sha256}\n",
                        subdirs[0]
                    ),
                )
                .expect("write pixi.lock");
                let err = compute_plan(&recipes, &url, Some(&lock), Some(&r_lock))
                    .await
                    .expect_err("the plan cannot build it");
                let expected = "under a different build or subdir";
                assert!(err.to_string().contains(expected), "{case}: {err}");
            }
            Err(err) => {
                assert!(!planned, "{case}: {err}");
                let expected =
                    "r-old 2.0_1 has no recipe, and the channel has it neither in noarch";
                assert!(err.to_string().contains(expected), "{case}: {err}");
            }
        }
    }
}

#[tokio::test]
async fn two_recipes_of_one_package_stop_the_plan() {
    let tmp = TempDir::new().expect("tempdir");
    for folder in ["one", "two"] {
        let yaml = "package:\n  name: r-same\n  version: \"1.0\"\n";
        write_recipe(tmp.path(), folder, yaml);
    }
    let url = format!("file://{}", tmp.path().join("channel").display());
    let err = compute_plan(tmp.path(), &url, None, None)
        .await
        .expect_err("two recipes");
    let folder = |name: &str| tmp.path().join(name).display().to_string();
    let expected = format!(
        "duplicate recipe for package \"r-same\": {} and {}",
        folder("one"),
        folder("two")
    );
    assert!(err.to_string().contains(&expected), "{err}");
}

/// Run the command `dag-plan`, with the plan at `out`.
fn dag_plan_command(recipes: &Path, chan: &Path, r_lock: Option<&Path>, out: &Path) -> String {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"));
    command
        .args(["dag-plan", "--recipes-dir"])
        .arg(recipes)
        .args(["--channel", &format!("file://{}", chan.display())])
        .arg("--out-dir")
        .arg(out);
    if let Some(path) = r_lock {
        command.arg("--r-lock").arg(path);
    }
    let run = command.output().expect("run dag-plan");
    let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
    assert_eq!(run.status.success(), stderr.is_empty(), "{stderr}");
    assert_eq!(run.status.success(), out.join("plan.json").exists());
    stderr
}

/// `r-top` needs `r-mid`, which has a row of the lock and no recipe, and `r-mid` needs `r-low`.
#[test]
fn the_command_takes_the_edges_of_a_published_package_from_the_lock() {
    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    for (name, needs) in [("r-low", "r-base"), ("r-top", "r-mid")] {
        write_recipe(
            &recipes,
            name,
            &format!(
                "package:\n  name: {name}\n  version: \"1.0\"\nrequirements:\n  run:\n  - {needs}\n"
            ),
        );
    }
    let sha256 = "a".repeat(64);
    let write_lock = |file: &str, top_version: &str| {
        let row = |name: &str, version: &str, imports: &[&str]| {
            serde_json::json!({
                "name": name, "version": version, "published": null, "imports": imports,
                "source": {"cran": {"sha256": sha256}}
            })
        };
        let lock = serde_json::json!({
            "bioconductor": "3.24",
            "packages": [
                row("low", "1.0", &["stats"]),
                row("mid", "1.0", &["low"]),
                row("top", top_version, &["mid"]),
            ]
        });
        let path = tmp.path().join(file);
        fs::write(&path, lock.to_string()).expect("write r-lock.json");
        path
    };
    let r_lock = write_lock("r-lock.json", "1.0");
    let chan = tmp.path().join("channel");
    let record = ("r-mid-1.0-r46_0.conda", "r-mid", "1.0", None);
    write_repodata(&chan, "noarch", &[record]);

    let out = tmp.path().join("plan");
    assert_eq!(dag_plan_command(&recipes, &chan, Some(&r_lock), &out), "");
    let order = read_build_order(&out.join("recipes-linux-64")).expect("build order");
    assert_eq!(order.waves, [["r-low"], ["r-top"]]);

    let empty = tmp.path().join("empty");
    let newer = write_lock("newer-lock.json", "2.0");
    for (case, chan, r_lock, expected) in [
        (
            "no-lock",
            &chan,
            None,
            "r-top needs r-mid, which has no recipe and no row of the lock",
        ),
        (
            "not-published",
            &empty,
            Some(&r_lock),
            "r-mid 1.0 has no recipe, and the channel has it neither in noarch",
        ),
        (
            "other-version",
            &chan,
            Some(&newer),
            "the recipe of r-top has the version 1.0, and the lock has 2.0",
        ),
    ] {
        let out = tmp.path().join(case);
        let stderr = dag_plan_command(&recipes, chan, r_lock.map(PathBuf::as_path), &out);
        assert!(stderr.contains(expected), "{case}: {stderr}");
    }
}

/// Spec: "A correction of a Python package" and "A build number that goes down". The recipe of
/// `tool` 1.0 has the build number 2.
#[test]
fn the_command_compares_the_build_number_of_a_recipe_with_the_channel() {
    const X64: &str = "linux-64";
    const ARM64: &str = "linux-aarch64";
    type Builds<'a> = &'a [(&'a str, u64)];
    /// The targets that build the recipe, or the error.
    type Expected<'a> = Result<&'a [&'a str], String>;
    let down = |subdir: &str, published: u64| {
        format!(
            "the build number of tool 1.0 goes down: the recipe has 2, and {subdir} of the channel has {published}"
        )
    };
    let cases: &[(&str, &str, Builds<'_>, Expected<'_>)] = &[
        ("lower", "", &[(X64, 1), (ARM64, 1)], Ok(&[X64, ARM64])),
        ("equal", "", &[(X64, 1), (X64, 2), (ARM64, 2)], Ok(&[])),
        ("equal-on-one", "", &[(X64, 2), (ARM64, 1)], Ok(&[ARM64])),
        (
            "higher-on-one",
            "",
            &[(X64, 1), (ARM64, 3)],
            Err(down(ARM64, 3)),
        ),
        // The highest number is not the last one of the index.
        ("highest", "", &[(X64, 10), (X64, 9)], Err(down(X64, 10))),
        (
            "noarch-lower",
            "  noarch: generic\n",
            &[("noarch", 1)],
            Ok(&[X64]),
        ),
        (
            "noarch-equal",
            "  noarch: generic\n",
            &[("noarch", 2)],
            Ok(&[]),
        ),
        (
            "noarch-higher",
            "  noarch: generic\n",
            &[("noarch", 3)],
            Err(down("noarch", 3)),
        ),
        (
            "higher-beside-an-equal-noarch",
            "",
            &[("noarch", 2), (ARM64, 3)],
            Err(down(ARM64, 3)),
        ),
        (
            "noarch-now",
            "  noarch: generic\n",
            &[("noarch", 2), (X64, 3)],
            Err(down(X64, 3)),
        ),
        ("compiled-now", "", &[("noarch", 1)], Ok(&[X64, ARM64])),
    ];
    let tmp = TempDir::new().expect("tempdir");
    for (case, noarch, builds, expected) in cases {
        let dir = tmp.path().join(case);
        let recipe =
            format!("package:\n  name: tool\n  version: \"1.0\"\nbuild:\n  number: 2\n{noarch}");
        write_recipe(&dir.join("recipes"), "tool", &recipe);
        for subdir in [X64, ARM64, "noarch"] {
            let records: serde_json::Map<String, Value> = builds
                .iter()
                .filter(|(of, _)| *of == subdir)
                .map(|(_, number)| {
                    let record = json!({
                        "name": "tool", "version": "1.0", "build": format!("h0_{number}"),
                        "build_number": number, "depends": [], "subdir": subdir
                    });
                    (format!("tool-1.0-h0_{number}.conda"), record)
                })
                .collect();
            let index =
                json!({"info": {"subdir": subdir}, "packages": {}, "packages.conda": records});
            let subdir = dir.join("channel").join(subdir);
            fs::create_dir_all(&subdir).expect("mkdir");
            fs::write(subdir.join("repodata.json"), index.to_string()).expect("repodata.json");
        }
        let out = dir.join("plan");
        let stderr = dag_plan_command(&dir.join("recipes"), &dir.join("channel"), None, &out);
        match expected {
            Ok(targets) => {
                assert_eq!(stderr, "", "{case}");
                for target in [X64, ARM64] {
                    let recipe = out.join(format!("recipes-{target}/tool/recipe.yaml"));
                    assert_eq!(
                        recipe.exists(),
                        targets.contains(&target),
                        "{case}, {target}"
                    );
                }
            }
            Err(expected) => assert!(stderr.contains(expected), "{case}: {stderr}"),
        }
    }
}

/// Spec: "A lock with an absent build". The recipe builds the number 1.
#[tokio::test]
async fn a_correction_does_not_build_the_absent_build_of_the_lock() {
    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    let recipe = "package:\n  name: tool\n  version: \"1.0\"\nbuild:\n  number: 1\n";
    write_recipe(&recipes, "tool", recipe);
    let url = format!("file://{}", tmp.path().join("channel").display());
    for (number, expected) in [
        (1, None),
        (
            0,
            Some("linux-64/tool-1.0-h0_0.conda with the build number 0, and the recipe has 1"),
        ),
    ] {
        let archive = format!("{url}/linux-64/tool-1.0-h0_{number}.conda");
        let lock = tmp.path().join("pixi.lock");
        let sha256 = "a".repeat(64);
        let text = format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: {url}\n    packages:\n      linux-64:\n      - conda: {archive}\npackages:\n- conda: {archive}\n  subdir: linux-64\n  sha256: {sha256}\n"
        );
        fs::write(&lock, text).expect("write pixi.lock");
        match (
            compute_plan(&recipes, &url, Some(&lock), None).await,
            expected,
        ) {
            (Ok((plan, _)), None) => assert_eq!(plan.planned_locked_archives.len(), 1),
            (Err(err), Some(expected)) => assert!(err.to_string().contains(expected), "{err}"),
            (result, _) => panic!("the number {number}: {:?}", result.map(|(plan, _)| plan)),
        }
    }
}

#[test]
fn manifest_verification_and_c295_reproducibility_reconciliation() {
    let tmp = TempDir::new().expect("tempdir");
    let pkgs = tmp.path().join("pkgs");
    fs::create_dir_all(pkgs.join("noarch")).expect("mkdir noarch");
    fs::create_dir_all(pkgs.join("linux-64")).expect("mkdir x64");

    let noarch_file = pkgs.join("noarch/dag-mid-1.0.0-h0_0.conda");
    let x64_file = pkgs.join("linux-64/dag-base-1.0.0-h0_0.conda");
    fs::write(&noarch_file, b"NOARCH_REBUILT_BYTES").expect("write noarch");
    fs::write(&x64_file, b"X64_NEW_BYTES").expect("write x64");

    let manifest_path = tmp.path().join("manifest.sha256");
    let count = write_manifest(
        &pkgs,
        &manifest_path,
        &["noarch".to_string(), "linux-64".to_string()],
    )
    .expect("write manifest");
    assert_eq!(count, 2);
    let msha = sha256_file(&manifest_path).expect("msha");
    let spec = format!("{msha}:{}", manifest_path.display());

    let noarch_sha = sha256_file(&noarch_file).expect("noarch sha");
    let x64_sha = sha256_file(&x64_file).expect("x64 sha");

    // 1. Valid verification without live channel
    let v = verify_manifests(
        &pkgs,
        std::slice::from_ref(&spec),
        &[],
        None,
        false,
        None,
        None,
    )
    .expect("verify ok");
    assert_eq!(v.to_upload.len(), 2);
    assert!(v.reproducibility_findings.is_empty());

    // 2. KF40: plan.json missing planned_locked_archives must fail
    let bad_plan = tmp.path().join("bad-plan.json");
    fs::write(&bad_plan, r#"{"has_work":true}"#).expect("write bad plan");
    let err = verify_manifests(
        &pkgs,
        std::slice::from_ref(&spec),
        &[],
        None,
        false,
        Some(&bad_plan),
        None,
    )
    .expect_err("KF40 must fail");
    assert!(err.to_string().contains("planned_locked_archives"), "{err}");

    // 3. C295: live channel already holds `noarch/dag-mid-1.0.0-h0_0.conda` with a DIFFERENT sha256!
    // Must NOT include it in `to_upload`, must report a ReproducibilityFinding, and must keep `linux-64/dag-base` for upload.
    let published_sha = sha256_bytes(b"NOARCH_ALREADY_PUBLISHED_BYTES");
    let mut live = LiveChannelIndex::default();
    let mut noarch_files = BTreeMap::new();
    noarch_files.insert(
        "dag-mid-1.0.0-h0_0.conda".to_string(),
        LiveArchiveRecord {
            name: "dag-mid".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("ver"),
            sha256: Some(published_sha.clone()),
        },
    );
    live.files.insert("noarch".to_string(), noarch_files);

    let v_repro = verify_manifests(
        &pkgs,
        std::slice::from_ref(&spec),
        &[],
        None,
        false,
        None,
        Some(&live),
    )
    .expect("repro reconcile succeeds without overwrite");
    assert_eq!(v_repro.reproducibility_findings.len(), 1);
    let finding = &v_repro.reproducibility_findings[0];
    assert_eq!(finding.subdir, "noarch");
    assert_eq!(finding.filename, "dag-mid-1.0.0-h0_0.conda");
    assert_eq!(finding.rebuilt_sha256, noarch_sha);
    assert_eq!(finding.published_sha256, published_sha);
    assert!(
        !v_repro
            .to_upload
            .contains_key("noarch/dag-mid-1.0.0-h0_0.conda"),
        "already-published archive must never be overwritten"
    );
    assert_eq!(
        v_repro.to_upload.get("linux-64/dag-base-1.0.0-h0_0.conda"),
        Some(&x64_sha)
    );

    // Reconcile collision check: same filename, different package name -> fail closed
    let err_col = reconcile_archive_against_published(
        "noarch",
        "dag-mid-1.0.0-h0_0.conda",
        "other-pkg",
        "1.0.0",
        &noarch_sha,
        &live,
    )
    .expect_err("filename collision across packages must fail");
    assert!(
        err_col.to_string().contains("filename collision"),
        "reconcile collision err: {err_col}"
    );
    // Identical digest -> PublishedIdentical (no reproducibility finding)
    assert_eq!(
        reconcile_archive_against_published(
            "noarch",
            "dag-mid-1.0.0-h0_0.conda",
            "dag-mid",
            "1.0.0",
            &published_sha,
            &live,
        )
        .expect("identical"),
        ReconcileOutcome::PublishedIdentical {
            published_sha256: published_sha,
        }
    );

    // 4. CF20: select_smoke_target prioritizes compatible explicit --expect-archive over earlier manifest entry
    let exp_out = tmp.path().join("expected.txt");
    let tgt_out = tmp.path().join("target.tsv");
    select_smoke_target(
        "linux-64",
        std::slice::from_ref(&manifest_path),
        &["noarch/dag-mid-1.0.0-h0_0.conda".to_string()],
        &exp_out,
        &tgt_out,
    )
    .expect("select smoke target");
    let tgt = fs::read_to_string(&tgt_out).expect("read target");
    assert!(
        tgt.starts_with("noarch\tdag-mid-1.0.0-h0_0.conda\t"),
        "explicit --expect-archive must win over manifest linux-64 entry: {tgt}"
    );
    assert!(
        parse_manifest_line(
            &format!("{x64_sha}  linux-64/dag-base-1.0.0-h0_0.conda"),
            "t"
        )
        .is_ok()
    );
    assert!(parse_archive_entry("noarch/dag-mid-1.0.0-h0_0.conda", "t").is_ok());
}

#[tokio::test]
async fn prepare_recipes_verify_built_conda_c295_and_fetch_cache_archive_only() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. CF17 condition evaluation
    assert_eq!(
        eval_recipe_condition(
            &yaml_serde::Value::String("linux and x86_64".into()),
            "linux-64"
        ),
        Some(true)
    );
    assert_eq!(
        eval_recipe_condition(
            &yaml_serde::Value::String("linux and aarch64".into()),
            "linux-64"
        ),
        Some(false)
    );
    assert_eq!(
        eval_recipe_condition(
            &yaml_serde::Value::String("unknown_selector".into()),
            "linux-64"
        ),
        None
    );

    // 2. prepare_recipes pre-caches HTTP + Conditional sources into `<cache>/r-sources/`
    let main_bytes = b"MAIN_TARBALL".to_vec();
    let x64_bytes = b"X64_V8_TARBALL".to_vec();
    let arm_bytes = b"ARM_V8_TARBALL".to_vec();
    let main_sha = sha256_bytes(&main_bytes);
    let x64_sha = sha256_bytes(&x64_bytes);
    let arm_sha = sha256_bytes(&arm_bytes);

    let mut routes = BTreeMap::new();
    routes.insert("/main.tar.gz".to_string(), (200, main_bytes));
    routes.insert("/x64.tar.gz".to_string(), (200, x64_bytes));
    routes.insert("/arm.tar.gz".to_string(), (200, arm_bytes));
    let (port, srv) = spawn_http_server(routes).await;

    let r_src = tmp.path().join("r-src");
    write_recipe(
        &r_src,
        "r-v8",
        &format!(
            "package:\n  name: r-v8\n  version: \"8.3.0\"\nsource:\n- url: http://127.0.0.1:{port}/main.tar.gz\n  sha256: {main_sha}\n- if: linux and x86_64\n  then:\n  - url: http://127.0.0.1:{port}/x64.tar.gz\n    sha256: {x64_sha}\n- if: linux and aarch64\n  then:\n  - url: http://127.0.0.1:{port}/arm.tar.gz\n    sha256: {arm_sha}\nbuild:\n  number: 0\n"
        ),
    );
    let cache_dir = tmp.path().join("cache");
    let staged = tmp.path().join("staged");
    let bplan = tmp.path().join("build-plan.json");
    let waves_tsv = tmp.path().join("waves.tsv");
    let empty_chan = tmp.path().join("empty-chan");
    fs::create_dir_all(&empty_chan).expect("mkdir");
    let cached_n = prepare_recipes_with_r_source_cache(
        &staged_plan(tmp.path(), &r_src, &empty_chan)
            .await
            .join("recipes-linux-64"),
        &cache_dir,
        &staged,
        &bplan,
        Some(&waves_tsv),
        "linux-64",
        "linux-64",
    )
    .await
    .expect("prepare-recipes");
    assert_eq!(cached_n, 2);
    assert!(
        cache_dir
            .join(format!("r-sources/{main_sha}.tar.gz"))
            .is_file()
    );
    assert!(
        cache_dir
            .join(format!("r-sources/{x64_sha}.tar.gz"))
            .is_file()
    );
    assert!(
        !cache_dir
            .join(format!("r-sources/{arm_sha}.tar.gz"))
            .exists()
    );
    let staged_yaml = fs::read_to_string(staged.join("r-v8/recipe.yaml")).expect("read staged");
    assert!(staged_yaml.contains(&format!("file:///cache/r-sources/{x64_sha}.tar.gz")));
    srv.abort();

    // 3. find_built_conda (TF12: rejects 2 archives, accepts 1) + verify_built_conda C295 reconciliation
    let recipe_out = tmp.path().join("recipe-out");
    fs::create_dir_all(recipe_out.join("linux-64")).expect("mkdir");
    let built_arc = recipe_out.join("linux-64/r-v8-8.3.0-h0_0.conda");
    let extra_arc = recipe_out.join("linux-64/sibling-1.0.0-h0_0.conda");
    fs::write(&built_arc, b"REBUILT_V8_BYTES").expect("write built");
    fs::write(&extra_arc, b"FORGED_SIBLING").expect("write extra");
    let err_two = find_built_conda(&recipe_out, "r-v8", "8.3.0", "linux-64")
        .expect_err("TF12 must reject >1 .conda in /out");
    assert!(
        err_two.to_string().contains("must emit exactly 1"),
        "TF12 >1 archive err: {err_two}"
    );
    fs::remove_file(&extra_arc).expect("rm extra");
    let (found_p, found_fn) =
        find_built_conda(&recipe_out, "r-v8", "8.3.0", "linux-64").expect("find 1");
    assert_eq!(found_fn, "r-v8-8.3.0-h0_0.conda");

    // Prepare extracted info/index.json + info/paths.json + info/recipe/rendered_recipe.yaml
    let extracted = tmp.path().join("extracted/r-v8-8.3.0-h0_0");
    fs::create_dir_all(extracted.join("info/recipe")).expect("mkdir");
    fs::write(
        extracted.join("info/index.json"),
        r#"{"name":"r-v8","version":"8.3.0","build":"h0_0","build_number":0,"subdir":"linux-64","depends":[]}"#,
    )
    .expect("write index.json");
    fs::write(
        extracted.join("info/paths.json"),
        r#"{"paths_version":1,"paths":[]}"#,
    )
    .expect("write paths.json");
    fs::write(
        extracted.join("info/recipe/rendered_recipe.yaml"),
        "recipe:\n  package:\n    name: r-v8\n    version: \"8.3.0\"\n",
    )
    .expect("write rendered_recipe.yaml");

    // Live channel already has r-v8-8.3.0-h0_0.conda with DIFFERENT bytes (C295)!
    let live_chan = tmp.path().join("live-chan");
    fs::create_dir_all(live_chan.join("linux-64")).expect("mkdir");
    let published_bytes = b"PUBLISHED_V8_BYTES";
    let published_sha = sha256_bytes(published_bytes);
    fs::write(
        live_chan.join("linux-64/r-v8-8.3.0-h0_0.conda"),
        published_bytes,
    )
    .expect("write pub arc");
    write_repodata(
        &live_chan,
        "linux-64",
        &[(
            "r-v8-8.3.0-h0_0.conda",
            "r-v8",
            "8.3.0",
            Some(&published_sha),
        )],
    );
    write_repodata(&live_chan, "noarch", &[]);
    write_repodata(&live_chan, "linux-aarch64", &[]);

    let reconcile_dir = tmp.path().join("ephemeral-reconcile");
    let res = verify_built_conda(
        &found_p,
        &extracted,
        "r-v8",
        "8.3.0",
        "linux-64",
        false,
        Some(&format!("file://{}", live_chan.display())),
        Some(&reconcile_dir),
    )
    .await
    .expect("verify_built_conda C295");
    assert_eq!(res.status, "published");
    assert_eq!(res.sha256, published_sha);
    assert!(
        !cache_dir.join("conda").exists(),
        "C301 Point 2: reconciled published archive must never be written to persistent cache_dir"
    );
    assert!(
        reconcile_dir
            .join(format!("{published_sha}.conda"))
            .is_file(),
        "reconciled archive must live in ephemeral reconcile_dir"
    );
    let rf = res
        .reproducibility_finding
        .as_ref()
        .expect("must report reproducibility finding");
    assert_eq!(rf.published_sha256, published_sha);
    assert_eq!(rf.rebuilt_sha256, sha256_bytes(b"REBUILT_V8_BYTES"));

    // A correction whose build string does not have its number must not become the published archive.
    let rendered = extracted.join("info/recipe/rendered_recipe.yaml");
    let first = fs::read_to_string(&rendered).expect("rendered recipe");
    fs::write(&rendered, format!("{first}  build:\n    number: 1\n")).expect("write recipe");
    // Another run published the number 1 with another build string after the plan.
    let index = live_chan.join("linux-64/repodata.json");
    let mut repodata: Value =
        serde_json::from_slice(&fs::read(&index).expect("read index")).expect("parse index");
    let archives = &mut repodata["packages.conda"];
    archives["r-v8-8.3.0-other_1.conda"] = archives["r-v8-8.3.0-h0_0.conda"].clone();
    archives["r-v8-8.3.0-other_1.conda"]["build"] = json!("other_1");
    archives["r-v8-8.3.0-other_1.conda"]["build_number"] = json!(1);
    fs::write(&index, repodata.to_string()).expect("write index");
    let err = verify_built_conda(
        &found_p,
        &extracted,
        "r-v8",
        "8.3.0",
        "linux-64",
        false,
        Some(&format!("file://{}", live_chan.display())),
        Some(&reconcile_dir),
    )
    .await
    .expect_err("the channel has the file name");
    let expected =
        "the channel has r-v8-8.3.0-h0_0.conda with the build number 0, and the recipe has 1";
    assert!(err.to_string().contains(expected), "{err}");
    fs::write(&rendered, first).expect("write recipe");

    // collect_wave places published artifact in intra_chan ONLY, never output_dir (never overwrites!)
    let results_dir = tmp.path().join("results");
    fs::create_dir_all(&results_dir).expect("mkdir results");
    fs::write(
        results_dir.join("r-v8.json"),
        serde_json::to_string_pretty(&res).expect("ser"),
    )
    .expect("write result");
    let out_dir = tmp.path().join("out");
    let intra_chan = tmp.path().join("intra");
    let repro_out = out_dir.join("reproducibility-findings.json");
    fs::create_dir_all(&out_dir).expect("mkdir out");
    fs::create_dir_all(&intra_chan).expect("mkdir intra");
    collect_wave(&bplan, 1, &results_dir, &out_dir, &intra_chan, &repro_out).expect("collect_wave");
    assert!(
        !out_dir.join("linux-64/r-v8-8.3.0-h0_0.conda").exists(),
        "already-published archive must NOT be copied to upload output_dir"
    );
    assert_eq!(
        fs::read(intra_chan.join("linux-64/r-v8-8.3.0-h0_0.conda")).expect("read intra"),
        published_bytes,
        "downstream waves must consume verified published bytes"
    );
    let rec_mf = tmp.path().join("reconciled-from-check.sha256");
    check_build_complete(&bplan, &results_dir, Some(&rec_mf), None, None)
        .expect("check_build_complete");
    assert_eq!(
        fs::read_to_string(&rec_mf).expect("read rec_mf"),
        format!("{published_sha}  linux-64/r-v8-8.3.0-h0_0.conda\n"),
        "CF55: check_build_complete must emit reconciled status=published digest"
    );

    // 4. fetch_locked_archives stages handed-off built & local archives ONLY in ephemeral
    //    `run_archives_dir` (NEVER in persistent `cache_dir/conda/`, CF44/C301 Point 2), and
    //    scopes substitution strictly to `--built-channel` (CF47, never across `conda-forge`)!
    let built_dir = tmp.path().join("built-pkgs");
    fs::create_dir_all(built_dir.join("linux-64")).expect("mkdir built");
    let conda_bytes = b"CONDA_PK_BYTES";
    let conda_sha = sha256_bytes(conda_bytes);
    fs::write(
        built_dir.join("linux-64/python-3.12.0-h0_0.conda"),
        conda_bytes,
    )
    .expect("write built conda");
    // Same filename in built_dir with DIFFERENT bytes from conda-forge (CF47 collision check).
    let cf_bytes = b"CONDA_FORGE_UPSTREAM_BYTES".to_vec();
    let cf_sha = sha256_bytes(&cf_bytes);
    fs::write(
        built_dir.join("linux-64/sharedname-1.0.0-h0_0.conda"),
        b"DIFFERENT_BUILT_BYTES",
    )
    .expect("write colliding built file");

    let wheel_bytes = b"WHEEL_BYTES".to_vec();
    let wheel_sha = sha256_bytes(&wheel_bytes);
    let mut pypi_routes = BTreeMap::new();
    pypi_routes.insert(
        "/fixwheel-1.0.0-py3-none-any.whl".to_string(),
        (200, wheel_bytes),
    );
    pypi_routes.insert(
        "/conda-forge/linux-64/sharedname-1.0.0-h0_0.conda".to_string(),
        (200, cf_bytes),
    );
    let (pport, psrv) = spawn_http_server(pypi_routes).await;

    let fetch_lock = tmp.path().join("fetch.lock");
    fs::write(
        &fetch_lock,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://packages.inflexa.dev\n    - url: http://127.0.0.1:{pport}/conda-forge\n    packages:\n      linux-64:\n      - conda: https://packages.inflexa.dev/linux-64/python-3.12.0-h0_0.conda\n      - conda: http://127.0.0.1:{pport}/conda-forge/linux-64/sharedname-1.0.0-h0_0.conda\n      - pypi: http://127.0.0.1:{pport}/fixwheel-1.0.0-py3-none-any.whl\npackages:\n- conda: https://packages.inflexa.dev/linux-64/python-3.12.0-h0_0.conda\n  sha256: {conda_sha}\n- conda: http://127.0.0.1:{pport}/conda-forge/linux-64/sharedname-1.0.0-h0_0.conda\n  sha256: {cf_sha}\n- pypi: http://127.0.0.1:{pport}/fixwheel-1.0.0-py3-none-any.whl\n  name: fixwheel\n  version: 1.0.0\n  sha256: {wheel_sha}\n"
        ),
    )
    .expect("write fetch.lock");

    let fetch_cache_dir = tmp.path().join("fetch-cache");
    let run_archives_dir = tmp.path().join("fetch-run-archives");

    // CF47: omitting `--built-channel` with `--built-packages-dir` MUST fail closed.
    let err_cf47 = fetch_locked_archives(
        &fetch_lock,
        &fetch_cache_dir,
        &run_archives_dir,
        &["default".to_string()],
        "linux-64",
        &[],
        std::slice::from_ref(&built_dir),
        &[],
    )
    .await
    .expect_err("CF47: --built-packages-dir without --built-channel must fail");
    assert!(
        err_cf47.to_string().contains("--built-channel"),
        "CF47 err: {err_cf47}"
    );

    let (cn, pn) = fetch_locked_archives(
        &fetch_lock,
        &fetch_cache_dir,
        &run_archives_dir,
        &["default".to_string()],
        "linux-64",
        &[],
        &[built_dir],
        &["https://packages.inflexa.dev".to_string()],
    )
    .await
    .expect("fetch_locked_archives CF16 + C295 + CF44 + CF47");
    psrv.abort();

    assert_eq!(cn, 2);
    assert_eq!(pn, 1);
    // Built archive goes ONLY to ephemeral run_archives_dir/conda/, NEVER to persistent cache_dir/conda/ (CF44).
    assert!(
        run_archives_dir
            .join(format!("conda/{conda_sha}.conda"))
            .is_file(),
        "CF44: handed-off built archive must be staged in ephemeral run_archives_dir"
    );
    assert!(
        !fetch_cache_dir
            .join(format!("conda/{conda_sha}.conda"))
            .exists(),
        "CF44/C301 Point 2: handed-off built archive must NEVER be persisted in cache_dir/conda/"
    );
    // Upstream conda-forge archive was NOT falsely substituted (CF47) and went to persistent cache_dir/conda/.
    assert!(
        fetch_cache_dir
            .join(format!("conda/{cf_sha}.conda"))
            .is_file(),
        "CF47: non-built-channel conda-forge archive must download into cache_dir/conda/"
    );
    assert!(
        fetch_cache_dir
            .join(format!("pypi/{wheel_sha}.whl"))
            .is_file()
    );
    assert!(
        !fetch_cache_dir.join("built-wheels").exists()
            && !fetch_cache_dir.join("built-conda").exists(),
        "C295: builder cache must NEVER create built-wheels/ or built-conda/"
    );

    // 5. check_gate_json exact 10% boundary & bool rejection (Q5, KF13)
    let mat_json = tmp.path().join("mat.json");
    fs::write(
        &mat_json,
        r#"{"schema":1,"outcome":"materialized","mode":"symlink","environment":"default","copied_executable_bytes":100,"prefix_bytes":1000}"#,
    )
    .expect("write mat");
    check_gate_json("materialize", &mat_json, true).expect("exact 10% passes");

    fs::write(
        &mat_json,
        r#"{"schema":1,"outcome":"materialized","mode":"symlink","environment":"default","copied_executable_bytes":101,"prefix_bytes":1000}"#,
    )
    .expect("write mat over");
    assert!(
        check_gate_json("materialize", &mat_json, true)
            .expect_err("10.1% fails")
            .to_string()
            .contains("exceeds 10%")
    );

    fs::write(
        &mat_json,
        r#"{"schema":1,"outcome":"materialized","mode":"symlink","environment":"default","copied_executable_bytes":true,"prefix_bytes":1000}"#,
    )
    .expect("write mat bool");
    let err_bool = check_gate_json("materialize", &mat_json, true)
        .expect_err("bool copied_executable_bytes must fail");
    assert!(
        err_bool.to_string().contains("copied_executable_bytes"),
        "mat bool err: {err_bool}"
    );

    fs::write(
        &mat_json,
        r#"{"schema":1,"outcome":"materialized","mode":"symlink","environment":"default","copied_executable_bytes":0,"prefix_bytes":0}"#,
    )
    .expect("write mat zero");
    assert!(
        check_gate_json("materialize", &mat_json, true)
            .expect_err("zero prefix_bytes fails")
            .to_string()
            .contains("zero prefix_bytes")
    );

    // Confirm fetch_channel_index works on local file:// channel
    let client = build_http_client(10).expect("client");
    let idx = fetch_channel_index(&client, &format!("file://{}", live_chan.display()))
        .await
        .expect("fetch_channel_index");
    let expected_keys: BTreeSet<&str> = ["noarch", "linux-64", "linux-aarch64"].into();
    let got_keys: BTreeSet<&str> = idx.files.keys().map(String::as_str).collect();
    assert_eq!(got_keys, expected_keys);
}

#[tokio::test]
async fn c301_failing_first_regression_probes() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. KF49(a): single-slash file:/a/b/c MUST be rejected, never sliced to file:///b/c.
    let err_single_slash =
        normalize_channel_url("file:/a/b/c").expect_err("KF49: single-slash file:/a/b/c must fail");
    assert!(
        err_single_slash
            .to_string()
            .contains("invalid file:// channel URL"),
        "KF49 single-slash err: {err_single_slash}"
    );

    // 2. CF46: templated version dependency `r-zzz ==${{ version }}` MUST keep its DAG edge.
    let cf46_recipes = tmp.path().join("cf46-recipes");
    let empty_chan = tmp.path().join("cf46-chan");
    fs::create_dir_all(&empty_chan).expect("mkdir");
    write_recipe(
        &cf46_recipes,
        "r-zzz",
        "package:\n  name: r-zzz\n  version: \"1.0.0\"\nbuild:\n  number: 0\n",
    );
    write_recipe(
        &cf46_recipes,
        "r-aaa",
        "context:\n  version: \"1.0.0\"\npackage:\n  name: r-aaa\n  version: ${{ version }}\nbuild:\n  number: 0\nrequirements:\n  run:\n  - r-zzz ==${{ version }}\n",
    );
    let (cf46_plan, cf46_loaded) = compute_plan(
        &cf46_recipes,
        &format!("file://{}", empty_chan.display()),
        None,
        None,
    )
    .await
    .expect("cf46 plan");
    assert_eq!(
        cf46_plan.targets.linux_64,
        vec!["r-zzz", "r-aaa"],
        "CF46: templated version dep `r-zzz ==${{{{ version }}}}` must order r-zzz before r-aaa"
    );

    // 3. CF45: check_plan_dir MUST reject mutated recipe version, subdir, swapped dir names, and missing target_specs.
    let cf45_out = tmp.path().join("cf45-out");
    write_plan_outputs(&cf45_out, &cf46_plan, &cf46_loaded).expect("write cf45 plan");
    assert_eq!(
        check_plan_dir(
            &cf45_out.join("plan.json"),
            "linux-64",
            &cf45_out.join("recipes-linux-64")
        )
        .expect("valid plan passes CF45 positive control"),
        2
    );
    let tampered_recipe = cf45_out.join("recipes-linux-64/r-zzz/recipe.yaml");
    fs::write(
        &tampered_recipe,
        "package:\n  name: r-zzz\n  version: \"9.9.9\"\nbuild:\n  number: 0\n",
    )
    .expect("tamper version");
    let err_cf45_ver = check_plan_dir(
        &cf45_out.join("plan.json"),
        "linux-64",
        &cf45_out.join("recipes-linux-64"),
    )
    .expect_err("CF45: check_plan_dir must reject mutated recipe version");
    assert!(
        err_cf45_ver.to_string().contains("version"),
        "CF45 ver err: {err_cf45_ver}"
    );
    fs::write(
        &tampered_recipe,
        "package:\n  name: r-zzz\n  version: \"1.0.0\"\nbuild:\n  number: 1\n",
    )
    .expect("another build number");
    let err_number = check_plan_dir(
        &cf45_out.join("plan.json"),
        "linux-64",
        &cf45_out.join("recipes-linux-64"),
    )
    .expect_err("another build number");
    let expected = "\"r-zzz\" build number 1 does not match planned 0";
    assert!(err_number.to_string().contains(expected), "{err_number}");
    // Flipped subdir (compiled -> noarch) must fail.
    fs::write(
        &tampered_recipe,
        "package:\n  name: r-zzz\n  version: \"1.0.0\"\nbuild:\n  noarch: generic\n",
    )
    .expect("tamper noarch");
    let err_cf45_sd = check_plan_dir(
        &cf45_out.join("plan.json"),
        "linux-64",
        &cf45_out.join("recipes-linux-64"),
    )
    .expect_err("CF45: check_plan_dir must reject flipped subdir");
    assert!(
        err_cf45_sd.to_string().contains("subdir"),
        "CF45 subdir err: {err_cf45_sd}"
    );
    // Swapped package names between directories must fail.
    fs::write(
        &tampered_recipe,
        "package:\n  name: r-aaa\n  version: \"1.0.0\"\nbuild:\n  number: 0\n",
    )
    .expect("swap 1");
    fs::write(
        cf45_out.join("recipes-linux-64/r-aaa/recipe.yaml"),
        "package:\n  name: r-zzz\n  version: \"1.0.0\"\nbuild:\n  number: 0\n",
    )
    .expect("swap 2");
    let err_cf45_swap = check_plan_dir(
        &cf45_out.join("plan.json"),
        "linux-64",
        &cf45_out.join("recipes-linux-64"),
    )
    .expect_err("CF45: check_plan_dir must reject swapped package names across directories");
    assert!(
        err_cf45_swap
            .to_string()
            .contains("does not match expected"),
        "CF45 swap err: {err_cf45_swap}"
    );
    // Restore valid recipes BEFORE testing missing target_specs (KF59).
    fs::write(
        &tampered_recipe,
        "package:\n  name: r-zzz\n  version: \"1.0.0\"\nbuild:\n  number: 0\n",
    )
    .expect("restore r-zzz");
    fs::write(
        cf45_out.join("recipes-linux-64/r-aaa/recipe.yaml"),
        "context:\n  version: \"1.0.0\"\npackage:\n  name: r-aaa\n  version: ${{ version }}\nbuild:\n  number: 0\nrequirements:\n  run:\n  - r-zzz ==${{ version }}\n",
    )
    .expect("restore r-aaa");
    let no_specs_plan = tmp.path().join("no-specs-plan.json");
    fs::write(
        &no_specs_plan,
        r#"{"targets":{"linux-64":["r-aaa","r-zzz"],"linux-aarch64":[]}}"#,
    )
    .expect("write no-specs plan");
    let err_no_specs = check_plan_dir(
        &no_specs_plan,
        "linux-64",
        &cf45_out.join("recipes-linux-64"),
    )
    .expect_err("CF45: check_plan_dir must reject non-empty plan.json missing target_specs");
    assert!(
        err_no_specs.to_string().contains("target_specs"),
        "CF45 no_specs err: {err_no_specs}"
    );

    // 4. KF45 / CF48: verify_manifests --plan accepts C295-reconciled locked archive present in live_channel.
    let pkgs = tmp.path().join("kf45-pkgs");
    fs::create_dir_all(pkgs.join("linux-64")).expect("mkdir");
    let x64_file = pkgs.join("linux-64/dag-new-1.0.0-h0_0.conda");
    fs::write(&x64_file, b"NEW_X64").expect("write x64");
    let mf = tmp.path().join("kf45.sha256");
    write_manifest(&pkgs, &mf, &["linux-64".to_string()]).expect("write mf");
    let msha = sha256_file(&mf).expect("msha");
    let spec = format!("{msha}:{}", mf.display());
    let pub_sha = sha256_bytes(b"PUBLISHED_NOARCH");
    let mut live = LiveChannelIndex::default();
    let mut noarch_files = BTreeMap::new();
    noarch_files.insert(
        "dag-mid-1.0.0-h0_0.conda".to_string(),
        LiveArchiveRecord {
            name: "dag-mid".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("v"),
            sha256: Some(pub_sha.clone()),
        },
    );
    live.files.insert("noarch".to_string(), noarch_files);
    let plan_kf45 = tmp.path().join("kf45-plan.json");
    fs::write(
        &plan_kf45,
        serde_json::json!({
            "planned_locked_archives": [{
                "subdir": "noarch",
                "filename": "dag-mid-1.0.0-h0_0.conda",
                "sha256": pub_sha
            }]
        })
        .to_string(),
    )
    .expect("write kf45 plan");
    let v_kf45 = verify_manifests(
        &pkgs,
        std::slice::from_ref(&spec),
        &[],
        None,
        false,
        Some(&plan_kf45),
        Some(&live),
    )
    .expect(
        "KF45/CF48: verify_manifests --plan must accept C295-reconciled archive in live_channel",
    );
    // CF49: `effective` must contain BOTH the newly built x64 archive AND the C295-reconciled live archive!
    assert_eq!(
        v_kf45.effective.get("noarch/dag-mid-1.0.0-h0_0.conda"),
        Some(&pub_sha),
        "KF45/CF49: effective manifest must carry published sha256 for reconciled archive"
    );
    // Negative CF48: mismatched live sha256 in plan.json MUST fail!
    let bad_plan_kf45 = tmp.path().join("kf45-bad-plan.json");
    fs::write(
        &bad_plan_kf45,
        serde_json::json!({
            "planned_locked_archives": [{
                "subdir": "noarch",
                "filename": "dag-mid-1.0.0-h0_0.conda",
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
            }]
        })
        .to_string(),
    )
    .expect("write bad kf45 plan");
    let err_cf48_sha = verify_manifests(
        &pkgs,
        std::slice::from_ref(&spec),
        &[],
        None,
        false,
        Some(&bad_plan_kf45),
        Some(&live),
    )
    .expect_err("CF48: mismatched live sha256 for reconciled locked archive must fail");
    assert!(
        err_cf48_sha.to_string().contains("sha256 mismatch"),
        "CF48 sha err: {err_cf48_sha}"
    );
    // Negative CF48: missing from BOTH manifest and live_channel MUST fail!
    let err_cf48_abs = verify_manifests(
        &pkgs,
        std::slice::from_ref(&spec),
        &[],
        None,
        false,
        Some(&plan_kf45),
        None,
    )
    .expect_err("CF48: absent locked archive without live_channel must fail");
    assert!(
        err_cf48_abs
            .to_string()
            .contains("not produced in verified manifests or live channel"),
        "CF48 abs err: {err_cf48_abs}"
    );

    // 5. KF44 / TF14: verify_built_conda MUST reject symlinked `info/` and symlinked `info/recipe/`.
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside-meta");
        fs::create_dir_all(outside.join("recipe")).expect("mkdir outside");
        fs::write(
            outside.join("index.json"),
            r#"{"name":"evil","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"noarch","noarch":"generic","depends":[]}"#,
        )
        .expect("write outside index");
        fs::write(
            outside.join("paths.json"),
            r#"{"paths_version":1,"paths":[]}"#,
        )
        .expect("write outside paths");
        fs::write(
            outside.join("recipe/rendered_recipe.yaml"),
            "recipe:\n  package:\n    name: evil\n    version: \"1.0.0\"\n",
        )
        .expect("write outside recipe");

        let arc = tmp.path().join("evil-1.0.0-h0_0.conda");
        fs::write(&arc, b"EVIL").expect("write arc");

        let sym_info_dir = tmp.path().join("sym-info-pkg");
        fs::create_dir_all(&sym_info_dir).expect("mkdir");
        std::os::unix::fs::symlink(&outside, sym_info_dir.join("info")).expect("symlink info");
        let err_si = verify_built_conda(
            &arc,
            &sym_info_dir,
            "evil",
            "1.0.0",
            "noarch",
            true,
            None,
            None,
        )
        .await
        .expect_err("KF44: verify_built_conda must reject symlinked info/");
        assert!(
            err_si.to_string().contains("not a real directory"),
            "KF44 sym info err: {err_si}"
        );

        let sym_recipe_dir = tmp.path().join("sym-recipe-pkg");
        fs::create_dir_all(sym_recipe_dir.join("info")).expect("mkdir");
        fs::copy(
            outside.join("index.json"),
            sym_recipe_dir.join("info/index.json"),
        )
        .expect("cp idx");
        fs::copy(
            outside.join("paths.json"),
            sym_recipe_dir.join("info/paths.json"),
        )
        .expect("cp paths");
        std::os::unix::fs::symlink(outside.join("recipe"), sym_recipe_dir.join("info/recipe"))
            .expect("symlink info/recipe");
        let err_sr = verify_built_conda(
            &arc,
            &sym_recipe_dir,
            "evil",
            "1.0.0",
            "noarch",
            true,
            None,
            None,
        )
        .await
        .expect_err("KF44: verify_built_conda must reject symlinked info/recipe/");
        assert!(
            err_sr.to_string().contains("not a real directory"),
            "KF44 sym recipe err: {err_sr}"
        );
    }
}

#[tokio::test]
async fn kf50_kf46_kf52_kf53_negative_validation_coverage() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. KF50 / CF04: `check_local_lock` positive + negative tests (non-local URL, sha mismatch, missing pkg).
    let local_chan = tmp.path().join("local-chan");
    fs::create_dir_all(local_chan.join("noarch")).expect("mkdir");
    let arc_bytes = b"LOCAL_CONDA_BYTES";
    let arc_sha = sha256_bytes(arc_bytes);
    let arc_fn = "dag-mid-1.0.0-h0_0.conda";
    fs::write(local_chan.join("noarch").join(arc_fn), arc_bytes).expect("write arc");
    let specs = tmp.path().join("specs.tsv");
    fs::write(
        &specs,
        format!("noarch\t{arc_fn}\tdag-mid\t1.0.0\th0_0\t{arc_sha}\n"),
    )
    .expect("write specs");

    let good_lock = tmp.path().join("good-local.lock");
    fs::write(
        &good_lock,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: file:///local-pkgs\n    packages:\n      linux-64:\n      - conda: file:///local-pkgs/noarch/{arc_fn}\npackages:\n- conda: file:///local-pkgs/noarch/{arc_fn}\n  subdir: noarch\n  sha256: {arc_sha}\n"
        ),
    )
    .expect("write good lock");
    check_local_lock(&good_lock, &specs, "linux-64", &local_chan).expect("good local lock");

    let bad_sha_lock = tmp.path().join("bad-sha-local.lock");
    fs::write(
        &bad_sha_lock,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: file:///local-pkgs\n    packages:\n      linux-64:\n      - conda: file:///local-pkgs/noarch/{arc_fn}\npackages:\n- conda: file:///local-pkgs/noarch/{arc_fn}\n  subdir: noarch\n  sha256: 0000000000000000000000000000000000000000000000000000000000000000\n"
        ),
    )
    .expect("write bad sha lock");
    assert!(
        check_local_lock(&bad_sha_lock, &specs, "linux-64", &local_chan)
            .expect_err("CF04 bad sha must fail")
            .to_string()
            .contains("sha256 mismatch")
    );

    let remote_url_lock = tmp.path().join("remote-url-local.lock");
    fs::write(
        &remote_url_lock,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://packages.inflexa.dev\n    packages:\n      linux-64:\n      - conda: https://packages.inflexa.dev/noarch/{arc_fn}\npackages:\n- conda: https://packages.inflexa.dev/noarch/{arc_fn}\n  sha256: {arc_sha}\n"
        ),
    )
    .expect("write remote lock");
    assert!(
        check_local_lock(&remote_url_lock, &specs, "linux-64", &local_chan)
            .expect_err("CF04 non-local URL must fail")
            .to_string()
            .contains("did not resolve newly built package")
    );

    // 2. KF50: `check_smoke_lock` positive + negative tests (HTTPS + file://, wrong channel, wrong sha, fallback).
    let smoke_https = tmp.path().join("smoke-https.lock");
    fs::write(
        &smoke_https,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://packages.inflexa.dev/\n    packages:\n      linux-64:\n      - conda: https://packages.inflexa.dev/noarch/{arc_fn}\npackages:\n- conda: https://packages.inflexa.dev/noarch/{arc_fn}\n  sha256: {arc_sha}\n"
        ),
    )
    .expect("write smoke https");
    check_smoke_lock(
        &smoke_https,
        "https",
        "https://packages.inflexa.dev",
        None,
        "linux-64",
        Some(&format!("noarch/{arc_fn}")),
        Some(&arc_sha),
    )
    .expect("smoke https ok");
    assert!(
        check_smoke_lock(
            &smoke_https,
            "https",
            "https://packages.inflexa.dev",
            None,
            "linux-64",
            Some(&format!("noarch/{arc_fn}")),
            Some("1111111111111111111111111111111111111111111111111111111111111111"),
        )
        .expect_err("smoke sha mismatch must fail")
        .to_string()
        .contains("sha256 mismatch")
    );
    let err_sm_pfx = check_smoke_lock(
        &smoke_https,
        "https",
        "https://packages.inflexa.dev/other-prefix",
        None,
        "linux-64",
        Some(&format!("noarch/{arc_fn}")),
        Some(&arc_sha),
    )
    .expect_err("wrong channel prefix must fail");
    assert!(
        err_sm_pfx.to_string().contains("did not resolve"),
        "smoke pfx err: {err_sm_pfx}"
    );
    check_smoke_lock(
        &smoke_https,
        "https",
        "https://packages.inflexa.dev",
        None,
        "linux-64",
        None,
        None,
    )
    .expect("empty-target fallback ok");
    let err_sm_fb = check_smoke_lock(
        &smoke_https,
        "https",
        "https://packages.inflexa.dev/other-prefix",
        None,
        "linux-64",
        None,
        None,
    )
    .expect_err("empty-target fallback wrong channel must fail");
    assert!(
        err_sm_fb.to_string().contains("did not record channel"),
        "smoke fb err: {err_sm_fb}"
    );

    // 3. KF50: `validate_repodata_file` negative tests.
    let bad_rd = tmp.path().join("bad-repodata.json");
    for (label, content, expected_sub) in [
        ("invalid json", "{not json", "invalid repodata"),
        (
            "wrong subdir",
            r#"{"info":{"subdir":"linux-64"},"packages":{},"packages.conda":{}}"#,
            "mismatch",
        ),
        (
            "missing packages.conda",
            r#"{"info":{"subdir":"noarch"},"packages":{}}"#,
            "packages.conda",
        ),
        (
            "non-object packages",
            r#"{"info":{"subdir":"noarch"},"packages":[],"packages.conda":{}}"#,
            "invalid",
        ),
    ] {
        fs::write(&bad_rd, content).expect("write bad rd");
        let err_rd = validate_repodata_file("noarch", &bad_rd, label)
            .expect_err("validate_repodata_file must reject invalid repodata");
        assert!(
            err_rd
                .to_string()
                .to_ascii_lowercase()
                .contains(expected_sub),
            "validate_repodata_file `{label}` expected `{expected_sub}`, got: {err_rd}"
        );
    }

    // 4. KF50: `verify_manifests` with `check_noarch_repodata = true` positive + negative tests.
    let handoff = tmp.path().join("handoff");
    fs::create_dir_all(handoff.join("noarch")).expect("mkdir handoff");
    fs::write(handoff.join("noarch").join(arc_fn), arc_bytes).expect("write handoff arc");
    let h_mf = tmp.path().join("handoff.sha256");
    write_manifest(&handoff, &h_mf, &["noarch".to_string()]).expect("write h_mf");
    let h_spec = format!("{}:{}", sha256_file(&h_mf).expect("sha"), h_mf.display());
    // Missing noarch/repodata.json fails closed.
    assert!(
        verify_manifests(
            &handoff,
            std::slice::from_ref(&h_spec),
            &[],
            None,
            true,
            None,
            None
        )
        .expect_err("missing noarch/repodata.json must fail")
        .to_string()
        .contains("missing noarch/repodata.json")
    );
    // Tampered sha256 in noarch/repodata.json fails closed.
    write_repodata(
        &handoff,
        "noarch",
        &[(
            arc_fn,
            "dag-mid",
            "1.0.0",
            Some("2222222222222222222222222222222222222222222222222222222222222222"),
        )],
    );
    assert!(
        verify_manifests(
            &handoff,
            std::slice::from_ref(&h_spec),
            &[],
            None,
            true,
            None,
            None
        )
        .expect_err("tampered noarch repodata sha must fail")
        .to_string()
        .contains("sha256 mismatch")
    );
    // Extra entry in noarch/repodata.json fails closed.
    write_repodata(
        &handoff,
        "noarch",
        &[
            (arc_fn, "dag-mid", "1.0.0", Some(&arc_sha)),
            ("extra-1.0.0-h0_0.conda", "extra", "1.0.0", Some(&arc_sha)),
        ],
    );
    assert!(
        verify_manifests(
            &handoff,
            std::slice::from_ref(&h_spec),
            &[],
            None,
            true,
            None,
            None
        )
        .expect_err("extra entry in noarch repodata must fail")
        .to_string()
        .contains("do not match verified manifest")
    );
    // Legacy .tar.bz2 in `packages` fails closed.
    fs::write(
        handoff.join("noarch/repodata.json"),
        serde_json::json!({
            "info": {"subdir": "noarch"},
            "packages": {
                "legacy-1.0.0-h0_0.tar.bz2": {
                    "build": "h0_0", "build_number": 0, "depends": [],
                    "name": "legacy", "subdir": "noarch", "version": "1.0.0",
                    "sha256": arc_sha
                }
            },
            "packages.conda": {
                arc_fn: {
                    "build": "h0_0", "build_number": 0, "depends": [],
                    "name": "dag-mid", "subdir": "noarch", "version": "1.0.0",
                    "noarch": "generic", "sha256": arc_sha
                }
            }
        })
        .to_string(),
    )
    .expect("write legacy rd");
    assert!(
        verify_manifests(
            &handoff,
            std::slice::from_ref(&h_spec),
            &[],
            None,
            true,
            None,
            None
        )
        .expect_err("legacy packages must fail")
        .to_string()
        .contains("legacy .tar.bz2")
    );
    // Exact matching noarch/repodata.json passes.
    write_repodata(
        &handoff,
        "noarch",
        &[(arc_fn, "dag-mid", "1.0.0", Some(&arc_sha))],
    );
    verify_manifests(
        &handoff,
        std::slice::from_ref(&h_spec),
        &[],
        None,
        true,
        None,
        None,
    )
    .expect("matching noarch/repodata.json passes");

    // 5. KF50 / KF59: `verify_built_conda` positive control + negative metadata mismatches (name,
    //    version, subdir, noarch, missing paths.json, escaping paths.json, missing recipe, mismatched rendered_recipe.yaml).
    let good_ext = tmp.path().join("vbc-ext");
    fs::create_dir_all(good_ext.join("info/recipe")).expect("mkdir");
    fs::write(
        good_ext.join("info/index.json"),
        r#"{"name":"demo","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"linux-64","depends":[]}"#,
    )
    .expect("idx");
    fs::write(
        good_ext.join("info/paths.json"),
        r#"{"paths_version":1,"paths":[]}"#,
    )
    .expect("paths");
    fs::write(
        good_ext.join("info/recipe/rendered_recipe.yaml"),
        "recipe:\n  package:\n    name: demo\n    version: \"1.0.0\"\n",
    )
    .expect("recipe");
    let vbc_arc = tmp.path().join("demo-1.0.0-h0_0.conda");
    fs::write(&vbc_arc, b"DEMO").expect("arc");
    // Positive control first (KF59)!
    let vbc_ok = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "1.0.0", "linux-64", false, None, None,
    )
    .await
    .expect("KF59: valid good_ext fixture must pass verify_built_conda");
    assert_eq!(vbc_ok.status, "built");
    // Name, version, subdir, and noarch mismatches all fail closed with specific diagnostics.
    let err_vbc_name = verify_built_conda(
        &vbc_arc, &good_ext, "other", "1.0.0", "linux-64", false, None, None,
    )
    .await
    .expect_err("name mismatch must fail");
    assert!(
        err_vbc_name.to_string().contains("name"),
        "vbc name err: {err_vbc_name}"
    );
    let err_vbc_ver = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "2.0.0", "linux-64", false, None, None,
    )
    .await
    .expect_err("version mismatch must fail");
    assert!(
        err_vbc_ver.to_string().contains("version"),
        "vbc ver err: {err_vbc_ver}"
    );
    let err_vbc_sd = verify_built_conda(
        &vbc_arc,
        &good_ext,
        "demo",
        "1.0.0",
        "linux-aarch64",
        false,
        None,
        None,
    )
    .await
    .expect_err("subdir mismatch must fail");
    assert!(
        err_vbc_sd.to_string().contains("subdir"),
        "vbc subdir err: {err_vbc_sd}"
    );
    let err_vbc_na = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "1.0.0", "linux-64", true, None, None,
    )
    .await
    .expect_err("noarch mismatch must fail");
    assert!(
        err_vbc_na.to_string().contains("noarch"),
        "vbc noarch err: {err_vbc_na}"
    );
    // Escaping `../` entry in `info/paths.json` fails closed (KF59).
    fs::write(
        good_ext.join("info/paths.json"),
        r#"{"paths_version":1,"paths":[{"_path":"../escape.txt","path_type":"hardlink","sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855","size_in_bytes":0}]}"#,
    )
    .expect("write escaping paths.json");
    let err_vbc_esc = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "1.0.0", "linux-64", false, None, None,
    )
    .await
    .expect_err("KF59: escaping paths.json must fail");
    assert!(
        err_vbc_esc.to_string().contains("invalid path"),
        "vbc escaping paths.json err: {err_vbc_esc}"
    );
    fs::write(
        good_ext.join("info/paths.json"),
        r#"{"paths_version":1,"paths":[]}"#,
    )
    .expect("restore paths.json");
    // Mismatched rendered_recipe.yaml fails closed.
    fs::write(
        good_ext.join("info/recipe/rendered_recipe.yaml"),
        "recipe:\n  package:\n    name: demo\n    version: \"9.9.9\"\n",
    )
    .expect("bad recipe");
    let err_vbc_rec = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "1.0.0", "linux-64", false, None, None,
    )
    .await
    .expect_err("mismatched rendered_recipe.yaml must fail");
    assert!(
        err_vbc_rec.to_string().contains("TF12"),
        "vbc recipe err: {err_vbc_rec}"
    );
    // Missing recipe file fails closed.
    fs::remove_file(good_ext.join("info/recipe/rendered_recipe.yaml")).expect("rm recipe");
    let err_vbc_mrec = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "1.0.0", "linux-64", false, None, None,
    )
    .await
    .expect_err("missing recipe file must fail");
    assert!(
        err_vbc_mrec.to_string().contains("missing info/recipe"),
        "vbc missing recipe err: {err_vbc_mrec}"
    );
    // Missing info/paths.json fails closed (C301 Point 1).
    fs::write(
        good_ext.join("info/recipe/rendered_recipe.yaml"),
        "recipe:\n  package:\n    name: demo\n    version: \"1.0.0\"\n",
    )
    .expect("restore recipe");
    fs::remove_file(good_ext.join("info/paths.json")).expect("rm paths");
    let err_vbc_mp = verify_built_conda(
        &vbc_arc, &good_ext, "demo", "1.0.0", "linux-64", false, None, None,
    )
    .await
    .expect_err("missing info/paths.json must fail");
    assert!(
        err_vbc_mp.to_string().contains("missing `info/paths.json`"),
        "vbc missing paths.json err: {err_vbc_mp}"
    );

    // 6. KF50 / CF15 / KF52: `check_build_complete` & `collect_wave` negative missing, extra,
    //    wrong version, and invalid status tests.
    let bplan_p = tmp.path().join("neg-bplan.json");
    fs::write(
        &bplan_p,
        serde_json::json!({
            "target_platform": "linux-64",
            "noarch_build_platform": "linux-64",
            "waves": [["pkg-a"]],
            "recipes": {
                "pkg-a": {
                    "name": "pkg-a",
                    "version": "1.0.0",
                    "noarch": false,
                    "expected_subdir": "linux-64",
                    "deps": [],
                    "source_sha256s": []
                }
            }
        })
        .to_string(),
    )
    .expect("write bplan");
    let empty_res = tmp.path().join("res-empty");
    fs::create_dir_all(&empty_res).expect("mkdir");
    let err_cbc_miss = check_build_complete(&bplan_p, &empty_res, None, None, None)
        .expect_err("CF15: missing planned recipe must fail");
    assert!(
        err_cbc_miss.to_string().contains("CF15"),
        "cbc miss err: {err_cbc_miss}"
    );

    let bad_ver_res = tmp.path().join("res-bad-ver");
    fs::create_dir_all(&bad_ver_res).expect("mkdir");
    let bad_ver = BuiltCondaResult {
        status: "built".to_string(),
        reproducibility_finding: None,
        name: "pkg-a".to_string(),
        version: "9.9.9".to_string(),
        subdir: "linux-64".to_string(),
        filename: "pkg-a-9.9.9-h0_0.conda".to_string(),
        sha256: arc_sha.clone(),
        archive_path: vbc_arc.display().to_string(),
    };
    fs::write(
        bad_ver_res.join("pkg-a.json"),
        serde_json::to_string(&bad_ver).expect("ser"),
    )
    .expect("write");
    let err_cbc_ver = check_build_complete(&bplan_p, &bad_ver_res, None, None, None)
        .expect_err("KF52: wrong version in result must fail check_build_complete");
    assert!(
        err_cbc_ver.to_string().contains("CF15"),
        "cbc ver err: {err_cbc_ver}"
    );
    let err_cw_ver = collect_wave(
        &bplan_p,
        1,
        &bad_ver_res,
        &tmp.path().join("cw-out"),
        &tmp.path().join("cw-intra"),
        &tmp.path().join("cw-repro.json"),
    )
    .expect_err("KF52: wrong version in result must fail collect_wave");
    assert!(
        err_cw_ver.to_string().contains("build result mismatch"),
        "cw ver err: {err_cw_ver}"
    );

    let bad_status_res = tmp.path().join("res-bad-status");
    fs::create_dir_all(&bad_status_res).expect("mkdir");
    let mut bad_st = bad_ver.clone();
    bad_st.version = "1.0.0".to_string();
    bad_st.status = "failed".to_string();
    fs::write(
        bad_status_res.join("pkg-a.json"),
        serde_json::to_string(&bad_st).expect("ser"),
    )
    .expect("write");
    let err_cbc_st = check_build_complete(&bplan_p, &bad_status_res, None, None, None)
        .expect_err("KF52: unknown status must fail check_build_complete");
    assert!(
        err_cbc_st
            .to_string()
            .contains("invalid build result status"),
        "cbc status err: {err_cbc_st}"
    );

    // Extra unplanned recipe fails closed.
    let extra_res = tmp.path().join("res-extra");
    fs::create_dir_all(&extra_res).expect("mkdir");
    let mut ok_st = bad_ver;
    ok_st.version = "1.0.0".to_string();
    fs::write(
        extra_res.join("pkg-a.json"),
        serde_json::to_string(&ok_st).expect("ser"),
    )
    .expect("write ok");
    let mut extra_st = ok_st;
    extra_st.name = "pkg-extra".to_string();
    fs::write(
        extra_res.join("pkg-extra.json"),
        serde_json::to_string(&extra_st).expect("ser"),
    )
    .expect("write extra");
    let err_cbc_ext = check_build_complete(&bplan_p, &extra_res, None, None, None)
        .expect_err("CF15: extra unplanned recipe must fail check_build_complete");
    assert!(
        err_cbc_ext.to_string().contains("CF15"),
        "cbc extra err: {err_cbc_ext}"
    );

    // 7. Local `file://` conda archives stage strictly in ephemeral `run_archives_dir/conda/` (never
    // `cache_dir/conda/`, CF44), and `select_smoke_target` emits `-` sentinel for empty sha.
    let local_c_bytes = b"LOCAL_FILE_CONDA".to_vec();
    let local_c_sha = sha256_bytes(&local_c_bytes);
    let local_c_dir = tmp.path().join("loc-chan");
    fs::create_dir_all(local_c_dir.join("noarch")).expect("mkdir");
    fs::write(
        local_c_dir.join("noarch/loc-1.0.0-h0_0.conda"),
        &local_c_bytes,
    )
    .expect("write loc");
    let loc_lock = tmp.path().join("loc.lock");
    fs::write(
        &loc_lock,
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: file:///local-pkgs\n    packages:\n      linux-64:\n      - conda: file:///local-pkgs/noarch/loc-1.0.0-h0_0.conda\npackages:\n- conda: file:///local-pkgs/noarch/loc-1.0.0-h0_0.conda\n  subdir: noarch\n  sha256: {local_c_sha}\n"
        ),
    )
    .expect("write loc lock");
    let loc_conda_cache = tmp.path().join("loc-conda-cache");
    let loc_run_arc = tmp.path().join("loc-run-arc");
    fetch_locked_archives(
        &loc_lock,
        &loc_conda_cache,
        &loc_run_arc,
        &["default".to_string()],
        "linux-64",
        &[("/local-pkgs".to_string(), local_c_dir)],
        &[],
        &[],
    )
    .await
    .expect("fetch loc");
    assert!(
        loc_run_arc
            .join(format!("conda/{local_c_sha}.conda"))
            .is_file(),
        "CF44: local file:// archive must stage in ephemeral run_archives_dir"
    );
    assert!(
        !loc_conda_cache
            .join(format!("conda/{local_c_sha}.conda"))
            .exists(),
        "CF44: local file:// archive must NEVER persist in cache_dir/conda/"
    );
    // `select_smoke_target` emits `-` sentinel for empty sha when `--expect-archive` has no manifest.
    let exp_out = tmp.path().join("sm-exp.txt");
    let tgt_out = tmp.path().join("sm-tgt.tsv");
    select_smoke_target(
        "linux-64",
        &[],
        &[format!("noarch/{arc_fn}")],
        &exp_out,
        &tgt_out,
    )
    .expect("select smoke target without manifest");
    let sm_txt = fs::read_to_string(&tgt_out).expect("read sm tgt");
    let sm_cols: Vec<&str> = sm_txt.trim_end().split('\t').collect();
    assert_eq!(sm_cols.len(), 6, "target.tsv: {sm_txt:?}");
    assert_eq!(sm_cols[5], "-", "KF46: absent sha must emit `-` sentinel");

    // 8. KF53 / KF59: `parse_conda_archive_filename` rejects uppercase package names, traversal, and `.tar.bz2`.
    let err_upper = parse_conda_archive_filename("BadPkg-1.0.0-h0_0.conda", false, "t")
        .expect_err("uppercase pkg name must fail");
    assert!(
        err_upper.to_string().contains("invalid conda package name"),
        "upper err: {err_upper}"
    );
    let err_trav = parse_conda_archive_filename("../evil-1.0.0-h0_0.conda", false, "t")
        .expect_err("traversal must fail");
    assert!(
        err_trav.to_string().contains("unsafe archive filename"),
        "trav err: {err_trav}"
    );
    let err_tbz = parse_conda_archive_filename("ok-1.0.0-h0_0.tar.bz2", false, "t")
        .expect_err(".tar.bz2 rejected when disallowed");
    assert!(
        err_tbz.to_string().contains("does not end with .conda"),
        "tbz err: {err_tbz}"
    );
    assert!(parse_conda_archive_filename("ok-1.0.0-h0_0.tar.bz2", true, "t").is_ok());
}

#[tokio::test]
async fn c305_failing_first_regression_probes() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. TF21: `fetch_locked_archives` must reject `--run-archives-dir` equal to or inside `--cache-dir`.
    let tf21_lock = tmp.path().join("tf21.lock");
    fs::write(
        &tf21_lock,
        "version: 6\nenvironments:\n  default:\n    channels: []\n    packages:\n      linux-64: []\npackages: []\n",
    )
    .expect("write tf21 lock");
    let tf21_cache = tmp.path().join("tf21-cache");
    let err_eq = fetch_locked_archives(
        &tf21_lock,
        &tf21_cache,
        &tf21_cache,
        &["default".to_string()],
        "linux-64",
        &[],
        &[],
        &[],
    )
    .await
    .expect_err("TF21: equal cache-dir and run-archives-dir must fail");
    assert!(
        err_eq.to_string().contains("--run-archives-dir")
            && err_eq.to_string().contains("--cache-dir"),
        "TF21 unexpected error: {err_eq}"
    );
    let err_sub = fetch_locked_archives(
        &tf21_lock,
        &tf21_cache,
        &tf21_cache.join("sub/run"),
        &["default".to_string()],
        "linux-64",
        &[],
        &[],
        &[],
    )
    .await
    .expect_err("TF21: run-archives-dir inside cache-dir must fail");
    assert!(
        err_sub.to_string().contains("--run-archives-dir"),
        "TF21 sub unexpected error: {err_sub}"
    );
    assert!(
        !tf21_cache.exists(),
        "TF21: overlap rejection must happen before creating cache directories"
    );

    // 2. KF61(a): `verify_manifests --plan` CF48 live fallback must reject `.tar.bz2` archives.
    let kf61_pkgs = tmp.path().join("kf61-pkgs");
    fs::create_dir_all(&kf61_pkgs).expect("mkdir");
    let kf61_mf = tmp.path().join("kf61.sha256");
    fs::write(&kf61_mf, "").expect("empty mf");
    let kf61_spec = format!(
        "{}:{}",
        sha256_file(&kf61_mf).expect("sha"),
        kf61_mf.display()
    );
    let bz2_sha = sha256_bytes(b"LEGACY_BZ2");
    let mut kf61_live = LiveChannelIndex::default();
    let mut noarch_map = BTreeMap::new();
    noarch_map.insert(
        "oldpkg-1.0.0-h0_0.tar.bz2".to_string(),
        LiveArchiveRecord {
            name: "oldpkg".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("v"),
            sha256: Some(bz2_sha.clone()),
        },
    );
    kf61_live.files.insert("noarch".to_string(), noarch_map);
    let kf61_plan = tmp.path().join("kf61-plan.json");
    fs::write(
        &kf61_plan,
        serde_json::json!({
            "planned_locked_archives": [{
                "subdir": "noarch",
                "filename": "oldpkg-1.0.0-h0_0.tar.bz2",
                "sha256": bz2_sha
            }]
        })
        .to_string(),
    )
    .expect("write kf61 plan");
    let err_bz2 = verify_manifests(
        &kf61_pkgs,
        std::slice::from_ref(&kf61_spec),
        &[],
        None,
        false,
        Some(&kf61_plan),
        Some(&kf61_live),
    )
    .expect_err("KF61(a): .tar.bz2 in CF48 fallback must be rejected");
    assert!(
        err_bz2.to_string().contains("does not end with .conda"),
        "KF61(a) unexpected error: {err_bz2}"
    );

    // 3. KF61(b): empty-plan `check_plan_dir` must reject symlinks in `recipes_dir` AND non-object `target_specs`.
    let bad_ts_plan = tmp.path().join("bad-ts-plan.json");
    fs::write(
        &bad_ts_plan,
        r#"{"targets":{"linux-64":[],"linux-aarch64":[]},"target_specs":123}"#,
    )
    .expect("write bad ts");
    let err_ts = check_plan_dir(&bad_ts_plan, "linux-64", &tmp.path().join("absent-dir"))
        .expect_err("KF61(b): non-object target_specs must fail on empty plan");
    assert!(
        err_ts.to_string().contains("target_specs"),
        "KF61(b) unexpected error: {err_ts}"
    );

    #[cfg(unix)]
    {
        let empty_plan = tmp.path().join("empty-plan.json");
        fs::write(
            &empty_plan,
            r#"{"targets":{"linux-64":[],"linux-aarch64":[]},"target_specs":{"linux-64":[],"linux-aarch64":[]}}"#,
        )
        .expect("write empty plan");
        let sym_recipes = tmp.path().join("empty-sym-recipes");
        fs::create_dir_all(sym_recipes.join("pkg")).expect("mkdir");
        let outside_r = tmp.path().join("outside-recipe.yaml");
        fs::write(&outside_r, "package:\n  name: x\n  version: \"1.0\"\n").expect("write");
        std::os::unix::fs::symlink(&outside_r, sym_recipes.join("pkg/recipe.yaml"))
            .expect("symlink");
        let err_sym = check_plan_dir(&empty_plan, "linux-64", &sym_recipes)
            .expect_err("KF61(b): symlink inside recipes_dir must fail on empty plan");
        assert!(
            err_sym.to_string().contains("symlink"),
            "KF61(b) unexpected error: {err_sym}"
        );
    }

    // 4. KF56 / CF54: a local `file://` wheel stages ONLY in `run_archives_dir/pypi/`, and a source
    //    archive is refused before a download.
    let loc_src = tmp.path().join("loc-wheel-src");
    fs::create_dir_all(&loc_src).expect("mkdir");
    let loc_bytes = b"LOCAL_FILE_WHEEL";
    let loc_sha = sha256_bytes(loc_bytes);
    let loc_lock = tmp.path().join("loc-wheel.lock");
    let loc_cache = tmp.path().join("loc-wheel-cache");
    let loc_run = tmp.path().join("loc-wheel-run");
    let fetch_local = async |file: &str| {
        let path = loc_src.join(file);
        fs::write(&path, loc_bytes).expect("write local archive");
        let path = path.display();
        fs::write(
            &loc_lock,
            format!(
                "version: 6\nenvironments:\n  default:\n    channels: []\n    packages:\n      linux-64:\n      - pypi: file://{path}\npackages:\n- pypi: file://{path}\n  name: locpkg\n  version: 1.0.0\n  sha256: {loc_sha}\n"
            ),
        )
        .expect("write loc lock");
        fetch_locked_archives(
            &loc_lock,
            &loc_cache,
            &loc_run,
            &["default".to_string()],
            "linux-64",
            &[],
            &[],
            &[],
        )
        .await
    };
    let err_source = fetch_local("locpkg-1.0.0.tar.gz")
        .await
        .expect_err("a source archive must fail");
    assert!(
        err_source
            .to_string()
            .contains("locpkg-1.0.0.tar.gz is not a wheel"),
        "{err_source}"
    );
    assert!(!loc_cache.exists() && !loc_run.exists());
    let found = fetch_local("locpkg-1.0.0-py3-none-any.whl")
        .await
        .expect("KF56/CF54: local file:// wheel");
    assert_eq!(found, (0, 1));
    assert!(
        loc_run.join(format!("pypi/{loc_sha}.whl")).is_file(),
        "KF56/CF54: local file:// wheel must stage in run_archives_dir/pypi/"
    );
    assert!(
        !loc_cache.join(format!("pypi/{loc_sha}.whl")).exists(),
        "KF56/CF54: local file:// wheel must NEVER persist in cache_dir/pypi/"
    );

    // 5. CF55: unlocked all-reconciled build hands `manifest-reconciled.sha256` to `verify_manifests`
    //    (confirmed against live repodata -> populates `effective`, keeps `to_upload` empty, fails
    //    closed on missing `--channel`, absent live record, or tampered digest).
    let cf55_pkgs = tmp.path().join("cf55-pkgs");
    fs::create_dir_all(&cf55_pkgs).expect("mkdir cf55");
    let cf55_empty_mf = tmp.path().join("cf55-empty.sha256");
    fs::write(&cf55_empty_mf, "").expect("write empty mf");
    let cf55_empty_spec = format!(
        "{}:{}",
        sha256_file(&cf55_empty_mf).expect("sha"),
        cf55_empty_mf.display()
    );
    let cf55_pub_sha = sha256_bytes(b"CF55_UNLOCKED_PUBLISHED");
    let cf55_rec_mf = tmp.path().join("cf55-reconciled.sha256");
    fs::write(
        &cf55_rec_mf,
        format!("{cf55_pub_sha}  noarch/unlocked-pkg-1.0.0-h0_0.conda\n"),
    )
    .expect("write rec mf");
    let cf55_rec_spec = format!(
        "{}:{}",
        sha256_file(&cf55_rec_mf).expect("sha"),
        cf55_rec_mf.display()
    );
    let mut cf55_live = LiveChannelIndex::default();
    let mut cf55_noarch = BTreeMap::new();
    cf55_noarch.insert(
        "unlocked-pkg-1.0.0-h0_0.conda".to_string(),
        LiveArchiveRecord {
            name: "unlocked-pkg".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("v"),
            sha256: Some(cf55_pub_sha.clone()),
        },
    );
    cf55_live.files.insert("noarch".to_string(), cf55_noarch);

    let cf55_ok = verify_manifests(
        &cf55_pkgs,
        std::slice::from_ref(&cf55_empty_spec),
        std::slice::from_ref(&cf55_rec_spec),
        None,
        false,
        None,
        Some(&cf55_live),
    )
    .expect("CF55: unlocked all-reconciled build with matching live repodata must pass");
    assert!(
        cf55_ok.to_upload.is_empty(),
        "CF55: reconciled archive must never be re-uploaded"
    );
    assert_eq!(
        cf55_ok
            .effective
            .get("noarch/unlocked-pkg-1.0.0-h0_0.conda"),
        Some(&cf55_pub_sha),
        "CF55: effective manifest must hold unlocked reconciled published digest"
    );
    // Negative CF55: missing `--channel` fails closed.
    let err_cf55_noch = verify_manifests(
        &cf55_pkgs,
        std::slice::from_ref(&cf55_empty_spec),
        std::slice::from_ref(&cf55_rec_spec),
        None,
        false,
        None,
        None,
    )
    .expect_err("CF55: reconciled manifest without live channel must fail");
    assert!(
        err_cf55_noch.to_string().contains("requires --channel"),
        "CF55 no-channel err: {err_cf55_noch}"
    );
    // Negative CF55: tampered digest claimed by builder vs live repodata fails closed.
    let cf55_bad_rec = tmp.path().join("cf55-bad-rec.sha256");
    fs::write(
        &cf55_bad_rec,
        "0000000000000000000000000000000000000000000000000000000000000000  noarch/unlocked-pkg-1.0.0-h0_0.conda\n",
    )
    .expect("write bad rec");
    let cf55_bad_spec = format!(
        "{}:{}",
        sha256_file(&cf55_bad_rec).expect("sha"),
        cf55_bad_rec.display()
    );
    let err_cf55_sha = verify_manifests(
        &cf55_pkgs,
        std::slice::from_ref(&cf55_empty_spec),
        std::slice::from_ref(&cf55_bad_spec),
        None,
        false,
        None,
        Some(&cf55_live),
    )
    .expect_err("CF55: builder claiming wrong reconciled sha256 must fail");
    assert!(
        err_cf55_sha
            .to_string()
            .contains("reconciled manifest sha256 mismatch"),
        "CF55 sha err: {err_cf55_sha}"
    );
}

#[tokio::test]
async fn c314_failing_first_regression_probes() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. KF62 / CF62: `fetch_locked_archives` MUST reject `--run-archives-dir` with `..` after an
    //    absent component resolving into `--cache-dir` (`<parent>/absent/../cache` and `<cache>/absent/..`).
    let kf62_lock = tmp.path().join("kf62.lock");
    fs::write(
        &kf62_lock,
        "version: 6\nenvironments:\n  default:\n    channels: []\n    packages:\n      linux-64: []\npackages: []\n",
    )
    .expect("write kf62 lock");
    let kf62_cache = tmp.path().join("kf62-cache");
    fs::create_dir_all(&kf62_cache).expect("mkdir kf62-cache");
    let kf62_run_via_absent = tmp.path().join("absent-dir/../kf62-cache/run");
    let err_absent_dotdot = fetch_locked_archives(
        &kf62_lock,
        &kf62_cache,
        &kf62_run_via_absent,
        &["default".to_string()],
        "linux-64",
        &[],
        &[],
        &[],
    )
    .await
    .expect_err("KF62/CF62: <parent>/absent/../cache/run must be rejected before dir creation");
    assert!(
        err_absent_dotdot
            .to_string()
            .contains("must not equal or overlap"),
        "KF62 absent/../cache err: {err_absent_dotdot}"
    );
    assert!(
        !tmp.path().join("absent-dir").exists(),
        "KF62: must fail before creating absent-dir"
    );
    let kf62_cache_child_dotdot = kf62_cache.join("absent-child/..");
    let err_child_dotdot = fetch_locked_archives(
        &kf62_lock,
        &kf62_cache,
        &kf62_cache_child_dotdot,
        &["default".to_string()],
        "linux-64",
        &[],
        &[],
        &[],
    )
    .await
    .expect_err("KF62/CF62: <cache>/absent/.. must be rejected");
    assert!(
        err_child_dotdot
            .to_string()
            .contains("must not equal or overlap"),
        "KF62 cache/absent/.. err: {err_child_dotdot}"
    );

    // 2. KF67 / CF65: empty-plan `check_plan_dir` MUST reject a dangling symlink and a regular file
    //    passed as `--recipes-dir`.
    let kf67_plan = tmp.path().join("kf67-empty-plan.json");
    fs::write(
        &kf67_plan,
        r#"{"targets":{"linux-64":[],"linux-aarch64":[]},"target_specs":{"linux-64":[],"linux-aarch64":[]}}"#,
    )
    .expect("write kf67 plan");
    #[cfg(unix)]
    {
        let dangling_dir = tmp.path().join("dangling-recipes");
        std::os::unix::fs::symlink(tmp.path().join("does-not-exist"), &dangling_dir)
            .expect("dangling symlink");
        let err_dang = check_plan_dir(&kf67_plan, "linux-64", &dangling_dir)
            .expect_err("KF67/CF65: dangling symlink --recipes-dir must fail");
        assert!(
            err_dang.to_string().contains("symlink"),
            "KF67 dangling err: {err_dang}"
        );
    }
    let reg_recipes = tmp.path().join("not-a-dir-recipes");
    fs::write(&reg_recipes, "hello").expect("write regular file");
    let err_reg = check_plan_dir(&kf67_plan, "linux-64", &reg_recipes)
        .expect_err("KF67: regular file --recipes-dir must fail");
    assert!(
        err_reg.to_string().contains("not a directory"),
        "KF67 regular file err: {err_reg}"
    );

    // 3. KF66 / TF23: `check_build_complete` `status == "published"` validation (invalid subdir,
    //    invalid sha256, filename identity mismatch, duplicate reconciled rel) and `verify_manifests`
    //    reconciled loop fail-closed branches (lines 364, 379, 385, 391).
    let kf66_plan = tmp.path().join("kf66-build-plan.json");
    fs::write(
        &kf66_plan,
        r#"{"target_platform":"linux-64","noarch_build_platform":"linux-64","waves":[["r-foo"]],"recipes":{"r-foo":{"name":"r-foo","version":"1.0.0","expected_subdir":"noarch","noarch":true,"deps":[],"source_sha256s":[]}}}"#,
    )
    .expect("write kf66 plan");
    let kf66_out_mf = tmp.path().join("kf66-rec.sha256");

    let write_res_dir = |tag: &str, json_body: &str| {
        let dir = tmp.path().join(format!("kf66-res-{tag}"));
        fs::create_dir_all(&dir).expect("mkdir res");
        fs::write(dir.join("r-foo.json"), json_body).expect("write res");
        dir
    };
    let good_sha = sha256_bytes(b"KF66_GOOD");
    let res_good = write_res_dir(
        "good",
        &format!(
            r#"{{"name":"r-foo","version":"1.0.0","subdir":"noarch","filename":"r-foo-1.0.0-h0_0.conda","sha256":"{good_sha}","status":"published","reproducibility_finding":null,"archive_path":"/tmp/r-foo-1.0.0-h0_0.conda"}}"#
        ),
    );
    check_build_complete(&kf66_plan, &res_good, Some(&kf66_out_mf), None, None)
        .expect("KF66 positive control: valid reconciled result passes");

    let res_bad_fn = write_res_dir(
        "bad-fn",
        &format!(
            r#"{{"name":"r-foo","version":"1.0.0","subdir":"noarch","filename":"r-other-1.0.0-h0_0.conda","sha256":"{good_sha}","status":"published","reproducibility_finding":null,"archive_path":"/tmp/r-other-1.0.0-h0_0.conda"}}"#
        ),
    );
    let err_bad_fn = check_build_complete(&kf66_plan, &res_bad_fn, Some(&kf66_out_mf), None, None)
        .expect_err("KF66: reconciled filename identity mismatch must fail");
    assert!(
        err_bad_fn
            .to_string()
            .contains("does not match result identity"),
        "KF66 bad filename err: {err_bad_fn}"
    );

    let res_bad_sha = write_res_dir(
        "bad-sha",
        r#"{"name":"r-foo","version":"1.0.0","subdir":"noarch","filename":"r-foo-1.0.0-h0_0.conda","sha256":"not-hex","status":"published","reproducibility_finding":null,"archive_path":"/tmp/r-foo-1.0.0-h0_0.conda"}"#,
    );
    let err_bad_sha =
        check_build_complete(&kf66_plan, &res_bad_sha, Some(&kf66_out_mf), None, None)
            .expect_err("TF23: reconciled invalid sha256 must fail");
    assert!(
        err_bad_sha
            .to_string()
            .contains("invalid reconciled build result"),
        "TF23 bad sha err: {err_bad_sha}"
    );

    let kf66_bad_sd_plan = tmp.path().join("kf66-bad-sd-plan.json");
    fs::write(
        &kf66_bad_sd_plan,
        r#"{"target_platform":"linux-64","noarch_build_platform":"linux-64","waves":[["r-foo"]],"recipes":{"r-foo":{"name":"r-foo","version":"1.0.0","expected_subdir":"win-64","noarch":false,"deps":[],"source_sha256s":[]}}}"#,
    )
    .expect("write bad sd plan");
    let res_bad_sd = write_res_dir(
        "bad-sd",
        &format!(
            r#"{{"name":"r-foo","version":"1.0.0","subdir":"win-64","filename":"r-foo-1.0.0-h0_0.conda","sha256":"{good_sha}","status":"published","reproducibility_finding":null,"archive_path":"/tmp/r-foo-1.0.0-h0_0.conda"}}"#
        ),
    );
    let err_bad_sd = check_build_complete(
        &kf66_bad_sd_plan,
        &res_bad_sd,
        Some(&kf66_out_mf),
        None,
        None,
    )
    .expect_err("TF23: reconciled invalid subdir must fail");
    assert!(
        err_bad_sd
            .to_string()
            .contains("invalid reconciled build result"),
        "TF23 bad subdir err: {err_bad_sd}"
    );

    // Duplicate reconciled `rel` key across distinct result files (e.g. case-divergent `res.name`
    // pointing to the same `noarch/r-a-1.0.0-h0_0.conda`) must fail closed rather than overwriting.
    let kf66_dup_plan = tmp.path().join("kf66-dup-plan.json");
    fs::write(
        &kf66_dup_plan,
        r#"{"target_platform":"linux-64","noarch_build_platform":"linux-64","waves":[["r-a","R-a"]],"recipes":{"r-a":{"name":"r-a","version":"1.0.0","expected_subdir":"noarch","noarch":true,"deps":[],"source_sha256s":[]},"R-a":{"name":"R-a","version":"1.0.0","expected_subdir":"noarch","noarch":true,"deps":[],"source_sha256s":[]}}}"#,
    )
    .expect("write dup plan");
    let res_dup = tmp.path().join("kf66-res-dup");
    fs::create_dir_all(&res_dup).expect("mkdir res_dup");
    fs::write(
        res_dup.join("01-r-a.json"),
        format!(
            r#"{{"name":"r-a","version":"1.0.0","subdir":"noarch","filename":"r-a-1.0.0-h0_0.conda","sha256":"{good_sha}","status":"published","reproducibility_finding":null,"archive_path":"/tmp/r-a-1.0.0-h0_0.conda"}}"#
        ),
    )
    .expect("write r-a");
    fs::write(
        res_dup.join("02-R-a.json"),
        format!(
            r#"{{"name":"R-a","version":"1.0.0","subdir":"noarch","filename":"r-a-1.0.0-h0_0.conda","sha256":"{good_sha}","status":"published","reproducibility_finding":null,"archive_path":"/tmp/r-a-1.0.0-h0_0.conda"}}"#
        ),
    )
    .expect("write R-a");
    let err_dup_rel =
        check_build_complete(&kf66_dup_plan, &res_dup, Some(&kf66_out_mf), None, None)
            .expect_err("KF66: duplicate reconciled rel key must fail closed");
    assert!(
        err_dup_rel
            .to_string()
            .contains("duplicate reconciled build archive"),
        "KF66 dup rel err: {err_dup_rel}"
    );

    // TF23 / KF66: 4 fail-closed branches of `verify_manifests` reconciled loop (manifest.rs:364,379,385,391).
    let tf23_pkgs = tmp.path().join("tf23-pkgs");
    fs::create_dir_all(tf23_pkgs.join("noarch")).expect("mkdir tf23 pkgs");
    let tf23_arc_bytes = b"TF23_ARCHIVE";
    let tf23_arc_sha = sha256_bytes(tf23_arc_bytes);
    fs::write(
        tf23_pkgs.join("noarch/pkg-1.0.0-h0_0.conda"),
        tf23_arc_bytes,
    )
    .expect("write arc");
    let tf23_mf_nonempty = tmp.path().join("tf23-nonempty.sha256");
    fs::write(
        &tf23_mf_nonempty,
        format!("{tf23_arc_sha}  noarch/pkg-1.0.0-h0_0.conda\n"),
    )
    .expect("write nonempty mf");
    let tf23_nonempty_spec = format!(
        "{}:{}",
        sha256_file(&tf23_mf_nonempty).expect("sha"),
        tf23_mf_nonempty.display()
    );
    let tf23_empty_pkgs = tmp.path().join("tf23-empty-pkgs");
    fs::create_dir_all(&tf23_empty_pkgs).expect("mkdir empty pkgs");
    let tf23_mf_empty = tmp.path().join("tf23-empty.sha256");
    fs::write(&tf23_mf_empty, "").expect("write empty mf");
    let tf23_empty_spec = format!(
        "{}:{}",
        sha256_file(&tf23_mf_empty).expect("sha"),
        tf23_mf_empty.display()
    );
    let tf23_rec_mf = tmp.path().join("tf23-rec.sha256");
    fs::write(
        &tf23_rec_mf,
        format!("{tf23_arc_sha}  noarch/pkg-1.0.0-h0_0.conda\n"),
    )
    .expect("write rec mf");
    let tf23_rec_spec = format!(
        "{}:{}",
        sha256_file(&tf23_rec_mf).expect("sha"),
        tf23_rec_mf.display()
    );

    // Branch A (manifest.rs:364): entry also in new-build `--manifest`.
    let mut tf23_live = LiveChannelIndex::default();
    let mut tf23_noarch = BTreeMap::new();
    tf23_noarch.insert(
        "pkg-1.0.0-h0_0.conda".to_string(),
        LiveArchiveRecord {
            name: "pkg".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("v"),
            sha256: Some(tf23_arc_sha.clone()),
        },
    );
    tf23_live.files.insert("noarch".to_string(), tf23_noarch);
    let err_dup_mf = verify_manifests(
        &tf23_pkgs,
        std::slice::from_ref(&tf23_nonempty_spec),
        std::slice::from_ref(&tf23_rec_spec),
        None,
        false,
        None,
        Some(&tf23_live),
    )
    .expect_err("TF23: reconciled entry also in new-build --manifest must fail");
    assert!(
        err_dup_mf.to_string().contains("also appears in new-build"),
        "TF23 dup mf err: {err_dup_mf}"
    );

    // Branch B (manifest.rs:379): reconciled entry absent from live repodata.
    let empty_live = LiveChannelIndex::default();
    let err_abs_live = verify_manifests(
        &tf23_empty_pkgs,
        std::slice::from_ref(&tf23_empty_spec),
        std::slice::from_ref(&tf23_rec_spec),
        None,
        false,
        None,
        Some(&empty_live),
    )
    .expect_err("TF23: reconciled entry absent from live repodata must fail");
    assert!(
        err_abs_live
            .to_string()
            .contains("absent from live channel repodata"),
        "TF23 absent live err: {err_abs_live}"
    );

    // Branch C (manifest.rs:385): live repodata identity mismatch.
    let mut bad_id_live = LiveChannelIndex::default();
    let mut bad_id_noarch = BTreeMap::new();
    bad_id_noarch.insert(
        "pkg-1.0.0-h0_0.conda".to_string(),
        LiveArchiveRecord {
            name: "other-pkg".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("v"),
            sha256: Some(tf23_arc_sha.clone()),
        },
    );
    bad_id_live
        .files
        .insert("noarch".to_string(), bad_id_noarch);
    let err_id_live = verify_manifests(
        &tf23_empty_pkgs,
        std::slice::from_ref(&tf23_empty_spec),
        std::slice::from_ref(&tf23_rec_spec),
        None,
        false,
        None,
        Some(&bad_id_live),
    )
    .expect_err("TF23: live repodata identity mismatch must fail");
    assert!(
        err_id_live.to_string().contains("identity mismatch"),
        "TF23 id mismatch err: {err_id_live}"
    );

    // Branch D (manifest.rs:391): live record missing valid sha256.
    let mut no_sha_live = LiveChannelIndex::default();
    let mut no_sha_noarch = BTreeMap::new();
    no_sha_noarch.insert(
        "pkg-1.0.0-h0_0.conda".to_string(),
        LiveArchiveRecord {
            name: "pkg".to_string(),
            version: "1.0.0".to_string(),
            version_key: parse_conda_version("1.0.0").expect("v"),
            sha256: None,
        },
    );
    no_sha_live
        .files
        .insert("noarch".to_string(), no_sha_noarch);
    let err_no_sha = verify_manifests(
        &tf23_empty_pkgs,
        std::slice::from_ref(&tf23_empty_spec),
        std::slice::from_ref(&tf23_rec_spec),
        None,
        false,
        None,
        Some(&no_sha_live),
    )
    .expect_err("TF23: live repodata missing valid sha256 must fail");
    assert!(
        err_no_sha.to_string().contains("missing valid sha256"),
        "TF23 missing sha err: {err_no_sha}"
    );
}

/// `build-plan.json` of `prepare-recipes`: each recipe as `(name, wave, noarch, deps)`.
fn write_build_plan(path: &Path, platform: &str, recipes: &[(&str, usize, bool, &[&str])]) {
    let waves_len = recipes
        .iter()
        .map(|(_, wave, _, _)| *wave)
        .max()
        .unwrap_or(0);
    let mut waves = vec![Vec::new(); waves_len];
    let mut metas = serde_json::Map::new();
    for (name, wave, noarch, deps) in recipes {
        waves[wave - 1].push(name.to_string());
        metas.insert(
            name.to_string(),
            serde_json::json!({
                "name": name,
                "version": "1.0.0",
                "noarch": noarch,
                "expected_subdir": if *noarch { "noarch" } else { platform },
                "deps": deps,
                "source_sha256s": [],
            }),
        );
    }
    let plan = serde_json::json!({
        "target_platform": platform,
        "noarch_build_platform": "linux-64",
        "waves": waves,
        "recipes": metas,
    });
    fs::write(path, plan.to_string()).expect("write build plan");
}

/// A `built` result of the worker, as `verify-built-conda` writes it.
fn write_built_result(results_dir: &Path, name: &str, subdir: &str, archive: &Path) {
    fs::create_dir_all(results_dir).expect("mkdir results");
    let result = BuiltCondaResult {
        status: "built".to_string(),
        reproducibility_finding: None,
        name: name.to_string(),
        version: "1.0.0".to_string(),
        subdir: subdir.to_string(),
        filename: format!("{name}-1.0.0-h0_0.conda"),
        sha256: "0".repeat(64),
        archive_path: archive.display().to_string(),
    };
    fs::write(
        results_dir.join(format!("{name}.json")),
        serde_json::to_string(&result).expect("serialize result"),
    )
    .expect("write result");
}

fn failure(name: &str, subdir: &str, status: FailureStatus, because: &[&str]) -> RecipeFailure {
    RecipeFailure {
        name: name.to_string(),
        subdir: subdir.to_string(),
        status,
        because: because.iter().map(|s| s.to_string()).collect(),
    }
}

fn skipped_names(failures: &[RecipeFailure]) -> Vec<(&str, Vec<&str>)> {
    failures
        .iter()
        .map(|f| {
            (
                f.name.as_str(),
                f.because.iter().map(String::as_str).collect(),
            )
        })
        .collect()
}

#[test]
fn keep_going_skips_each_recipe_that_needs_a_failed_or_skipped_recipe() {
    let tmp = TempDir::new().expect("tempdir");
    let plan = tmp.path().join("build-plan.json");
    // Wave 1: a, b. Wave 2: c (a), d (b). Wave 3: e (d), f (c).
    write_build_plan(
        &plan,
        "linux-64",
        &[
            ("a", 1, true, &[]),
            ("b", 1, true, &[]),
            ("c", 2, true, &["a"]),
            ("d", 2, false, &["b", "r-base"]),
            ("e", 3, false, &["d"]),
            ("f", 3, true, &["c"]),
        ],
    );
    let results = tmp.path().join("results");
    let archive = tmp.path().join("x.conda");
    fs::write(&archive, b"x").expect("write archive");
    write_built_result(&results, "a", "noarch", &archive);

    assert!(
        skipped_recipes(&plan, 1, &results, None)
            .expect("wave 1")
            .is_empty()
    );
    // b ran and left no result: d is skipped, c is not.
    let wave2 = skipped_recipes(&plan, 2, &results, None).expect("wave 2");
    assert_eq!(skipped_names(&wave2), [("d", vec!["b"])]);
    assert_eq!(wave2[0].subdir, "linux-64");
    // c built. d was skipped, thus e is skipped too.
    write_built_result(&results, "c", "noarch", &archive);
    let wave3 = skipped_recipes(&plan, 3, &results, None).expect("wave 3");
    assert_eq!(skipped_names(&wave3), [("e", vec!["d"])]);
    write_built_result(&results, "f", "noarch", &archive);

    let failures_out = tmp.path().join("build-failures.json");
    let reconciled = tmp.path().join("manifest-reconciled.sha256");
    let err = check_build_complete(
        &plan,
        &results,
        Some(&reconciled),
        None,
        Some(&failures_out),
    )
    .expect_err("a failed recipe fails the build");
    let message = err.to_string();
    assert!(
        message.contains("3 of 6 planned recipe(s) did not complete (CF15)"),
        "{message}"
    );
    assert!(message.contains("failed  noarch/b"), "{message}");
    assert!(
        message.contains("skipped linux-64/d (needs b)"),
        "{message}"
    );
    assert!(
        message.contains("skipped linux-64/e (needs d)"),
        "{message}"
    );
    let written: Vec<RecipeFailure> =
        serde_json::from_str(&fs::read_to_string(&failures_out).expect("read failures"))
            .expect("parse failures");
    assert_eq!(
        written,
        [
            failure("b", "noarch", FailureStatus::Failed, &[]),
            failure("d", "linux-64", FailureStatus::Skipped, &["b"]),
            failure("e", "linux-64", FailureStatus::Skipped, &["d"]),
        ]
    );
    assert_eq!(
        fs::read_to_string(&reconciled).expect("the reconciled manifest is written"),
        ""
    );

    // The same results with each recipe built: an empty list, and success.
    for (name, subdir) in [("b", "noarch"), ("d", "linux-64"), ("e", "linux-64")] {
        write_built_result(&results, name, subdir, &archive);
    }
    check_build_complete(&plan, &results, None, None, Some(&failures_out))
        .expect("each planned recipe completed");
    assert_eq!(
        fs::read_to_string(&failures_out).expect("read failures"),
        "[]\n"
    );
}

#[test]
fn keep_going_skips_each_recipe_that_needs_a_failed_noarch_recipe_of_the_noarch_owner() {
    let tmp = TempDir::new().expect("tempdir");
    let plan = tmp.path().join("build-plan.json");
    write_build_plan(
        &plan,
        "linux-aarch64",
        &[
            ("x", 1, false, &["n-noarch"]),
            ("y", 1, false, &["k-arch"]),
            ("z", 2, false, &["x"]),
        ],
    );
    let upstream = tmp.path().join("upstream.json");
    fs::write(
        &upstream,
        serde_json::to_string(&[
            failure("k-arch", "linux-64", FailureStatus::Failed, &[]),
            failure("n-noarch", "noarch", FailureStatus::Skipped, &["k-arch"]),
        ])
        .expect("serialize upstream"),
    )
    .expect("write upstream");
    let results = tmp.path().join("results");
    fs::create_dir_all(&results).expect("mkdir results");

    // The linux-64 build of k-arch blocks nothing here: y builds its own linux-aarch64 k-arch.
    let wave1 = skipped_recipes(&plan, 1, &results, Some(&upstream)).expect("wave 1");
    assert_eq!(skipped_names(&wave1), [("x", vec!["n-noarch"])]);
    let archive = tmp.path().join("y.conda");
    fs::write(&archive, b"y").expect("write archive");
    write_built_result(&results, "y", "linux-aarch64", &archive);
    let wave2 = skipped_recipes(&plan, 2, &results, Some(&upstream)).expect("wave 2");
    assert_eq!(skipped_names(&wave2), [("z", vec!["x"])]);

    let failures_out = tmp.path().join("build-failures.json");
    let err = check_build_complete(&plan, &results, None, Some(&upstream), Some(&failures_out))
        .expect_err("a skipped recipe fails the build");
    assert!(
        err.to_string()
            .contains("skipped linux-aarch64/x (needs n-noarch)"),
        "{err}"
    );

    fs::write(
        &upstream,
        r#"[{"name":"n","subdir":"noarch","status":"failed","because":[],"x":1}]"#,
    )
    .expect("write upstream");
    let err = skipped_recipes(&plan, 1, &results, Some(&upstream))
        .expect_err("an unknown field is refused");
    assert!(
        err.to_string().contains("invalid upstream build failures"),
        "{err}"
    );
    let err = skipped_recipes(&plan, 3, &results, None).expect_err("wave out of range");
    assert!(
        err.to_string().contains("wave index 3 out of range"),
        "{err}"
    );
}

#[test]
fn collect_wave_collects_each_recipe_that_has_a_build_result() {
    let tmp = TempDir::new().expect("tempdir");
    let plan = tmp.path().join("build-plan.json");
    write_build_plan(
        &plan,
        "linux-64",
        &[("a", 1, false, &[]), ("b", 1, false, &[])],
    );
    let results = tmp.path().join("results");
    let archive = tmp.path().join("a-1.0.0-h0_0.conda");
    fs::write(&archive, b"a").expect("write archive");
    write_built_result(&results, "a", "linux-64", &archive);
    let out = tmp.path().join("out");
    let intra = tmp.path().join("intra");
    collect_wave(
        &plan,
        1,
        &results,
        &out,
        &intra,
        &tmp.path().join("repro.json"),
    )
    .expect("a recipe without a build result is not collected");
    assert!(out.join("linux-64/a-1.0.0-h0_0.conda").is_file());
    assert!(intra.join("linux-64/a-1.0.0-h0_0.conda").is_file());
    assert_eq!(
        fs::read_dir(out.join("linux-64"))
            .expect("read out")
            .count(),
        1
    );
}

/// `r-top` (compiled) needs `r-mid` (noarch), and `r-mid` needs `r-base-pkg` (compiled). The
/// arm64 build stages no noarch recipe, thus only the plan sees the edge between the two.
fn write_compiled_noarch_compiled_chain(recipes: &Path) {
    write_recipe(
        recipes,
        "r-base-pkg",
        "package:\n  name: r-base-pkg\n  version: \"1.0.0\"\nbuild:\n  number: 0\n",
    );
    write_recipe(
        recipes,
        "r-mid",
        "package:\n  name: r-mid\n  version: \"1.0.0\"\nbuild:\n  noarch: generic\nrequirements:\n  run:\n  - r-base-pkg\n",
    );
    write_recipe(
        recipes,
        "r-top",
        "package:\n  name: r-top\n  version: \"1.0.0\"\nbuild:\n  number: 0\nrequirements:\n  host:\n  - r-mid\n",
    );
}

/// The waves of the arm64 build of `recipes` against `chan`, and the path of its build plan.
async fn arm64_waves(tmp: &Path, recipes: &Path, chan: &Path) -> (Vec<Vec<String>>, PathBuf) {
    let plan_out = staged_plan(tmp, recipes, chan).await;
    let build_plan = tmp.join("build-plan.json");
    prepare_recipes_with_r_source_cache(
        &plan_out.join("recipes-linux-aarch64"),
        &tmp.join("cache"),
        &tmp.join("staged"),
        &build_plan,
        None,
        "linux-aarch64",
        "linux-64",
    )
    .await
    .expect("prepare-recipes");
    let doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&build_plan).expect("read build plan"))
            .expect("build plan JSON");
    let waves = serde_json::from_value(doc["waves"].clone()).expect("waves");
    (waves, build_plan)
}

#[tokio::test]
async fn build_order_goes_through_a_noarch_recipe_that_the_target_does_not_build() {
    let expected = vec![vec!["r-base-pkg".to_string()], vec!["r-top".to_string()]];

    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    write_compiled_noarch_compiled_chain(&recipes);
    let chan = tmp.path().join("chan");
    fs::create_dir_all(&chan).expect("mkdir");
    let (waves, build_plan) = arm64_waves(tmp.path(), &recipes, &chan).await;
    assert_eq!(
        waves, expected,
        "the noarch recipe is absent from the channel"
    );

    let results = tmp.path().join("results");
    fs::create_dir_all(&results).expect("mkdir results");
    assert_eq!(
        skipped_recipes(&build_plan, 2, &results, None).expect("skipped"),
        vec![failure(
            "r-top",
            "linux-aarch64",
            FailureStatus::Skipped,
            &["r-base-pkg"]
        )],
        "r-top cannot install r-mid when r-base-pkg failed"
    );

    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    write_compiled_noarch_compiled_chain(&recipes);
    let chan = tmp.path().join("chan");
    write_repodata(
        &chan,
        "noarch",
        &[("r-mid-1.0.0-h0_0.conda", "r-mid", "1.0.0", None)],
    );
    write_repodata(&chan, "linux-64", &[]);
    write_repodata(&chan, "linux-aarch64", &[]);
    let (waves, _) = arm64_waves(tmp.path(), &recipes, &chan).await;
    assert_eq!(waves, expected, "the noarch recipe is live in the channel");
}

fn runtime_lock(records: &[(&str, bool)]) -> String {
    let mut env = String::new();
    let mut packages = String::new();
    for (url, has_sha256) in records {
        env.push_str(&format!("      - conda: {url}\n"));
        packages.push_str(&format!("- conda: {url}\n"));
        if *has_sha256 {
            packages.push_str(&format!("  sha256: {}\n", "a".repeat(64)));
        }
    }
    format!(
        "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:\n{env}packages:\n{packages}"
    )
}

/// Spec: "A Python package of the channel that needs wheels".
#[test]
fn the_package_gate_gets_the_wheels_that_a_built_package_names() {
    let tmp = TempDir::new().expect("tempdir");
    let lock = tmp.path().join("pixi.lock");
    let forge = "https://conda.anaconda.org/conda-forge/linux-64/numpy-2.5.5-py312_1.conda";
    let pypi = "https://files.pythonhosted.org/packages";
    let sha = "a".repeat(64);
    let files = [
        ("scvi-tools", "1.5.3", "scvi_tools-1.5.3-py3-none-any.whl"),
        (
            "torch",
            "2.15.0+cpu",
            "torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl",
        ),
        (
            "cell2location",
            "0.1.5",
            "cell2location-0.1.5-py3-none-any.whl",
        ),
        ("seaborn", "0.13.2", "seaborn-0.13.2-py3-none-any.whl"),
        ("matplotlib", "3.11.2", "matplotlib-3.11.2-py3-none-any.whl"),
        ("latex", "1.0.2", "latex-1.0.2-py3-none-any.whl"),
    ];
    let ours = "https://packages.inflexa.dev/linux-64/sorted_nearest-0.0.42-py312_0.conda";
    let mut env = format!("      - conda: {forge}\n      - conda: {ours}\n");
    let mut packages = format!(
        "- conda: {forge}\n  sha256: {sha}\n  purls:\n  - pkg:pypi/numpy\n- conda: {ours}\n  sha256: {sha}\n  purls:\n  - pkg:pypi/sorted-nearest\n"
    );
    for (name, version, file) in files {
        env.push_str(&format!("      - pypi: {pypi}/{file}\n"));
        packages.push_str(&format!(
            "- pypi: {pypi}/{file}\n  name: {name}\n  version: {version}\n  sha256: {sha}\n"
        ));
        if name == "scvi-tools" {
            packages.push_str(
                "  requires_dist:\n  - torch>=2\n  - NumPy>=1.21\n  - sorted_nearest\n  - cell2location\n  - absent ; extra == 'dev'\n  - seaborn ; extra == 'plot'\n",
            );
        }
        if name == "matplotlib" {
            packages.push_str("  requires_dist:\n  - latex ; extra == 'tex'\n");
        }
        if name == "torch" {
            packages.push_str("  index: https://download.pytorch.org/whl/cpu\n  requires_dist:\n  - scvi-tools\n  - matplotlib[tex]\n");
        }
    }
    fs::write(
        &lock,
        format!(
            "version: 7\nplatforms:\n- name: linux-64\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:\n{env}packages:\n{packages}"
        ),
    )
    .expect("write lock");

    let gate = |name: &str, constrains: &[&str]| {
        let channel = tmp.path().join(name);
        for subdir in ["noarch", "linux-64"] {
            let mut records = serde_json::Map::new();
            if subdir == "linux-64" {
                records.insert(
                    format!("{name}-0.1.5-0.conda"),
                    serde_json::json!({
                        "name": name, "version": "0.1.5", "build": "0", "build_number": 0,
                        "subdir": subdir, "depends": [], "constrains": constrains,
                    }),
                );
            }
            let dir = channel.join(subdir);
            fs::create_dir_all(&dir).expect("mkdir");
            let doc = serde_json::json!({
                "info": { "subdir": subdir }, "packages": {}, "packages.conda": records,
            });
            fs::write(dir.join("repodata.json"), doc.to_string()).expect("repodata");
        }
        gate_requirements(&lock, "linux-64", &channel).expect("gate requirements")
    };
    assert_eq!(
        gate("cell2location", &["scvi_tools >=1.3.0", "torch >=1.9.0"]),
        "\"numpy\" = \"*\"\n\"sorted_nearest\" = \"*\"\n\n[pypi-dependencies]\n\"latex\" = \"==1.0.2\"\n\"matplotlib\" = \"==3.11.2\"\n\"scvi-tools\" = \"==1.5.3\"\n\"torch\" = { version = \"==2.15.0+cpu\", index = \"https://download.pytorch.org/whl/cpu\" }\n\n[pypi-options]\nno-build = true\n"
    );
    assert_eq!(gate("r-demo", &["__glibc >=2.17", "numpy >=2"]), "");
}

/// Spec: "A wheel with a local version".
#[tokio::test]
async fn fetch_cache_takes_a_wheel_with_an_encoded_local_version() {
    let tmp = TempDir::new().expect("tempdir");
    let sha = sha256_bytes(b"wheel");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(cache.join("pypi")).expect("mkdir");
    fs::write(cache.join(format!("pypi/{sha}.whl")), b"wheel").expect("write wheel");
    let lock = tmp.path().join("pixi.lock");
    let fetch = async |file: &str| {
        let url = format!("https://download-r2.pytorch.org/whl/cpu/{file}");
        fs::write(
            &lock,
            format!(
                "version: 7\nplatforms:\n- name: linux-64\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:\n      - pypi: {url}\npackages:\n- pypi: {url}\n  name: torch\n  version: 2.15.0+cpu\n  sha256: {sha}\n"
            ),
        )
        .expect("write lock");
        fetch_locked_archives(
            &lock,
            &cache,
            &tmp.path().join("run"),
            &["default".to_string()],
            "linux-64",
            &[],
            &[],
            &[],
        )
        .await
    };
    let (_, wheels) = fetch("torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl")
        .await
        .expect("the CPU wheel of torch");
    assert_eq!(wheels, 1);
    let err = fetch("torch-2.15.0%2Fcpu-cp312-cp312-manylinux_2_28_x86_64.whl")
        .await
        .expect_err("an encoded slash");
    assert!(
        err.to_string().contains("invalid archive filename"),
        "{err}"
    );
}

/// Spec: "The recipe of a Python package".
#[test]
fn each_python_recipe_has_one_pypi_archive_and_agrees_with_the_lock() {
    let recipes = load_recipes(&repo_root().join("python-recipes")).expect("python recipes");
    assert!(!recipes.is_empty());
    let lock =
        inflexa_pkg::lockfile::read_lockfile(&repo_root().join("pixi.lock")).expect("pixi.lock");
    let wheels = [
        rattler_conda_types::Subdir::Linux64,
        rattler_conda_types::Subdir::LinuxAarch64,
    ]
    .map(|platform| {
        let records = inflexa_pkg::lockfile::require_env_records(&lock, "default", platform)
            .expect("records of default");
        let wheels: BTreeMap<String, String> = records
            .pypi
            .iter()
            .map(|package| {
                let version = package.version().expect("version");
                (package.name().to_string(), version.to_string())
            })
            .collect();
        (platform, wheels)
    });
    for (name, recipe) in &recipes {
        assert!(
            !recipe.noarch,
            "{name}: an installer writes the programs of noarch: python"
        );
        let file = recipe.dir.as_ref().expect("dir").join("recipe.yaml");
        let text = fs::read_to_string(file).expect("recipe");
        let doc: yaml_serde::Value = yaml_serde::from_str(&text).expect("YAML");
        let len = |list: &yaml_serde::Value| list.as_sequence().map_or(0, Vec::len);
        let source = &doc["source"][0];
        assert_eq!((len(&doc["source"]), len(&source["url"])), (1, 1), "{name}");
        let url = source["url"][0].as_str().expect("URL");
        assert!(
            url.starts_with("https://files.pythonhosted.org/packages/")
                && url.ends_with(&format!("-{}.tar.gz", recipe.version)),
            "{name}: {url}"
        );
        assert_eq!(source["sha256"].as_str().map(str::len), Some(64), "{name}");
        assert!(
            len(&doc["about"]["license_file"]) > 0,
            "{name}: the package has no license text"
        );
        for constraint in doc["requirements"]["run_constraints"]
            .as_sequence()
            .into_iter()
            .flatten()
        {
            let constraint = constraint.as_str().expect("constraint");
            let (wheel, bound) = constraint.split_once(' ').unwrap_or((constraint, "*"));
            let bound = rattler_conda_types::VersionSpec::from_str(
                bound,
                rattler_conda_types::ParseStrictness::Strict,
            )
            .expect("bound");
            for (platform, wheels) in &wheels {
                let version = wheels.get(wheel).unwrap_or_else(|| {
                    panic!("{name}: `default` has no wheel of {wheel} on {platform}")
                });
                assert!(
                    bound.matches(&version.parse().expect("version")),
                    "{name}: `default` has {wheel} {version} on {platform}, not {constraint}"
                );
            }
        }
    }
}

#[test]
fn lock_channel_holds_the_conda_forge_records_of_the_runtime_only() {
    let tmp = TempDir::new().expect("tempdir");
    let read = |out: &Path, subdir: &str| -> serde_json::Value {
        serde_json::from_str(
            &fs::read_to_string(out.join(subdir).join("repodata.json")).expect("read repodata"),
        )
        .expect("repodata JSON")
    };

    let lock_text = fs::read_to_string(repo_root().join("pixi.lock")).expect("read pixi.lock");
    for platform in ["linux-64", "linux-aarch64"] {
        let out = tmp.path().join(platform);
        let runtime = write_lock_channel(&repo_root().join("pixi.lock"), platform, &out)
            .expect("lock channel");
        let doc = read(&out, platform);
        assert_eq!(
            doc["info"]["base_url"],
            format!("https://conda.anaconda.org/conda-forge/{platform}/")
        );
        let records = doc["packages.conda"].as_object().expect("records");
        let count = |doc: &serde_json::Value| {
            ["packages", "packages.conda"]
                .iter()
                .map(|section| doc[*section].as_object().expect("section").len())
                .sum::<usize>()
        };
        assert_eq!(runtime.len(), count(&doc) + count(&read(&out, "noarch")));
        let r_base: Vec<_> = records
            .iter()
            .filter(|(_, record)| record["name"] == "r-base")
            .collect();
        let [(file, record)] = r_base.as_slice() else {
            panic!("the runtime holds one r-base: {r_base:?}");
        };
        let sha256 = record["sha256"].as_str().expect("sha256");
        assert!(
            lock_text.contains(&format!(
                "- conda: https://conda.anaconda.org/conda-forge/{platform}/{file}\n  sha256: {sha256}\n"
            )),
            "{file} has the sha256 of the lock"
        );
    }

    let own = tmp.path().join("own.lock");
    fs::write(
        &own,
        runtime_lock(&[
            (
                "https://conda.anaconda.org/conda-forge/linux-64/zlib-1.3.2-h0_0.conda",
                true,
            ),
            (
                "https://packages.inflexa.dev/linux-64/r-foo-1.0.0-h0_0.conda",
                true,
            ),
        ]),
    )
    .expect("write lock");
    let runtime = write_lock_channel(&own, "linux-64", &tmp.path().join("own")).expect("own");
    let names: Vec<&str> = runtime
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    assert_eq!(names, ["zlib"]);

    for (label, record) in [
        (
            "other channel",
            (
                "https://conda.anaconda.org/bioconda/linux-64/samtools-1.0-h0_0.conda",
                true,
            ),
        ),
        (
            "other platform",
            (
                "https://conda.anaconda.org/conda-forge/linux-aarch64/zlib-1.3.2-h0_0.conda",
                true,
            ),
        ),
        (
            "no sha256",
            (
                "https://conda.anaconda.org/conda-forge/linux-64/zlib-1.3.2-h0_0.conda",
                false,
            ),
        ),
    ] {
        let bad = tmp.path().join("bad.lock");
        fs::write(&bad, runtime_lock(&[record])).expect("write lock");
        let err = write_lock_channel(&bad, "linux-64", &tmp.path().join("bad")).expect_err(label);
        assert!(
            err.to_string()
                .contains("not a conda-forge archive of linux-64 with a sha256"),
            "{label}: {err}"
        );
    }
    let err = write_lock_channel(&own, "linux-aarch64", &tmp.path().join("none"))
        .expect_err("platform without packages");
    assert!(
        err.to_string()
            .contains("platform `linux-aarch64` of environment `default` is absent"),
        "{err}"
    );
}

#[test]
fn find_built_conda_ignores_the_source_cache_and_the_work_directories() {
    let tmp = TempDir::new().expect("tempdir");
    let out = tmp.path().join("out");
    // A git source can have a directory `.conda`.
    fs::create_dir_all(out.join("src_cache/git/checkouts/abc/.conda")).expect("mkdir source");
    fs::create_dir_all(out.join("bld/rattler-build_r-foo/work")).expect("mkdir work");
    fs::write(
        out.join("bld/rattler-build_r-foo/work/fixture-1.0-h0_0.conda"),
        b"fixture",
    )
    .expect("write fixture");
    fs::create_dir_all(out.join("noarch")).expect("mkdir noarch");
    let archive = out.join("noarch/r-foo-1.0.0-h0_0.conda");
    fs::write(&archive, b"archive").expect("write archive");
    let (_, file) = find_built_conda(&out, "r-foo", "1.0.0", "noarch").expect("one archive");
    assert_eq!(file, "r-foo-1.0.0-h0_0.conda");

    fs::create_dir_all(out.join("linux-64")).expect("mkdir linux-64");
    fs::write(out.join("linux-64/r-foo-1.0.0-h0_0.conda"), b"second").expect("write second");
    let err = find_built_conda(&out, "r-foo", "1.0.0", "noarch").expect_err("two archives");
    assert!(err.to_string().contains("must emit exactly 1"), "{err}");
}

#[test]
fn output_key_changes_with_each_input_and_is_the_same_before_and_after_the_build() {
    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    write_recipe(&recipes, "r-foo", "package:\n  name: r-foo\n");
    let patch = recipes.join("r-foo/fix.patch");
    fs::write(&patch, "patch 1").expect("write patch");
    let scripts = [tmp.path().join("build.sh"), tmp.path().join("common.sh")];
    for script in &scripts {
        fs::write(script, "flags 1").expect("write script");
    }
    let jobs = std::cell::Cell::new(4);
    let render = |build_sha: &str, host_sha: &str| {
        serde_json::json!({
            "recipe": { "package": { "name": "r-foo", "version": "1.0.0" } },
            "finalized_dependencies": {
                "build": { "specs": [], "resolved": [{ "name": "make", "sha256": build_sha }] },
                "host": { "specs": [], "resolved": [
                    { "name": "zlib", "sha256": host_sha },
                    { "name": "r-base", "sha256": "bb" },
                ] },
                "run": { "depends": [] },
            },
        })
    };
    let rendered = tmp.path().join("rendered");
    let key = |text: String, image: &str, target: &str| {
        fs::write(&rendered, text).expect("write render");
        let inputs = BuildInputs {
            image,
            target_platform: target,
            noarch_build_platform: "linux-64",
            jobs: jobs.get(),
            build_scripts: &scripts,
        };
        output_keys(&rendered, &recipes, &inputs).map(|keys| {
            assert_eq!(keys.len(), 1);
            assert_eq!(keys[0].0, "r-foo");
            keys[0].1.clone()
        })
    };
    let image = "provisioner@sha256:01";
    let wave = |build: &str, host: &str| serde_json::json!([render(build, host)]).to_string();
    let base = key(wave("aa", "cc"), image, "linux-64").expect("key");

    let in_archive = yaml_serde::to_string(&render("aa", "cc")).expect("YAML");
    assert_eq!(
        key(in_archive, image, "linux-64").expect("archive key"),
        base
    );

    let mut keys = BTreeSet::from([base.clone()]);
    let mut differs = |label: &str, other: String| {
        assert!(
            keys.insert(other),
            "the key does not change with the {label}"
        );
    };
    differs(
        "build package",
        key(wave("ab", "cc"), image, "linux-64").expect("key"),
    );
    differs(
        "host package",
        key(wave("aa", "cd"), image, "linux-64").expect("key"),
    );
    differs(
        "image",
        key(wave("aa", "cc"), "provisioner@sha256:02", "linux-64").expect("key"),
    );
    differs(
        "platform",
        key(wave("aa", "cc"), image, "linux-aarch64").expect("key"),
    );
    fs::write(&patch, "patch 2").expect("write patch");
    differs(
        "patch",
        key(wave("aa", "cc"), image, "linux-64").expect("key"),
    );
    for script in &scripts {
        fs::write(script, "flags 2").expect("write script");
        differs(
            "build script",
            key(wave("aa", "cc"), image, "linux-64").expect("key"),
        );
    }
    jobs.set(2);
    differs(
        "jobs",
        key(wave("aa", "cc"), image, "linux-64").expect("key"),
    );

    let err = key(wave("aa", "cc"), "provisioner:latest", "linux-64").expect_err("tag");
    assert!(err.to_string().contains("image with a digest"), "{err}");
    let no_sha = wave("aa", "cc").replace(r#""sha256":"cc""#, r#""size":1"#);
    let err = key(no_sha, image, "linux-64").expect_err("no sha256");
    assert!(err.to_string().contains("zlib has no sha256"), "{err}");
}

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Write the unpacked form of `r-demo` 1.0.0 with the empty file `path`. `paths.json` names `listed`.
fn write_built_package(dir: &Path, package: &str, path: &str, listed: &str, rendered: &str) {
    let write = |name: &str, content: &str| {
        let file = dir.join(name);
        fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
        fs::write(file, content).expect("write");
    };
    write(path, "");
    write(
        "info/index.json",
        &format!(
            r#"{{"name":"{package}","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"linux-64","depends":[]}}"#
        ),
    );
    write(
        "info/paths.json",
        &serde_json::json!({
            "paths_version": 1,
            "paths": [{
                "_path": listed,
                "path_type": "hardlink",
                "sha256": EMPTY_SHA256,
                "size_in_bytes": 0,
            }],
        })
        .to_string(),
    );
    write("info/recipe/rendered_recipe.yaml", rendered);
}

/// Spec: "A built package that runs code at the user is refused".
#[tokio::test]
async fn a_built_package_that_runs_code_at_the_user_is_refused() {
    let rendered = |package: &str| {
        format!("recipe:\n  package:\n    name: {package}\n    version: \"1.0.0\"\n")
    };
    let tmp = TempDir::new().expect("temp dir");
    let archive = tmp.path().join("r-demo-1.0.0-h0_0.conda");
    fs::write(&archive, b"DEMO").expect("archive");
    let verify = async |dir: &Path, package: &str, subdir: &str| {
        verify_built_conda(
            &archive,
            dir,
            package,
            "1.0.0",
            subdir,
            subdir == "noarch",
            None,
            None,
        )
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
    };
    let (r, native) = ("r-demo", "demo");
    let sitecustomize =
        "lib/python3.12/site-packages/sitecustomize.cpython-312-x86_64-linux-gnu.so";
    let mut rows = vec![
        (r, "lib/R/library/Demo/R/demo.rdb", true),
        (r, "./lib/R/library/demo/libs/demo.so", true),
        (r, "lib/R/library/demo/etc/conda/activate.d/demo.sh", true),
        (r, "lib/R/library/demo", false),
        (r, "lib/libdemo.so", false),
        (r, "lib/r-demo/libdemo.so", false),
        (r, "include/demo.h", false),
        (r, "bin/demo", false),
        (r, "share/r-demo/demo.txt", false),
        (native, "lib/libdemo.so", true),
        (native, "lib/demo/libdemo.so.1.2", true),
        (native, "include/demo.h", true),
        (native, "bin/demo-post-link.sh", true),
        (native, "share/demo/activate.d/demo.sh", true),
        (native, "lib/R/library/demo/R/demo.rdb", false),
        (native, "lib/other/libdemo.so", false),
        (native, "include/other/demo.h", false),
        (native, "share/other/demo.txt", false),
        (native, "bin/.demo-post-link.sh", false),
        (native, "lib/python3.12/site-packages/other/core.py", true),
        (
            native,
            "lib/python3.12/site-packages/demo.cpython-312-x86_64-linux-gnu.so",
            true,
        ),
        (native, "lib/python3.12/site-packages/demo.py", true),
        (
            native,
            "lib/python3.12/site-packages/demo-1.0.0.dist-info/METADATA",
            true,
        ),
        (native, "lib/python3.12/os.py", false),
        (native, "lib/python3.12/lib-dynload/demo.so", false),
        (native, "lib/python3.13/site-packages/demo/core.py", false),
    ];
    for path in [
        "etc/conda/activate.d/demo.sh",
        "./etc/conda/activate.d/demo.sh",
        "ETC/conda/activate.d/demo.sh",
        "etc/conda/env_vars.d/demo.json",
        "bin/.r-demo-post-link.sh",
        "./bin/.r-demo-pre-unlink.sh",
        "bin/.r-demo-post-unlink.sh",
        "Scripts/.r-demo-post-link.bat",
        "python-scripts/.r-demo-post-link.sh",
        "Menu/demo.json",
        "share/bash-completion/completions/demo",
        "share/fish/vendor_completions.d/demo.fish",
        "lib/R/etc/Rprofile.site",
        "lib/R/library/base/R/Rprofile",
        "lib/python3.12/site-packages/demo.pth",
        sitecustomize,
        "bin/pyvenv.cfg",
        "lib/python3.12/site-packages/usercustomize.py",
        "lib/python3.12/site-packages/sitecustomize/__init__.py",
        "lib/demo.so.pth",
    ] {
        rows.extend([(r, path, false), (native, path, false)]);
    }
    for (index, (package, path, permitted)) in rows.into_iter().enumerate() {
        let dir = tmp.path().join(index.to_string());
        write_built_package(&dir, package, path, path, &rendered(package));
        match verify(&dir, package, "linux-64").await {
            Ok(()) => assert!(permitted, "{package}: {path} passes"),
            Err(err) => {
                assert!(!permitted, "{package}: {path}: {err}");
                assert!(err.contains(path) && err.contains("at the user"), "{err}");
            }
        }
    }

    let listed = "lib/R/library/demo/DESCRIPTION";
    let linked = tmp.path().join("linked");
    write_built_package(&linked, r, listed, listed, &rendered(r));
    fs::create_dir(linked.join("etc")).expect("mkdir etc");
    std::os::unix::fs::symlink("../share/r-demo", linked.join("etc/conda")).expect("link");
    let err = verify(&linked, r, "linux-64")
        .await
        .expect_err("a file without an entry");
    assert!(
        err.contains("etc/conda") && err.contains("`info/paths.json` does not name"),
        "{err}"
    );

    let module = "lib/python3.12/site-packages/other/core.py";
    let links = tmp.path().join("links");
    write_built_package(&links, native, "lib/demo/data", module, &rendered(native));
    fs::create_dir_all(links.join(module).parent().expect("parent")).expect("mkdir");
    std::os::unix::fs::symlink("../../../demo/data", links.join(module)).expect("link");
    let paths = links.join("info/paths.json");
    let json = fs::read_to_string(&paths).expect("paths.json");
    fs::write(&paths, json.replace("hardlink", "softlink")).expect("paths.json");
    let err = verify(&links, native, "linux-64")
        .await
        .expect_err("a link in site-packages");
    assert!(err.contains("is a link in a directory"), "{err}");

    for (kind, permitted) in [("generic", true), ("python", false)] {
        let dir = tmp.path().join(kind);
        write_built_package(&dir, r, listed, listed, &rendered(r));
        fs::write(
            dir.join("info/index.json"),
            format!(
                r#"{{"name":"r-demo","version":"1.0.0","build":"h0_0","build_number":0,"subdir":"noarch","noarch":"{kind}","depends":[]}}"#
            ),
        )
        .expect("index.json");
        match verify(&dir, r, "noarch").await {
            Ok(()) => assert!(permitted, "noarch: {kind} passes"),
            Err(err) => {
                assert!(!permitted, "noarch: {kind}: {err}");
                assert!(err.contains("`noarch: python`"), "{err}");
            }
        }
    }
}

/// Spec: "A build that used a package of another channel is refused".
#[test]
fn a_built_environment_obeys_the_channels_of_the_build() {
    let order = BuildOrder {
        waves: vec![vec!["r-demo".to_string()]],
        needs: BTreeMap::from([("r-demo".to_string(), BTreeSet::from(["r-live".to_string()]))]),
    };
    let runtime = [RuntimePackage {
        name: "openssl".to_string(),
        version: "3.6.5".to_string(),
        build: "h0_0".to_string(),
    }];
    let channels = BuildChannels::new(
        vec![
            "file:///intra-channel".to_string(),
            "https://ours.dev/".to_string(),
        ],
        "file:///lock-channel".to_string(),
        &order,
        &runtime,
    );
    assert_eq!(
        channels.in_order(),
        [
            "file:///intra-channel",
            "https://ours.dev",
            "file:///lock-channel",
            "conda-forge"
        ]
    );

    let tmp = TempDir::new().expect("temp dir");
    let forge = "https://conda.anaconda.org/conda-forge/";
    let write = |dir: &Path, package: &str, environments: &serde_json::Value| {
        let path = "lib/R/library/demo/DESCRIPTION";
        let rendered = serde_json::json!({
            "recipe": { "package": { "name": package, "version": "1.0.0" } },
            "finalized_dependencies": environments,
        });
        let yaml = yaml_serde::to_string(&rendered).expect("YAML");
        write_built_package(dir, package, path, path, &yaml);
    };
    for (index, (environment, name, channel, permitted)) in [
        ("host", "openssl", "file:///lock-channel/", true),
        ("host", "openssl", forge, false),
        ("build", "openssl", forge, false),
        ("host", "r-live", "https://ours.dev/", true),
        ("host", "r-live", "file:///intra-channel/", true),
        ("host", "r-live", forge, false),
        ("host", "r-live", "file:///lock-channel/", false),
        ("build", "make", forge, true),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tmp.path().join(index.to_string());
        let url = format!("{channel}linux-64/{name}-1-0.conda");
        let r_base = serde_json::json!({ "name": "r-base", "channel": forge });
        let mut environments = serde_json::json!({
            "build": { "specs": [], "resolved": [] },
            "host": { "specs": [], "resolved": [r_base] },
            "run": { "depends": [] },
        });
        environments[environment]["resolved"]
            .as_array_mut()
            .expect("array")
            .push(serde_json::json!(
                { "name": name, "channel": channel, "url": url, "sha256": "aa" }
            ));
        write(&dir, "r-demo", &environments);
        match check_built_environments(&dir, "r-demo", &channels) {
            Ok(()) => assert!(permitted, "{environment} {name} {channel} passes"),
            Err(err) => {
                let err = err.to_string();
                assert!(!permitted, "{environment} {name} {channel}: {err}");
                assert!(err.contains(&url), "{err}");
            }
        }
    }

    let make = serde_json::json!([{ "name": "make", "channel": forge }]);
    for (index, (package, environments, permitted)) in [
        ("r-demo", serde_json::json!({}), false),
        (
            "r-demo",
            serde_json::json!({ "build": { "resolved": make }, "host": null }),
            false,
        ),
        (
            "r-demo",
            serde_json::json!({ "host": { "resolved": make } }),
            false,
        ),
        (
            "demo",
            serde_json::json!({ "build": null, "host": null }),
            true,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tmp.path().join(format!("no-host-{index}"));
        write(&dir, package, &environments);
        match check_built_environments(&dir, package, &channels) {
            Ok(()) => assert!(permitted, "{package} {environments} passes"),
            Err(err) => {
                let err = err.to_string();
                assert!(!permitted, "{package} {environments}: {err}");
                assert!(
                    err.contains("records no host environment with r-base"),
                    "{err}"
                );
            }
        }
    }
}

/// Spec: "The pre-check reports a recipe that gives no output".
#[tokio::test]
async fn the_precheck_reports_a_recipe_without_an_output() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().expect("tempdir");
    let recipes = tmp.path().join("recipes");
    write_recipe(
        &recipes,
        "r-foo",
        "package:\n  name: r-foo\n  version: 1.0.0\nbuild:\n  number: 0\n",
    );
    let chan = tmp.path().join("chan");
    fs::create_dir_all(&chan).expect("mkdir");
    let plan_dir = staged_plan(tmp.path(), &recipes, &chan).await;
    let url = "https://conda.anaconda.org/conda-forge/noarch/tzdata-2026a-h0_0.conda";
    let lock = tmp.path().join("pixi.lock");
    let one = runtime_lock(&[(url, true)]);
    let both = one.replacen(
        "packages:\n- conda",
        &format!("      linux-aarch64:\n      - conda: {url}\npackages:\n- conda"),
        1,
    );
    fs::write(&lock, both).expect("write lock");
    let stub = tmp.path().join("rattler-build");
    fs::write(&stub, "#!/bin/sh\necho '[]'\n").expect("write stub");
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod");

    let failures = precheck(&PrecheckOptions {
        plan_dir,
        lock,
        live_channel: None,
        rattler_build: stub,
        work_dir: tmp.path().join("work"),
    })
    .expect("precheck");
    let got: Vec<_> = failures
        .iter()
        .map(|failure| {
            (
                failure.platform.as_str(),
                failure.recipe.as_str(),
                failure.stage,
                failure.message.as_str(),
            )
        })
        .collect();
    let expected = |platform| {
        (
            platform,
            "r-foo",
            PrecheckStage::BuildEnvironment,
            "rattler-build gave no output",
        )
    };
    assert_eq!(got, [expected("linux-64"), expected("linux-aarch64")]);
}

/// Spec: "The builder uses the archive of Bioconductor". The recipe names only
/// the first URL, and it stays as it is.
#[tokio::test]
async fn the_source_cache_uses_the_archive_of_bioconductor() {
    let tmp = TempDir::new().expect("tempdir");
    let bytes = b"BIOC_TARBALL".to_vec();
    let sha = sha256_bytes(&bytes);
    let folder = "/packages/3.24/bioc/src/contrib";
    let (port, srv) = spawn_http_server(BTreeMap::from([(
        format!("{folder}/Archive/tool/tool_1.0.tar.gz"),
        (200, bytes),
    )]))
    .await;
    let first = format!("http://127.0.0.1:{port}{folder}/tool_1.0.tar.gz");
    let recipes = tmp.path().join("recipes");
    write_recipe(
        &recipes,
        "r-tool",
        &format!(
            "package:\n  name: r-tool\n  version: \"1.0\"\nsource:\n- url:\n  - {first}\n  sha256: {sha}\nbuild:\n  number: 0\n"
        ),
    );
    let empty_channel = tmp.path().join("empty-channel");
    fs::create_dir_all(&empty_channel).expect("mkdir");
    let staged = tmp.path().join("staged");
    let cached = prepare_recipes_with_r_source_cache(
        &staged_plan(tmp.path(), &recipes, &empty_channel)
            .await
            .join("recipes-linux-64"),
        &tmp.path().join("cache"),
        &staged,
        &tmp.path().join("build-plan.json"),
        None,
        "linux-64",
        "linux-64",
    )
    .await
    .expect("the archive folder has the source");
    srv.abort();
    assert_eq!(cached, 1);
    assert!(
        tmp.path()
            .join(format!("cache/r-sources/{sha}.tar.gz"))
            .is_file()
    );
    let recipe = fs::read_to_string(staged.join("r-tool/recipe.yaml")).expect("the staged recipe");
    assert!(
        recipe.contains(&first) && !recipe.contains("/Archive/"),
        "the archive URL would change the key of each kept package: {recipe}"
    );
}

/// The rows and the names of the archives are the ones that parselmouth gives for real packages.
#[tokio::test]
async fn scenario_conda_names_takes_the_names_of_the_newest_archive() {
    let map = json!({
        "cvxpy": ["cvxpy"],
        "cvxpy-base": ["cvxpy", "unknown"],
        "fastjsonschema": null,
        "flit-core": ["flit-core", "tomli"],
        "gone": ["other"],
        "jupyter-sphinx": ["fastjsonschema", "jupyter-sphinx"],
        "new-upload": ["new-name"],
        "numpy": ["numpy"],
        "opencv-python-headless": ["opencv-python-headless"],
        "pooch-extra": ["pooch"],
        "py-opencv": ["opencv-python", "opencv-python-headless"],
        "pytorch_scatter": ["torch-scatter"],
        "tomli": ["tomli"],
        "too-new": ["other"],
        "unread": ["other"],
    });
    let archive = |name: &str, sha256: &str, timestamp: u64| json!({"name": name, "sha256": sha256, "timestamp": timestamp});
    let mut noarch = serde_json::Map::new();
    for (file, record) in [
        ("cvxpy-1.conda", archive("cvxpy", "cvxpy", 1)),
        (
            "cvxpy-base-1.conda",
            archive("cvxpy-base", "cvxpy-base-old", 1),
        ),
        ("flit-core-1.conda", archive("flit-core", "flit-core", 1)),
        (
            "jupyter-sphinx-1.conda",
            archive("jupyter-sphinx", "jupyter-sphinx", 1),
        ),
        ("numpy-1.conda", archive("numpy", "never-asked", 1)),
        (
            "pooch-extra-1.conda",
            archive("pooch-extra", "pooch-extra", 1),
        ),
        (
            "pytorch_scatter-1.conda",
            archive("pytorch_scatter", "scatter", 1),
        ),
        ("tomli-1.conda", archive("tomli", "tomli", 1)),
        ("unread-1.conda", archive("unread", "unread", 1)),
        (
            "not-in-the-map-1.conda",
            archive("not-in-the-map", "never-asked", 1),
        ),
    ] {
        noarch.insert(file.to_string(), record);
    }
    // The source knows only the older one of two archives, and only the sixth one of six.
    noarch.insert(
        "new-upload-1.conda".to_string(),
        archive("new-upload", "new-upload-1", 1),
    );
    noarch.insert(
        "new-upload-2.conda".to_string(),
        archive("new-upload", "absent", 2),
    );
    for build in 1..=6 {
        let sha256 = format!("too-new-{build}");
        noarch.insert(
            format!("too-new-{build}.conda"),
            archive("too-new", &sha256, build),
        );
    }
    let linux = json!({
        "cvxpy-base-2.conda": archive("cvxpy-base", "cvxpy-base-new", 2),
        "py-opencv-5.conda": archive("py-opencv", "py-opencv", 1),
    });
    let bytes = |value: Value| serde_json::to_vec(&value).expect("json");
    let mut routes = BTreeMap::from([
        ("/map".to_string(), (200, bytes(map))),
        (
            "/channel/noarch/current_repodata.json".to_string(),
            (
                200,
                bytes(json!({"packages": {}, "packages.conda": noarch})),
            ),
        ),
        (
            "/channel/linux-64/current_repodata.json".to_string(),
            (200, bytes(json!({"packages": linux}))),
        ),
        (
            "/channel/linux-aarch64/current_repodata.json".to_string(),
            (200, bytes(json!({}))),
        ),
    ]);
    for (sha256, names) in [
        ("cvxpy-base-new", json!(["cvxpy"])),
        ("cvxpy-base-old", json!(["unknown"])),
        ("flit-core", json!(["flit-core", "tomli"])),
        ("jupyter-sphinx", json!(["jupyter-sphinx"])),
        ("new-upload-1", json!(["new-name"])),
        ("pooch-extra", Value::Null),
        (
            "py-opencv",
            json!(["opencv-python", "opencv-python-headless"]),
        ),
        ("scatter", json!(["torch-scatter"])),
        ("too-new-1", json!(["other"])),
    ] {
        let body = json!({"conda_name": "x", "pypi_normalized_names": names});
        routes.insert(format!("/names/{sha256}"), (200, bytes(body)));
    }
    // The second channel: only a name that the first source does not know has a row.
    let of_second = json!({
        "tomli": ["other"],
        "fastjsonschema": ["other"],
        "python-edlib": ["edlib"],
        "unread": ["other"],
        "unread-2": ["other"],
    });
    routes.insert("/second/map".to_string(), (200, bytes(of_second)));
    let mut second = serde_json::Map::new();
    for name in [
        "tomli",
        "fastjsonschema",
        "python-edlib",
        "unread",
        "unread-2",
    ] {
        let sha256 = format!("second-{name}");
        second.insert(format!("{name}-1.conda"), archive(name, &sha256, 1));
        if !name.starts_with("unread") {
            let names = if name == "python-edlib" {
                "edlib"
            } else {
                "other"
            };
            let body = json!({"conda_name": "x", "pypi_normalized_names": [names]});
            routes.insert(format!("/names/{sha256}"), (200, bytes(body)));
        }
    }
    for (subdir, packages) in [
        ("noarch", second),
        ("linux-64", serde_json::Map::new()),
        ("linux-aarch64", serde_json::Map::new()),
    ] {
        routes.insert(
            format!("/second/channel/{subdir}/current_repodata.json"),
            (200, bytes(json!({"packages.conda": packages}))),
        );
    }
    let tmp = TempDir::new().expect("tempdir");
    let out = tmp.path().join("names.txt");
    fs::write(&out, "the old list").expect("old list");

    let write = async |routes| {
        let (port, server) = spawn_http_server(routes).await;
        let address = format!("http://127.0.0.1:{port}");
        let source = |path: &str| {
            ["map", "names", "channel"].map(|of| match of {
                "names" => format!("{address}/names"),
                of => format!("{address}{path}/{of}"),
            })
        };
        let sources = [source(""), source("/second")];
        let sources = sources
            .each_ref()
            .map(|[map, names, channel]| CondaNamesSource {
                map_url: map,
                archives_url: names,
                channel_url: channel,
            });
        let written = write_conda_names(&sources, &out).await;
        server.abort();
        written
    };

    let mut broken = routes.clone();
    broken.insert("/names/unread".to_string(), (500, Vec::new()));
    let err = write(broken).await.expect_err("the source answers 500");
    assert!(err.to_string().contains("/names/unread: HTTP 500"), "{err}");
    assert_eq!(fs::read_to_string(&out).expect("list"), "the old list");

    let unknown = write(routes).await.expect("list");
    assert_eq!(unknown, ["too-new", "unread", "unread-2"]);
    let text = fs::read_to_string(&out).expect("list");
    assert!(
        text.contains("read on Fri, 25 Dec 2026 12:00:00 GMT and Fri, 25 Dec 2026 12:00:00 GMT"),
        "{text}"
    );
    let rows: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
    assert_eq!(
        rows,
        [
            "cvxpy-base cvxpy",
            "new-upload new-name",
            "py-opencv opencv-python opencv-python-headless",
            "python-edlib edlib",
            "pytorch_scatter torch-scatter",
        ]
    );
}
