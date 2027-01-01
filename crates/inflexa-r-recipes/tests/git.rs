//! The reads of a source on GitHub, from local repositories through the real `git`. No test has an
//! address of the API of GitHub, thus a request to it fails the test.

#[path = "../../inflexa-pkg/tests/http/mod.rs"]
mod http;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use http::{Fault, Server};
use inflexa_r_recipes::fetch::{Fetch, FetchError, HttpFetch};
use inflexa_r_recipes::resolve::Origin;
use tempfile::TempDir;

/// A repository of a host, `<folder>/o/r`.
struct Repo {
    host: TempDir,
}

impl Repo {
    fn new() -> Self {
        let repo = Self {
            host: TempDir::new().expect("tempdir"),
        };
        fs::create_dir_all(repo.path()).expect("make the folder");
        repo.git(&["init", "--quiet", "-b", "main"]);
        // As GitHub: a client can ask for a commit, and for a commit without its files.
        repo.git(&["config", "uploadpack.allowFilter", "true"]);
        repo.git(&["config", "uploadpack.allowAnySHA1InWant", "true"]);
        repo
    }

    fn path(&self) -> PathBuf {
        self.host.path().join("o/r")
    }

    fn git(&self, args: &[&str]) -> String {
        let run = Command::new("git")
            .env("GIT_AUTHOR_DATE", "@0 +0000")
            .env("GIT_COMMITTER_DATE", "@0 +0000")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(self.path())
            .output()
            .expect("run git");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "git {args:?}: {stderr}");
        String::from_utf8_lossy(&run.stdout).trim().to_string()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path().join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("make the folder");
        fs::write(path, text).expect("write the file");
    }

    /// A commit of each file. The result is its SHA.
    fn commit(&self, text: &str) -> String {
        self.write("DESCRIPTION", text);
        self.git(&["add", "."]);
        self.git(&["commit", "--quiet", "-m", text]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn client(&self) -> HttpFetch {
        HttpFetch::with_github(&format!("file://{}", self.host.path().display())).expect("client")
    }
}

fn origin(commit: &str, subdir: Option<&str>) -> Origin {
    Origin::GitHub {
        repo: "o/r".to_string(),
        subdir: subdir.map(ToString::to_string),
        commit: commit.to_string(),
    }
}

fn is_absent<T: std::fmt::Debug>(result: Result<T, FetchError>, part: &str) {
    let err = result.expect_err("nothing is there");
    assert!(matches!(err, FetchError::NoCommit(_)), "{err:?}");
    assert!(err.to_string().contains(part), "{part}: {err}");
}

#[tokio::test]
async fn a_reference_gives_exactly_its_commit() {
    let repo = Repo::new();
    let first = repo.commit("one");
    repo.git(&["tag", "v1"]);
    repo.git(&[
        "tag",
        "-a",
        "annotated",
        "-m",
        "a tag with an object of its own",
    ]);
    let second = repo.commit("two");
    // `git ls-remote v1` lists this branch too.
    repo.git(&["branch", "x/v1"]);
    let third = repo.commit("three");
    // `git init` starts on one of these two, and a fetch cannot write to the branch of its folder.
    repo.git(&["branch", "master"]);
    repo.git(&["tag", "both", &first]);
    repo.git(&["branch", "both", &second]);
    let client = repo.client();
    for (reference, commit) in [
        (None, &third),
        (Some("main"), &third),
        (Some("heads/main"), &third),
        (Some("refs/heads/main"), &third),
        (Some("v1"), &first),
        (Some("refs/tags/v1"), &first),
        (Some("annotated"), &first),
        (Some("refs/tags/annotated"), &first),
        (Some("x/v1"), &second),
        // As `git rev-parse`.
        (Some("both"), &first),
        // A commit that no reference names, short and complete.
        (Some(&second[..7]), &second),
        (Some(&second[..]), &second),
        (Some(&second.to_uppercase()[..8]), &second),
        (Some(&second.to_uppercase()), &second),
    ] {
        let found = client.github_commit("o/r", reference).await;
        assert_eq!(&found.expect("a commit"), commit, "{reference:?}");
    }
    for absent in ["v", "1", "gone", "refs/tags/main", &second[..6]] {
        let found = client.github_commit("o/r", Some(absent)).await;
        is_absent(found, &format!("no branch, tag, or commit `{absent}`"));
    }
}

/// The catalog asks for a tag as `refs/tags/<tag>`, and `git` permits this text as the name of a branch.
#[tokio::test]
async fn a_branch_with_the_name_of_an_absent_tag_is_not_the_tag() {
    let repo = Repo::new();
    repo.commit("one");
    repo.git(&["update-ref", "refs/heads/refs/tags/v1", "HEAD"]);
    let client = repo.client();
    let found = client.github_commit("o/r", Some("refs/tags/v1")).await;
    is_absent(found, "no branch, tag, or commit `refs/tags/v1`");
}

#[tokio::test]
async fn a_short_commit_names_one_commit_of_a_branch_or_a_tag() {
    let repo = Repo::new();
    repo.git(&["hash-object", "-t", "tree", "-w", "/dev/null"]);
    let commit = |text: &str| {
        let tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        repo.git(&["commit-tree", tree, "-m", text])
    };
    // The texts give two commits with the same first digits.
    let (one, other) = (commit("503"), commit("12656"));
    assert_eq!(one[..7], other[..7]);
    // As the commits of a pull request.
    repo.git(&["update-ref", "refs/pull/1/head", &one]);
    repo.git(&["branch", "main", &other]);
    let client = repo.client();
    let found = client.github_commit("o/r", Some(&one[..7])).await;
    assert_eq!(found.expect("one commit"), other);
    let found = client.github_commit("o/r", Some(&one[..9])).await;
    is_absent(found, "give its 40 digits");
    repo.git(&["tag", "v1", &one]);
    let found = client.github_commit("o/r", Some(&one[..7])).await;
    is_absent(found, "more than one commit that starts with");

    // The object of an annotated tag has a SHA of its own, which is no commit.
    repo.git(&["tag", "-a", "v2", "-m", "a tag", &other]);
    let tag = repo.git(&["rev-parse", "v2"]);
    let found = client.github_commit("o/r", Some(&tag[..9])).await;
    is_absent(found, "no branch or tag has a commit that starts with it");
}

/// The rule of a ref permits a `-` at its start.
#[tokio::test]
async fn a_ref_cannot_be_an_option_of_git() {
    let repo = Repo::new();
    repo.commit("one");
    let made = repo.host.path().join("made");
    let option = format!("--upload-pack=touch {};", made.display());
    let found = repo.client().github_commit("o/r", Some(&option)).await;
    is_absent(found, "no branch, tag, or commit `--upload-pack");
    assert!(!made.exists(), "git started the command of the ref");
}

/// Each place of a user for a rule of `git`. Here the rule sends the request to another repository.
#[tokio::test]
async fn the_configuration_of_the_user_changes_no_request() {
    const ASKED: &str = "TEST_ASKED_REPOSITORY";
    if let Ok(host) = std::env::var(ASKED) {
        let client = HttpFetch::with_github(&host).expect("client");
        let found = client.github_commit("o/r", None).await;
        println!("found {}", found.expect("a commit"));
        return;
    }
    let (asked, other, home) = (Repo::new(), Repo::new(), TempDir::new().expect("tempdir"));
    let wanted = asked.commit("asked");
    other.commit("other");
    let address = |repo: &Repo| format!("file://{}", repo.host.path().display());
    let (asked_url, other_url) = (address(&asked), address(&other));
    let rule = format!("[url \"{other_url}\"]\n\tinsteadOf = {asked_url}\n");
    fs::create_dir(home.path().join("git")).expect("make the folder");
    fs::write(home.path().join(".gitconfig"), &rule).expect("write the rule");
    fs::write(home.path().join("git/config"), &rule).expect("write the rule");
    let place = |name: &str| home.path().join(name).display().to_string();
    let key = format!("url.{other_url}.insteadOf");
    // A repository that has the temporary folders in it.
    let (around, tmp) = (Repo::new(), "pkg/tmp");
    around.write(&format!("{tmp}/file"), "");
    around.git(&["config", &format!("url.{other_url}.insteadOf"), &asked_url]);
    let tmp = around.path().join(tmp).display().to_string();
    for rules in [
        vec![("TMPDIR", tmp)],
        vec![("HOME", place(""))],
        vec![("XDG_CONFIG_HOME", place(""))],
        vec![("GIT_CONFIG_GLOBAL", place(".gitconfig"))],
        vec![
            ("GIT_CONFIG_COUNT", "1".to_string()),
            ("GIT_CONFIG_KEY_0", key),
            ("GIT_CONFIG_VALUE_0", asked_url.clone()),
        ],
    ] {
        let run = Command::new(std::env::current_exe().expect("this test"))
            .args([
                "--exact",
                "the_configuration_of_the_user_changes_no_request",
                "--nocapture",
            ])
            .env("HOME", home.path().join("empty"))
            .env(ASKED, &asked_url)
            .envs(rules.iter().cloned())
            .output()
            .expect("run this test");
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(
            stdout.contains(&format!("found {wanted}")),
            "{}: {stdout}",
            rules[0].0
        );
    }
}

#[tokio::test]
async fn a_repository_without_a_commit_says_so() {
    let found = Repo::new().client().github_commit("o/r", None).await;
    is_absent(found, "no commit on its default branch");
}

#[tokio::test]
async fn each_read_has_the_state_of_the_commit() {
    let repo = Repo::new();
    repo.write("pkg/DESCRIPTION", "in a folder");
    repo.write("pkg/src/a.c", "int a;");
    repo.write("pkg/data.bin", "a\nb\0c\n");
    std::os::unix::fs::symlink("../DESCRIPTION", repo.path().join("pkg/link")).expect("link");
    std::os::unix::fs::symlink("/etc/hosts", repo.path().join("pkg/out")).expect("link");
    let commit = repo.commit("old");
    repo.commit("new");
    let client = repo.client();
    let (root, pkg) = (origin(&commit, None), origin(&commit, Some("pkg")));
    for (place, name, text) in [
        (&root, "DESCRIPTION", "old"),
        (&pkg, "DESCRIPTION", "in a folder"),
        (&pkg, "src/a.c", "int a;"),
        (&pkg, "data.bin", "a\nb\0c\n"),
        (&pkg, "link", "old"),
    ] {
        let read = client.source_file(place, name).await.expect("the file");
        assert_eq!(read, text.as_bytes(), "{name}");
    }
    for absent in ["NAMESPACE", "src", "out", "DESCRIPTION/x", "a\nDESCRIPTION"] {
        let read = client.source_file(&pkg, absent).await;
        assert!(
            matches!(read, Err(FetchError::NotFound)),
            "{absent}: {read:?}"
        );
    }
    assert!(!client.has_src(&root).await.expect("an answer"));
    assert!(client.has_src(&pkg).await.expect("an answer"));

    let absent = origin("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", None);
    is_absent(
        client.source_file(&absent, "DESCRIPTION").await,
        "does not have the commit `aaaa",
    );
}

/// A package with a submodule at `src` has compiled code.
#[tokio::test]
async fn a_submodule_is_an_entry() {
    let (library, repo) = (Repo::new(), Repo::new());
    library.commit("the library");
    let library = format!("file://{}", library.path().display());
    repo.git(&["submodule", "--quiet", "add", "--", &library, "src"]);
    let commit = repo.commit("with a submodule");
    let client = repo.client();
    assert!(
        client
            .has_src(&origin(&commit, None))
            .await
            .expect("an answer")
    );
}

#[tokio::test]
async fn a_file_over_the_limit_is_refused() {
    let repo = Repo::new();
    repo.write("large", &"x".repeat(4 * 1024 * 1024 + 1));
    repo.write("limit", &"x".repeat(4 * 1024 * 1024));
    let commit = origin(&repo.commit("large"), None);
    let client = repo.client();
    let read = client.source_file(&commit, "large").await;
    assert!(matches!(read, Err(FetchError::TooLarge { .. })), "{read:?}");
    let read = client
        .source_file(&commit, "limit")
        .await
        .expect("the file");
    assert_eq!(read.len(), 4 * 1024 * 1024);
}

/// The files of one package come from one fetch: the host is away after the first read.
#[tokio::test]
async fn a_commit_is_fetched_one_time() {
    let repo = Repo::new();
    repo.git(&["config", "uploadpack.allowFilter", "false"]);
    repo.write("NAMESPACE", "export(a)");
    repo.write("src/a.c", "int a;");
    let commit = origin(&repo.commit("one"), None);
    let client = repo.client();
    client
        .source_file(&commit, "DESCRIPTION")
        .await
        .expect("the first read");
    fs::rename(repo.path(), repo.host.path().join("away")).expect("move the repository");
    let read = client.source_file(&commit, "NAMESPACE").await;
    assert_eq!(read.expect("no second fetch"), b"export(a)");
    assert!(client.has_src(&commit).await.expect("an answer"));
}

/// The path of the first request of `git`, as `Server` records it.
const ASKS: &str = "/o/r/info/refs?service=git-upload-pack";

#[tokio::test]
async fn a_host_at_its_limit_gets_four_requests_and_a_refusal_gets_one() {
    let check = async |(status, count, text): (&'static str, usize, &str)| {
        let faults = [Fault::Status(status, None); 9];
        let server = Server::with_faults(&[], &[(ASKS, &faults)]);
        let client = HttpFetch::with_github(&server.origin).expect("client");
        let found = client.github_commit("o/r", None).await;
        let err = found.expect_err("no answer");
        assert!(err.to_string().contains(text), "{status}: {err}");
        assert_eq!(server.count(ASKS), count, "{status}: {:?}", server.paths());
    };
    let cases = [
        (
            "429 Too Many Requests",
            4,
            "returned error: 429) (4 attempts)",
        ),
        (
            "503 Service Unavailable",
            4,
            "returned error: 503) (4 attempts)",
        ),
        ("403 Forbidden", 1, "403"),
        ("404 Not Found", 1, "is not there, or it is not public"),
    ];
    futures_util::future::join_all(cases.map(check)).await;
}
