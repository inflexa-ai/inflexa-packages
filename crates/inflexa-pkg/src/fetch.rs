//! `inflexa-pkg fetch`: the archives that one environment of a lockfile has and the base catalog
//! does not give it, for `materialize --custom-pkgs`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use futures_util::{StreamExt, TryStreamExt, stream};
use percent_encoding::percent_decode_str;
use rattler_conda_types::Subdir;
use rattler_conda_types::package::CondaArchiveType;
use rattler_digest::{HashingWriter, Sha256, Sha256Hash, compute_file_digest};
use rattler_lock::{LockFile, PypiPackageData, UrlOrPath};
use schemars::JsonSchema;
use serde::Serialize;
use tempfile::NamedTempFile;
use url::Url;

use crate::error::{PkgError, Result, create_dir_all_with_mode, format_error_chain};
use crate::extract::{refuse_non_empty_out_dir, resolve_out_dir, sha256_hex};
use crate::lockfile::{
    extract_env_records, pypi_sha256, read_lockfile, redact_url_or_path, require_env_records,
    strip_url_credentials,
};
use crate::materialize::resolve_target_platform;
use crate::output::{ErrorReport, Report, serialize_path};
use crate::retry::{Retry, Transient};
use crate::sbom::pypi::redact_url_for_error;
use crate::solve::{CONNECT_TIMEOUT, Ecosystem, READ_TIMEOUT};

pub(crate) const DOWNLOAD_CONCURRENCY_LIMIT: usize = 8;
const COPY_CHUNK_BYTES: usize = 128 * 1024;
pub const MAX_ARCHIVE_BYTES: u64 = 1 << 30;

