//! The source archive of each published package (openspec spec `dag-ci-r2-publish`).

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use flate2::read::GzDecoder;
use inflexa_catalog::dag_common::{sha256_bytes, sha256_file};
use inflexa_catalog::sources::{
    DEFAULT_FETCH_SOURCES_OPTS, FetchSourcesOpts, fetch_sources, pair_sources,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use walkdir::WalkDir;

const NO_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

struct Recipes(TempDir);

impl Recipes {
    fn new() -> Self {
        Self(TempDir::new().expect("tempdir"))
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.path().join(rel)
    }

    /// `source` is the YAML list of `source:`.
    fn add(&self, dir: &str, name: &str, source: &str) {
        let recipe_dir = self.path(dir).join(name);
        fs::create_dir_all(&recipe_dir).expect("mkdir");
        fs::write(
            recipe_dir.join("recipe.yaml"),
            format!("package:\n  name: {name}\n  version: \"1.0\"\n{source}build:\n  number: 0\n"),
        )
        .expect("write recipe");
        fs::write(self.path(dir).join("build-order.json"), "{}").expect("write order");
    }

    async fn fetch(&self, dirs: &[&str], out: &str) -> inflexa_catalog::Result<usize> {
        let dirs: Vec<PathBuf> = dirs.iter().map(|dir| self.path(dir)).collect();
        // The servers and the repositories of these tests are on this machine.
        let opts = FetchSourcesOpts {
            schemes: &["https", "http", "file"],
            ..DEFAULT_FETCH_SOURCES_OPTS
        };
        let manifest = self.path(&format!("{out}.sha256"));
        fetch_sources(&dirs, &self.path(out), &manifest, &opts).await
    }
}

/// A server that gives each route, and 404 for each other path.
async fn serve(routes: &[(&str, &[u8])]) -> String {
    let routes: BTreeMap<String, Vec<u8>> = routes
        .iter()
        .map(|(path, body)| ((*path).to_string(), body.to_vec()))
        .collect();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0u8; 4096];
            let read = socket.read(&mut request).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or("/");
            let (status, body) = routes
                .get(path)
                .map_or(("404 Not Found", &b""[..]), |body| ("200 OK", body));
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if socket.write_all(head.as_bytes()).await.is_ok() {
                drop(socket.write_all(body).await);
            }
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn archive_source(urls: &[String], sha256: &str) -> String {
    let urls: String = urls.iter().map(|url| format!("  - {url}\n")).collect();
    format!("source:\n- url:\n{urls}  sha256: {sha256}\n")
}

fn fetch_sources_command(recipes: &Recipes, out: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"));
    command
        .arg("fetch-sources")
        .arg("--recipes-dir")
        .arg(recipes.path("linux-64"))
        .arg("--out-dir")
        .arg(recipes.path(out))
        .arg("--manifest-out")
        .arg(recipes.path(&format!("{out}.sha256")));
    command
}

struct Repo(TempDir);

impl Repo {
    fn new() -> Self {
        let repo = Self(TempDir::new().expect("tempdir"));
        repo.git(&["init", "--quiet", "--initial-branch", "main"]);
        repo
    }

    /// `git` in this repository, also when a git hook runs the tests.
    fn command(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(self.0.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE");
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self
            .command()
            .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("utf-8")
            .trim()
            .to_string()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn commit(&self) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", "c"]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// macOS has no file with a name that is not UTF-8.
    fn add_to_index(&self, mode: &str, path: &[u8], content: impl AsRef<[u8]>) {
        let blob = TempDir::new().expect("tempdir");
        let blob = blob.path().join("blob");
        fs::write(&blob, content).expect("write blob");
        let oid = self.git(&["hash-object", "-w", blob.to_str().expect("utf-8")]);
        let entry = [format!("{mode} {oid}\t").as_bytes(), path, b"\0"].concat();
        fs::write(&blob, entry).expect("write entry");
        let status = self
            .command()
            .args(["update-index", "-z", "--index-info"])
            .stdin(fs::File::open(&blob).expect("open entry"))
            .status()
            .expect("run git");
        assert!(status.success());
    }

    /// The hash of the object that `git args` makes from `input`.
    fn object(&self, args: &[&str], input: &str) -> String {
        let file = TempDir::new().expect("tempdir");
        let file = file.path().join("input");
        fs::write(&file, input).expect("write input");
        let output = self
            .command()
            .args(args)
            .stdin(fs::File::open(&file).expect("open input"))
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout)
            .expect("utf-8")
            .trim()
            .to_string()
    }

    fn source(&self, rev: &str) -> String {
        format!(
            "source:\n- git: file://{}\n  rev: {rev}\n",
            self.0.path().display()
        )
    }
}

fn path_with_bytes(bytes: usize) -> String {
    (1..=bytes)
        .map(|byte| if byte % 1000 == 0 { '/' } else { 'p' })
        .collect()
}

/// Path, mode, and content (or link target) of each entry.
fn entries(archive: &Path) -> BTreeMap<Vec<u8>, (u32, Vec<u8>)> {
    let file = fs::File::open(archive).expect("open archive");
    let mut archive = tar::Archive::new(GzDecoder::new(file));
    archive
        .entries()
        .expect("entries")
        .map(|entry| {
            let mut entry = entry.expect("entry");
            assert_eq!(entry.header().mtime().expect("mtime"), 0);
            let path = entry.path_bytes().into_owned();
            let mode = entry.header().mode().expect("mode");
            let mut content = Vec::new();
            entry.read_to_end(&mut content).expect("content");
            if let Some(target) = entry.link_name_bytes() {
                content = [b"-> ", &*target].concat();
            }
            (path, (mode, content))
        })
        .collect()
}

/// Scenario: A package of CRAN has the archive of the lock.
#[tokio::test]
async fn an_archive_has_the_sha256_of_the_recipe() {
    let recipes = Recipes::new();
    let good = sha256_bytes(b"GOOD");
    let base = serve(&[
        ("/other/a_1.0.tar.gz", b"OTHER"),
        ("/Archive/a_1.0.tar.gz", b"GOOD"),
        (
            "/packages/3.24/bioc/src/contrib/Archive/b/b_1.0.tar.gz",
            b"GOOD B",
        ),
    ])
    .await;
    recipes.add(
        "linux-64",
        "r-a",
        &archive_source(
            &[
                format!("{base}/absent/a_1.0.tar.gz"),
                format!("{base}/other/a_1.0.tar.gz"),
                format!("{base}/Archive/a_1.0.tar.gz"),
            ],
            &good,
        ),
    );
    recipes.add(
        "linux-aarch64",
        "r-b",
        &archive_source(
            &[format!(
                "{base}/packages/3.24/bioc/src/contrib/b_1.0.tar.gz"
            )],
            &sha256_bytes(b"GOOD B"),
        ),
    );

    let count = recipes
        .fetch(&["linux-64", "linux-aarch64"], "out")
        .await
        .expect("fetch");

    assert_eq!(count, 2);
    let read = |file: &str| fs::read(recipes.path("out").join(file)).expect("read source");
    assert_eq!(read("r-a-1.0.source.tar.gz"), b"GOOD");
    assert_eq!(read("r-b-1.0.source.tar.gz"), b"GOOD B");
    assert_eq!(
        fs::read_to_string(recipes.path("out.sha256")).expect("manifest"),
        format!(
            "{good}  r-a-1.0.source.tar.gz\n{}  r-b-1.0.source.tar.gz\n",
            sha256_bytes(b"GOOD B")
        )
    );
}

#[tokio::test]
async fn an_archive_with_other_bytes_stops_the_command() {
    let recipes = Recipes::new();
    let base = serve(&[("/a_1.0.tar.gz", b"OTHER")]).await;
    let good = sha256_bytes(b"GOOD");
    recipes.add(
        "linux-64",
        "r-a",
        &archive_source(&[format!("{base}/a_1.0.tar.gz")], &good),
    );
    let err = recipes
        .fetch(&["linux-64"], "out")
        .await
        .expect_err("other bytes")
        .to_string();
    assert!(err.contains("r-a: ") && err.contains(&good), "{err}");
    assert!(!recipes.path("out.sha256").exists());
}

#[tokio::test]
async fn packages_with_equal_archives_each_get_the_archive() {
    let recipes = Recipes::new();
    let base = serve(&[("/a_1.0.tar.gz", b"GOOD")]).await;
    let names: Vec<String> = (0..16).map(|n| format!("r-a{n}")).collect();
    for name in &names {
        let source = archive_source(&[format!("{base}/a_1.0.tar.gz")], &sha256_bytes(b"GOOD"));
        recipes.add("linux-64", name, &source);
    }
    recipes.fetch(&["linux-64"], "out").await.expect("fetch");
    for name in &names {
        let archive = recipes.path(&format!("out/{name}-1.0.source.tar.gz"));
        assert_eq!(fs::read(archive).expect("read source"), b"GOOD", "{name}");
    }
}

/// Scenario: A git source gives the same bytes two times.
#[tokio::test]
async fn a_commit_gives_the_same_bytes_after_the_branch_moved() {
    let repo = Repo::new();
    repo.write("DESCRIPTION", "Package: a\n");
    let rev = repo.commit();
    let recipes = Recipes::new();
    recipes.add("linux-64", "r-a", &repo.source(&rev));
    // A compiled package has its recipe in the directory of each platform.
    recipes.add("linux-aarch64", "r-a", &repo.source(&rev));

    recipes
        .fetch(&["linux-64", "linux-aarch64"], "one")
        .await
        .expect("first run");
    repo.write("DESCRIPTION", "Package: moved\n");
    repo.commit();
    recipes
        .fetch(&["linux-64", "linux-aarch64"], "two")
        .await
        .expect("second run");

    let one = recipes.path("one/r-a-1.0.source.tar.gz");
    assert_eq!(
        sha256_file(&one).expect("sha"),
        sha256_file(&recipes.path("two/r-a-1.0.source.tar.gz")).expect("sha")
    );
    assert_eq!(
        entries(&one),
        BTreeMap::from([(
            format!("r-a-{rev}/DESCRIPTION").into_bytes(),
            (0o644, b"Package: a\n".to_vec())
        )])
    );
    let files: Vec<_> = WalkDir::new(recipes.path("one"))
        .min_depth(1)
        .into_iter()
        .map(|entry| entry.expect("entry").file_name().to_owned())
        .collect();
    assert_eq!(files, ["r-a-1.0.source.tar.gz"], "the repository is gone");
}

/// The bytes are a contract: a run after a crash compares them with the stored object. A new version of
/// `tar` or `zlib-rs` can change them, and then this value changes.
#[tokio::test]
async fn the_bytes_of_an_archive_do_not_depend_on_git_or_on_the_time() {
    let repo = Repo::new();
    repo.write("DESCRIPTION", "Package: a\n");
    // `zlib-rs` gives other bytes for the same file when the file comes in other parts.
    let mut state = 1u32;
    let table: String = (0..60_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            format!("{}\n", state >> 20)
        })
        .collect();
    repo.write("table.csv", &table);
    repo.git(&["add", "--all"]);
    let tree = repo.git(&["write-tree"]);
    // The date and the author are fixed, thus the commit has one hash.
    let output = repo
        .command()
        .args(["commit-tree", &tree, "-m", "c"])
        .envs([
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@example.org"),
            ("GIT_AUTHOR_DATE", "1700000000 +0000"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@example.org"),
            ("GIT_COMMITTER_DATE", "1700000000 +0000"),
        ])
        .output()
        .expect("commit-tree");
    let rev = String::from_utf8(output.stdout)
        .expect("utf-8")
        .trim()
        .to_string();
    repo.git(&["update-ref", "refs/heads/main", &rev]);
    let recipes = Recipes::new();
    recipes.add("linux-64", "r-a", &repo.source(&rev));
    recipes.fetch(&["linux-64"], "out").await.expect("fetch");

    let path = std::env::var("PATH").expect("PATH");
    let git = recipes.path("bin/git");
    fs::create_dir_all(git.parent().expect("parent")).expect("mkdir");
    fs::write(
        &git,
        format!(
            "#!/bin/bash\nset -o pipefail\nexport PATH='{path}'\n\
             echo \"$GIT_ALLOW_PROTOCOL $*\" >> '{calls}'\n\
             export GIT_ALLOW_PROTOCOL=file\n\
             args=(\"${{@/https:\\/\\/repo.test/file://{repo}}}\")\n\
             if [[ \" $* \" == *' cat-file '* ]]; then git \"$@\" | perl -e 'while (sysread STDIN, $b, 777) {{ syswrite STDOUT, $b; select undef, undef, undef, 0.001 }}'; else git \"${{args[@]}}\"; fi\n",
            calls = recipes.path("calls").display(),
            repo = repo.0.path().display()
        ),
    )
    .expect("write stub");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).expect("chmod");
    let source = format!("source:\n- git: https://repo.test\n  rev: {rev}\n");
    recipes.add("linux-64", "r-a", &source);
    let output = fetch_sources_command(&recipes, "parts")
        .env("PATH", format!("{}:{path}", recipes.path("bin").display()))
        // Without the check of the environment, `git` looks for the repository in another place.
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "url.file:///absent.insteadOf")
        .env("GIT_CONFIG_VALUE_0", "file://")
        .output()
        .expect("run fetch-sources");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let calls = fs::read_to_string(recipes.path("calls")).expect("calls of git");
    let fetch = calls.lines().find(|call| call.contains(" fetch "));
    let fetch = fetch.expect("git fetch");
    assert!(
        fetch.starts_with("https ") && fetch.contains(" -c http.lowSpeedTime=60 "),
        "{fetch}"
    );

    let sha256 =
        |out: &str| sha256_file(&recipes.path(out).join("r-a-1.0.source.tar.gz")).expect("sha");
    assert_eq!(sha256("parts"), sha256("out"));
    assert_eq!(
        sha256("out"),
        "f2176907f07da2ca7a18a311f220124d6c852e51eaf57efbc8b80519153bfb4c"
    );
}

