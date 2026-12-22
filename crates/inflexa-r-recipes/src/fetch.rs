use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use flate2::read::{GzDecoder, MultiGzDecoder};
use rattler_conda_types::Version;
use rattler_digest::{Md5, Sha256};
use tar::Archive;
use url::Url;

use crate::error::RecipeError;
use crate::resolve::Origin;

/// A `PACKAGES.gz` index, compressed and expanded. CRAN: 1.9 MiB compressed,
/// 7.2 MiB expanded (2026-12-14).
pub const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
/// A source archive. The largest of the catalog closure,
/// `BSgenome.Hsapiens.UCSC.hg38` 1.4.5, is 698 MiB (2026-12-14).
pub const MAX_TARBALL_BYTES: usize = 1024 * 1024 * 1024;
/// The expanded size of a source archive. That archive expands to 787 MiB
/// (2026-12-14).
pub const MAX_EXPANDED_TARBALL_BYTES: usize = 1024 * 1024 * 1024;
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
    Status(reqwest::StatusCode),
    #[error("response exceeds the limit of {max_bytes} bytes")]
    TooLarge { max_bytes: usize },
    #[error("{0}")]
    Transport(String),
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    Git(String),
    #[error("{0}")]
    Api(String),
    /// An entry of a source archive that the generator refuses, such as a
    /// sparse entry. `path` is relative to the package directory. A parse
    /// error of that entry, not a network error.
    #[error("{path}: {detail}")]
    Invalid { path: String, detail: String },
}

pub type FetchResult<T> = Result<T, FetchError>;

/// The one rule of each byte limit: a read passes `max_bytes` bytes and fails
/// on the byte after them, so a document of exactly the limit is complete.
struct Budget {
    max_bytes: usize,
    used: usize,
}

impl Budget {
    fn new(max_bytes: usize) -> Self {
        Self { max_bytes, used: 0 }
    }

    fn spend(&mut self, bytes: usize) -> FetchResult<()> {
        self.used = self.used.saturating_add(bytes);
        if self.used > self.max_bytes {
            return Err(FetchError::TooLarge {
                max_bytes: self.max_bytes,
            });
        }
        Ok(())
    }
}

/// The payload of the I/O error that `Bounded` gives past its limit, so that
/// `from_io` gives back `TooLarge` with the limit that stopped the read.
#[derive(Debug, thiserror::Error)]
#[error("the read passed the limit of {max_bytes} bytes")]
struct PastLimit {
    max_bytes: usize,
}

/// A reader that obeys a `Budget`: a file, a gzip stream, an archive, or an
/// entry of an archive.
pub(crate) struct Bounded<R> {
    inner: R,
    budget: Budget,
}

impl<R: Read> Bounded<R> {
    pub(crate) fn new(inner: R, max_bytes: usize) -> Self {
        Self {
            inner,
            budget: Budget::new(max_bytes),
        }
    }
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.budget.max_bytes.saturating_sub(self.budget.used);
        let allowed = buf.len().min(left.saturating_add(1));
        let read = self.inner.read(&mut buf[..allowed])?;
        self.budget.spend(read).map_err(|_| {
            io::Error::new(
                io::ErrorKind::FileTooLarge,
                PastLimit {
                    max_bytes: self.budget.max_bytes,
                },
            )
        })?;
        Ok(read)
    }
}

pub(crate) fn from_io(err: io::Error) -> FetchError {
    match err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<PastLimit>())
    {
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

    /// Read the `DESCRIPTION` of a GitHub or git source at its pinned commit.
    async fn description(&self, origin: &Origin) -> FetchResult<Vec<u8>>;

    /// Whether a GitHub or git source at its pinned commit has a `src`
    /// entry, of any type, in its package directory.
    async fn has_src(&self, origin: &Origin) -> FetchResult<bool>;
}

