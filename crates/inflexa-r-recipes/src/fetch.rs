use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use flate2::read::{GzDecoder, MultiGzDecoder};
use inflexa_catalog::dag_common::GIT_LOW_SPEED;
use inflexa_catalog::r_lock::{PUBLISHED_SUBDIRS, published_channel_url};
use inflexa_pkg::bounded::{
    Bounded, Budget, MAX_UNPACKED_BYTES, PastLimit, TarRefusal, refuse_records, unpacks_past,
};
use inflexa_pkg::repodata::records_of;
use inflexa_pkg::retry::{Retry, Transient};
use rattler_conda_types::{Channel, RepoDataRecord, Subdir, Version};
use rattler_digest::{Md5, Sha256};
use reqwest::StatusCode;
use tar::Archive;
use url::Url;

use crate::error::RecipeError;
use crate::includes::Includes;
use crate::namespace::Namespace;
use crate::resolve::Origin;

/// A `PACKAGES.gz` index, compressed and expanded. CRAN: 1.9 MiB compressed,
/// 7.2 MiB expanded (2026-12-14).
pub const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
/// A source archive. The largest of the catalog closure,
/// `BSgenome.Hsapiens.UCSC.hg38` 1.4.5, is 698 MiB (2026-12-14).
pub const MAX_TARBALL_BYTES: usize = 1024 * 1024 * 1024;
/// One document: a `DESCRIPTION`, a CRAN `Archive/` listing, or a PAX or long-name record of an archive. The largest recorded
/// `DESCRIPTION` is 2.9 KiB (`azimuth`, 2026-12-14).
pub const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;
/// An answer of the GitHub API, or a `git ls-tree` listing of `src`. The
/// whole tree of the largest catalog repository is 113 KiB (`numbat`,
/// 2026-12-14), an upper bound of either.
pub const MAX_API_BYTES: usize = 32 * 1024 * 1024;
/// A `repodata.json` of the channel, which holds R packages only.
/// `conda-forge/linux-64` is 460 MiB and is refused (2026-12-14).
pub const MAX_REPODATA_BYTES: usize = 256 * 1024 * 1024;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const READ_TIMEOUT: Duration = Duration::from_secs(90);

pub const CRAN_URL: &str = "https://cran.r-project.org";
pub const BIOCONDUCTOR_URL: &str = "https://bioconductor.org/packages";
pub const GITHUB_API: &str = "https://api.github.com/repos";

/// Why a fetch failed. The caller maps it to `RecipeError`.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("HTTP 404")]
    NotFound,
    #[error("unexpected HTTP status {0}")]
    Status(StatusCode),
    #[error("it has more than the limit of {max_bytes} bytes")]
    TooLarge { max_bytes: usize },
    #[error("{}", unpacks_past(*.max_bytes))]
    Unpacked { max_bytes: usize },
    #[error("{0}")]
    Transport(String),
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    Git(String),
    #[error("{0}")]
    Api(String),
    /// A file of a source that the generator refuses, such as a sparse entry of
    /// an archive or a document over its limit. `path` is relative to the
    /// package directory. A parse error of that file, not a network error.
    #[error("{path}: {detail}")]
    Invalid { path: String, detail: String },
}

impl FetchError {
    /// The error of a document over its limit, with the name of the document.
    fn of_document(self, name: &str) -> Self {
        if !matches!(self, Self::TooLarge { .. }) {
            return self;
        }
        Self::Invalid {
            path: name.to_string(),
            detail: self.to_string(),
        }
    }
}

pub type FetchResult<T> = Result<T, FetchError>;

enum Failure {
    /// Another attempt can correct it.
    Transient(Box<Transient>),
    Final(FetchError),
}

impl From<FetchError> for Failure {
    fn from(error: FetchError) -> Self {
        Self::Final(error)
    }
}

impl From<PastLimit> for FetchError {
    fn from(past: PastLimit) -> Self {
        Self::TooLarge {
            max_bytes: past.max_bytes,
        }
    }
}

pub(crate) fn from_io(err: io::Error) -> FetchError {
    match PastLimit::of(&err) {
        Some(past) => FetchError::TooLarge {
            max_bytes: past.max_bytes,
        },
        None => FetchError::Io(err.to_string()),
    }
}

pub(crate) fn read_bounded(reader: impl Read, max_bytes: usize) -> FetchResult<Vec<u8>> {
    let mut out = Vec::new();
    Bounded::new(reader, max_bytes)
        .read_to_end(&mut out)
        .map_err(from_io)?;
    Ok(out)
}