/// Scenario: Each file of the commit is in the archive.
#[tokio::test]
async fn an_archive_of_a_commit_has_each_file_with_its_bytes_and_mode() {
    let long = format!("{}/{}.R", "d".repeat(90), "f".repeat(90));
    let repo = Repo::new();
    repo.write(
        ".gitattributes",
        "tests export-ignore\nNEWS export-ignore\nid export-subst\n*.txt text eol=crlf\n",
    );
    repo.write("tests/t.R", "test\n");
    repo.write("NEWS", "news\n");
    repo.write("id", "$Format:%H$\n");
    repo.write("dos.txt", "a\nb\n");
    repo.write("a file.R", "space\n");
    repo.write("empty", "");
    repo.write(&long, "long\n");
    repo.write("configure", "#!/bin/sh\n");
    fs::set_permissions(
        repo.0.path().join("configure"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    symlink("./tests//t.R", repo.0.path().join("link")).expect("symlink");
    repo.git(&["add", "--all"]);
    let not_utf8 = b"caf\xe9".as_slice();
    repo.add_to_index("100644", not_utf8, "latin1\n");
    repo.add_to_index("120000", b"link \xe9", not_utf8);
    let longest_target = "t".repeat(100);
    repo.add_to_index("120000", b"longest link", &longest_target);
    let longest_path = path_with_bytes(8138);
    repo.add_to_index("100644", longest_path.as_bytes(), "longest\n");
    repo.git(&["commit", "--quiet", "--message", "c"]);
    let rev = repo.git(&["rev-parse", "HEAD"]);
    let recipes = Recipes::new();
    recipes.add("linux-64", "r-a", &repo.source(&rev));

    recipes.fetch(&["linux-64"], "out").await.expect("fetch");

    let mut found = entries(&recipes.path("out/r-a-1.0.source.tar.gz"));
    let folder = format!("r-a-{rev}/");
    let mut take = |path: &[u8]| found.remove(&[folder.as_bytes(), path].concat());
    let file = |text: &str| Some((0o644, text.as_bytes().to_vec()));
    assert_eq!(take(b"tests/t.R"), file("test\n"));
    assert_eq!(take(b"NEWS"), file("news\n"));
    assert_eq!(take(b"id"), file("$Format:%H$\n"));
    assert_eq!(take(b"dos.txt"), file("a\nb\n"));
    assert_eq!(take(b"a file.R"), file("space\n"));
    assert_eq!(take(b"empty"), file(""));
    assert_eq!(take(long.as_bytes()), file("long\n"));
    assert_eq!(take(b"configure"), Some((0o755, b"#!/bin/sh\n".to_vec())));
    assert_eq!(take(b"link"), Some((0o777, b"-> ./tests//t.R".to_vec())));
    assert_eq!(take(not_utf8), file("latin1\n"));
    assert_eq!(take(b"link \xe9"), Some((0o777, b"-> caf\xe9".to_vec())));
    assert_eq!(
        take(b"longest link"),
        Some((0o777, format!("-> {longest_target}").into_bytes()))
    );
    assert_eq!(take(longest_path.as_bytes()), file("longest\n"));
    assert!(take(b".gitattributes").is_some());
    assert!(found.is_empty(), "{found:?}");
}

/// Scenario: A source that cannot be complete stops the command.
#[tokio::test]
async fn a_source_that_cannot_be_complete_stops_the_command() {
    let repo = Repo::new();
    repo.write("a", "a\n");
    let rev = repo.commit();
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{rev},libs/sub"),
    ]);
    repo.git(&["commit", "--quiet", "--message", "sub"]);
    let with_submodule = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["rm", "--quiet", "--cached", "libs/sub"]);
    symlink("d".repeat(101), repo.0.path().join("long-link")).expect("symlink");
    let with_long_link = repo.commit();
    repo.git(&["rm", "--quiet", "long-link"]);
    repo.add_to_index("100644", path_with_bytes(8139).as_bytes(), "a\n");
    repo.git(&["commit", "--quiet", "--message", "long path"]);
    let with_long_path = repo.git(&["rev-parse", "HEAD"]);

    let sha = sha256_bytes(b"x");
    let url = "- url:\n  - https://example.org/a_1.0.tar.gz\n";
    for (source, cause) in [
        (String::new(), "r-a has 0 sources"),
        (
            format!("source:\n{url}  sha256: {sha}\n{url}  sha256: {sha}\n"),
            "r-a has 2 sources",
        ),
        (
            format!("source:\n- if: linux\n  then:\n  {url}    sha256: {sha}\n")
                .replace("  - https", "    - https"),
            "unknown field `if`",
        ),
        (
            format!("source:\n{url}"),
            "neither a URL with a sha256 nor a git URL with a commit",
        ),
        (
            repo.source("main"),
            "neither a URL with a sha256 nor a git URL with a commit",
        ),
        (
            format!("source:\n- url:\n  - https://example.org/a_1.0.tar.bz2\n  sha256: {sha}\n"),
            "is not a .tar.gz archive",
        ),
        (
            format!("source:\n{url}  sha256: {sha}\n  if: linux\n"),
            "unknown field `if`",
        ),
        (
            format!("source:\n- url:\n  - ./a_1.0.tar.gz\n  sha256: {sha}\n"),
            "does not start with https://",
        ),
        (repo.source(&with_submodule), "libs/sub is a submodule"),
        (
            repo.source(&with_long_link),
            "the target of the link long-link has more than 100 bytes",
        ),
        (
            repo.source(&with_long_path),
            "its record has more than 8192 bytes",
        ),
        (repo.source(NO_COMMIT), "git failed"),
    ] {
        let recipes = Recipes::new();
        recipes.add("linux-64", "r-a", &source);
        let err = recipes
            .fetch(&["linux-64"], "out")
            .await
            .expect_err(cause)
            .to_string();
        assert!(err.contains("r-a") && err.contains(cause), "{cause}: {err}");
        assert!(!recipes.path("out.sha256").exists(), "{cause}");
    }
}

