//! The license texts of the programs that we ship (openspec spec `license-texts`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use inflexa_catalog::dag_common::sha256_bytes;
use inflexa_catalog::license_texts::{
    CrateRegistry, LicenseTextsInput, Program, RustToolchain, license_texts,
};
use serde_json::json;
use tempfile::TempDir;

const LINUX: &str = "x86_64-unknown-linux-musl";
const MAC: &str = "aarch64-apple-darwin";

/// A license text that is long enough to be one.
fn license(owner: &str) -> String {
    format!(
        "Copyright (c) {owner}\n\n{}",
        "Permission is granted. ".repeat(12)
    )
}

/// Serve each path of `files` on localhost. The first `faults` requests get the status 503.
fn serve(files: BTreeMap<String, Vec<u8>>, mut faults: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.expect("accept");
            let mut request = [0u8; 4096];
            let read = socket.read(&mut request).unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/");
            let (status, body) = match files.get(path) {
                _ if faults > 0 => ("503 Service Unavailable", &[][..]),
                Some(body) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", &[][..]),
            };
            faults = faults.saturating_sub(1);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            drop(socket.write_all(&[head.as_bytes(), body].concat()));
        }
    });
    format!("http://127.0.0.1:{port}")
}

struct Fixture {
    dir: TempDir,
    served: BTreeMap<String, Vec<u8>>,
    faults: usize,
}

