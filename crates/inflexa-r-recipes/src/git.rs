//! The reads from a git repository at one commit, with the `git` command. No read needs the API of a
//! host: the one of GitHub permits 60 requests in an hour for all clients behind one address.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use inflexa_pkg::bounded::Budget;
use inflexa_pkg::retry::{Retry, Transient};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{Mutex, OnceCell};

use crate::fetch::{FetchError, FetchResult, MAX_DOCUMENT_BYTES, from_io, is_commit_sha};

/// The time that a `git` command can take. All commits of `apache/arrow` (16 MB) take
/// 5.8 s, and one commit of `satijalab/seurat` without its files (128 KB) 0.6 s (2027-01-01).
const GIT_TIMEOUT: Duration = Duration::from_secs(60);
/// `git` itself ends an answer that stalls, before `GIT_TIMEOUT`. Thus it removes its lock files, and the
/// next attempt can use the same folder. A `git` that we kill leaves them.
const STALL: [&str; 4] = [
    "-c",
    "http.lowSpeedLimit=1000",
    "-c",
    "http.lowSpeedTime=15",
];
/// A list of references or of a folder.
const MAX_LIST_BYTES: usize = 32 * 1024 * 1024;
/// The line of `git cat-file --batch` before the content of a file.
const MAX_HEADER_BYTES: usize = 1024;
/// The length that `git` and GitHub show. A shorter text, for example the year `2025`, is more often a
/// name that is not there, and some commit of a large repository starts with it.
const MIN_SHORT_COMMIT: usize = 7;

/// A temporary folder with one commit, without the content of its files.
type Fetched = Arc<OnceCell<Arc<TempDir>>>;

/// The commits that a run fetched, by the address of the repository and the commit.
#[derive(Default)]
pub struct GitRepos {
    fetched: Mutex<HashMap<(String, String), Fetched>>,
}