/// Read a pipe of a child process through a `Budget`.
async fn read_pipe(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    max_bytes: usize,
) -> FetchResult<Vec<u8>> {
    use tokio::io::AsyncReadExt;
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

/// Decompress a gzip stream with a limit on the decompressed size.
pub fn gunzip_bounded(bytes: &[u8], max_bytes: usize) -> FetchResult<Vec<u8>> {
    read_bounded(GzDecoder::new(bytes), max_bytes)
}

/// A URL that the generator builds from validated parts: a package name, a
/// repository, a `subdir`, a ref, and a version each pass their check before.
pub(crate) fn url(text: String) -> Url {
    Url::parse(&text).expect("each part of a built URL is validated")
}

/// A path of a package that sits in `subdir` of its repository.
fn in_subdir(subdir: Option<&str>, path: &str) -> String {
    match subdir {
        Some(subdir) => format!("{subdir}/{path}"),
        None => path.to_string(),
    }
}

/// The upstream data that the generator reads. The command uses `HttpFetch`;
/// the tests use a fake that serves recorded fixtures.
#[async_trait]
pub trait Fetch: Send + Sync {
    /// GET a small document. HTTP 404 is `NotFound`.
    async fn get(&self, url: &Url, max_bytes: usize) -> FetchResult<Vec<u8>>;

    /// Download an archive to `dest` with a size limit.
    async fn download(&self, url: &Url, max_bytes: usize, dest: &Path) -> FetchResult<()>;

    /// Read the file `name` of the package directory of a GitHub or git source at its pinned
    /// commit.
    async fn source_file(&self, origin: &Origin, name: &str) -> FetchResult<Vec<u8>>;

    /// `source_file`, with the name of the file in the error of its limit.
    async fn document(&self, origin: &Origin, name: &str) -> FetchResult<Vec<u8>> {
        let read = self.source_file(origin, name).await;
        read.map_err(|err| err.of_document(name))
    }

    /// Whether a GitHub or git source at its pinned commit has a `src`
    /// entry, of any type, in its package directory.
    async fn has_src(&self, origin: &Origin) -> FetchResult<bool>;

    /// The records of the packages `names` of a published channel, in each of
    /// `PUBLISHED_SUBDIRS`.
    async fn published_records(
        &self,
        channel: &str,
        names: &BTreeSet<String>,
    ) -> FetchResult<Vec<RepoDataRecord>>;
}

pub fn map_fetch_error(target: &str, err: FetchError) -> RecipeError {
    match err {
        FetchError::NotFound => RecipeError::network(target, "HTTP 404"),
        FetchError::Invalid { path, detail } => RecipeError::Parse {
            file: format!("{target}/{path}"),
            detail,
        },
        FetchError::TooLarge { .. } | FetchError::Unpacked { .. } => {
            RecipeError::source(format!("{target}: {err}"))
        }
        FetchError::Status(_)
        | FetchError::Transport(_)
        | FetchError::Io(_)
        | FetchError::Git(_)
        | FetchError::Api(_) => RecipeError::network(target, err.to_string()),
    }
}

fn not_a_source(origin: &Origin) -> FetchError {
    FetchError::Api(format!("{origin:?} is not a GitHub or git source"))
}

/// The `reqwest` and `git` implementation.
pub struct HttpFetch {
    client: reqwest::Client,
    github_token: Option<String>,
}

/// The GitHub API, the only host that receives the token: over `https`
/// only, because an `http` URL would send it in clear text.
fn is_github_api(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str() == Some("api.github.com")
}

fn check_status(url: &Url, status: StatusCode) -> FetchResult<()> {
    match status {
        StatusCode::NOT_FOUND => Err(FetchError::NotFound),
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS if is_github_api(url) => {
            Err(FetchError::Api(format!(
                "unexpected HTTP status {status} from the GitHub API: its rate limit is a possible cause, and a token in `GITHUB_TOKEN` gives a higher one"
            )))
        }
        _ if status.is_success() => Ok(()),
        _ => Err(FetchError::Status(status)),
    }
}

/// The server of the response decides, also after a redirect.
fn check_response(response: &reqwest::Response) -> Result<(), Failure> {
    let Err(error) = check_status(response.url(), response.status()) else {
        return Ok(());
    };
    // The limit of the GitHub API is for one hour, and its error names the token.
    let is_api_limit = matches!(error, FetchError::Api(_));
    match Transient::of_response(response).filter(|_| !is_api_limit) {
        Some(transient) => Err(Failure::Transient(Box::new(transient))),
        None => Err(error.into()),
    }
}

const GITHUB_RAW: &str = "application/vnd.github.raw";

impl HttpFetch {
    pub fn new() -> Result<Self, RecipeError> {
        let client = reqwest::Client::builder()
            .use_rustls_tls()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .user_agent(concat!("inflexa-r-recipes/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| RecipeError::network("http-client", err.to_string()))?;
        // GitHub limits an anonymous client to 60 requests per hour, which one
        // catalog run exhausts. CI provides a token through the environment.
        let github_token = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty());
        Ok(Self {
            client,
            github_token,
        })
    }

    /// Send a GET, and write the body to the output of `open`. Each attempt
    /// opens it again, thus it has no part of a lost one.
    async fn fetch_to<W: Write + Send>(
        &self,
        url: &Url,
        max_bytes: usize,
        accept: Option<&str>,
        open: impl Fn() -> io::Result<W> + Send + Sync,
    ) -> FetchResult<W> {
        let mut retry = Retry::default();
        loop {
            let mut out = open().map_err(from_io)?;
            match self.try_fetch_to(url, max_bytes, accept, &mut out).await {
                Ok(()) => return Ok(out),
                Err(Failure::Final(error)) => return Err(error),
                Err(Failure::Transient(transient)) => {
                    let gave_up = retry.wait(*transient).await;
                    gave_up.map_err(|err| FetchError::Transport(err.to_string()))?;
                }
            }
        }
    }

    /// One attempt, through a `Budget`: the one read of an HTTP body.
    async fn try_fetch_to<W: Write + Send>(
        &self,
        url: &Url,
        max_bytes: usize,
        accept: Option<&str>,
        out: &mut W,
    ) -> Result<(), Failure> {
        let transport = |err: reqwest::Error| match Transient::of_error(&err) {
            Some(transient) => Failure::Transient(Box::new(transient)),
            None => FetchError::Transport(err.without_url().to_string()).into(),
        };
        let mut request = self.client.get(url.clone());
        if let Some(accept) = accept {
            request = request.header(reqwest::header::ACCEPT, accept);
        }
        if is_github_api(url)
            && let Some(token) = &self.github_token
        {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let mut response = request.send().await.map_err(transport)?;
        check_response(&response)?;
        if let Some(len) = response.content_length()
            && len > max_bytes as u64
        {
            return Err(FetchError::TooLarge { max_bytes }.into());
        }
        let mut budget = Budget::new(max_bytes);
        loop {
            let chunk = response.chunk().await;
            let chunk = chunk.map_err(|err| transport(err.with_url(response.url().clone())))?;
            let Some(chunk) = chunk else {
                return Ok(());
            };
            budget.spend(chunk.len()).map_err(FetchError::from)?;
            out.write_all(&chunk).map_err(from_io)?;
        }
    }

    async fn get_with(
        &self,
        url: &Url,
        max_bytes: usize,
        accept: Option<&str>,
    ) -> FetchResult<Vec<u8>> {
        if url.scheme() == "file" {
            return read_file_bounded(url, max_bytes);
        }
        self.fetch_to(url, max_bytes, accept, || Ok(Vec::new()))
            .await
    }

    async fn github_file(
        &self,
        repo: &str,
        subdir: Option<&str>,
        commit: &str,
        path: &str,
    ) -> FetchResult<Vec<u8>> {
        let path = in_subdir(subdir, path);
        self.get_with(
            &url(format!("{GITHUB_API}/{repo}/contents/{path}?ref={commit}")),
            MAX_DOCUMENT_BYTES,
            Some(GITHUB_RAW),
        )
        .await
    }
}

#[async_trait]
impl Fetch for HttpFetch {
    async fn get(&self, url: &Url, max_bytes: usize) -> FetchResult<Vec<u8>> {
        self.get_with(url, max_bytes, None).await
    }

    async fn download(&self, url: &Url, max_bytes: usize, dest: &Path) -> FetchResult<()> {
        let file = self
            .fetch_to(url, max_bytes, None, || File::create(dest))
            .await?;
        file.sync_all().map_err(from_io)
    }

    async fn source_file(&self, origin: &Origin, name: &str) -> FetchResult<Vec<u8>> {
        match origin {
            Origin::GitHub {
                repo,
                subdir,
                commit,
            } => {
                self.github_file(repo, subdir.as_deref(), commit, name)
                    .await
            }
            Origin::Git {
                url,
                subdir,
                commit,
            } => git_source_file(url, subdir.as_deref(), commit, name).await,
            Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } => {
                Err(not_a_source(origin))
            }
        }
    }

    async fn has_src(&self, origin: &Origin) -> FetchResult<bool> {
        match origin {
            Origin::GitHub {
                repo,
                subdir,
                commit,
            } => {
                let path = in_subdir(subdir.as_deref(), "src");
                let listing = self
                    .get_with(
                        &url(format!("{GITHUB_API}/{repo}/contents/{path}?ref={commit}")),
                        MAX_API_BYTES,
                        Some("application/vnd.github+json"),
                    )
                    .await;
                match listing {
                    Ok(_) => Ok(true),
                    Err(FetchError::NotFound) => Ok(false),
                    Err(err) => Err(err),
                }
            }
            Origin::Git {
                url,
                subdir,
                commit,
            } => git_source_has_src(url, subdir.as_deref(), commit).await,
            Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } => {
                Err(not_a_source(origin))
            }
        }
    }

    async fn published_records(
        &self,
        channel: &str,
        names: &BTreeSet<String>,
    ) -> FetchResult<Vec<RepoDataRecord>> {
        let api = |detail: String| FetchError::Api(detail);
        let cache = tempfile::tempdir().map_err(from_io)?;
        let channel = Channel::from_url(url(published_channel_url(channel)));
        let subdirs = PUBLISHED_SUBDIRS
            .iter()
            .map(|subdir| subdir.parse::<Subdir>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| api(err.to_string()))?;
        let found = records_of(&[channel], &subdirs, names, cache.path())
            .await
            .map_err(|err| api(err.to_string()))?;
        Ok(found.into_iter().flatten().collect())
    }
}

/// A tag, a branch, or a commit SHA. A segment that is empty, `.`, or `..`
/// is no ref: a URL parser resolves it to another path.
pub(crate) fn is_github_ref(reference: &str) -> bool {
    reference.split('/').all(|segment| {
        !matches!(segment, "" | "." | "..")
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

/// `owner/repo[/subdir]`.
pub(crate) fn github_place(repo: &str, subdir: Option<&str>) -> String {
    match subdir {
        Some(subdir) => format!("{repo}/{subdir}"),
        None => repo.to_string(),
    }
}

/// `owner/repo[/subdir][@ref]`, the form that `--github` takes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitHubRef {
    pub repo: String,
    pub subdir: Option<String>,
    pub reference: Option<String>,
}

impl GitHubRef {
    pub(crate) fn place(&self) -> String {
        github_place(&self.repo, self.subdir.as_deref())
    }

    pub(crate) fn at(&self, commit: &str) -> Origin {
        Origin::GitHub {
            repo: self.repo.clone(),
            subdir: self.subdir.clone(),
            commit: commit.to_string(),
        }
    }
}

pub fn parse_github_ref(spec: &str) -> Option<GitHubRef> {
    let (location, reference) = match spec.split_once('@') {
        Some((location, reference)) => (location, Some(reference.to_string())),
        None => (spec, None),
    };
    let mut segments = location.split('/');
    let owner = segments.next()?;
    let name = segments.next()?;
    let rest: Vec<&str> = segments.collect();
    let subdir = (!rest.is_empty()).then(|| rest.join("/"));
    if !inflexa_catalog::r_sources::is_valid_github_repo(&format!("{owner}/{name}"))
        || subdir
            .as_ref()
            .is_some_and(|subdir| !inflexa_catalog::r_sources::is_valid_subdir(subdir))
        || reference.as_ref().is_some_and(|r| !is_github_ref(r))
    {
        return None;
    }
    Some(GitHubRef {
        repo: format!("{owner}/{name}"),
        subdir,
        reference,
    })
}

pub use inflexa_catalog::r_sources::is_commit_sha;

/// A `file://` channel, as a local build of the channel gives it: a missing
/// file is `NotFound`, as an HTTP 404 is.
fn read_file_bounded(url: &Url, max_bytes: usize) -> FetchResult<Vec<u8>> {
    let path = url.to_file_path().map_err(|_| {
        FetchError::Transport("a file URL must name a path on this machine".to_string())
    })?;
    let file = File::open(&path).map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            FetchError::NotFound
        } else {
            FetchError::Io(err.to_string())
        }
    })?;
    read_bounded(file, max_bytes)
}

