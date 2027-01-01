//! The spec `pkg-cli-frame`, "A refused or lost request gets another attempt".

mod http;
mod json;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::{Duration, Instant};

use http::{Fault, Server};
use inflexa_pkg::config::ChannelConfig;
use inflexa_pkg::project::ProjectManifest;
use inflexa_pkg::solve::{InstalledProject, SolveRequest, solve_project};
use json::{JsonRun, run_json, run_json_in};
use rattler_conda_types::package::DistArchiveIdentifier;
use rattler_conda_types::{
    PackageName, PackageRecord, Shard, ShardedRepodata, ShardedSubdirInfo, Version,
};
use rattler_digest::{Sha256, Sha256Hash, compute_bytes_digest};
use serde_json::json;
use tempfile::TempDir;

const LIMIT: &str = "429 Too Many Requests";
const ARCHIVE: &str = "/demo-1.0-0.conda";
const INDEX: &str = "/linux-64/repodata_shards.msgpack.zst";
const NOARCH: (&str, &[u8]) = (
    "/noarch/repodata.json",
    br#"{"info":{"subdir":"noarch"},"packages":{},"packages.conda":{},"repodata_version":2}"#,
);

fn waits(run: &JsonRun) -> Vec<&str> {
    run.stderr
        .lines()
        .filter(|line| line.contains("Another attempt comes"))
        .collect()
}

/// The seconds that a line names.
fn seconds(line: &str) -> u64 {
    let (_, rest) = line.split_once("in about ").expect("a pause");
    let (seconds, _) = rest.split_once(" s").expect("a unit");
    seconds.parse().expect("seconds")
}

fn host(server: &Server) -> &str {
    server.origin.strip_prefix("http://").expect("http origin")
}

fn hex(hash: &Sha256Hash) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `fetch` of a lock with one archive, whose URL has a credential.
fn fetch(server: &Server) -> (TempDir, JsonRun) {
    let dir = TempDir::new().expect("tempdir");
    let path = |name: &str| dir.path().join(name);
    let url = server.origin.replace("http://", "http://user:secret@") + ARCHIVE;
    let sha256 = hex(&compute_bytes_digest::<Sha256>(b"archive"));
    let lock = |used: &str, packages: &str| {
        format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:{used}\npackages:{packages}\n"
        )
    };
    fs::write(path("base.lock"), lock(" []", " []")).expect("write base lock");
    let package = format!(
        "\n- conda: {url}\n  name: demo\n  version: '1.0'\n  build: '0'\n  subdir: noarch\n  sha256: {sha256}"
    );
    fs::write(
        path("project.lock"),
        lock(&format!("\n      - conda: {url}"), &package),
    )
    .expect("write lock");
    let run = run_json(
        "fetch",
        [
            "--lock".into(),
            path("project.lock").into_os_string(),
            "--base-lock".into(),
            path("base.lock").into_os_string(),
            "--platform".into(),
            "linux-64".into(),
            "--out".into(),
            path("out").into_os_string(),
        ],
    );
    assert!(
        !run.stderr.contains("secret") && !run.doc.to_string().contains("secret"),
        "{}\n{}",
        run.doc,
        run.stderr
    );
    (dir, run)
}

#[test]
fn scenario_a_download_gets_another_attempt() {
    let cases = [
        (Fault::Status(LIMIT, Some("6")), "429", 6),
        (Fault::Status("408 Request Timeout", Some("2")), "408", 2),
        (Fault::Status("503 Service Unavailable", None), "503", 1),
        (Fault::Status("520 Unknown", Some("0")), "520", 1),
        (Fault::HalfBody, "no complete answer", 1),
        (Fault::NoAnswer, "no complete answer", 1),
        (Fault::NotHttp, "no complete answer", 1),
    ];
    let check = |(fault, cause, pause): (Fault, &str, u64)| {
        let server = Server::with_faults(&[(ARCHIVE, b"archive")], &[(ARCHIVE, &[fault])]);
        let start = Instant::now();
        let (dir, run) = fetch(&server);
        assert_eq!(run.code, 0, "{cause}: {}", run.stderr);
        // The limit of Cloudflare rounds `Retry-After` down, thus one second more is necessary.
        assert!(start.elapsed() > Duration::from_secs(pause + 1), "{cause}");
        let archive = dir.path().join("out/demo-1.0-0.conda");
        assert_eq!(fs::read(archive).expect("read archive"), b"archive");
        assert_eq!(server.count(ARCHIVE), 2, "{cause}");
        let waits = waits(&run);
        assert!(
            waits.len() == 1 && waits[0].contains(host(&server)) && waits[0].contains(cause),
            "{cause}: {}",
            run.stderr
        );
        // The line names the complete pause, with the second and the random part.
        let shown = seconds(waits[0]);
        assert!(
            (pause + 1..=pause + 2 + pause / 4).contains(&shown),
            "{cause}: {shown}"
        );
    };
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(move || check(case));
        }
    });
}