impl GitRepos {
    /// The commit of a branch, a tag, a short or a complete commit, or, without `reference`, of the
    /// default branch. The names have the order of `git rev-parse`, but a name that starts with `refs/`
    /// is complete: without its tag `v1`, `refs/tags/v1` must not give a branch of the name `refs/tags/v1`.
    pub async fn commit_of(&self, url: &str, reference: Option<&str>) -> FetchResult<String> {
        let commit = reference.map(str::to_ascii_lowercase);
        if let Some(commit) = commit.filter(|of| is_commit_sha(of)) {
            return Ok(commit);
        }
        let reference = reference.unwrap_or("HEAD");
        let places: &[&str] = match reference == "HEAD" || reference.starts_with("refs/") {
            true => &[""],
            false => &["refs/", "refs/tags/", "refs/heads/"],
        };
        let names: Vec<String> = places
            .iter()
            .map(|place| format!("{place}{reference}"))
            // The commit of an annotated tag has the name of the tag with this end.
            .flat_map(|name| [format!("{name}^{{}}"), name])
            .collect();
        let mut args = vec!["ls-remote", "--quiet", "--", url];
        args.extend(names.iter().map(String::as_str));
        let folder = temp_dir()?;
        let listed = of_host(url, reference, &args, folder.path()).await?;
        let listed = String::from_utf8_lossy(&listed);
        // `ls-remote v1` also lists `refs/heads/x/v1`.
        let of_name: HashMap<&str, &str> = listed
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(commit, name)| (name, commit))
            .collect();
        let found = names.iter().find_map(|name| of_name.get(name.as_str()));
        if let Some(commit) = found {
            return match is_commit_sha(commit) {
                true => Ok(commit.to_string()),
                false => Err(FetchError::Git(format!("{commit:?} is not a commit SHA"))),
            };
        }
        let is_short = (MIN_SHORT_COMMIT..40).contains(&reference.len())
            && reference.bytes().all(|b| b.is_ascii_hexdigit());
        if is_short {
            return complete_commit(url, reference).await;
        }
        Err(FetchError::NoCommit(match reference {
            "HEAD" => format!("{url} has no commit on its default branch"),
            _ => format!("{url} has no branch, tag, or commit `{reference}`"),
        }))
    }

    /// The file `path` at `commit`. A link gives the file that it names, as on the page of a host.
    pub async fn file(&self, url: &str, commit: &str, path: &str) -> FetchResult<Vec<u8>> {
        // `cat-file` reads one name from each line.
        if path.contains('\n') {
            return Err(FetchError::NotFound);
        }
        let repo = self.fetched(url, commit).await?;
        let too_large = || FetchError::TooLarge {
            max_bytes: MAX_DOCUMENT_BYTES,
        };
        let command = GitCommand {
            args: &["cat-file", "--batch", "--follow-symlinks"],
            input: &format!("{commit}:{path}\n"),
            max_bytes: MAX_HEADER_BYTES + MAX_DOCUMENT_BYTES,
            ..GitCommand::new(repo.path())
        };
        // `git` fetches the content of the file at its first use.
        let read = command.run_on_host(url, commit).await;
        let read = read.map_err(|err| match matches!(err, FetchError::TooLarge { .. }) {
            true => too_large(),
            false => err,
        })?;
        let end = read.iter().position(|b| *b == b'\n').unwrap_or(read.len());
        let header = String::from_utf8_lossy(&read[..end]);
        let mut fields = header.split(' ').skip(1);
        // A `git` before 2.39 also says it for a file whose content did not come from the host.
        if header.ends_with(" missing") && self.entry(url, commit, path).await?.contains(" blob ") {
            return Err(FetchError::Git(format!("git did not get `{path}`")));
        }
        // Else the line says that the path is absent, a folder, or a link out of the repository.
        let size = match (fields.next(), fields.next(), fields.next()) {
            (Some("blob"), Some(size), None) => size.parse::<usize>().ok(),
            _ => None,
        };
        let size = size.ok_or(FetchError::NotFound)?;
        if size > MAX_DOCUMENT_BYTES {
            return Err(too_large());
        }
        let content = read.get(end + 1..end + 1 + size);
        content
            .map(<[u8]>::to_vec)
            .ok_or_else(|| FetchError::Git(format!("git gave only a part of `{path}`")))
    }

    /// Whether `commit` has an entry `path`, of any type, also a submodule.
    pub async fn has(&self, url: &str, commit: &str, path: &str) -> FetchResult<bool> {
        Ok(!self.entry(url, commit, path).await?.is_empty())
    }

    /// The line of `git ls-tree` for `path`, or an empty text.
    async fn entry(&self, url: &str, commit: &str, path: &str) -> FetchResult<String> {
        let repo = self.fetched(url, commit).await?;
        let listed = local(&["ls-tree", commit, "--", path], repo.path()).await?;
        Ok(String::from_utf8_lossy(&listed).into_owned())
    }

    /// The folder of a fetch of `commit`, one time for each run. `git` has the names of the files there,
    /// and it fetches the content of a file when a read needs it.
    async fn fetched(&self, url: &str, commit: &str) -> FetchResult<Arc<TempDir>> {
        let key = (url.to_string(), commit.to_string());
        let cell = Arc::clone(self.fetched.lock().await.entry(key).or_default());
        let fetched = cell.get_or_try_init(|| fetch_commit(url, commit)).await?;
        Ok(Arc::clone(fetched))
    }
}

/// The caller validates `url` before: the catalog admits `https` and an allowlisted host
/// (`inflexa_catalog::r_sources`), and the generator sets no network policy of its own.
async fn fetch_commit(url: &str, commit: &str) -> FetchResult<Arc<TempDir>> {
    if !is_commit_sha(commit) {
        return Err(FetchError::Git(format!("invalid commit {commit:?}")));
    }
    let args = [
        "fetch",
        "--quiet",
        "--depth=1",
        "--no-tags",
        "--filter=blob:none",
    ];
    let dir = repo_of(url).await?;
    let args = [&args[..], &["origin", commit]].concat();
    of_host(url, commit, &args, dir.path()).await?;
    Ok(Arc::new(dir))
}