/// The time that one `git` command can take. The shallow fetch of a
/// `[[git]]` source of 2860 KiB takes 3 s (2026-12-14).
const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Each output stream is bounded, as each HTTP read is, and the command
/// stops at `GIT_TIMEOUT`: the timeout drops the child, which kills it.
async fn git(args: &[&str], cwd: &Path, max_bytes: usize) -> FetchResult<Vec<u8>> {
    tokio::time::timeout(GIT_TIMEOUT, git_run(args, cwd, max_bytes))
        .await
        .map_err(|_| {
            FetchError::Git(format!(
                "git {} took more than {} s",
                args.first().copied().unwrap_or_default(),
                GIT_TIMEOUT.as_secs()
            ))
        })?
}

async fn git_run(args: &[&str], cwd: &Path, max_bytes: usize) -> FetchResult<Vec<u8>> {
    let mut child = tokio::process::Command::new("git")
        .args(GIT_LOW_SPEED)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| FetchError::Git(err.to_string()))?;
    let stdout = child.stdout.take().expect("the stdout of git is piped");
    let stderr = child.stderr.take().expect("the stderr of git is piped");
    let (stdout, stderr) =
        tokio::try_join!(read_pipe(stdout, max_bytes), read_pipe(stderr, max_bytes))?;
    let status = child
        .wait()
        .await
        .map_err(|err| FetchError::Git(err.to_string()))?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        return Err(FetchError::Git(stderr.trim().to_string()));
    }
    Ok(stdout)
}