#[test]
fn scenario_a_server_that_stays_at_its_limit() {
    let faults = [Fault::Status(LIMIT, Some("0")); 9];
    let server = Server::with_faults(&[(ARCHIVE, b"archive")], &[(ARCHIVE, &faults)]);
    let start = Instant::now();
    let (dir, run) = fetch(&server);
    assert_eq!(run.code, 4, "{}", run.doc);
    // At least 1, 2, and 4 s, and one second more for each.
    assert!(start.elapsed() > Duration::from_secs(10));
    assert_eq!(server.count(ARCHIVE), 4);
    let message = run.doc["error"]["message"].as_str().expect("message");
    assert!(
        message.contains(host(&server))
            && message.contains(LIMIT)
            && message.contains("4 attempts")
            && message.contains("Wait some minutes"),
        "{message}"
    );
    let names = fs::read_dir(dir.path()).expect("read dir").count();
    assert_eq!(names, 2, "only the two locks stay");
}

#[test]
fn a_server_that_gives_no_answer_gives_no_advice_to_wait() {
    let server = Server::with_faults(&[], &[(ARCHIVE, &[Fault::NoAnswer; 9])]);
    let (_dir, run) = fetch(&server);
    assert_eq!(run.code, 4, "{}", run.doc);
    assert_eq!(server.count(ARCHIVE), 4);
    let message = run.doc["error"]["message"].as_str().expect("message");
    assert!(
        message.contains(host(&server))
            && message.contains("4 attempts")
            && !message.contains("Wait some minutes"),
        "{message}"
    );
}

#[test]
fn scenario_a_wait_that_is_too_long() {
    for pause in ["61", "3600"] {
        let faults = [Fault::Status("503 Service Unavailable", Some(pause))];
        let server = Server::with_faults(&[(ARCHIVE, b"archive")], &[(ARCHIVE, &faults)]);
        let (_dir, run) = fetch(&server);
        assert_eq!(run.code, 4, "{}", run.doc);
        assert_eq!(server.count(ARCHIVE), 1);
        let message = run.doc["error"]["message"].as_str().expect("message");
        assert!(
            message.contains(&format!("{pause} s")) && message.contains("1 attempt)"),
            "{message}"
        );
        assert!(waits(&run).is_empty(), "{}", run.stderr);
    }
}

#[test]
fn the_line_names_the_server_after_a_redirect() {
    let faults = [
        Fault::Status(LIMIT, None),
        Fault::HalfBody,
        Fault::Status(LIMIT, Some("61")),
    ];
    let target = Server::with_faults(&[(ARCHIVE, b"archive")], &[(ARCHIVE, &faults)]);
    let redirect = format!("302 Found\r\nLocation: {}{ARCHIVE}", target.origin).leak();
    let server = Server::with_faults(&[], &[(ARCHIVE, &[Fault::Status(redirect, None); 9])]);
    let (_dir, run) = fetch(&server);
    assert_eq!(run.code, 4, "{}", run.stderr);
    let waits = waits(&run);
    assert_eq!(waits.len(), 2, "{}", run.stderr);
    for line in waits {
        assert!(line.starts_with(&format!("{} ", host(&target))), "{line}");
    }
    let message = run.doc["error"]["message"].as_str().expect("message");
    assert!(
        message.contains(&format!("{} answered 429", host(&target))),
        "{message}"
    );
}

const PACKAGES: [&str; 4] = ["alpha", "beta", "delta", "gamma"];

fn compressed(value: &impl serde::Serialize) -> Vec<u8> {
    let bytes = rmp_serde::to_vec_named(value).expect("encode msgpack");
    zstd::encode_all(bytes.as_slice(), 0).expect("compress")
}

fn record(name: &str) -> (DistArchiveIdentifier, PackageRecord) {
    let file = format!("{name}-1.0-0.conda");
    let mut record = PackageRecord::new(
        PackageName::new_unchecked(name),
        "1.0".parse::<Version>().expect("version"),
        "0".parse().expect("build"),
    );
    record.subdir = "linux-64".to_string();
    record.sha256 = Some(compute_bytes_digest::<Sha256>(file.as_bytes()));
    (file.parse().expect("archive name"), record)
}