/// Scenario: A commit that is not safe to extract stops the command.
#[tokio::test]
async fn a_path_that_is_not_safe_to_extract_stops_the_command() {
    let repo = Repo::new();
    let file = repo.object(&["hash-object", "-w", "--stdin"], "x\n");
    let link = repo.object(&["hash-object", "-w", "--stdin"], "/tmp");
    let folder = repo.object(&["mktree"], &format!("100644 blob {file}\tconfig\n"));
    let parent = repo.object(&["mktree"], &format!("040000 tree {folder}\t..\n"));
    // `tar` examines only the first 100 bytes of a path.
    let long = "d".repeat(100);
    for (tree, cause) in [
        (format!("040000 tree {parent}\t{long}\n"), "hasDotdot"),
        (format!("040000 tree {folder}\t.git\n"), "hasDotgit"),
        (format!("040000 tree {folder}\t.GIT\n"), "hasDotgit"),
        (
            format!("120000 blob {link}\ta\n040000 tree {folder}\ta\n"),
            "duplicateEntries",
        ),
    ] {
        let tree = repo.object(&["mktree"], &tree);
        let rev = repo.git(&["commit-tree", &tree, "-m", "c"]);
        repo.git(&["update-ref", "refs/heads/main", &rev]);
        let recipes = Recipes::new();
        recipes.add("linux-64", "r-a", &repo.source(&rev));
        let err = recipes
            .fetch(&["linux-64"], "out")
            .await
            .expect_err(cause)
            .to_string();
        assert!(
            err.contains("r-a: ") && err.contains(cause),
            "{cause}: {err}"
        );
        assert!(!recipes.path("out.sha256").exists(), "{cause}");
    }
}