/// A shallow fetch of `commit` into a new temporary directory: the same
/// fetch that `rattler-build` does at build time for `git:` and `rev:`. The
/// caller validates `url` before: the catalog admits `https` and an
/// allowlisted host (`inflexa_catalog::r_sources`), and the generator sets no
/// network policy of its own.
async fn git_fetch(url: &str, commit: &str) -> FetchResult<tempfile::TempDir> {
    if !is_commit_sha(commit) || url.starts_with('-') || url.is_empty() {
        return Err(FetchError::Git(format!(
            "invalid git source {url:?} at {commit:?}"
        )));
    }
    let dir = tempfile::tempdir().map_err(|err| FetchError::Io(err.to_string()))?;
    git(&["init", "--quiet"], dir.path(), MAX_DOCUMENT_BYTES).await?;
    git(
        &["fetch", "--depth", "1", "--quiet", url, commit],
        dir.path(),
        MAX_DOCUMENT_BYTES,
    )
    .await?;
    Ok(dir)
}

async fn git_show(dir: &Path, path: &str) -> FetchResult<Vec<u8>> {
    git(
        &["show", &format!("FETCH_HEAD:{path}")],
        dir,
        MAX_DOCUMENT_BYTES,
    )
    .await
}

/// A file of the package directory of a git repository at `commit`.
pub async fn git_source_file(
    url: &str,
    subdir: Option<&str>,
    commit: &str,
    name: &str,
) -> FetchResult<Vec<u8>> {
    let dir = git_fetch(url, commit).await?;
    git_show(dir.path(), &in_subdir(subdir, name)).await
}