/// The commit that starts with `start`. `ls-remote` lists no commit inside a branch, thus this fetches
/// each commit of the branches and the tags, without its files.
async fn complete_commit(url: &str, start: &str) -> FetchResult<String> {
    let dir = repo_of(url).await?;
    let args = [
        "fetch",
        "--quiet",
        "--filter=tree:0",
        "origin",
        "+refs/heads/*:refs/fetched/heads/*",
        "+refs/tags/*:refs/fetched/tags/*",
    ];
    of_host(url, start, &args, dir.path()).await?;
    let absent = || {
        FetchError::NoCommit(format!(
            "{url} has no branch or tag `{start}`, and no branch or tag has a commit that starts with it. \
             For a commit that only a pull request has, give its 40 digits"
        ))
    };
    let name = format!("{start}^{{commit}}");
    match local(&["rev-parse", "--verify", &name], dir.path()).await {
        Ok(commit) => {
            let commit = String::from_utf8_lossy(&commit).trim().to_string();
            // `start` can also be of the object of an annotated tag, and `git` then gives the commit of
            // the tag.
            match commit.starts_with(&start.to_ascii_lowercase()) {
                true => Ok(commit),
                false => Err(absent()),
            }
        }
        Err(FetchError::Git(err)) if err.contains("is ambiguous") => Err(FetchError::NoCommit(
            format!("{url} has more than one commit that starts with `{start}`"),
        )),
        Err(FetchError::Git(_)) => Err(absent()),
        Err(err) => Err(err),
    }
}

fn temp_dir() -> FetchResult<TempDir> {
    tempfile::tempdir().map_err(from_io)
}

/// An empty repository with the remote `origin`, which a later fetch of a file needs.
async fn repo_of(url: &str) -> FetchResult<TempDir> {
    let dir = temp_dir()?;
    local(&["init", "--quiet"], dir.path()).await?;
    local(&["remote", "add", "--", "origin", url], dir.path()).await?;
    Ok(dir)
}

async fn local(args: &[&str], cwd: &Path) -> FetchResult<Vec<u8>> {
    let command = GitCommand {
        args,
        ..GitCommand::new(cwd)
    };
    command.run().await
}

async fn of_host(url: &str, wanted: &str, args: &[&str], cwd: &Path) -> FetchResult<Vec<u8>> {
    let command = GitCommand {
        args,
        ..GitCommand::new(cwd)
    };
    command.run_on_host(url, wanted).await
}

struct GitCommand<'a> {
    args: &'a [&'a str],
    input: &'a str,
    cwd: &'a Path,
    max_bytes: usize,
    timeout: Duration,
    /// Without it, `git` fetches no absent object.
    uses_host: bool,
}

impl<'a> GitCommand<'a> {
    fn new(cwd: &'a Path) -> Self {
        Self {
            args: &[],
            input: "",
            cwd,
            max_bytes: MAX_LIST_BYTES,
            timeout: GIT_TIMEOUT,
            uses_host: false,
        }
    }

    /// Run a command that asks the host of `url` for the commit or the reference `wanted`, with the
    /// attempts of each other request.
    async fn run_on_host(self, url: &str, wanted: &str) -> FetchResult<Vec<u8>> {
        let command = Self {
            uses_host: true,
            ..self
        };
        let mut retry = Retry::default();
        loop {
            let text = match command.run().await {
                Err(FetchError::Git(text)) => text,
                // `run` gives it only at the limit of the time. No other attempt comes: the killed `git`
                // leaves its lock files, and its helper for HTTP can still run.
                Err(FetchError::Transport(text)) => {
                    return Err(FetchError::Transport(format!(
                        "{url}: {text}. Wait some minutes, and start the command again"
                    )));
                }
                done => return done,
            };
            match Refusal::of(&text) {
                Refusal::NoRepository => {
                    return Err(FetchError::NoCommit(format!(
                        "{url} is not there, or it is not public"
                    )));
                }
                Refusal::NoCommit => {
                    return Err(FetchError::NoCommit(format!(
                        "{url} does not have the commit `{wanted}`"
                    )));
                }
                Refusal::Final => return Err(FetchError::Git(text)),
                Refusal::Transient => {
                    let gave_up = retry.wait(Transient::of_git(url, &text)).await;
                    gave_up.map_err(|err| FetchError::Transport(err.to_string()))?;
                }
            }
        }
    }