impl Fixture {
    /// A program `app` with a library `data`, and no crate of crates.io yet.
    fn new() -> Self {
        let fixture = Self {
            dir: TempDir::new().expect("tempdir"),
            served: BTreeMap::new(),
            faults: 0,
        };
        fixture.write("app/LICENSE", &license("the app"));
        fixture.write("app/src/main.rs", "fn main() {}\n");
        fixture.write(
            "app/data/Cargo.toml",
            "[package]\nname = \"data\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        fixture.write("app/data/src/lib.rs", "");
        fixture.write("app/data/src/names/LICENSE", &license("the names"));
        fixture.write("app/data/tests/LICENSE", &license("a test of data"));
        fixture.write("texts/index.toml", "repository = []\n");
        fixture.write("texts/musl.txt", "the notice of musl");
        fixture.write(
            "rust/COPYRIGHT-library.html",
            "<html><head><title>hidden</title></head><p>License: MIT</p>\n<pre>Rust &lt;dev&#64;rust&gt;</pre></html>",
        );
        fixture.write("rust/licenses/MIT.txt", "the MIT text of Rust");
        fixture.write("rust/licenses/OFL-1.1.txt", "the text of a font");
        fixture
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    /// Put a crate on the fake crates.io, and in the folder that `cargo` reads in its place.
    fn add_crate(&mut self, name: &str, version: &str, package: &str, files: &[(&str, &str)]) {
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2024\"\n{package}"
        );
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let all = [("Cargo.toml", manifest.as_str()), ("src/lib.rs", "")];
        for (path, text) in all.iter().chain(files) {
            self.write(&format!("vendor/{name}-{version}/{path}"), text);
            let mut header = tar::Header::new_gnu();
            header.set_size(u64::try_from(text.len()).expect("size"));
            header.set_mode(0o644);
            tar.append_data(
                &mut header,
                format!("{name}-{version}/{path}"),
                text.as_bytes(),
            )
            .expect("append");
        }
        let archive = tar.into_inner().expect("tar").finish().expect("gzip");
        let checksum = sha256_bytes(&archive);
        self.write(
            &format!("vendor/{name}-{version}/.cargo-checksum.json"),
            &json!({"files": {}, "package": checksum}).to_string(),
        );
        // The folders of the sparse index of `cargo`.
        let index = match name.len() {
            1 => format!("/index/1/{name}"),
            2 => format!("/index/2/{name}"),
            3 => format!("/index/3/{}/{name}", &name[..1]),
            _ => format!("/index/{}/{}/{name}", &name[..2], &name[2..4]),
        };
        let line = json!({"name": name, "vers": version, "cksum": checksum}).to_string() + "\n";
        self.served
            .entry(index)
            .or_default()
            .extend_from_slice(line.as_bytes());
        self.served
            .insert(format!("/crates/{name}/{name}-{version}.crate"), archive);
    }

    /// Give `app` these dependencies, and make its lock file with the real `cargo`.
    fn lock(&self, dependencies: &str) {
        self.lock_with(dependencies, &["--offline"]);
    }

    fn lock_with(&self, dependencies: &str, flags: &[&str]) {
        self.write(
            "app/Cargo.toml",
            &format!(
                "[package]\nname = \"app\"\nversion = \"1.2.3\"\nedition = \"2024\"\n\
                 [workspace]\nmembers = [\"data\"]\n\
                 [dependencies]\ndata = {{ path = \"data\" }}\n{dependencies}"
            ),
        );
        self.write(
            "app/.cargo/config.toml",
            "[source.crates-io]\nreplace-with = \"vendor\"\n[source.vendor]\ndirectory = \"../vendor\"\n",
        );
        fs::create_dir_all(self.path("vendor")).expect("mkdir");
        let output = Command::new("cargo")
            .arg("generate-lockfile")
            .args(flags)
            .env("CARGO_HOME", self.path("cargo-home"))
            .current_dir(self.path("app"))
            .output()
            .expect("cargo");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Run the command itself, with a `CARGO_HOME` that goes away with the fixture.
    fn run_command(&self, out: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"))
            .args(["license-texts", "--package", "app", "--target", LINUX])
            .args([Path::new("--source"), &self.path("app")])
            .args([Path::new("--texts"), &self.path("texts")])
            .args([Path::new("--out"), out])
            .env("CARGO_HOME", self.path("cargo-home"))
            .output()
            .expect("inflexa-catalog")
    }

    async fn run(&self, program: Program) -> inflexa_catalog::Result<String> {
        let server = serve(self.served.clone(), self.faults);
        license_texts(&LicenseTextsInput {
            program: &program,
            source: &self.path("app"),
            texts: &self.path("texts"),
            rust: &RustToolchain {
                version: "rustc 1.2.3".to_string(),
                docs: self.path("rust"),
            },
            registry: CrateRegistry {
                index_url: &format!("{server}/index"),
                archives_url: &format!("{server}/crates"),
            },
        })
        .await
    }

    async fn run_app(&self, targets: &[&str]) -> inflexa_catalog::Result<String> {
        self.run(Program::Package {
            name: "app".to_string(),
            targets: targets.iter().map(ToString::to_string).collect(),
        })
        .await
    }
}

const MIT: &str = "license = \"MIT\"\nrepository = \"https://example.org/a/b.git\"\n";

/// An ELF file with the sections `.shstrtab` and `section`.
fn elf(section: &str, content: &[u8]) -> Vec<u8> {
    let names = format!("\0.shstrtab\0{section}\0");
    let names_at = 64;
    let content_at = names_at + names.len();
    let headers_at = content_at + content.len();
    let mut out = b"\x7fELF\x02\x01\x01".to_vec();
    out.resize(16, 0);
    let word = |value: usize| u64::try_from(value).expect("offset").to_le_bytes();
    for half in [3u16, 62] {
        out.extend(half.to_le_bytes());
    }
    out.extend(1u32.to_le_bytes());
    out.extend([word(0), word(0), word(headers_at)].concat());
    out.extend(0u32.to_le_bytes());
    for half in [64u16, 56, 0, 64, 3, 1] {
        out.extend(half.to_le_bytes());
    }
    out.extend(names.as_bytes());
    out.extend(content);
    let mut header = |name: u32, kind: u32, at: usize, size: usize| {
        out.extend(name.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend([word(0), word(0), word(at), word(size)].concat());
        out.extend(0u64.to_le_bytes());
        out.extend([word(1), word(0)].concat());
    };
    header(0, 0, 0, 0);
    header(1, 3, names_at, names.len());
    header(11, 1, content_at, content.len());
    out
}

fn audited(path: &Path, packages: &serde_json::Value) -> Program {
    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    zlib.write_all(json!({"packages": packages}).to_string().as_bytes())
        .expect("zlib");
    let section = zlib.finish().expect("zlib");
    fs::write(path, elf(".dep-v0", &section)).expect("write binary");
    Program::Binary(path.to_path_buf())
}

/// `cargo tree` marks a second place of a crate with `(*)`, with color codes if the color is on. The
/// test runs itself again to set the variable, because a process cannot safely change its own.
#[tokio::test]
async fn a_crate_in_two_places_is_read_with_the_color_on() {
    if std::env::var("CARGO_TERM_COLOR").as_deref() != Ok("always") {
        let output = Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "a_crate_in_two_places_is_read_with_the_color_on"])
            .env("CARGO_TERM_COLOR", "always")
            .output()
            .expect("test binary");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}"
        );
        return;
    }
    let mut fixture = Fixture::new();
    let text = license("the authors");
    let files = [("LICENSE", text.as_str())];
    // `cargo tree` marks only a repeated crate that has a dependency.
    let needs = |name: &str| format!("{MIT}[dependencies]\n{name} = \"1\"\n");
    fixture.add_crate("leaf", "1.0.0", MIT, &files);
    fixture.add_crate("shared", "1.0.0", &needs("leaf"), &files);
    fixture.add_crate("user", "1.0.0", &needs("shared"), &files);
    fixture.lock("shared = \"1\"\nuser = \"1\"\n");

    let out = fixture.run_app(&[LINUX]).await.expect("license texts");

    assert!(out.contains("shared 1.0.0, MIT\n"), "{out}");
}