/// Whether a git repository at `commit` has a `src` entry, of any type, in
/// its package directory.
pub async fn git_source_has_src(
    url: &str,
    subdir: Option<&str>,
    commit: &str,
) -> FetchResult<bool> {
    let dir = git_fetch(url, commit).await?;
    let path = in_subdir(subdir, "src");
    let listed = git(
        &["ls-tree", "--name-only", "FETCH_HEAD", "--", &path],
        dir.path(),
        MAX_API_BYTES,
    )
    .await?;
    Ok(!listed.is_empty())
}

/// What the scan of a source archive tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarballFacts {
    pub sha256: String,
    pub md5: String,
    pub description: Vec<u8>,
    /// Whether the package directory has a `src` entry, of any type.
    pub has_src: bool,
    /// The rules of the system libraries whose headers `src` includes and the archive does not have.
    pub libraries: BTreeSet<&'static str>,
    /// The bytes of the unpacked archive.
    pub unpacked: u64,
    pub(crate) namespace: Namespace,
}

/// Read a stream once and hash it with SHA-256 and MD5 in one pass.
fn hash_file(
    mut reader: impl Read,
) -> io::Result<(rattler_digest::Sha256Hash, rattler_digest::Md5Hash)> {
    use rattler_digest::digest::Digest;
    let mut sha256 = Sha256::default();
    let mut md5 = Md5::default();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha256.update(&buf[..n]);
        md5.update(&buf[..n]);
    }
    Ok((sha256.finalize(), md5.finalize()))
}