#[tokio::test]
async fn a_version_that_no_package_can_have_stops_the_command() {
    for version in ["../1.0", "1.0/../..", ""] {
        let recipes = Recipes::new();
        recipes.add("linux-64", "r-a", "");
        let recipe = recipes.path("linux-64/r-a/recipe.yaml");
        let text = fs::read_to_string(&recipe).expect("read recipe");
        let text = text.replace("\"1.0\"", &format!("\"{version}\""));
        fs::write(&recipe, text).expect("write recipe");
        let err = recipes
            .fetch(&["linux-64"], "out")
            .await
            .expect_err(version)
            .to_string();
        assert!(
            err.contains("r-a/recipe.yaml") && err.contains("version"),
            "{version:?}: {err}"
        );
        assert!(!recipes.path("out").exists(), "{version:?}");
    }
}

#[tokio::test]
async fn a_source_has_the_version_that_the_plan_reads() {
    let base = serve(&[("/a_1.0.tar.gz", b"GOOD")]).await;
    let recipes = Recipes::new();
    let source = archive_source(&[format!("{base}/a_1.0.tar.gz")], &sha256_bytes(b"GOOD"));
    recipes.add("linux-64", "r-a", &source);
    let recipe = recipes.path("linux-64/r-a/recipe.yaml");
    let text = fs::read_to_string(&recipe).expect("read recipe");
    let text = text.replace("\"1.0\"", "${{ version }}");
    fs::write(&recipe, format!("context:\n  version: \"2.5\"\n{text}")).expect("write recipe");
    recipes.fetch(&["linux-64"], "out").await.expect("fetch");
    assert!(recipes.path("out/r-a-2.5.source.tar.gz").exists());
}