/// The index of the shards of a channel with `PACKAGES`, and the path and the body of each shard.
fn sharded_channel() -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
    let mut shards = Vec::new();
    let index = ShardedRepodata {
        info: ShardedSubdirInfo {
            subdir: "linux-64".to_string(),
            base_url: "./".to_string(),
            shards_base_url: "./shards/".to_string(),
            created_at: None,
            repodata_revisions: Default::default(),
            channel_relations: None,
            virtual_package_detectors: None,
        },
        shards: PACKAGES
            .iter()
            .map(|name| {
                let mut shard = Shard::default();
                shard.conda_packages.extend([record(name)]);
                let body = compressed(&shard);
                let hash = compute_bytes_digest::<Sha256>(&body);
                shards.push((format!("/linux-64/shards/{}.msgpack.zst", hex(&hash)), body));
                (name.to_string(), hash)
            })
            .collect(),
    };
    (compressed(&index), shards)
}

/// `solve` of `PACKAGES` from a channel on each server.
fn solve_shards(servers: &[&Server]) -> JsonRun {
    let dir = TempDir::new().expect("tempdir");
    let origins: Vec<&str> = servers.iter().map(|server| &*server.origin).collect();
    let requests: String = PACKAGES
        .iter()
        .map(|name| format!("{name} = \"*\"\n"))
        .collect();
    solve(
        &dir,
        &format!("[default]\nconda_channels = {origins:?}\n"),
        &format!("[dependencies]\n{requests}"),
    )
}

fn solve(dir: &TempDir, config: &str, project: &str) -> JsonRun {
    let write = |name: &str, text: &str| {
        let path = dir.path().join(name);
        fs::write(&path, text).expect("write file");
        path.into_os_string()
    };
    let python = "https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-0.conda";
    let base = write(
        "pixi.lock",
        &format!(
            "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    indexes:\n    - https://pypi.org/simple\n    packages:\n      linux-64:\n      - conda: {python}\npackages:\n- conda: {python}\n  sha256: {}\n  depends: []\n",
            "a".repeat(64)
        ),
    );
    let project = write("project.toml", project);
    let config = write("channels.toml", config);
    run_json_in(
        "solve",
        [
            "--base-lock".into(),
            base,
            "--project".into(),
            project,
            "--config".into(),
            config,
            "--output".into(),
            dir.path().join("project.lock").into_os_string(),
            "--cache-dir".into(),
            dir.path().join("cache").into_os_string(),
        ],
        // The pauses of uv itself, for a lost body and `501`, are not under test.
        |command| {
            command.env("UV_INTERNAL__TEST_NO_HTTP_RETRY_DELAY", "1");
        },
    )
}