/// Hash and scan a `.tar.gz` source archive: the `DESCRIPTION`, and whether
/// the package has a `src` entry. The scan streams the archive from disk.
pub fn scan_tarball(path: &Path) -> FetchResult<TarballFacts> {
    scan_tarball_within(path, MAX_UNPACKED_BYTES)
}

fn scan_tarball_within(path: &Path, max_expanded: usize) -> FetchResult<TarballFacts> {
    let mut file = File::open(path).map_err(from_io)?;
    let (sha256, md5) = hash_file(&file).map_err(from_io)?;
    file.rewind().map_err(from_io)?;
    let mut whole = expanded(&file, max_expanded);
    refuse_records(&mut Archive::new(&mut whole), MAX_DOCUMENT_BYTES).map_err(from_refusal)?;
    // The bytes after the end marker of the tar count too.
    io::copy(&mut whole, &mut io::sink()).map_err(|err| from_refusal(err.into()))?;
    let unpacked = whole.used() as u64;
    file.rewind().map_err(from_io)?;
    let Scanned {
        description,
        has_src,
        libraries,
        namespace,
    } = scan_entries(Archive::new(expanded(&file, max_expanded)))?;
    let description =
        description.ok_or_else(|| FetchError::Api("no DESCRIPTION in the archive".to_string()))?;
    Ok(TarballFacts {
        sha256: hex::encode(sha256),
        md5: hex::encode(md5),
        description,
        has_src,
        libraries,
        unpacked,
        namespace,
    })
}

/// Each gzip member of the archive, through the limit on the expanded size.
pub(crate) fn expanded(file: &File, max_bytes: usize) -> Bounded<MultiGzDecoder<BufReader<&File>>> {
    Bounded::new(MultiGzDecoder::new(BufReader::new(file)), max_bytes)
}

fn from_refusal(refusal: TarRefusal) -> FetchError {
    match refusal {
        TarRefusal::Io(err) => match PastLimit::of(&err) {
            Some(past) => FetchError::Unpacked {
                max_bytes: past.max_bytes,
            },
            None => from_io(err),
        },
        TarRefusal::Record { .. } => FetchError::Api(refusal.to_string()),
        TarRefusal::Entry { path, detail } => FetchError::Invalid {
            path: package_path(&path).unwrap_or_else(|| path.display().to_string()),
            detail: detail.to_string(),
        },
    }
}

/// The path of an archive entry under the package directory, from its
/// components, so that `.` and `//` do not hide `src`. `None` for the
/// package directory itself, and for a path with `..`, a root, or a part that
/// is not UTF-8.
fn package_path(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (parts.len() > 1).then(|| parts[1..].join("/"))
}

/// The files `names` of the package directory in an archive that `scan_tarball` read before.
pub fn files_of_tarball(path: &Path, names: &[&str]) -> FetchResult<BTreeMap<String, Vec<u8>>> {
    let file = File::open(path).map_err(from_io)?;
    let mut archive = Archive::new(expanded(&file, MAX_UNPACKED_BYTES));
    let mut files = BTreeMap::new();
    for entry in archive.entries().map_err(from_io)? {
        let entry = entry.map_err(from_io)?;
        let name = package_path(&entry.path().map_err(from_io)?);
        if let Some(name) = name.filter(|name| names.contains(&name.as_str()))
            && entry.header().entry_type().is_file()
        {
            let bytes = read_bounded(entry, MAX_DOCUMENT_BYTES);
            let bytes = bytes.map_err(|err| err.of_document(&name))?;
            files.insert(name, bytes);
        }
    }
    Ok(files)
}

struct Scanned {
    /// From a regular file only.
    description: Option<Vec<u8>>,
    has_src: bool,
    libraries: BTreeSet<&'static str>,
    namespace: Namespace,
}