#[tokio::test]
async fn the_files_of_a_commit_have_a_limit() {
    let repo = Repo::new();
    repo.write("a", "12345");
    repo.write("b", "");
    let recipes = Recipes::new();
    recipes.add("linux-64", "r-a", &repo.source(&repo.commit()));
    let run = async |out: &str, max_commit_bytes: u64| {
        let opts = FetchSourcesOpts {
            schemes: &["file"],
            max_commit_bytes,
        };
        let manifest = recipes.path(&format!("{out}.sha256"));
        fetch_sources(
            &[recipes.path("linux-64")],
            &recipes.path(out),
            &manifest,
            &opts,
        )
        .await
    };
    // The files have 5 bytes, and each of the two has a header.
    let limit = 5 + 2 * 512;
    run("fits", limit).await.expect("the limit");
    let err = run("large", limit - 1).await.expect_err("past the limit");
    assert!(
        err.to_string()
            .contains("r-a: error: the files of the commit have more than 1028 bytes"),
        "{err}"
    );
}

/// Scenario: A redirect goes to a permitted scheme only.
#[tokio::test]
async fn a_redirect_goes_to_a_permitted_scheme_only() {
    let recipes = Recipes::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0u8; 4096];
            let read = socket.read(&mut request).await.unwrap_or(0);
            let answer = if request[..read].starts_with(b"GET /mirror/") {
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nGOOD".to_string()
            } else {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{port}/a_1.0.tar.gz\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            };
            drop(socket.write_all(answer.as_bytes()).await);
        }
    });
    let url = format!("http://127.0.0.1:{port}/a_1.0.tar.gz");
    let mirror = format!("http://127.0.0.1:{port}/mirror/a_1.0.tar.gz");
    let sha256 = sha256_bytes(b"GOOD");
    recipes.add(
        "linux-64",
        "r-a",
        &archive_source(std::slice::from_ref(&url), &sha256),
    );
    recipes.add("noarch", "r-a", &archive_source(&[url, mirror], &sha256));
    // The production value is `https` only. This test turns the schemes, because it has no TLS server.
    let opts = FetchSourcesOpts {
        schemes: &["http"],
        ..DEFAULT_FETCH_SOURCES_OPTS
    };
    let run = async |subdir: &str| {
        let manifest = recipes.path(&format!("{subdir}.sha256"));
        let out = recipes.path(&format!("{subdir}-out"));
        fetch_sources(&[recipes.path(subdir)], &out, &manifest, &opts).await
    };
    let err = run("linux-64").await.expect_err("redirect").to_string();
    assert!(
        err.contains("r-a: ") && err.contains("disallowed redirect scheme: \"https\""),
        "{err}"
    );
    run("noarch").await.expect("the next URL");
}