/// Scenario: The crates of our program are in the file for each target.
#[tokio::test]
async fn the_file_has_the_crates_of_each_target() {
    let mut fixture = Fixture::new();
    for name in ["common", "maconly", "winonly", "buildonly", "testonly"] {
        let text = license(name);
        fixture.add_crate(name, "1.0.0", MIT, &[("LICENSE", &text)]);
    }
    fixture.add_crate(
        "macros",
        "2.0.0",
        "license = \"MIT\"\n[lib]\nproc-macro = true\n",
        &[("LICENSE", &license("macros"))],
    );
    fixture.lock(
        "common = \"1\"\nmacros = \"2\"\n\
         [target.'cfg(target_os = \"macos\")'.dependencies]\nmaconly = \"1\"\n\
         [target.'cfg(windows)'.dependencies]\nwinonly = \"1\"\n\
         [build-dependencies]\nbuildonly = \"1\"\n[dev-dependencies]\ntestonly = \"1\"\n",
    );

    let text = fixture.run_app(&[LINUX, MAC]).await.expect("license texts");
    assert!(text.starts_with("License texts of app 1.2.3\n"), "{text}");
    for name in [
        "common 1.0.0, MIT",
        "maconly 1.0.0, MIT",
        "macros 2.0.0, MIT",
    ] {
        assert!(text.contains(&format!("\n{name}\n")), "no {name}:\n{text}");
    }
    assert!(
        text.contains("/crates/common/common-1.0.0.crate\n"),
        "{text}"
    );
    assert!(text.contains(license("common").trim_end()), "{text}");
    for name in ["winonly", "buildonly", "testonly"] {
        assert!(
            !text.contains(name),
            "{name} is not in the program:\n{text}"
        );
    }

    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    assert!(!text.contains("maconly"), "{text}");
}

/// Scenario: The crates of a binary with an audit list are in the file.
#[tokio::test]
async fn the_file_has_the_crates_of_a_binary() {
    let mut fixture = Fixture::new();
    fixture.add_crate("updated", "1.0.0", MIT, &[("LICENSE", &license("old"))]);
    fixture.lock("updated = \"1\"\n");
    fixture.add_crate("updated", "1.0.1", MIT, &[("LICENSE", &license("new"))]);
    let binary = fixture.path("binary");
    let app = json!({"name": "app", "version": "1.2.3", "source": "local", "root": true});
    let updated = json!({"name": "updated", "version": "1.0.1", "source": "crates.io"});

    let program = audited(&binary, &json!([app, updated]));
    let text = fixture.run(program).await.expect("license texts");
    assert!(text.starts_with("License texts of app 1.2.3\n"), "{text}");
    assert!(text.contains("\nupdated 1.0.1, MIT\n"), "{text}");
    assert!(!text.contains("updated 1.0.0"), "{text}");

    let git = json!({"name": "forked", "version": "3.0.0", "source": "git"});
    let error = fixture.run(audited(&binary, &json!([app, git]))).await;
    let error = error.expect_err("a crate from git").to_string();
    assert!(error.contains("forked 3.0.0 is from git"), "{error}");

    fs::write(&binary, elf(".text", b"code")).expect("write binary");
    let error = fixture.run(Program::Binary(binary)).await;
    let error = error.expect_err("no list").to_string();
    assert!(error.contains("no section .dep-v0"), "{error}");
}

/// Scenario: A notice and a vendored license are in the file.
#[tokio::test]
async fn the_file_has_notices_and_vendored_licenses() {
    let mut fixture = Fixture::new();
    fixture.add_crate(
        "native",
        "1.0.0",
        MIT,
        &[
            ("LICENSE", &license("native")),
            ("NOTICE", "This product has software of somebody."),
            ("zlib/COPYING", "the text of zlib"),
            ("src/data/zlib-license.txt", "the text of the data"),
            (".licenses/first-owner", "the text of the first owner"),
            ("tests/data/LICENSE", "the text of a test"),
            ("src/license.rs", "// code"),
        ],
    );
    fixture.lock("native = \"1\"\n");
    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    for part in [
        "This product has software of somebody.",
        "the text of zlib",
        "the text of the first owner",
        "the text of the data",
        "] zlib/COPYING\n",
    ] {
        assert!(text.contains(part), "no {part:?}:\n{text}");
    }
    assert!(!text.contains("the text of a test"), "{text}");
    assert!(!text.contains("license.rs"), "{text}");
}

