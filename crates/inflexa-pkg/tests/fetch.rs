mod json;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use json::{JsonRun, run_json};
use rattler_digest::{Sha256, compute_bytes_digest};
use tempfile::TempDir;

const PLATFORM: &str = "linux-64";

/// An HTTP server that gives one body for each path and HTTP 404 for each other path, and keeps
/// the head of each request.
struct Server {
    origin: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(routes: &[(&str, &[u8])]) -> Self {
        let routes: BTreeMap<String, Vec<u8>> = routes
            .iter()
            .map(|(path, body)| (path.to_string(), body.to_vec()))
            .collect();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let origin = format!("http://{}", listener.local_addr().expect("local addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                // `fetch` drops its other downloads after the first failure, thus a client can leave
                // before the end of its answer. The server must stay for the next request.
                Self::answer(stream.expect("accept"), &routes, &log).ok();
            }
        });
        Self { origin, requests }
    }

    fn answer(
        mut stream: TcpStream,
        routes: &BTreeMap<String, Vec<u8>>,
        log: &Mutex<Vec<String>>,
    ) -> io::Result<()> {
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte)?;
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).expect("request head is UTF-8");
        let path = head.split(' ').nth(1).unwrap_or_default().to_string();
        log.lock().expect("log").push(head);
        let (status, body) = match routes.get(&path) {
            Some(body) => ("200 OK", body.as_slice()),
            None => ("404 Not Found", b"".as_slice()),
        };
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes())?;
        stream.write_all(body)
    }

    fn paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .requests
            .lock()
            .expect("log")
            .iter()
            .map(|head| head.split(' ').nth(1).unwrap_or_default().to_string())
            .collect();
        paths.sort();
        paths
    }
}

#[derive(Clone)]
struct Locked {
    kind: &'static str,
    name: &'static str,
    url: String,
    sha256: Option<String>,
}

fn sha256(bytes: &[u8]) -> Option<String> {
    let digest = compute_bytes_digest::<Sha256>(bytes);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn conda(name: &'static str, url: impl Into<String>, bytes: &[u8]) -> Locked {
    Locked {
        kind: "conda",
        name,
        url: url.into(),
        sha256: sha256(bytes),
    }
}

fn pypi(name: &'static str, url: impl Into<String>, bytes: &[u8]) -> Locked {
    Locked {
        kind: "pypi",
        ..conda(name, url, bytes)
    }
}

fn write_lock(path: &Path, environments: &[(&str, &[Locked])]) {
    let mut out = String::from("version: 6\nenvironments:\n");
    let mut packages = BTreeMap::new();
    for (name, locked) in environments {
        out.push_str(&format!(
            "  {name}:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    indexes:\n    - https://pypi.org/simple\n    packages:\n      {PLATFORM}:{}\n",
            if locked.is_empty() { " []" } else { "" }
        ));
        for entry in *locked {
            out.push_str(&format!("      - {}: {}\n", entry.kind, entry.url));
            packages.insert(entry.url.clone(), entry.clone());
        }
    }
    out.push_str(if packages.is_empty() {
        "packages: []\n"
    } else {
        "packages:\n"
    });
    for entry in packages.values() {
        out.push_str(&format!("- {}: {}\n", entry.kind, entry.url));
        if entry.kind == "pypi" {
            out.push_str(&format!("  name: {}\n  version: '1.0'\n", entry.name));
        } else {
            out.push_str(&format!(
                "  name: {}\n  version: '1.0'\n  build: '0'\n  subdir: noarch\n",
                entry.name
            ));
        }
        if let Some(sha256) = &entry.sha256 {
            out.push_str(&format!("  sha256: {sha256}\n"));
        }
    }
    fs::write(path, out).expect("write lock");
}

struct Project {
    dir: TempDir,
}

impl Project {
    fn new(base: &[(&str, &[Locked])], lock: &[(&str, &[Locked])]) -> Self {
        let dir = TempDir::new().expect("tempdir");
        write_lock(&dir.path().join("base.lock"), base);
        write_lock(&dir.path().join("project.lock"), lock);
        Self { dir }
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("custom-pkgs")
    }

    fn fetch(&self, env: &str) -> JsonRun {
        let path = |name: &str| self.dir.path().join(name).into_os_string();
        run_json(
            "fetch",
            [
                "--lock".into(),
                path("project.lock"),
                "--base-lock".into(),
                path("base.lock"),
                "--env".into(),
                env.into(),
                "--platform".into(),
                PLATFORM.into(),
                "--out".into(),
                self.out().into_os_string(),
            ],
        )
    }

    /// The error of a run that must fail with `code` and leave only the two locks.
    fn refused(&self, env: &str, code: i32) -> String {
        let run = self.fetch(env);
        assert_eq!(run.code, code, "result: {}\n{}", run.doc, run.stderr);
        assert_eq!(run.doc["outcome"], "error");
        assert_eq!(self.names("."), ["base.lock", "project.lock"]);
        run.doc["error"]["message"]
            .as_str()
            .expect("message")
            .to_string()
    }

    fn names(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dir.path().join(dir))
            .expect("read dir")
            .map(|entry| {
                let name = entry.expect("entry").file_name();
                name.into_string().expect("UTF-8 name")
            })
            .collect();
        names.sort();
        names
    }
}