pub fn map_fetch_error(target: &str, err: FetchError) -> RecipeError {
    match err {
        FetchError::NotFound => RecipeError::network(target, "HTTP 404"),
        FetchError::Invalid { path, detail } => RecipeError::Parse {
            file: format!("{target}/{path}"),
            detail,
        },
        FetchError::TooLarge { .. } => RecipeError::source(format!("{target}: {err}")),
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

    /// Send a GET and give each chunk of the body to `sink`, through a
    /// `Budget`: the one read of an HTTP body.
    async fn each_chunk(
        &self,
        url: &Url,
        max_bytes: usize,
        accept: Option<&str>,
        mut sink: impl FnMut(&[u8]) -> FetchResult<()>,
    ) -> FetchResult<()> {
        let transport = |err: reqwest::Error| FetchError::Transport(err.without_url().to_string());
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
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(FetchError::NotFound);
        }
        if !status.is_success() {
            return Err(FetchError::Status(status));
        }
        if let Some(len) = response.content_length()
            && len > max_bytes as u64
        {
            return Err(FetchError::TooLarge { max_bytes });
        }
        let mut budget = Budget::new(max_bytes);
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            budget.spend(chunk.len())?;
            sink(&chunk)?;
        }
        Ok(())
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
        let mut body = Vec::new();
        self.each_chunk(url, max_bytes, accept, |chunk| {
            body.extend_from_slice(chunk);
            Ok(())
        })
        .await?;
        Ok(body)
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
        let io = |err: io::Error| FetchError::Io(err.to_string());
        let mut file = File::create(dest).map_err(io)?;
        self.each_chunk(url, max_bytes, None, |chunk| {
            file.write_all(chunk).map_err(io)
        })
        .await?;
        file.sync_all().map_err(io)
    }

    async fn description(&self, origin: &Origin) -> FetchResult<Vec<u8>> {
        match origin {
            Origin::GitHub {
                repo,
                subdir,
                commit,
            } => {
                self.github_file(repo, subdir.as_deref(), commit, "DESCRIPTION")
                    .await
            }
            Origin::Git {
                url,
                subdir,
                commit,
            } => git_source_description(url, subdir.as_deref(), commit).await,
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
}

/// `owner/repo[/subdir][@ref]`, the form that `--github` takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRef {
    pub repo: String,
    pub subdir: Option<String>,
    pub reference: Option<String>,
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
        || reference
            .as_ref()
            .is_some_and(|r| !crate::dcf::is_github_ref(r))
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

/// The time that one `git` command can take. The shallow fetch of the
/// largest `[[git]]` source of the catalog, cosmosR (2860 KiB), takes 3 s
/// (2026-12-14).
const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// `git` stops a transfer that stays under 1000 bytes a second for 60
/// seconds. It has no such limit by default, and a dropped run kills it.
const GIT_LOW_SPEED: [&str; 4] = [
    "-c",
    "http.lowSpeedLimit=1000",
    "-c",
    "http.lowSpeedTime=60",
];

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

/// The `DESCRIPTION` of a git repository at `commit`.
pub async fn git_source_description(
    url: &str,
    subdir: Option<&str>,
    commit: &str,
) -> FetchResult<Vec<u8>> {
    let dir = git_fetch(url, commit).await?;
    git_show(dir.path(), &in_subdir(subdir, "DESCRIPTION")).await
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
    scan_tarball_within(path, MAX_EXPANDED_TARBALL_BYTES)
}

fn scan_tarball_within(path: &Path, max_expanded: usize) -> FetchResult<TarballFacts> {
    let mut file = File::open(path).map_err(from_io)?;
    let (sha256, md5) = hash_file(&file).map_err(from_io)?;
    file.rewind().map_err(from_io)?;
    refuse_records(Archive::new(expanded(&file, max_expanded)))?;
    file.rewind().map_err(from_io)?;
    let (description, has_src) = scan_entries(Archive::new(expanded(&file, max_expanded)))?;
    let description =
        description.ok_or_else(|| FetchError::Api("no DESCRIPTION in the archive".to_string()))?;
    Ok(TarballFacts {
        sha256: hex::encode(sha256),
        md5: hex::encode(md5),
        description,
        has_src,
    })
}

/// Each gzip member of the archive, through the limit on the expanded size.
pub(crate) fn expanded(file: &File, max_bytes: usize) -> Bounded<MultiGzDecoder<BufReader<&File>>> {
    Bounded::new(MultiGzDecoder::new(BufReader::new(file)), max_bytes)
}

/// `tar` reads a PAX record, a GNU long name or long link, and the map of a
/// sparse entry into memory before it gives the next entry. This pass over
/// the raw entries refuses such a record over the document limit, and each
/// sparse entry, which an R source archive does not hold. A PAX `size` key
/// moves the entry boundaries of the normal pass and not of this one, so a
/// record that only the normal pass sees is bounded by the expanded limit
/// alone: the build runs the `configure` of the same archive, so a scan that
/// is harder than the build protects nothing.
fn refuse_records(mut archive: Archive<impl Read>) -> FetchResult<()> {
    for entry in archive.entries().map_err(from_io)?.raw(true) {
        let entry = entry.map_err(from_io)?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_sparse() {
            let path = entry.path().map_err(from_io)?;
            return Err(FetchError::Invalid {
                path: package_path(&path).unwrap_or_else(|| path.display().to_string()),
                detail: "a sparse entry".to_string(),
            });
        }
        let is_record =
            kind.is_pax_local_extensions() || kind.is_gnu_longname() || kind.is_gnu_longlink();
        if is_record && entry.header().entry_size().map_err(from_io)? > MAX_DOCUMENT_BYTES as u64 {
            return Err(FetchError::TooLarge {
                max_bytes: MAX_DOCUMENT_BYTES,
            });
        }
    }
    Ok(())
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

/// The `DESCRIPTION` of an archive stream, from a regular file only, and
/// whether the package has a `src` entry of any type.
fn scan_entries(mut archive: Archive<impl Read>) -> FetchResult<(Option<Vec<u8>>, bool)> {
    let mut description = None;
    let mut has_src = false;
    for entry in archive.entries().map_err(from_io)? {
        let mut entry = entry.map_err(from_io)?;
        let Some(path) = package_path(&entry.path().map_err(from_io)?) else {
            continue;
        };
        if path == "DESCRIPTION" && entry.header().entry_type().is_file() {
            description = Some(read_bounded(&mut entry, MAX_DOCUMENT_BYTES)?);
        } else if path == "src" || path.starts_with("src/") {
            has_src = true;
        }
    }
    Ok((description, has_src))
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
                        out.0
                            .entry(subdir.to_string())
                            .or_default()
                            .insert((name, record.version.version().clone()));
                    }
                }
            }
            Err(FetchError::NotFound) => {}
            Err(other) => return Err(other),
        }
    }
    Ok(out)
}

/// The `(name, version)` pairs of each subdir of a channel. The versions are
/// values: `5.6` and `5_6` are one version.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ChannelVersions(BTreeMap<String, BTreeSet<(String, Version)>>);

impl ChannelVersions {
    /// A package exists when its version is in `noarch`, or in each of the
    /// two Linux architectures: an architecture recipe that the channel built
    /// for one architecture only is still generated.
    pub fn has(&self, name: &str, version: &Version) -> bool {
        let pair = (name.to_string(), version.clone());
        let has_in = |subdir: &str| self.0.get(subdir).is_some_and(|set| set.contains(&pair));
        has_in("noarch") || (has_in("linux-64") && has_in("linux-aarch64"))
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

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
            matches!(err, FetchError::TooLarge { max_bytes } if max_bytes == 64 * 1024),
            "{err:?}"
        );
        let facts = scan_tarball(&path).expect("the real limit admits it");
        assert!(facts.has_src);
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
            versions.has("r-alpha", &version("1.0")),
            "noarch is enough: {versions:?}"
        );
        assert!(!versions.has("r-beta", &version("2.0")), "{versions:?}");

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
