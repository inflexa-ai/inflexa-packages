//! The source archives of the conda packages in an image (openspec spec `container-images`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use inflexa_catalog::dag_common::sha256_bytes;
use inflexa_catalog::image_sources::fetch_recipe_sources;
use tempfile::TempDir;

#[derive(Clone, Copy)]
enum Fault {
    LostConnection,
    LostInTheBody,
    Status(&'static str),
}

/// A server that gives the path of each request as the body, and 404 below `/absent/`.
fn serve() -> String {
    serve_after(Vec::new()).0
}

/// `serve` after one connection for each of `faults`, and the number of the connections.
fn serve_after(faults: Vec<Fault>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.expect("accept");
            let mut request = [0u8; 4096];
            let read = socket.read(&mut request).unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/");
            let (status, length) = match faults.get(seen.fetch_add(1, Ordering::SeqCst)) {
                Some(Fault::LostConnection) => continue,
                Some(Fault::LostInTheBody) => ("200 OK", path.len() + 1),
                Some(Fault::Status(status)) => (*status, path.len()),
                None if path.starts_with("/absent/") => ("404 Not Found", path.len()),
                None => ("200 OK", path.len()),
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{path}"
            );
            drop(socket.write_all(answer.as_bytes()));
        }
    });
    (format!("http://127.0.0.1:{port}"), count)
}

struct Fixture(TempDir);

impl Fixture {
    fn new(pins: &str) -> Self {
        let fixture = Self(TempDir::new().expect("tempdir"));
        fs::write(fixture.path("pins"), pins).expect("write pins");
        fixture
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.path().join(rel)
    }

    fn add(&self, package: &str, file: &str, recipe: &str) {
        let dir = self.path("recipes").join(package);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(dir.join(file), recipe).expect("write recipe");
    }

    async fn fetch(&self) -> inflexa_catalog::Result<usize> {
        let recipes = [self.path("recipes")];
        fetch_recipe_sources(&recipes, &self.path("pins"), &self.path("out")).await
    }

    fn files(&self) -> BTreeMap<String, String> {
        fs::read_dir(self.path("out"))
            .expect("read out")
            .map(|entry| {
                let path = entry.expect("entry").path();
                let name = path.file_name().expect("name").to_string_lossy();
                let text = fs::read_to_string(&path).expect("read archive");
                (name.into_owned(), text)
            })
            .collect()
    }
}

/// Scenario: The bundle has each source.
#[tokio::test]
async fn each_archive_of_each_recipe_is_there_one_time() {
    let base = serve();
    let sha = |path: &str| sha256_bytes(path.as_bytes());
    let fixture = Fixture::new("");
    fixture.add(
        "one-1.0-0",
        "meta.yaml",
        &format!(
            "source:\n  url: {base}/a-1.0.tar.gz\n  sha256: {}\n",
            sha("/a-1.0.tar.gz")
        ),
    );
    fixture.add(
        "two-1.0-0",
        "meta.yaml",
        &format!(
            "source:\n- url:\n  - {base}/absent/a-1.0.tar.gz\n  - {base}/a-1.0.tar.gz\n  sha256: {}\n  patches: [x.patch]\n- url: {base}/b.zip\n  sha256: {}\n",
            sha("/a-1.0.tar.gz"),
            sha("/b.zip")
        ),
    );
    fixture.add(
        "three-1.0-0",
        "rendered_recipe.yaml",
        &format!(
            "recipe:\n  package: {{name: three}}\nfinalized_sources:\n- url: {base}/c.tar.xz\n  sha256: {}\n",
            sha("/c.tar.xz")
        ),
    );
    fixture.add(
        "staged-1.0-0",
        "rendered_recipe.yaml",
        &format!(
            "recipe: {{}}\nfinalized_sources: []\nfinalized_cache_sources:\n- url: {base}/d.tgz\n  sha256: {}\n",
            sha("/d.tgz")
        ),
    );

    // One archive with two file names, in the two orders of the packages.
    for (package, first, second) in [
        ("aa-1.0-0", "z.tgz", "f.tgz"),
        ("zz-1.0-0", "f.tgz", "z.tgz"),
    ] {
        fixture.add(
            package,
            "meta.yaml",
            &format!(
                "source:\n- url: [{base}/absent/{first}, {base}/e.tgz]\n  sha256: {}\n- url: [{base}/absent/{second}, {base}/g.tgz]\n  sha256: {}\n",
                sha("/e.tgz"),
                sha("/g.tgz")
            ),
        );
    }

    assert_eq!(fixture.fetch().await.expect("fetch"), 6);

    let expected = [
        ("/a-1.0.tar.gz", "a-1.0.tar.gz"),
        ("/b.zip", "b.zip"),
        ("/c.tar.xz", "c.tar.xz"),
        ("/d.tgz", "d.tgz"),
        ("/e.tgz", "f.tgz"),
        ("/g.tgz", "f.tgz"),
    ]
    .map(|(path, file)| (format!("{}-{file}", sha(path)), path.to_string()));
    assert_eq!(fixture.files(), BTreeMap::from(expected));
}