#[test]
fn scenario_only_the_new_archives_are_downloaded() {
    let server = Server::start(&[
        ("/new-1.0-0.conda", b"new"),
        ("/old-1.0-0.tar.bz2", b"old"),
        ("/wheel-1.0%2Blocal-py3-none-any.whl", b"wheel"),
        ("/compiler-1.0-0.conda", b"compiler"),
        ("/tool-1.0-0.conda", b"tool"),
    ]);
    let at = |path: &str| format!("{}/{path}", server.origin);
    let local = TempDir::new().expect("local tempdir");
    let local_path = local.path().join("local-1.0-0.conda");
    fs::write(&local_path, b"local").expect("write local archive");
    let compiler = conda("compiler", at("compiler-1.0-0.conda"), b"compiler");
    let project = Project::new(
        &[
            (
                "default",
                &[conda(
                    "base",
                    "https://mirror.test/base-1.0-0.conda",
                    b"base",
                )],
            ),
            (
                "tools",
                &[conda(
                    "tool",
                    "https://mirror.test/tool-1.0-0.conda",
                    b"tool",
                )],
            ),
            ("build", std::slice::from_ref(&compiler)),
        ],
        &[(
            "default",
            &[
                conda("base", at("base-1.0-0.conda"), b"base"),
                conda("tool", at("tool-1.0-0.conda"), b"tool"),
                conda("new", at("new-1.0-0.conda"), b"new"),
                conda("old", at("old-1.0-0.tar.bz2"), b"old"),
                conda(
                    "local",
                    format!("file://{}", local_path.display()),
                    b"local",
                ),
                compiler.clone(),
                pypi("wheel", at("wheel-1.0%2Blocal-py3-none-any.whl"), b"wheel"),
            ],
        )],
    );

    let run = project.fetch("default");
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.doc["outcome"], "fetched");
    assert_eq!(run.doc["archives"], 6);
    assert_eq!(run.doc["bytes"], 3 + 3 + 5 + 8 + 5 + 4);
    assert_eq!(
        project.names("custom-pkgs"),
        [
            "compiler-1.0-0.conda",
            "local-1.0-0.conda",
            "new-1.0-0.conda",
            "old-1.0-0.tar.bz2",
            "tool-1.0-0.conda",
            "wheel-1.0+local-py3-none-any.whl",
        ]
    );
    assert_eq!(
        server.paths(),
        [
            "/compiler-1.0-0.conda",
            "/new-1.0-0.conda",
            "/old-1.0-0.tar.bz2",
            "/tool-1.0-0.conda",
            "/wheel-1.0%2Blocal-py3-none-any.whl",
        ]
    );
    let mode = |path: PathBuf| fs::metadata(path).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode(project.out()), 0o755);
    assert_eq!(mode(project.out().join("new-1.0-0.conda")), 0o644);
}

#[test]
fn scenario_another_environment_does_not_add_its_archives() {
    let server = Server::start(&[("/tool-1.0-0.conda", b"tool")]);
    let project = Project::new(
        &[("default", &[])],
        &[
            (
                "default",
                &[conda(
                    "lib",
                    format!("{}/lib-1.0-0.conda", server.origin),
                    b"lib",
                )],
            ),
            (
                "tools",
                &[conda(
                    "tool",
                    format!("{}/tool-1.0-0.conda", server.origin),
                    b"tool",
                )],
            ),
        ],
    );
    let run = project.fetch("tools");
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(project.names("custom-pkgs"), ["tool-1.0-0.conda"]);

    fs::remove_dir_all(project.out()).expect("remove out");
    let message = project.refused("legacy", 2);
    assert!(message.contains("environment `legacy`"), "{message}");
}

#[test]
fn a_base_with_each_archive_gives_an_empty_directory() {
    let locked = [conda(
        "base",
        "https://mirror.test/base-1.0-0.conda",
        b"base",
    )];
    let project = Project::new(&[("default", &locked)], &[("default", &locked)]);
    fs::create_dir(project.out()).expect("create empty out");
    let run = project.fetch("default");
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.doc["archives"], 0);
    assert!(project.names("custom-pkgs").is_empty());
}