fn scan_entries(mut archive: Archive<impl Read>) -> FetchResult<Scanned> {
    let mut description = None;
    let mut has_src = false;
    let mut includes = Includes::default();
    let mut namespace = Namespace::default();
    for entry in archive.entries().map_err(from_io)? {
        let mut entry = entry.map_err(from_io)?;
        let Some(path) = package_path(&entry.path().map_err(from_io)?) else {
            continue;
        };
        has_src |= path == "src" || path.starts_with("src/");
        if !entry.header().entry_type().is_file() {
            continue;
        }
        if path == "DESCRIPTION" {
            let text = read_bounded(&mut entry, MAX_DOCUMENT_BYTES);
            description = Some(text.map_err(|err| err.of_document(&path))?);
        } else if path == "NAMESPACE" {
            namespace = match read_bounded(&mut entry, MAX_DOCUMENT_BYTES) {
                Ok(text) => Namespace::of(&text),
                // It proves nothing, and only the search for an older version reads it.
                Err(FetchError::TooLarge { .. }) => Namespace::default(),
                Err(err) => return Err(err),
            };
        } else {
            includes.read(&path, &mut entry).map_err(from_io)?;
        }
    }
    Ok(Scanned {
        description,
        has_src,
        libraries: includes.libraries(),
        namespace,
    })
}

/// The names and versions that a channel has, by subdir, from its
/// `repodata.json` files. HTTP 404 of a subdir is an empty subdir.
pub async fn channel_versions(
    fetch: &dyn Fetch,
    channel: &Url,
    names: &BTreeSet<String>,
) -> FetchResult<ChannelVersions> {
    let mut out = ChannelVersions::default();
    for subdir in ["noarch", "linux-64", "linux-aarch64"] {
        let mut url = channel.clone();
        url.set_path(&format!(
            "{}/{subdir}/repodata.json",
            channel.path().trim_end_matches('/')
        ));
        match fetch.get(&url, MAX_REPODATA_BYTES).await {
            Ok(bytes) => {
                let repodata: rattler_conda_types::RepoData = serde_json::from_slice(&bytes)
                    .map_err(|err| FetchError::Api(format!("{subdir}/repodata.json: {err}")))?;
                for record in repodata
                    .packages
                    .values()
                    .chain(repodata.conda_packages.values())
                {
                    let name = record.name.as_normalized().to_string();
                    if names.contains(&name) {
                        let highest = out
                            .0
                            .entry(subdir.to_string())
                            .or_default()
                            .entry((name, record.version.version().clone()))
                            .or_default();
                        *highest = record.build_number.max(*highest);
                    }
                }
            }
            Err(FetchError::NotFound) => {}
            Err(other) => return Err(other),
        }
    }
    Ok(out)
}

/// The highest build number of each `(name, version)` pair in each subdir of a
/// channel. The versions are values: `5.6` and `5_6` are one version.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChannelVersions(BTreeMap<String, BTreeMap<(String, Version), u64>>);

impl ChannelVersions {
    /// A package exists when its version is in `noarch`, or in each of the
    /// two Linux architectures: an architecture recipe that the channel built
    /// for one architecture only is still generated.
    ///
    /// The number is the one of `noarch`, or the lower one of the two
    /// architectures, whichever is higher.
    pub fn build_number(&self, name: &str, version: &Version) -> Option<u64> {
        let of = |subdir| self.build_number_in(subdir, name, version);
        let compiled = of("linux-64").zip(of("linux-aarch64"));
        of("noarch").max(compiled.map(|(x64, arm64)| x64.min(arm64)))
    }

    /// The highest build number that one of the subdirs has.
    pub fn highest_build_number(&self, name: &str, version: &Version) -> Option<u64> {
        let subdirs = self.0.keys();
        subdirs
            .filter_map(|subdir| self.build_number_in(subdir, name, version))
            .max()
    }