#[test]
fn scenario_a_channel_at_its_limit_does_not_stop_an_install() {
    let (index, shards) = sharded_channel();
    let mut routes: Vec<(&str, &[u8])> = vec![NOARCH, (INDEX, &index)];
    routes.extend(shards.iter().map(|(path, body)| (&**path, &**body)));
    let faults: Vec<(&str, &[Fault])> = shards
        .iter()
        .map(|(path, _)| (&**path, [Fault::Status(LIMIT, Some("2"))].as_slice()))
        .collect();
    let server = Server::with_faults(&routes, &faults);
    let start = Instant::now();
    let run = solve_shards(&[&server]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(start.elapsed() >= Duration::from_secs(2));
    for (path, _) in &shards {
        assert_eq!(server.count(path), 2, "{path}");
    }
    let waits = waits(&run);
    assert!(
        waits.len() == 1 && waits[0].contains(host(&server)) && waits[0].contains("429"),
        "{}",
        run.stderr
    );
}

#[test]
fn scenario_a_connection_that_ends_in_a_shard() {
    let (index, shards) = sharded_channel();
    let mut routes: Vec<(&str, &[u8])> = vec![NOARCH, (INDEX, &index)];
    routes.extend(shards.iter().map(|(path, body)| (&**path, &**body)));
    let server = Server::with_faults(
        &routes,
        &[
            (INDEX, &[Fault::HalfBody]),
            (&shards[0].0, &[Fault::HalfBody, Fault::NoAnswer]),
        ],
    );
    let run = solve_shards(&[&server]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(server.count(INDEX), 2);
    assert_eq!(server.count(&shards[0].0), 3);
    let waits = waits(&run);
    assert_eq!(waits.len(), 3, "{}", run.stderr);
    for line in waits {
        assert!(line.starts_with(host(&server)), "{line}");
    }
}

#[test]
fn a_lost_body_of_a_refusal_keeps_its_status() {
    let (index, shards) = sharded_channel();
    let mut routes: Vec<(&str, &[u8])> = vec![NOARCH, (INDEX, &index)];
    routes.extend(shards.iter().map(|(path, body)| (&**path, &**body)));
    let faults = [Fault::HalfStatus(LIMIT, Some("6"))];
    let server = Server::with_faults(&routes, &[(INDEX, &faults)]);
    let run = solve_shards(&[&server]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let waits = waits(&run);
    assert!(
        waits.len() == 1 && waits[0].contains("429") && seconds(waits[0]) >= 7,
        "{}",
        run.stderr
    );
}

#[test]
fn each_host_has_its_line() {
    let (index, shards) = sharded_channel();
    let mut routes: Vec<(&str, &[u8])> = vec![NOARCH, (INDEX, &index)];
    routes.extend(shards.iter().map(|(path, body)| (&**path, &**body)));
    let servers = [(); 2]
        .map(|()| Server::with_faults(&routes, &[(INDEX, &[Fault::Status(LIMIT, Some("2"))])]));
    let run = solve_shards(&[&servers[0], &servers[1]]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let waits = waits(&run);
    assert_eq!(waits.len(), 2, "{}", run.stderr);
    for server in &servers {
        assert!(waits.iter().any(|line| line.contains(host(server))));
    }
}

#[test]
fn a_shard_past_the_limit_of_its_size_ends_the_solve() {
    let too_large = vec![0; (64 << 20) + 1];
    let server = Server::start(&[NOARCH, (INDEX, &too_large)]);
    let run = solve_shards(&[&server]);
    assert_eq!(run.code, 4, "{}", run.doc);
    assert_eq!(server.count(INDEX), 1);
    assert!(run.stderr.contains("64 MiB"), "{}", run.stderr);
}

#[test]
fn scenario_a_channel_without_shards_gives_no_wait() {
    let packages: serde_json::Map<_, _> = PACKAGES
        .iter()
        .map(|name| {
            let (file, record) = record(name);
            (file.to_string(), json!(record))
        })
        .collect();
    let repodata = json!({
        "info": { "subdir": "linux-64" },
        "packages": {},
        "packages.conda": packages,
        "repodata_version": 2,
    })
    .to_string();
    let server = Server::with_faults(
        &[NOARCH, ("/linux-64/repodata.json", repodata.as_bytes())],
        &[(INDEX, &[Fault::HalfStatus("501 Not Implemented", None)])],
    );
    let run = solve_shards(&[&server]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(server.count(INDEX), 1);
    assert!(waits(&run).is_empty(), "{}", run.stderr);
}

/// `solve` of one package from a package index with these faults.
fn solve_demo(faults: &[Fault]) -> (Server, JsonRun) {
    // A request without a version asks the index for the list again after the solve.
    let (server, _dir, run) = solve_demo_request(">=1", faults);
    (server, run)
}

fn solve_demo_request(request: &str, faults: &[Fault]) -> (Server, TempDir, JsonRun) {
    let request = format!("demo = \"{request}\"");
    solve_from_index(&[("demo", "1.0", "")], &request, ("/simple/demo/", faults))
}

/// `solve` of `requests` from an index with these wheels (name, version, and the package that it needs).
fn solve_from_index(
    wheels: &[(&str, &str, &str)],
    requests: &str,
    faults: (&str, &[Fault]),
) -> (Server, TempDir, JsonRun) {
    let hash = |bytes: &[u8]| hex(&compute_bytes_digest::<Sha256>(bytes));
    let mut lists: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
    let mut routes: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, version, needs) in wheels {
        let file = format!("{name}-{version}-py3-none-any.whl");
        let mut metadata = format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n");
        if !needs.is_empty() {
            metadata.push_str(&format!("Requires-Dist: {needs}\n"));
        }
        lists.entry(name.to_string()).or_default().push(json!({
            "filename": file,
            "url": format!("/files/{file}"),
            "hashes": { "sha256": hash(file.as_bytes()) },
            "core-metadata": { "sha256": hash(metadata.as_bytes()) },
        }));
        routes.push((format!("/files/{file}.metadata"), metadata.into_bytes()));
    }
    for (name, files) in lists {
        let list = json!({ "meta": { "api-version": "1.1" }, "name": name, "files": files });
        routes.push((format!("/simple/{name}/"), list.to_string().into_bytes()));
    }
    let routes = routes.iter().map(|(path, body)| (&**path, &**body));
    let server = Server::with_faults(&routes.collect::<Vec<_>>(), &[faults]);
    let dir = TempDir::new().expect("tempdir");
    let config = format!(
        "[default]\nconda_channels = [\"https://conda.anaconda.org/conda-forge\"]\npypi_indexes = [\"{}/simple\"]\n",
        server.origin
    );
    let run = solve(&dir, &config, &format!("[pypi-dependencies]\n{requests}\n"));
    (server, dir, run)
}

/// The list and the search for a newer version are no part of the solution.
#[test]
fn an_index_that_fails_after_the_solution_keeps_the_solution() {
    let wheels = [("demo", "1.0", ""), ("demo", "2.0", "absent")];
    let faults = [
        [Fault::Nothing].as_slice(),
        &[Fault::Status("503 Service Unavailable", Some("0")); 20],
    ]
    .concat();
    let check = |path: &str| {
        let (server, dir, run) = solve_from_index(&wheels, "demo = \"*\"", (path, &faults));
        assert_eq!(run.code, 0, "{path}: {}", run.stderr);
        assert!(server.count(path) > 1, "{path} failed");
        let lock = fs::read_to_string(dir.path().join("project.lock")).expect("read lock");
        assert!(lock.contains("demo-1.0-py3"), "{lock}");
        run.doc["older"].as_array().expect("older").clone()
    };
    std::thread::scope(|scope| {
        scope.spawn(|| assert!(check("/simple/demo/").is_empty()));
        scope.spawn(|| {
            let older = check("/simple/absent/");
            assert_eq!(older.len(), 1);
            assert_eq!(older[0]["newest"], "2.0");
            assert!(older[0]["request"].is_null(), "{older:?}");
            assert_eq!(older[0]["searched"], false, "the search did not end");
        });
    });
}

/// `install lock` reports no request, and it solves the requests of each earlier install.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_the_result_does_not_name_gets_no_second_list() {
    let (server, dir, run) = solve_demo_request("*", &[]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(server.count("/simple/demo/"), 2);
    let path = |name: &str| dir.path().join(name);
    solve_project(SolveRequest {
        base_lock_path: path("pixi.lock"),
        output_lock_path: path("other.lock"),
        envs_dir: path("envs"),
        config: ChannelConfig::from_file(&path("channels.toml")).expect("channels.toml"),
        manifest: ProjectManifest::from_file(&path("project.toml")).expect("project.toml"),
        platforms: None,
        cache_dir: Some(path("other-cache")),
        installed: InstalledProject::default(),
        solves_for_holders: 0,
        reports_older_of: Some(BTreeSet::new()),
        searches_for_newer: 0,
        for_conda: BTreeSet::new(),
    })
    .await
    .expect("a solution");
    assert_eq!(server.count("/simple/demo/"), 3);
}

#[test]
fn scenario_a_package_index_at_its_limit() {
    let start = Instant::now();
    let (server, run) = solve_demo(&[Fault::Status(LIMIT, Some("6"))]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(start.elapsed() > Duration::from_secs(7));
    let lines = waits(&run);
    assert!(
        lines.len() == 1
            && lines[0].contains(host(&server))
            && lines[0].contains("429")
            && (7..=9).contains(&seconds(lines[0])),
        "{}",
        run.stderr
    );
}

/// The retry of uv is around the one of this program.
#[test]
fn uv_does_not_multiply_the_attempts() {
    let check = |status: &'static str| {
        let (server, run) = solve_demo(&[Fault::Status(status, Some("1")); 40]);
        assert_eq!(run.code, 4, "{}", run.doc);
        assert_eq!(server.count("/simple/demo/"), 4, "{status}");
        assert_eq!(waits(&run).len(), 3, "{}", run.stderr);
        let message = run.doc["error"]["message"].as_str().expect("message");
        assert!(
            message.contains(status) && message.contains("4 attempts"),
            "{message}"
        );
    };
    std::thread::scope(|scope| {
        for status in [LIMIT, "503 Service Unavailable", "408 Request Timeout"] {
            scope.spawn(move || check(status));
        }
    });
}

#[test]
fn a_package_index_with_a_wait_that_is_too_long() {
    let (server, run) = solve_demo(&[Fault::Status(LIMIT, Some("3600")); 9]);
    assert_eq!(run.code, 4, "{}", run.doc);
    assert_eq!(server.count("/simple/demo/"), 1);
    assert!(run.stderr.contains("3600 s"), "{}", run.stderr);
}

/// uv sends a request again when the connection ends in the body of its answer.
#[test]
fn a_connection_that_ends_in_the_answer_of_a_package_index() {
    let (server, run) = solve_demo(&[Fault::HalfBody]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(server.count("/simple/demo/"), 2);
}