    /// Each output stream is bounded, as each HTTP read is, and the command stops at its limit
    /// of the time: the timeout drops the child, which kills it.
    async fn run(&self) -> FetchResult<Vec<u8>> {
        let ended = tokio::time::timeout(self.timeout, self.run_without_limit()).await;
        ended.map_err(|_| {
            FetchError::Transport(format!(
                "git {} took more than {} s",
                self.args.first().copied().unwrap_or_default(),
                self.timeout.as_secs()
            ))
        })?
    }

    async fn run_without_limit(&self) -> FetchResult<Vec<u8>> {
        let failed = |err: std::io::Error| FetchError::Io(format!("cannot run git: {err}"));
        let mut command = Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"GIT_") {
                command.env_remove(name);
            }
        }
        let mut child = command
            .args(STALL)
            // The requests are for public repositories. Without these, a repository that is not there
            // gives a question for a password, or the password of the machine to its host. The system
            // configuration stays, because it can name the certificates of the image.
            .args(["-c", "credential.helper=", "-c", "core.askPass="])
            .args(self.args)
            .current_dir(self.cwd)
            // No `.gitconfig` and no `.netrc`: a rule there can send a key, a password, or the request
            // itself to another place.
            .env("HOME", self.cwd)
            // The same for a repository that has the temporary folder in it.
            .env(
                "GIT_CEILING_DIRECTORIES",
                self.cwd.parent().unwrap_or(self.cwd),
            )
            .env_remove("XDG_CONFIG_HOME")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", if self.uses_host { "0" } else { "1" })
            .env("LC_ALL", "C")
            .env_remove("SSH_ASKPASS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        let mut stdin = child.stdin.take().expect("the stdin of git is piped");
        let stdout = child.stdout.take().expect("the stdout of git is piped");
        let stderr = child.stderr.take().expect("the stderr of git is piped");
        // One short line, thus the pipe takes it also when `git` ends before it reads.
        stdin.write_all(self.input.as_bytes()).await.ok();
        drop(stdin);
        let (stdout, stderr) = tokio::try_join!(
            read_pipe(stdout, self.max_bytes),
            read_pipe(stderr, MAX_LIST_BYTES)
        )?;
        let status = child.wait().await.map_err(failed)?;
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr);
            return Err(FetchError::Git(stderr.trim().to_string()));
        }
        Ok(stdout)
    }
}

/// Read a pipe of a child process through a `Budget`.
async fn read_pipe(mut reader: impl AsyncRead + Unpin, max_bytes: usize) -> FetchResult<Vec<u8>> {
    let mut budget = Budget::new(max_bytes);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buf).await.map_err(from_io)?;
        if read == 0 {
            return Ok(out);
        }
        budget.spend(read)?;
        out.extend_from_slice(&buf[..read]);
    }
}

/// What the text of a failed command that asked a host tells.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    NoRepository,
    NoCommit,
    /// Another attempt gives the same answer.
    Final,
    Transient,
}