/// Scenario: The URL of a source is `https`.
#[tokio::test]
async fn the_url_of_a_source_is_https() {
    let repo = Repo::new();
    repo.write("a", "a\n");
    let rev = repo.commit();
    let sha = sha256_bytes(b"x");
    for url in [
        "http://example.org/a.tar.gz",
        "file:///a.tar.gz",
        "/a.tar.gz",
        "a.tar.gz",
        "ssh://git@example.org/a.tar.gz",
        "ext::sh -c https://a.tar.gz",
    ] {
        for source in [
            format!(
                "source:\n- url:\n  - https://example.org/a.tar.gz\n  - {url}\n  sha256: {sha}\n"
            ),
            format!("source:\n- git: {url}\n  rev: {rev}\n"),
        ] {
            let recipes = Recipes::new();
            recipes.add("linux-64", "r-a", &source);
            let err = fetch_sources(
                &[recipes.path("linux-64")],
                &recipes.path("out"),
                &recipes.path("out.sha256"),
                &DEFAULT_FETCH_SOURCES_OPTS,
            )
            .await
            .expect_err(url)
            .to_string();
            let cause = format!("the source {url} of r-a does not start with https://");
            assert!(err.contains(&cause), "{err}");
        }
    }
}

#[tokio::test]
async fn two_sources_for_one_package_stop_the_command() {
    let repo = Repo::new();
    repo.write("a", "a\n");
    let one = repo.commit();
    repo.write("a", "b\n");
    let two = repo.commit();
    let recipes = Recipes::new();
    recipes.add("linux-64", "r-a", &repo.source(&one));
    recipes.add("linux-aarch64", "r-a", &repo.source(&two));
    let err = recipes
        .fetch(&["linux-64", "linux-aarch64"], "out")
        .await
        .expect_err("two sources")
        .to_string();
    assert!(err.contains("r-a has another source"), "{err}");
}