/// Scenario: The bundle has a source that no recipe names.
#[tokio::test]
async fn a_pin_adds_a_source_or_takes_the_place_of_a_binary_rpm() {
    let base = serve();
    let sha = |path: &str| sha256_bytes(path.as_bytes());
    let fixture = Fixture::new(&format!(
        "{}  {base}/gmp-6.tar.bz2  gcc-16.tar.gz\n{}  {base}/libc-2-1.el8.src.rpm  libc-2-1.el8 libc-headers-2-1.el8\n",
        sha("/gmp-6.tar.bz2"),
        sha("/libc-2-1.el8.src.rpm")
    ));
    fixture.add(
        "gcc-16-0",
        "meta.yaml",
        &format!(
            "source:\n  url: {base}/gcc-16.tar.gz\n  sha256: {}\n",
            sha("/gcc-16.tar.gz")
        ),
    );
    fixture.add(
        "sysroot-2-0",
        "meta.yaml",
        &format!(
            "source:\n- url: {base}/libc-2-1.el8.x86_64.rpm\n  sha256: {}\n- url: {base}/libc-headers-2-1.el8.x86_64.rpm\n  sha256: {}\n",
            sha("/libc-2-1.el8.x86_64.rpm"),
            sha("/libc-headers-2-1.el8.x86_64.rpm")
        ),
    );

    fixture.fetch().await.expect("fetch");

    let expected = ["/gcc-16.tar.gz", "/gmp-6.tar.bz2", "/libc-2-1.el8.src.rpm"]
        .map(|path| (format!("{}-{}", sha(path), &path[1..]), path.to_string()));
    assert_eq!(fixture.files(), BTreeMap::from(expected));
}

/// Scenarios: A server closes the first connection. A server that never answers. An archive with a
/// wrong SHA-256.
#[tokio::test]
async fn a_download_tries_again_after_a_network_error_or_an_http_error_status_only() {
    use Fault::{LostConnection, LostInTheBody, Status};
    const MISMATCH: &str = "sha256 mismatch";
    let good = sha256_bytes(b"/a.tgz");
    let other = "a".repeat(64);
    let fetch = async |faults: &[Fault], paths: &[&str], sha256: &str| {
        let (base, count) = serve_after(faults.to_vec());
        let fixture = Fixture::new("");
        let urls: Vec<_> = paths.iter().map(|path| format!("{base}{path}")).collect();
        let recipe = format!(
            "source:\n  url: [{}]\n  sha256: {sha256}\n",
            urls.join(", ")
        );
        fixture.add("a-1.0-0", "meta.yaml", &recipe);
        let result = fixture.fetch().await.map_err(|err| err.to_string());
        (result, count.load(Ordering::SeqCst))
    };
    let (lost, status, body, always, wrong, lost_wrong, mixed) = tokio::join!(
        fetch(&[LostConnection], &["/a.tgz"], &good),
        fetch(&[Status("403 Forbidden")], &["/a.tgz"], &good),
        fetch(&[LostInTheBody], &["/a.tgz"], &good),
        fetch(&[LostConnection; 3], &["/a.tgz"], &good),
        fetch(&[], &["/a.tgz"], &other),
        fetch(&[LostConnection], &["/a.tgz"], &other),
        fetch(&[], &["/a.tgz", "/absent/a.tgz"], &other),
    );

    for recovered in [lost, status, body] {
        assert_eq!(recovered, (Ok(1), 2));
    }
    for ((result, connections), causes, expected) in [
        (always, &["network error for http://127.0.0.1"][..], 3),
        (wrong, &[MISMATCH], 1),
        (lost_wrong, &[MISMATCH], 2),
        (mixed, &[MISMATCH, "404 Not Found"], 6),
    ] {
        let err = result.expect_err("no archive with the SHA-256");
        for cause in causes {
            assert!(err.contains(cause), "{cause}: {err}");
        }
        assert_eq!(connections, expected, "{err}");
    }
}