impl Refusal {
    fn of(text: &str) -> Self {
        let has = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
        // GitHub asks for a password in place of an HTTP 404.
        if has(&[
            "could not read Username",
            "Authentication failed",
            "not found",
        ]) {
            return Self::NoRepository;
        }
        if has(&[
            "not our ref",
            "couldn't find remote ref",
            "no such remote ref",
            // A host that gives only the commits that a reference names.
            "unadvertised object",
        ]) {
            return Self::NoCommit;
        }
        if has(&[
            "SSL certificate",
            "no alternative certificate subject name",
            "certificate verif",
            "error setting certificate",
            "error adding trust anchors",
            "No space left on device",
            "Out of diskspace",
            "Disk quota exceeded",
            "Permission denied",
        ]) {
            return Self::Final;
        }
        let status = ["The requested URL returned error: ", "RPC failed; HTTP "];
        let status = status.iter().find_map(|status| text.split_once(status));
        let status = status.map(|(_, rest)| {
            let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
            digits.and_then(|digits| digits.parse::<u16>().ok())
        });
        match status {
            Some(Some(408 | 429 | 500 | 502..)) | None => Self::Transient,
            Some(_) => Self::Final,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::time::Duration;

    use super::{GitCommand, Refusal};
    use crate::fetch::FetchError;

    #[tokio::test]
    async fn a_host_that_does_not_answer_ends_the_run() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let url = format!("http://{}/o/r", listener.local_addr().expect("address"));
        let folder = tempfile::tempdir().expect("tempdir");
        let command = GitCommand {
            args: &["ls-remote", "--", &url],
            timeout: Duration::from_millis(500),
            ..GitCommand::new(folder.path())
        };
        let stalled = command.run_on_host(&url, "HEAD").await;
        let err = stalled.expect_err("the host does not answer");
        assert!(matches!(err, FetchError::Transport(_)), "{err:?}");
        let text = err.to_string();
        assert!(text.starts_with(&url), "{text}");
        assert!(text.contains("git ls-remote took more than"), "{text}");
        listener.set_nonblocking(true).expect("no wait");
        let count = std::iter::from_fn(|| listener.accept().ok()).count();
        assert_eq!(count, 1, "the connections");
    }

    /// The texts of git 2.56 (2027-01-01).
    #[test]
    fn a_refusal_of_a_host_gets_another_attempt_only_when_that_can_help() {
        let status = |status: &str| {
            format!(
                "fatal: unable to access 'https://github.com/o/r/': The requested URL returned error: {status}"
            )
        };
        for (text, wanted) in [
            (
                "fatal: could not read Username for 'https://github.com': terminal prompts disabled".to_string(),
                Refusal::NoRepository,
            ),
            (
                "fatal: repository 'https://example.org/o/r/' not found".to_string(),
                Refusal::NoRepository,
            ),
            (
                "fatal: remote error: upload-pack: not our ref aaaa".to_string(),
                Refusal::NoCommit,
            ),
            (
                "error: Server does not allow request for unadvertised object aaaa".to_string(),
                Refusal::NoCommit,
            ),
            (
                "fatal: unable to access 'https://github.com/o/r/': SSL certificate problem: unable to get local issuer certificate".to_string(),
                Refusal::Final,
            ),
            (
                "fatal: unable to access 'https://github.com/o/r/': SSL: no alternative certificate subject name matches target hostname 'github.com'".to_string(),
                Refusal::Final,
            ),
            (
                "warning: filtering not recognized by server, ignoring\nerror: RPC failed; curl 28 Operation too slow.\nfatal: early EOF".to_string(),
                Refusal::Transient,
            ),
            (
                "fatal: write error: No space left on device\nfatal: fetch-pack: invalid index-pack output".to_string(),
                Refusal::Final,
            ),
            (
                "error: RPC failed; HTTP 403\nfatal: expected 'packfile'".to_string(),
                Refusal::Final,
            ),
            (
                "error: RPC failed; HTTP 503 curl 22 The requested URL returned error: 503".to_string(),
                Refusal::Transient,
            ),
            (status("403"), Refusal::Final),
            (status("429"), Refusal::Transient),
            (status("503"), Refusal::Transient),
            (status("501"), Refusal::Final),
            (
                "fatal: unable to access 'https://github.com/o/r/': Could not resolve host: github.com".to_string(),
                Refusal::Transient,
            ),
            (
                "error: RPC failed; curl 92 HTTP/2 stream 5 was not closed cleanly\nfatal: early EOF".to_string(),
                Refusal::Transient,
            ),
        ] {
            assert_eq!(Refusal::of(&text), wanted, "{text}");
        }
    }
}