    fn build_number_in(&self, subdir: &str, name: &str, version: &Version) -> Option<u64> {
        let pair = (name.to_string(), version.clone());
        self.0.get(subdir)?.get(&pair).copied()
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use reqwest::ResponseBuilderExt;

    use super::*;

    fn repodata(name: &str, version: &str) -> String {
        serde_json::json!({
            "info": {"subdir": "noarch"},
            "packages": {format!("{name}-{version}-r46_0.tar.bz2"): {
                "name": name, "version": version, "build": "r46_0", "build_number": 0,
                "depends": [], "subdir": "noarch"
            }},
            "packages.conda": {},
            "repodata_version": 1
        })
        .to_string()
    }

    /// The token goes to the GitHub API over `https` only.
    #[test]
    fn the_token_goes_to_the_github_api_over_https_only() {
        let url = |text: &str| Url::parse(text).expect("a test URL");
        assert!(is_github_api(&url("https://api.github.com/repos/o/r")));
        assert!(!is_github_api(&url("http://api.github.com/repos/o/r")));
        assert!(!is_github_api(&url(
            "https://packages.example.test/noarch/repodata.json"
        )));
    }

    #[test]
    fn a_refusal_of_the_github_api_names_the_token() {
        let github = Url::parse("https://api.github.com/repos/o/r").expect("a test URL");
        let other = Url::parse("https://packages.example.test/x").expect("a test URL");
        for status in [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS] {
            let err = check_status(&github, status).expect_err("a refusal");
            assert!(err.to_string().contains("`GITHUB_TOKEN`"), "{err}");
            let err = check_status(&other, status).expect_err("a refusal");
            assert!(!err.to_string().contains("GITHUB_TOKEN"), "{err}");
        }
    }

    /// Spec: "The GitHub API at its limit".
    #[test]
    fn the_limit_of_the_github_api_gets_no_other_attempt() {
        let github = "https://api.github.com/repos/o/r";
        let other = "https://packages.example.test/x";
        for (url, status, is_transient) in [
            (github, StatusCode::FORBIDDEN, false),
            (github, StatusCode::TOO_MANY_REQUESTS, false),
            (github, StatusCode::SERVICE_UNAVAILABLE, true),
            (other, StatusCode::TOO_MANY_REQUESTS, true),
            (other, StatusCode::FORBIDDEN, false),
        ] {
            let url = Url::parse(url).expect("a test URL");
            let response = http::Response::builder().status(status).url(url.clone());
            let response = response.body("").expect("a response").into();
            let failure = check_response(&response).expect_err("a refusal");
            let found = matches!(failure, Failure::Transient(_));
            assert_eq!(found, is_transient, "{url} {status}");
        }
    }

    /// The scan stops at the limit on the expanded size.
    #[test]
    fn the_scan_stops_at_the_expanded_limit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("big.tar.gz");
        let big = "x".repeat(2 * 1024 * 1024);
        let description = "Package: big\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n";
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(big.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "big/src/x.c", big.as_bytes())
            .expect("tar entry");
        let mut header = tar::Header::new_gnu();
        header.set_size(description.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "big/DESCRIPTION", description.as_bytes())
            .expect("tar entry");
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(&builder.into_inner().expect("tar"))
            .expect("gzip");
        std::fs::write(&path, gzip.finish().expect("gzip")).expect("archive");
        let err = scan_tarball_within(&path, 64 * 1024).expect_err("too large");
        assert!(
            matches!(err, FetchError::Unpacked { max_bytes } if max_bytes == 64 * 1024),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "it unpacks to more than 65536 bytes");
        let real = FetchError::Unpacked {
            max_bytes: MAX_UNPACKED_BYTES,
        };
        assert_eq!(real.to_string(), "it unpacks to more than 8 GiB");
        let facts = scan_tarball(&path).expect("the real limit admits it");
        assert!(facts.has_src);
        assert!((2 << 20..3 << 20).contains(&facts.unpacked), "{facts:?}");
    }

    /// A `file://` channel reads each subdir, and a missing subdir is empty.
    #[tokio::test]
    async fn a_file_channel_reads_the_repodata_of_each_subdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("noarch")).expect("mkdir");
        std::fs::write(
            dir.path().join("noarch/repodata.json"),
            repodata("r-alpha", "1.0"),
        )
        .expect("repodata");
        let url = Url::from_file_path(dir.path()).expect("a file URL");
        let names = BTreeSet::from(["r-alpha".to_string(), "r-beta".to_string()]);
        let versions = channel_versions(&HttpFetch::new().expect("client"), &url, &names)
            .await
            .expect("reads the channel");
        let version = |text: &str| Version::from_str(text).expect("a version");
        assert!(
            versions.build_number("r-alpha", &version("1.0")) == Some(0),
            "noarch is enough: {versions:?}"
        );
        assert!(
            versions.build_number("r-beta", &version("2.0")).is_none(),
            "{versions:?}"
        );

        let too_small = read_file_bounded(
            &Url::from_file_path(dir.path().join("noarch/repodata.json")).expect("a file URL"),
            8,
        );
        assert!(
            matches!(too_small, Err(FetchError::TooLarge { max_bytes: 8 })),
            "{too_small:?}"
        );
        let missing = read_file_bounded(
            &Url::from_file_path(dir.path().join("linux-64/repodata.json")).expect("a file URL"),
            8,
        );
        assert!(matches!(missing, Err(FetchError::NotFound)), "{missing:?}");
    }
}