#[derive(Debug, Clone)]
pub struct FetchRequest {
    pub lock_path: PathBuf,
    pub base_lock_path: PathBuf,
    pub environment: String,
    pub platform: Option<Subdir>,
    pub out_dir: PathBuf,
    /// Folders that can have an archive already. The sha256 decides, as for a download.
    pub local_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct FetchSummary {
    #[serde(serialize_with = "serialize_path")]
    #[schemars(with = "String")]
    pub out: PathBuf,
    #[schemars(with = "String")]
    pub platform: Subdir,
    pub environment: String,
    pub archives: usize,
    pub bytes: u64,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum FetchResult {
    Fetched(FetchSummary),
    Error { error: ErrorReport },
}

impl FetchResult {
    pub fn from_run(run: Result<FetchSummary>) -> Self {
        match run {
            Ok(summary) => Self::Fetched(summary),
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

impl Report for FetchSummary {
    fn format_report(&self) -> String {
        format!(
            "fetched `{}` ({}) -> {} ({} archives, {} bytes)\n",
            self.environment,
            self.platform,
            self.out.display(),
            self.archives,
            self.bytes
        )
    }
}

#[derive(Clone, Copy)]
pub enum ArchiveSource<'a> {
    Http {
        client: &'a reqwest::Client,
        url: &'a str,
    },
    File(&'a Path),
}

/// Copy an archive into a new file in `dir`, and give the file only when its content has the
/// digest `expected`. `label` names the archive in an error.
pub async fn copy_verified(
    source: ArchiveSource<'_>,
    label: &str,
    expected: &Sha256Hash,
    dir: &Path,
) -> Result<NamedTempFile> {
    try_copy_verified(source, label, expected, dir)
        .await
        .map_err(|failure| failure.error)
}

struct CopyFailure {
    error: PkgError,
    transient: Option<Box<Transient>>,
}

impl From<PkgError> for CopyFailure {
    fn from(error: PkgError) -> Self {
        Self {
            error,
            transient: None,
        }
    }
}

async fn try_copy_verified(
    source: ArchiveSource<'_>,
    label: &str,
    expected: &Sha256Hash,
    dir: &Path,
) -> std::result::Result<NamedTempFile, CopyFailure> {
    let mut tmp = tempfile::Builder::new()
        .prefix(".fetch-")
        .tempfile_in(dir)
        .map_err(|source| PkgError::Io {
            path: dir.display().to_string(),
            source,
        })?;
    let tmp_path = tmp.path().display().to_string();
    let mut out = HashingWriter::<_, Sha256>::new(tmp.as_file_mut());
    let mut total = 0u64;
    let mut write = |chunk: &[u8]| {
        // `usize` has at most 64 bits on each target.
        total = total.saturating_add(chunk.len() as u64);
        if total > MAX_ARCHIVE_BYTES {
            return Err(PkgError::Fetch(format!(
                "`{label}` has more than {MAX_ARCHIVE_BYTES} bytes"
            )));
        }
        out.write_all(chunk).map_err(|source| PkgError::Io {
            path: tmp_path.clone(),
            source,
        })
    };
    match source {
        ArchiveSource::File(path) => {
            let failed = |source| PkgError::Io {
                path: path.display().to_string(),
                source,
            };
            if !fs::metadata(path).map_err(failed)?.is_file() {
                return Err(
                    PkgError::Fetch(format!("`{}` is not a regular file", path.display())).into(),
                );
            }
            let mut file = fs::File::open(path).map_err(failed)?;
            let mut buf = vec![0; COPY_CHUNK_BYTES];
            loop {
                let read = file.read(&mut buf).map_err(failed)?;
                if read == 0 {
                    break;
                }
                write(&buf[..read])?;
            }
        }
        ArchiveSource::Http { client, url } => {
            let network = |detail, transient: Option<Transient>| CopyFailure {
                error: PkgError::Network {
                    target: label.to_string(),
                    detail,
                },
                transient: transient.map(Box::new),
            };
            let failed = |err: reqwest::Error| {
                let transient = Transient::of_error(&err);
                network(format_error_chain(&err.without_url()), transient)
            };
            let mut response = client.get(url).send().await.map_err(failed)?;
            if response.status() != reqwest::StatusCode::OK {
                return Err(network(
                    format!("unexpected HTTP status {}", response.status()),
                    Transient::of_response(&response),
                ));
            }
            loop {
                let chunk = response.chunk().await;
                let chunk = chunk.map_err(|err| failed(err.with_url(response.url().clone())))?;
                let Some(chunk) = chunk else { break };
                write(&chunk)?;
            }
        }
    }
    let (_, actual) = out.finalize();
    if actual != *expected {
        return Err(PkgError::Fetch(format!(
            "sha256 mismatch for `{label}`: expected {}, got {}",
            sha256_hex(expected),
            sha256_hex(&actual)
        ))
        .into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(|source| PkgError::Io {
                path: tmp_path,
                source,
            })?;
    }
    Ok(tmp)
}

pub(crate) struct LockedArchive {
    pub(crate) ecosystem: Ecosystem,
    pub(crate) name: String,
    pub(crate) version: String,
    /// The one of a conda record. A lock has none for a PyPI package.
    pub(crate) license: Option<String>,
    pub(crate) file_name: String,
    pub(crate) url: Url,
    pub(crate) sha256: Sha256Hash,
}

pub async fn fetch_archives(request: FetchRequest) -> Result<FetchSummary> {
    let platform = resolve_target_platform(request.platform)?;
    let out_dir = resolve_out_dir(request.out_dir)?;
    refuse_non_empty_out_dir(&out_dir)?;
    let lock = read_lockfile(&request.lock_path)?;
    let base = read_lockfile(&request.base_lock_path)?;
    let archives = archives_to_fetch(&lock, &base, &request.environment, platform)?;

    let io_error = |source| PkgError::Io {
        path: out_dir.display().to_string(),
        source,
    };
    let parent = out_dir
        .parent()
        .ok_or_else(|| PkgError::Usage("`--out` must not be the root directory".to_string()))?;
    create_dir_all_with_mode(parent, 0o755)?;
    let staging = tempfile::Builder::new()
        .prefix(".fetch-")
        .tempdir_in(parent)
        .map_err(io_error)?;
    let client = http_client()?;
    let bytes = stream::iter(&archives)
        .map(|archive| fetch_archive(&client, archive, &request.local_dirs, staging.path()))
        .buffer_unordered(DOWNLOAD_CONCURRENCY_LIMIT)
        .try_fold(0u64, async |total, size| Ok(total.saturating_add(size)))
        .await?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(staging.path(), fs::Permissions::from_mode(0o755)).map_err(io_error)?;
    }
    fs::rename(staging.path(), &out_dir).map_err(io_error)?;

    Ok(FetchSummary {
        out: out_dir,
        platform,
        environment: request.environment,
        archives: archives.len(),
        bytes,
    })
}

pub(crate) fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .user_agent(concat!("inflexa-pkg/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| PkgError::Network {
            target: "http-client".to_string(),
            detail: format_error_chain(&err),
        })
}

/// Put an archive into `dir`: a link to the one of a folder of `local_dirs`, or a download.
pub(crate) async fn fetch_archive(
    client: &reqwest::Client,
    archive: &LockedArchive,
    local_dirs: &[PathBuf],
    dir: &Path,
) -> Result<u64> {
    // An earlier step of an install can have it at its place.
    for local in std::iter::once(dir).chain(local_dirs.iter().map(PathBuf::as_path)) {
        let path = local.join(&archive.file_name);
        if let Some(size) = link_verified(&path, &archive.sha256, &dir.join(&archive.file_name))? {
            return Ok(size);
        }
    }
    let label = redact_url_for_error(&archive.url);
    let local;
    let source = if archive.url.scheme() == "file" {
        local = archive
            .url
            .to_file_path()
            .map_err(|()| PkgError::Lock(format!("`{label}` is not the URL of a local file")))?;
        ArchiveSource::File(&local)
    } else {
        ArchiveSource::Http {
            client,
            url: archive.url.as_str(),
        }
    };
    let mut retry = Retry::default();
    let tmp = loop {
        match try_copy_verified(source, &label, &archive.sha256, dir).await {
            Ok(tmp) => break tmp,
            Err(CopyFailure {
                transient: Some(transient),
                ..
            }) => retry
                .wait(*transient)
                .await
                .map_err(|gave_up| PkgError::Network {
                    target: label.clone(),
                    detail: gave_up.to_string(),
                })?,
            Err(CopyFailure { error, .. }) => return Err(error),
        }
    };
    let dest = dir.join(&archive.file_name);
    let io_error = |source| PkgError::Io {
        path: dest.display().to_string(),
        source,
    };
    let size = tmp.as_file().metadata().map_err(io_error)?.len();
    tmp.persist(&dest).map_err(|err| io_error(err.error))?;
    Ok(size)
}

/// Link `from` to `dest` when it is a file with the digest `expected`. The result is its size.
fn link_verified(from: &Path, expected: &Sha256Hash, dest: &Path) -> Result<Option<u64>> {
    let io_error = |source| PkgError::Io {
        path: from.display().to_string(),
        source,
    };
    let size = match fs::symlink_metadata(from) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_error(err)),
    };
    if compute_file_digest::<Sha256>(from).map_err(io_error)? != *expected {
        return Ok(None);
    }
    if from != dest {
        link_or_copy(from, dest)?;
    }
    Ok(Some(size))
}

/// A hard link, or a copy when the two paths are on different filesystems. Two generations of a
/// project can then have one file, thus no step may change the content, the mode, or the time of a
/// file in `custom-pkgs/`.
pub(crate) fn link_or_copy(from: &Path, to: &Path) -> Result<()> {
    let linked = match fs::hard_link(from, to) {
        // `to` can be a link to `from`, and a copy of a file to itself empties it.
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(err),
        Err(_) => fs::copy(from, to).map(|_| ()),
        linked => linked,
    };
    linked.map_err(|source| PkgError::Io {
        path: to.display().to_string(),
        source,
    })
}

/// The file name of the archive of a PyPI package, as `fetch` writes it.
pub(crate) fn pypi_file_name(package: &PypiPackageData) -> Option<String> {
    let url = package.location().inner().try_into_url().ok()?;
    archive_file_name(package.name().as_ref(), &url).ok()
}

/// The environment of the base image that `environment` of a project starts from.
pub(crate) fn environment_of_base(environment: &str) -> &'static str {
    if environment == "tools" {
        "tools"
    } else {
        "default"
    }
}

/// The digest of each archive that the base image gives to `environment`. An archive that the base
/// has only for another environment does not count: `custom-pkgs/` is the only record of what an
/// environment has beside its base, and a later install keeps the versions of these packages.
pub(crate) fn base_digests(
    base: &LockFile,
    environment: &str,
    platform: Subdir,
) -> Result<HashSet<Sha256Hash>> {
    let of_base = environment_of_base(environment);
    let (conda, pypi) = extract_env_records(base, of_base, platform)?;
    let conda = conda
        .iter()
        .filter_map(|record| record.package_record.sha256);
    Ok(conda.chain(pypi.iter().filter_map(pypi_sha256)).collect())
}

pub(crate) fn archives_to_fetch(
    lock: &LockFile,
    base: &LockFile,
    environment: &str,
    platform: Subdir,
) -> Result<Vec<LockedArchive>> {
    let in_base = base_digests(base, environment, platform)?;
    let records = require_env_records(lock, environment, platform)?;
    // The key is in lower case: on a filesystem that ignores case, two names that differ only in
    // case are one file.
    let mut by_name: BTreeMap<String, LockedArchive> = BTreeMap::new();
    let mut add = |ecosystem: Ecosystem,
                   package: &str,
                   version: String,
                   license: Option<String>,
                   url: Url,
                   sha256: Option<Sha256Hash>| {
        let is_pypi = ecosystem == Ecosystem::Pypi;
        let sha256 = sha256.ok_or_else(|| {
            PkgError::Lock(format!(
                "`{package}` in `{environment}` ({platform}) has no sha256"
            ))
        })?;
        if in_base.contains(&sha256) {
            return Ok(());
        }
        if !matches!(url.scheme(), "http" | "https" | "file") {
            return Err(PkgError::Lock(format!(
                "`{package}` has an unsupported URL scheme: `{}`",
                redact_url_for_error(&url)
            )));
        }
        let file_name = archive_file_name(package, &url)?;
        if is_pypi && !file_name.ends_with(".whl") {
            return Err(PkgError::Lock(format!(
                "`{package}` has only a source archive (`{file_name}`), and the base catalog does not have it; `fetch` takes wheels only"
            )));
        }
        if !is_pypi && CondaArchiveType::try_from(Path::new(&file_name)).is_none() {
            return Err(PkgError::Lock(format!(
                "the archive of `{package}` is not a `.conda` or `.tar.bz2` file: `{file_name}`"
            )));
        }
        let archive = LockedArchive {
            ecosystem,
            name: package.to_string(),
            version,
            license,
            file_name: file_name.clone(),
            url,
            sha256,
        };
        if by_name.insert(file_name.to_lowercase(), archive).is_some() {
            return Err(PkgError::Lock(format!(
                "two archives of `{environment}` ({platform}) have the file name `{file_name}`"
            )));
        }
        Ok(())
    };
    for record in &records.conda {
        let package = &record.package_record;
        add(
            Ecosystem::Conda,
            package.name.as_normalized(),
            package.version.to_string(),
            package.license.clone(),
            record.url.clone(),
            package.sha256,
        )?;
    }
    for package in &records.pypi {
        let PypiPackageData::Distribution(dist) = package else {
            // `require_env_records` refuses each source entry.
            continue;
        };
        let name = dist.name.to_string();
        let location = dist.location.inner();
        let url = match location {
            UrlOrPath::Url(url) => strip_url_credentials(url),
            UrlOrPath::Path(_) => location.try_into_url().map_err(|err| {
                PkgError::Lock(format!(
                    "the path `{}` of `{name}` is not absolute: {err}",
                    redact_url_or_path(location)
                ))
            })?,
        };
        let version = dist.version.to_string();
        let sha256 = pypi_sha256(package);
        add(Ecosystem::Pypi, &name, version, None, url, sha256)?;
    }
    Ok(by_name.into_values().collect())
}

fn archive_file_name(package: &str, url: &Url) -> Result<String> {
    let raw = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or_default();
    let refused = || {
        PkgError::Lock(format!(
            "the URL of `{package}` does not end with a file name: `{}`",
            redact_url_for_error(url)
        ))
    };
    let name = percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_| refused())?;
    let mut components = Path::new(name.as_ref()).components();
    let is_plain = matches!(components.next(), Some(Component::Normal(part)) if part == name.as_ref())
        && components.next().is_none()
        && !name.chars().any(char::is_control);
    if is_plain {
        Ok(name.into_owned())
    } else {
        Err(refused())
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_a_place_that_exists_keeps_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::write(&from, "archive").expect("write file");
        link_or_copy(&from, &to).expect("the first link");
        let err = link_or_copy(&from, &to).expect_err("the place exists");
        let PkgError::Io { source, .. } = err else {
            panic!("{err}");
        };
        assert_eq!(source.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&from).expect("read file"), "archive");
    }
}