/// Scenario: A package without a source stops the publication.
#[test]
fn each_archive_gets_the_source_of_its_package() {
    let dir = TempDir::new().expect("tempdir");
    let sources = dir.path().join("sources");
    fs::create_dir(&sources).expect("mkdir");
    let manifest = dir.path().join("sources.sha256");
    let write_manifest = |names: &[&str]| {
        let text: String = names
            .iter()
            .map(|name| format!("{}  {name}.source.tar.gz\n", sha256_bytes(name.as_bytes())))
            .collect();
        fs::write(&manifest, &text).expect("write manifest");
        format!("{}:{}", sha256_bytes(text.as_bytes()), manifest.display())
    };
    for name in ["r-a-1.0", "r-a.b-2.0_1"] {
        fs::write(sources.join(format!("{name}.source.tar.gz")), name).expect("write source");
    }
    let spec = write_manifest(&["r-a-1.0", "r-a.b-2.0_1"]);
    let archives =
        |names: &[&str]| -> Vec<String> { names.iter().map(ToString::to_string).collect() };

    let uploads = pair_sources(
        &sources,
        &spec,
        &archives(&[
            "linux-64/r-a-1.0-h1_0.conda",
            "linux-aarch64/r-a-1.0-h2_0.conda",
            "noarch/r-a.b-2.0_1-h3_0.conda",
        ]),
    )
    .expect("each archive has a source");
    let found: Vec<_> = uploads
        .iter()
        .map(|upload| {
            assert_eq!(sha256_file(&upload.path).expect("sha"), upload.sha256);
            (
                upload.key.as_str(),
                upload
                    .path
                    .file_name()
                    .expect("name")
                    .to_str()
                    .expect("utf-8"),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "linux-64/r-a-1.0-h1_0.source.tar.gz",
                "r-a-1.0.source.tar.gz"
            ),
            (
                "linux-aarch64/r-a-1.0-h2_0.source.tar.gz",
                "r-a-1.0.source.tar.gz"
            ),
            (
                "noarch/r-a.b-2.0_1-h3_0.source.tar.gz",
                "r-a.b-2.0_1.source.tar.gz"
            ),
        ]
    );

    let refused = |spec: &str, names: &[&str]| {
        pair_sources(&sources, spec, &archives(names))
            .expect_err("refused")
            .to_string()
    };
    let one = ["noarch/r-a-1.0-h1_0.conda"];
    let err = refused(&spec, &["noarch/r-c-1.0-h1_0.conda"]);
    assert!(err.contains("r-c-1.0-h1_0.conda has no source"), "{err}");
    let err = refused(&spec, &["noarch/r-a-1.1-h1_0.conda"]);
    assert!(
        err.contains("r-a-1.1-h1_0.conda has no source: r-a-1.1.source.tar.gz is absent"),
        "{err}"
    );
    let err = refused(&write_manifest(&["r-a-1.0", "r-a-1.0"]), &one);
    assert!(
        err.contains("names the source of r-a-1.0 two times"),
        "{err}"
    );
    for name in ["ra", "../r-a-1.0", "R-a-1.0"] {
        let err = refused(&write_manifest(&[name]), &one);
        assert!(err.contains("invalid entry in sources.sha256"), "{err}");
    }
    let err = refused(&write_manifest(&["r-a-1.0"]), &one);
    assert!(
        err.contains("\"r-a.b-2.0_1.source.tar.gz\" is in the directory"),
        "{err}"
    );
    let err = refused(
        &write_manifest(&["r-a-1.0", "r-a.b-2.0_1", "r-c-1.0"]),
        &["noarch/r-c-1.0-h1_0.conda"],
    );
    assert!(err.contains("has no source"), "{err}");
    let err = refused(&format!("{}:{}", "0".repeat(64), manifest.display()), &one);
    assert!(err.contains("manifest file sha256 mismatch"), "{err}");
    let spec = write_manifest(&["r-a-1.0", "r-a.b-2.0_1"]);
    fs::write(sources.join("r-a-1.0.source.tar.gz"), "other").expect("tamper");
    let err = refused(&spec, &one);
    assert!(
        err.contains("source sha256 mismatch for r-a-1.0.source.tar.gz"),
        "{err}"
    );
}

/// Scenario: A build that leaves out the recipe fails a test.
#[test]
fn no_build_leaves_the_recipe_out_of_a_package() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = 0;
    for dir in ["scripts", ".github/workflows", "images", "crates"] {
        for entry in WalkDir::new(root.join(dir)) {
            let entry = entry.expect("walk");
            if !entry.file_type().is_file() || entry.path().ends_with(file!()) {
                continue;
            }
            files += 1;
            let text = fs::read(entry.path()).expect("read");
            assert!(
                !String::from_utf8_lossy(&text).contains("--no-include-recipe"),
                "{} leaves the recipe out of a package, and the recipe is a part of the source",
                entry.path().display()
            );
        }
    }
    assert!(files > 50, "the walk found {files} files");
}