/// Scenario: A server that takes the connection and is silent.
///
/// The clock of tokio is paused: it goes to the next timer when nothing else can run.
#[tokio::test(start_paused = true)]
async fn a_silent_server_does_not_take_the_time_of_the_job() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let fixture = Fixture::new("");
    let sha256 = "a".repeat(64);
    let recipe = format!("source:\n  url: http://127.0.0.1:{port}/a.tgz\n  sha256: {sha256}\n");
    fixture.add("a-1.0-0", "meta.yaml", &recipe);

    let start = tokio::time::Instant::now();
    let err = fixture.fetch().await.expect_err("no answer").to_string();

    assert!(err.contains("network error for http://127.0.0.1"), "{err}");
    let elapsed = start.elapsed().as_secs();
    assert!(elapsed <= 3 * (15 + 60) + 3 + 6 + 1, "{elapsed} s");
}

/// Scenario: A source that cannot be complete stops the job.
#[tokio::test]
async fn a_source_that_cannot_be_complete_stops_the_command() {
    let base = serve();
    let good = sha256_bytes(b"/a.tar.gz");
    let rpm = "https://example.org/libc-headers-2.28-236.el8_9.13.x86_64.rpm";
    let same_release = format!(
        "{good}  https://example.org/other-2.28-236.el8_9.13.src.rpm  other-2.28-236.el8_9.13\n"
    );
    let binary_pin =
        format!("{good}  https://example.org/libc.rpm  libc-headers-2.28-236.el8_9.13\n");
    let unused_pin = format!("{good}  {base}/gmp.tar.bz2  a.tar.gz gcc-16.tar.gz\n");
    for (recipe, pins, cause) in [
        ("build: {}\n".to_string(), "", "the recipe names no source"),
        (
            format!("source:\n  url: {base}/a.tar.gz\n"),
            "",
            "a source has no URL or no sha256",
        ),
        (
            format!("source:\n- url: {base}/a.tar.gz\n  sha256: {good}\n- path: ../x\n"),
            "",
            "a source has no URL or no sha256",
        ),
        (
            format!("source:\n  url: file:///etc/passwd\n  sha256: {good}\n"),
            "",
            "file:///etc/passwd is not at a http URL",
        ),
        (
            format!("source:\n  url: {base}/other.tar.gz\n  sha256: {good}\n"),
            "",
            "other.tar.gz: ",
        ),
        (
            format!("source:\n  url: {rpm}\n  sha256: {good}\n"),
            &same_release,
            "no source RPM is pinned for libc-headers-2.28-236.el8_9.13.x86_64.rpm",
        ),
        (
            format!("source:\n  url: {rpm}\n  sha256: {good}\n"),
            &binary_pin,
            "libc.rpm is not a source RPM",
        ),
        (
            format!("source:\n  url: {base}/a.tar.gz\n  sha256: {good}\n"),
            &unused_pin,
            "no recipe has the source gcc-16.tar.gz",
        ),
        (
            format!("source:\n  url: {base}/a.tar.gz\n  sha256: {good}\n"),
            "https://example.org/x.src.rpm  a.tar.gz\n",
            "not a line `<sha256>  <url>  <source names>`",
        ),
    ] {
        let fixture = Fixture::new(pins);
        fixture.add("a-1.0-0", "meta.yaml", &recipe);
        let err = fixture.fetch().await.expect_err(cause).to_string();
        assert!(err.contains(cause), "{cause}: {err}");
    }
}