#[test]
fn the_server_answers_after_a_client_that_left() {
    // More than the buffers of the sockets hold, thus the server still writes when the client leaves.
    let body = vec![0; 16 * 1024 * 1024];
    let server = Server::start(&[("/large", &body)]);
    let request = |path: &str| {
        let address = server.origin.trim_start_matches("http://");
        let mut client = TcpStream::connect(address).expect("connect");
        write!(client, "GET {path} HTTP/1.1\r\n\r\n").expect("write request");
        client
    };
    request("/large")
        .read_exact(&mut [0])
        .expect("the start of the answer");

    let mut answer = String::new();
    request("/absent")
        .read_to_string(&mut answer)
        .expect("read answer");
    assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
}

#[test]
fn scenario_a_failed_download_leaves_no_file() {
    let server = Server::start(&[
        ("/good-1.0-0.conda", b"good"),
        ("/bad-1.0-0.conda", b"other"),
    ]);
    let good = conda(
        "good",
        format!("{}/good-1.0-0.conda", server.origin),
        b"good",
    );
    for (file, code, expected) in [
        ("bad-1.0-0.conda", 1, "sha256 mismatch"),
        ("absent-1.0-0.conda", 4, "404"),
    ] {
        let bad = conda("bad", format!("{}/{file}", server.origin), b"bad");
        let project = Project::new(&[("default", &[])], &[("default", &[good.clone(), bad])]);
        let message = project.refused("default", code);
        assert!(
            message.contains(file) && message.contains(expected),
            "{message}"
        );
    }
}

#[test]
fn scenario_a_lock_entry_that_cannot_be_an_archive_of_the_directory_is_refused() {
    let server = Server::start(&[]);
    let at = |path: &str| format!("{}/{path}", server.origin);
    let demo = || conda("demo", at("demo-1.0-0.conda"), b"demo");
    let cases: Vec<(&str, Vec<Locked>, &str)> = vec![
        (
            "a source archive",
            vec![pypi("demo", at("demo-1.0.tar.gz"), b"demo")],
            "`demo` has only a source archive",
        ),
        (
            "a wheel name that leaves the directory",
            vec![pypi("demo", at("..%2Fdemo-1.0-py3-none-any.whl"), b"demo")],
            "does not end with a file name",
        ),
        (
            "no digest",
            vec![Locked {
                sha256: None,
                ..demo()
            }],
            "`demo` in `default` (linux-64) has no sha256",
        ),
        (
            "one file name for two archives",
            vec![
                pypi("demo", at("a/demo-1.0-py3-none-any.whl"), b"a"),
                pypi("other", at("b/Demo-1.0-py3-none-any.whl"), b"b"),
            ],
            "two archives of `default`",
        ),
        (
            "another scheme",
            vec![pypi(
                "demo",
                "ftp://host.test/demo-1.0-py3-none-any.whl",
                b"demo",
            )],
            "unsupported URL scheme",
        ),
    ];
    for (what, locked, expected) in cases {
        let project = Project::new(&[("default", &[])], &[("default", &locked)]);
        let message = project.refused("default", 2);
        assert!(message.contains(expected), "{what}: {message}");
    }
    assert!(server.paths().is_empty(), "{:?}", server.paths());
}

#[test]
fn scenario_a_directory_with_files_is_refused() {
    let server = Server::start(&[("/new-1.0-0.conda", b"new")]);
    let new = conda("new", format!("{}/new-1.0-0.conda", server.origin), b"new");
    let project = Project::new(&[("default", &[])], &[("default", &[new])]);
    fs::create_dir(project.out()).expect("create out");
    fs::write(project.out().join("kept"), b"kept").expect("write file");
    let run = project.fetch("default");
    assert_eq!(run.code, 2, "{}", run.doc);
    assert_eq!(project.names("custom-pkgs"), ["kept"]);
    assert!(server.paths().is_empty());
}

#[test]
fn a_credential_of_the_lock_is_not_sent_and_not_printed() {
    let server = Server::start(&[]);
    let host = server.origin.strip_prefix("http://").expect("http origin");
    let project = Project::new(
        &[("default", &[])],
        &[(
            "default",
            &[pypi(
                "demo",
                format!("http://user:secret@{host}/demo-1.0-py3-none-any.whl"),
                b"demo",
            )],
        )],
    );
    let run = project.fetch("default");
    assert_eq!(run.code, 4, "{}", run.doc);
    assert!(!run.stderr.contains("secret") && !run.doc.to_string().contains("secret"));
    let requests = server.requests.lock().expect("log");
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0].to_lowercase().contains("authorization"),
        "{requests:?}"
    );
}