/// Scenario: A crate under the Mozilla Public License has its source.
#[tokio::test]
async fn the_file_gives_the_source_of_mpl_crates() {
    let mut fixture = Fixture::new();
    let mpl = "license = \"LGPL-3.0-or-later OR MPL-2.0\"\n";
    fixture.add_crate("queue", "2.7.0", mpl, &[("LICENSE", &license("queue"))]);
    fixture.add_crate("other", "1.0.0", MIT, &[("LICENSE", &license("other"))]);
    fixture.lock("queue = \"2\"\nother = \"1\"\n");
    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    let start = text
        .find("\nSource code under the Mozilla")
        .expect("section");
    let end = text.find("\nCrates\n").expect("crates");
    let section = &text[start..end];
    assert!(section.contains("\nqueue 2.7.0\n"), "{section}");
    assert!(
        section.contains("/crates/queue/queue-2.7.0.crate\n"),
        "{section}"
    );
    assert!(!section.contains("other"), "{section}");
}

/// Requirement: The file has the parts that are not crates.
#[tokio::test]
async fn the_file_has_the_data_the_rust_library_and_musl() {
    let fixture = Fixture::new();
    fixture.lock("");
    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    for part in [
        "] LICENSE\n",
        "] data/src/names/LICENSE\n",
        "Copyright (c) the names",
        "texts of rustc 1.2.3",
        "License: MIT\nRust <dev@rust>",
        "the MIT text of Rust",
        "the notice of musl",
    ] {
        assert!(text.contains(part), "no {part:?}:\n{text}");
    }
    for part in ["a test of data", "hidden", "the text of a font"] {
        assert!(!text.contains(part), "{part:?} is there:\n{text}");
    }
    let text = fixture.run_app(&[MAC]).await.expect("license texts");
    assert!(!text.contains("musl"), "{text}");
}

/// Scenarios: Two crates have no text. A crate changes its license.
#[tokio::test]
async fn a_crate_without_a_license_text_stops_the_command() {
    let mut fixture = Fixture::new();
    fixture.add_crate("silent", "1.0.0", MIT, &[("COPYRIGHT", &license("silent"))]);
    fixture.add_crate("pointer", "2.0.0", MIT, &[("LICENSE", "../LICENSE")]);
    fixture.lock("silent = \"1\"\npointer = \"2\"\n");
    let error = fixture.run_app(&[LINUX]).await;
    let error = error.expect_err("no text").to_string();
    for name in ["silent 1.0.0", "pointer 2.0.0"] {
        let message = format!("{name} has no license text");
        assert!(error.contains(&message), "{error}");
    }

    let entry = |license: &str| {
        format!(
            "[[repository]]\nurl = \"https://example.org/a/b\"\nlicense = \"{license}\"\n\
             texts = [\"b.txt\"]\nsource = \"https://example.org/a/b/tree/1\"\n"
        )
    };
    fixture.write("texts/b.txt", &license("the owner of b"));
    fixture.write("texts/index.toml", &entry("Apache-2.0"));
    let error = fixture.run_app(&[LINUX]).await;
    let error = error.expect_err("another license").to_string();
    assert!(
        error.contains("silent 1.0.0 has no license text"),
        "{error}"
    );

    fixture.write("texts/index.toml", &entry("MIT").replace("\"b.txt\"", ""));
    let error = fixture.run_app(&[LINUX]).await;
    let error = error.expect_err("an entry with no text").to_string();
    assert!(
        error.contains("silent 1.0.0 has no license text"),
        "{error}"
    );

    let notice = "texts = []\nnotices = [\"n.txt\"]";
    fixture.write("texts/n.txt", &license("the notice of b"));
    fixture.write(
        "texts/index.toml",
        &entry("MIT").replace("texts = [\"b.txt\"]", notice),
    );
    let error = fixture.run_app(&[LINUX]).await;
    let error = error.expect_err("only a notice").to_string();
    assert!(
        error.contains("silent 1.0.0 has no license text"),
        "{error}"
    );

    let texts = "texts = [\"b.txt\"]\nnotices = [\"n.txt\"]";
    fixture.write(
        "texts/index.toml",
        &entry("MIT").replace("texts = [\"b.txt\"]", texts),
    );
    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    assert!(text.contains("Copyright (c) the owner of b"), "{text}");
    assert!(text.contains("Copyright (c) the notice of b"), "{text}");
    let source = "] from https://example.org/a/b/tree/1\n";
    assert_eq!(text.matches(source).count(), 2, "{text}");
}

