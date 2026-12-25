//! The source archives of the conda packages in an image (openspec spec `container-images`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;

use inflexa_catalog::dag_common::sha256_bytes;
use inflexa_catalog::image_sources::fetch_recipe_sources;
use tempfile::TempDir;

/// A server that gives the path of each request as the body, and 404 below `/absent/`.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.expect("accept");
            let mut request = [0u8; 4096];
            let read = socket.read(&mut request).unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/");
            let status = if path.starts_with("/absent/") {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let answer = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{path}",
                path.len()
            );
            drop(socket.write_all(answer.as_bytes()));
        }
    });
    format!("http://127.0.0.1:{port}")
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