#[tokio::test]
async fn the_index_can_fail_one_time() {
    let mut fixture = Fixture::new();
    fixture.add_crate("common", "1.0.0", MIT, &[("LICENSE", &license("common"))]);
    fixture.lock("common = \"1\"\n");
    fixture.faults = 1;
    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    assert!(text.contains("\ncommon 1.0.0, MIT\n"), "{text}");
}

/// Scenario: The license of vendored code is not the license of the crate.
#[tokio::test]
async fn a_vendored_license_does_not_replace_the_license_of_the_crate() {
    let mut fixture = Fixture::new();
    let text = license("somebody");
    fixture.add_crate("holder", "1.0.0", MIT, &[("src/vendor/LICENSE", &text)]);
    fixture.add_crate("heir", "1.0.0", MIT, &[(".licenses/first-owner", &text)]);
    fixture.add_crate("reuse", "1.0.0", MIT, &[("LICENSES/MIT.txt", &text)]);
    fixture.lock("holder = \"1\"\nheir = \"1\"\nreuse = \"1\"\n");
    let error = fixture.run_app(&[LINUX]).await;
    let error = error.expect_err("no own license").to_string();
    for name in ["holder", "heir"] {
        let message = format!("{name} 1.0.0 has no license text");
        assert!(error.contains(&message), "{error}");
    }
    assert!(!error.contains("reuse"), "{error}");
}

/// Scenario: The license of the data is empty.
#[tokio::test]
async fn an_empty_text_stops_the_command() {
    for path in [
        "app/data/src/names/LICENSE",
        "texts/musl.txt",
        "rust/licenses/MIT.txt",
    ] {
        let fixture = Fixture::new();
        fixture.lock("");
        fixture.write(path, " \n");
        let error = fixture.run_app(&[LINUX]).await;
        let error = error.expect_err(path).to_string();
        assert!(error.contains(&format!("{path} is empty")), "{error}");
    }
}

/// Scenario: Two crates have no text (there is no file).
#[test]
fn a_failed_command_writes_no_file() {
    let fixture = Fixture::new();
    fixture.write(
        "app/Cargo.toml",
        "[package]\nname = \"other\"\nversion = \"1.0.0\"\n",
    );
    let out = fixture.path("licenses.txt");
    let output = fixture.run_command(&out);
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(
        error.contains("cargo tree for x86_64-unknown-linux-musl"),
        "{error}"
    );
    assert!(!out.exists());
}

/// A crate that has no archive and no source tree here stops the command.
#[tokio::test]
async fn a_crate_from_another_place_stops_the_command() {
    let fixture = Fixture::new();
    fixture.write(
        "forked/Cargo.toml",
        "[package]\nname = \"forked\"\nversion = \"3.0.0\"\nedition = \"2024\"\n",
    );
    fixture.write("forked/src/lib.rs", "");
    for args in [
        &["init", "--quiet"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "t",
        ],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(fixture.path("forked"))
            .status();
        assert!(status.expect("git").success(), "{args:?}");
    }
    let url = format!("file://{}", fixture.path("forked").display());
    // `cargo --offline` refuses the first clone of a repository.
    fixture.lock_with(&format!("forked = {{ git = \"{url}\" }}\n"), &[]);
    let output = fixture.run_command(&fixture.path("licenses.txt"));
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(error.contains("is not from crates.io"), "{error}");

    let binary = fixture.path("binary");
    let app = json!({"name": "app", "version": "1.2.3", "source": "local", "root": true});
    let gone = json!({"name": "gone", "version": "1.0.0", "source": "local"});
    let error = fixture.run(audited(&binary, &json!([app, gone]))).await;
    let error = error.expect_err("no source").to_string();
    assert!(error.contains("has no crate gone"), "{error}");
}

#[tokio::test]
async fn a_crate_can_have_a_short_name_and_cannot_add_a_line() {
    let mut fixture = Fixture::new();
    let two_lines = "license = \"MIT\\nfalse 9.9.9, MIT\"\n";
    for name in ["a", "ab", "abc"] {
        fixture.add_crate(name, "1.0.0", two_lines, &[("LICENSE", &license(name))]);
    }
    fixture.lock("a = \"1\"\nab = \"1\"\nabc = \"1\"\n");
    let text = fixture.run_app(&[LINUX]).await.expect("license texts");
    for name in ["a", "ab", "abc"] {
        let line = format!("\n{name} 1.0.0, MIT false 9.9.9, MIT\n");
        assert!(text.contains(&line), "{text}");
    }
}
