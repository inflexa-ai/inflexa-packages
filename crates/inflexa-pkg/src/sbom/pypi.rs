use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use futures_util::stream::{self, StreamExt};
use reqwest::StatusCode;
use serde::Deserialize;
use url::Url;
use uv_pypi_types::Metadata23;

use crate::error::{
    PkgError, Result, canonical_dir, format_error_chain, read_bytes_bounded, sanitize_single_line,
};
use crate::lockfile::wheel_cache_dir_name;
use crate::retry::{Retry, Transient};
use crate::sbom::license::{PypiLicenseMetadata, resolve_pypi_license};
use crate::solve::{CONNECT_TIMEOUT, READ_TIMEOUT, strip_url_credentials};

const MAX_CONCURRENT_FETCHES: usize = 16;
const MAX_PEP658_BYTES: usize = 2 * 1024 * 1024;
const MAX_LICENSE_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_LICENSE_FILES: usize = 64;
const MAX_PYPI_JSON_BYTES: usize = 4 * 1024 * 1024;
/// The answer has each file of each version.
const MAX_PYPI_PROJECT_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const DEFAULT_PYPI_ORIGIN: &str = "https://pypi.org";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PypiJsonKey {
    origin: String,
    name: String,
    version: String,
}

#[derive(Debug, Clone)]
pub(crate) struct PypiArtifactQuery {
    pub canonical_location: String,
    pub url: Url,
    pub name: String,
    pub version: String,
    pub index_origin: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PypiJsonResponse {
    #[serde(default)]
    info: Option<PypiJsonInfo>,
}

#[derive(Debug, Deserialize)]
struct PypiJsonInfo {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    license_expression: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    classifiers: Option<Vec<String>>,
}

pub(crate) fn strip_url_for_sbom(url: &Url) -> Url {
    let mut clean = strip_url_credentials(url);
    clean.set_query(None);
    clean.set_fragment(None);
    clean
}

pub(crate) fn redact_url_for_error(url: &Url) -> String {
    strip_url_for_sbom(url).to_string()
}

pub(crate) fn index_origin_from_url(url: &Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let mut origin = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        origin.push(':');
        origin.push_str(&port.to_string());
    }
    Some(origin)
}

/// What gives the metadata when the index has none of the file itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// The release. Another file of the release can state another license.
    Release,
    Nothing,
}

/// The metadata that the index has beside a wheel (PEP 658), or `None` when it has none.
pub(crate) async fn fetch_wheel_metadata(
    client: &reqwest::Client,
    wheel: &Url,
    name: &str,
    version: &str,
) -> Result<Option<PypiLicenseMetadata>> {
    let mut url = strip_url_for_sbom(wheel);
    url.set_path(&format!("{}.metadata", url.path()));
    let failed = |detail| PkgError::Network {
        target: redact_url_for_error(&url),
        detail,
    };
    let Some(bytes) = fetch_bounded_opt_404(client, &url, MAX_PEP658_BYTES).await? else {
        return Ok(None);
    };
    let parsed = Metadata23::parse(&bytes)
        .map_err(|err| failed(format!("failed to parse PEP 658 wheel METADATA: {err}")))?;
    let found = (parsed.name.as_str(), parsed.version.as_str());
    verify_metadata_identity(name, version, found.0, found.1, "remote metadata", failed)?;
    Ok(Some(parsed.into()))
}

impl From<Metadata23> for PypiLicenseMetadata {
    fn from(metadata: Metadata23) -> Self {
        Self {
            license_expression: metadata.license_expression,
            license: metadata.license,
            classifiers: metadata.classifiers,
            license_files: Vec::new(),
        }
    }
}

/// The result has no entry for a file whose metadata the index does not have.
pub(crate) async fn fetch_pypi_licenses(
    queries: &[PypiArtifactQuery],
    fallback: Fallback,
) -> Result<BTreeMap<String, PypiLicenseMetadata>> {
    if queries.is_empty() {
        return Ok(BTreeMap::new());
    }

    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(READ_TIMEOUT)
        .user_agent(concat!("inflexa-pkg/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| PkgError::Network {
            target: "pypi".to_string(),
            detail: format_error_chain(&err),
        })?;

    enum Phase1Outcome {
        Resolved {
            canonical_location: String,
            metadata: PypiLicenseMetadata,
        },
        NeedsJsonFallback {
            canonical_location: String,
            key: PypiJsonKey,
        },
    }

    let mut phase1_stream = stream::iter(queries.iter())
        .map(|query| {
            let client = &client;
            async move {
                if query.url.path().ends_with(".whl")
                    && let Some(metadata) =
                        fetch_wheel_metadata(client, &query.url, &query.name, &query.version)
                            .await?
                {
                    return Ok(Phase1Outcome::Resolved {
                        canonical_location: query.canonical_location.clone(),
                        metadata,
                    });
                }
                Ok(Phase1Outcome::NeedsJsonFallback {
                    canonical_location: query.canonical_location.clone(),
                    key: PypiJsonKey {
                        origin: query.index_origin.clone(),
                        name: query.name.clone(),
                        version: query.version.clone(),
                    },
                })
            }
        })
        .buffer_unordered(MAX_CONCURRENT_FETCHES);

    let mut resolved = BTreeMap::new();
    let mut fallback_links: Vec<(String, PypiJsonKey)> = Vec::new();
    let mut unique_json_keys: BTreeSet<PypiJsonKey> = BTreeSet::new();

    while let Some(outcome) = phase1_stream.next().await {
        match outcome? {
            Phase1Outcome::Resolved {
                canonical_location,
                metadata,
            } => {
                resolved.insert(canonical_location, metadata);
            }
            Phase1Outcome::NeedsJsonFallback {
                canonical_location,
                key,
            } => {
                if fallback == Fallback::Release {
                    unique_json_keys.insert(key.clone());
                    fallback_links.push((canonical_location, key));
                }
            }
        }
    }
    drop(phase1_stream);

    if !unique_json_keys.is_empty() {
        let mut phase2_stream = stream::iter(unique_json_keys)
            .map(|key| {
                let client = &client;
                async move {
                    let api_url = build_pypi_json_url(&key.origin, &key.name, &key.version)?;
                    let redacted_api_url = redact_url_for_error(&api_url);
                    let metadata =
                        match fetch_bounded_opt_404(client, &api_url, MAX_PYPI_JSON_BYTES).await? {
                            Some(bytes) => {
                                let payload: PypiJsonResponse = serde_json::from_slice(&bytes)
                                    .map_err(|err| PkgError::Network {
                                        target: redacted_api_url.clone(),
                                        detail: format!(
                                            "failed to parse PyPI JSON metadata: {err}"
                                        ),
                                    })?;
                                match payload.info {
                                    Some(info) => {
                                        let actual_name = info.name.as_deref().ok_or_else(|| {
                                            PkgError::Network {
                                                target: redacted_api_url.clone(),
                                                detail: "remote PyPI JSON metadata is missing `info.name`"
                                                    .to_string(),
                                            }
                                        })?;
                                        let actual_version =
                                            info.version.as_deref().ok_or_else(|| {
                                                PkgError::Network {
                                                    target: redacted_api_url.clone(),
                                                    detail: "remote PyPI JSON metadata is missing `info.version`"
                                                        .to_string(),
                                                }
                                            })?;
                                        verify_metadata_identity(
                                            &key.name,
                                            &key.version,
                                            actual_name,
                                            actual_version,
                                            "remote metadata",
                                            |detail| PkgError::Network {
                                                target: redacted_api_url.clone(),
                                                detail,
                                            },
                                        )?;
                                        Some(PypiLicenseMetadata {
                                            license_expression: info.license_expression,
                                            license: info.license,
                                            classifiers: info.classifiers.unwrap_or_default(),
                                            license_files: Vec::new(),
                                        })
                                    }
                                    None => None,
                                }
                            }
                            None => None,
                        };
                    Ok((key, metadata))
                }
            })
            .buffer_unordered(MAX_CONCURRENT_FETCHES);

        let mut json_by_key = BTreeMap::new();
        while let Some(item) = phase2_stream.next().await {
            let (key, metadata) = item?;
            json_by_key.insert(key, metadata);
        }

        for (canonical_location, key) in fallback_links {
            if let Some(Some(metadata)) = json_by_key.get(&key) {
                resolved.insert(canonical_location, metadata.clone());
            }
        }
    }

    Ok(resolved)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum DirIdentity {
    #[cfg(unix)]
    DevIno(u64, u64),
    Path(PathBuf),
}

fn dir_identity(path: &Path) -> Result<DirIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).map_err(|source| PkgError::Io {
            path: sanitize_single_line(&path.display().to_string()),
            source,
        })?;
        if meta.ino() != 0 {
            return Ok(DirIdentity::DevIno(meta.dev(), meta.ino()));
        }
    }
    let canonical = fs::canonicalize(path).map_err(|source| PkgError::Io {
        path: sanitize_single_line(&path.display().to_string()),
        source,
    })?;
    Ok(DirIdentity::Path(canonical))
}

struct ParsedWheelMetadata {
    metadata_path_display: String,
    name: String,
    version: String,
    license: PypiLicenseMetadata,
}

pub(crate) fn read_pypi_licenses_from_pkg_cache(
    queries: &[PypiArtifactQuery],
    pkg_cache: &Path,
) -> Result<BTreeMap<String, PypiLicenseMetadata>> {
    let canonical_cache = canonical_dir(pkg_cache, "--pkg-cache")?;
    fs::read_dir(&canonical_cache).map_err(|source| PkgError::Io {
        path: sanitize_single_line(&canonical_cache.display().to_string()),
        source,
    })?;

    // Pass 1: resolve wheel folder names and check Rule 1 by name before any disk access.
    let mut query_stems: Vec<(&PypiArtifactQuery, &str)> = Vec::with_capacity(queries.len());
    let mut seen_by_name: BTreeMap<&str, &PypiArtifactQuery> = BTreeMap::new();
    for query in queries {
        let Some(wheel_dir_name) = wheel_cache_dir_name(&query.url) else {
            return Err(PkgError::Lock(format!(
                "offline `--pkg-cache` mode requires unpacked PyPI wheels, but `{} {}` points to non-wheel `{}`",
                sanitize_single_line(&query.name),
                sanitize_single_line(&query.version),
                sanitize_single_line(&redact_url_for_error(&query.url))
            )));
        };
        if let Some(prev) = seen_by_name.get(wheel_dir_name)
            && !artifacts_prove_same_sha256(prev, query)
        {
            return Err(PkgError::Lock(format!(
                "conflicting PyPI lockfile entries `{}` and `{}` map to cached wheel directory `{wheel_dir_name}`",
                sanitize_single_line(&redact_url_for_error(&prev.url)),
                sanitize_single_line(&redact_url_for_error(&query.url)),
            )));
        }
        seen_by_name.insert(wheel_dir_name, query);
        query_stems.push((query, wheel_dir_name));
    }

    // Pass 2: locate every wheel directory and check Rule 1 by filesystem identity before parsing
    // any `METADATA`, so directory aliases with conflicting hashes always exit with `PkgError::Lock`.
    let mut located: Vec<(&PypiArtifactQuery, PathBuf, DirIdentity)> =
        Vec::with_capacity(query_stems.len());
    let mut seen_by_id: BTreeMap<DirIdentity, &PypiArtifactQuery> = BTreeMap::new();
    for (query, wheel_dir_name) in query_stems {
        let wheel_dir = locate_cached_wheel_dir(&canonical_cache, wheel_dir_name, query)?;
        let id = dir_identity(&wheel_dir)?;
        if let Some(prev) = seen_by_id.get(&id)
            && !artifacts_prove_same_sha256(prev, query)
        {
            return Err(PkgError::Lock(format!(
                "conflicting PyPI lockfile entries `{}` and `{}` map to cached wheel directory `{}`",
                sanitize_single_line(&redact_url_for_error(&prev.url)),
                sanitize_single_line(&redact_url_for_error(&query.url)),
                sanitize_single_line(&wheel_dir.display().to_string()),
            )));
        }
        seen_by_id.insert(id.clone(), query);
        located.push((query, wheel_dir, id));
    }

    // Pass 3: parse each unique wheel directory once and verify identity for every query.
    let mut parsed_by_id: BTreeMap<DirIdentity, ParsedWheelMetadata> = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    for (query, wheel_dir, id) in located {
        let parsed = match parsed_by_id.entry(id) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(parse_wheel_metadata(&wheel_dir)?)
            }
        };
        verify_metadata_identity(
            &query.name,
            &query.version,
            &parsed.name,
            &parsed.version,
            "wheel METADATA",
            |detail| PkgError::Lock(format!("`{}`: {detail}", parsed.metadata_path_display)),
        )?;
        resolved.insert(query.canonical_location.clone(), parsed.license.clone());
    }
    Ok(resolved)
}

fn artifacts_prove_same_sha256(a: &PypiArtifactQuery, b: &PypiArtifactQuery) -> bool {
    a.sha256.is_some() && a.sha256 == b.sha256
}

fn parse_wheel_metadata(wheel_dir: &Path) -> Result<ParsedWheelMetadata> {
    let dist_info_dir = find_single_dist_info_dir(wheel_dir)?;
    let metadata_path = dist_info_dir.join("METADATA");
    let metadata_path_display = sanitize_single_line(&metadata_path.display().to_string());
    let metadata_meta = fs::symlink_metadata(&metadata_path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            PkgError::Lock(format!(
                "wheel metadata `{metadata_path_display}` is missing"
            ))
        } else {
            PkgError::Io {
                path: metadata_path_display.clone(),
                source,
            }
        }
    })?;
    if !metadata_meta.file_type().is_file() {
        return Err(PkgError::Lock(format!(
            "wheel metadata `{metadata_path_display}` is not a regular file"
        )));
    }

    let bytes = read_bytes_bounded(&metadata_path, MAX_PEP658_BYTES, || {
        PkgError::Lock(format!(
            "wheel metadata `{metadata_path_display}` exceeds maximum size of {MAX_PEP658_BYTES} bytes"
        ))
    })?;
    let parsed = Metadata23::parse(&bytes).map_err(|err| {
        PkgError::Lock(format!(
            "failed to parse wheel METADATA `{metadata_path_display}`: {}",
            sanitize_single_line(&err.to_string())
        ))
    })?;

    let (name, version) = (parsed.name.clone(), parsed.version.clone());
    let mut license = PypiLicenseMetadata::from(parsed);
    if resolve_pypi_license(&license).is_none() {
        license.license_files = read_license_files(&dist_info_dir)?;
    }

    Ok(ParsedWheelMetadata {
        metadata_path_display,
        name,
        version,
        license,
    })
}

/// The texts of the license files of a wheel, in the order of their paths. A wheel can have such a
/// file without a `License-File` header.
fn read_license_files(dist_info_dir: &Path) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for dir in [dist_info_dir.to_path_buf(), dist_info_dir.join("licenses")] {
        let failed = |source| PkgError::Io {
            path: sanitize_single_line(&dir.display().to_string()),
            source,
        };
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Err(source) if source.kind() != std::io::ErrorKind::NotFound => {
                return Err(failed(source));
            }
            _ => continue,
        }
        for entry in fs::read_dir(&dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            let is_license = ["LICENSE", "LICENCE", "COPYING"]
                .iter()
                .any(|prefix| name.starts_with(prefix));
            if is_license && entry.file_type().map_err(failed)?.is_file() {
                if paths.len() == MAX_LICENSE_FILES {
                    return Err(PkgError::Lock(format!(
                        "`{}` has more than {MAX_LICENSE_FILES} license files",
                        sanitize_single_line(&dist_info_dir.display().to_string())
                    )));
                }
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let bytes = read_bytes_bounded(path, MAX_LICENSE_FILE_BYTES, || {
                PkgError::Lock(format!(
                    "license file `{}` exceeds maximum size of {MAX_LICENSE_FILE_BYTES} bytes",
                    sanitize_single_line(&path.display().to_string())
                ))
            })?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        })
        .collect()
}

fn probe_existing_dir(path: &Path) -> Result<bool> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(source) => Err(PkgError::Io {
            path: sanitize_single_line(&path.display().to_string()),
            source,
        }),
    }
}

fn locate_cached_wheel_dir(
    canonical_cache: &Path,
    wheel_dir_name: &str,
    query: &PypiArtifactQuery,
) -> Result<PathBuf> {
    if !wheel_dir_name.eq_ignore_ascii_case("wheels") {
        let top_level = canonical_cache.join(wheel_dir_name);
        if probe_existing_dir(&top_level)? {
            return Ok(top_level);
        }
    }
    let under_wheels = canonical_cache.join("wheels").join(wheel_dir_name);
    if probe_existing_dir(&under_wheels)? {
        return Ok(under_wheels);
    }

    Err(PkgError::Lock(format!(
        "unpacked wheel for PyPI package `{} {}` (`{}.whl`) is absent from `--pkg-cache` `{}` (offline mode never downloads)",
        sanitize_single_line(&query.name),
        sanitize_single_line(&query.version),
        sanitize_single_line(wheel_dir_name),
        sanitize_single_line(&canonical_cache.display().to_string())
    )))
}

fn find_single_dist_info_dir(wheel_dir: &Path) -> Result<PathBuf> {
    const DIST_INFO_SUFFIX: &[u8] = b".dist-info";
    let wheel_dir_display = sanitize_single_line(&wheel_dir.display().to_string());
    let mut found: Option<PathBuf> = None;
    for entry in fs::read_dir(wheel_dir).map_err(|source| PkgError::Io {
        path: wheel_dir_display.clone(),
        source,
    })? {
        let entry = entry.map_err(|source| PkgError::Io {
            path: wheel_dir_display.clone(),
            source,
        })?;
        let file_name = entry.file_name();
        let bytes = file_name.as_encoded_bytes();
        if bytes.len() <= DIST_INFO_SUFFIX.len() || !bytes.ends_with(DIST_INFO_SUFFIX) {
            continue;
        }
        let path = entry.path();
        let path_display = sanitize_single_line(&path.display().to_string());
        let meta = fs::symlink_metadata(&path).map_err(|source| PkgError::Io {
            path: path_display.clone(),
            source,
        })?;
        if !meta.file_type().is_dir() {
            return Err(PkgError::Lock(format!(
                "cached wheel `{wheel_dir_display}` has non-directory `.dist-info` entry `{path_display}`"
            )));
        }
        if found.replace(path).is_some() {
            return Err(PkgError::Lock(format!(
                "unpacked wheel `{wheel_dir_display}` must contain exactly one `*.dist-info` directory"
            )));
        }
    }

    found.ok_or_else(|| {
        PkgError::Lock(format!(
            "unpacked wheel `{wheel_dir_display}` is missing a `*.dist-info` directory"
        ))
    })
}

fn verify_metadata_identity(
    expected_name: &str,
    expected_version: &str,
    actual_name: &str,
    actual_version: &str,
    source_label: &str,
    make_err: impl Fn(String) -> PkgError,
) -> Result<()> {
    let exp_name = pep508_rs::PackageName::from_str(expected_name).map_err(|err| {
        PkgError::Lock(format!(
            "invalid locked PyPI package name {expected_name:?}: {}",
            sanitize_single_line(&err.to_string())
        ))
    })?;
    let act_name = pep508_rs::PackageName::from_str(actual_name.trim()).map_err(|err| {
        make_err(format!(
            "invalid package Name {actual_name:?} in {source_label}: {}",
            sanitize_single_line(&err.to_string())
        ))
    })?;
    if exp_name != act_name {
        return Err(make_err(format!(
            "{source_label} package Name {actual_name:?} does not match locked package {expected_name:?}"
        )));
    }

    let exp_version = pep440_rs::Version::from_str(expected_version).map_err(|err| {
        PkgError::Lock(format!(
            "invalid locked PyPI version {expected_version:?} for {expected_name}: {}",
            sanitize_single_line(&err.to_string())
        ))
    })?;
    let act_version = pep440_rs::Version::from_str(actual_version.trim()).map_err(|err| {
        make_err(format!(
            "invalid package Version {actual_version:?} in {source_label}: {}",
            sanitize_single_line(&err.to_string())
        ))
    })?;
    if exp_version != act_version {
        return Err(make_err(format!(
            "{source_label} Version {actual_version:?} does not match locked version {expected_version:?} for {expected_name}"
        )));
    }

    Ok(())
}

fn build_pypi_json_url(origin: &str, name: &str, version: &str) -> Result<Url> {
    let mut url = Url::parse(origin)
        .map_err(|err| PkgError::Lock(format!("invalid PyPI index origin {origin:?}: {err}")))?;
    {
        let mut segments = url.path_segments_mut().map_err(|()| {
            PkgError::Lock(format!(
                "PyPI index origin {origin:?} cannot have path segments"
            ))
        })?;
        segments.pop_if_empty();
        segments.push("pypi");
        segments.push(name);
        segments.push(version);
        segments.push("json");
    }
    Ok(url)
}

/// The body of the answer, or `None` for 404.
async fn fetch_bounded_opt_404(
    client: &reqwest::Client,
    url: &Url,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>> {
    let answer = fetch_bounded(client, url, max_bytes).await?;
    answer.map_err(|detail| PkgError::Network {
        target: redact_url_for_error(url),
        detail,
    })
}

/// The body of the answer, `None` for 404, or why the answer is of no use. No answer is an error.
async fn fetch_bounded(
    client: &reqwest::Client,
    url: &Url,
    max_bytes: usize,
) -> Result<std::result::Result<Option<Vec<u8>>, String>> {
    let mut retry = Retry::default();
    loop {
        match try_fetch_bounded(client, url, max_bytes).await {
            Ok(body) => return Ok(Ok(body)),
            Err(Failure::Final(detail)) => return Ok(Err(detail)),
            Err(Failure::NoAnswer(detail)) => {
                return Err(PkgError::Network {
                    target: redact_url_for_error(url),
                    detail,
                });
            }
            Err(Failure::Transient(transient)) => {
                let waited = retry.wait(*transient).await;
                waited.map_err(|gave_up| PkgError::Network {
                    target: redact_url_for_error(url),
                    detail: gave_up.to_string(),
                })?;
            }
        }
    }
}

/// What an index says about a project (`/pypi/<name>/json`).
#[derive(Deserialize)]
pub(crate) struct PypiProject {
    pub(crate) info: PypiProjectInfo,
    /// The files of each version.
    pub(crate) releases: BTreeMap<String, Vec<PypiProjectFile>>,
}

#[derive(Deserialize)]
pub(crate) struct PypiProjectInfo {
    pub(crate) name: String,
    /// The newest version.
    pub(crate) version: String,
    pub(crate) home_page: Option<String>,
    pub(crate) project_urls: Option<BTreeMap<String, Option<String>>>,
}

#[derive(Deserialize)]
pub(crate) struct PypiProjectFile {
    pub(crate) digests: PypiDigests,
}

#[derive(Deserialize)]
pub(crate) struct PypiDigests {
    pub(crate) sha256: String,
}

/// The facts, or why the index gives none. Only an index that does not answer is an error.
pub(crate) async fn fetch_pypi_project(
    client: &reqwest::Client,
    index: &Url,
    name: &str,
) -> Result<std::result::Result<PypiProject, String>> {
    let url = index_origin_from_url(index)
        .and_then(|origin| Url::parse(&format!("{origin}/pypi/{name}/json")).ok());
    let Some(url) = url else {
        return Ok(Err("its address has no origin".to_string()));
    };
    let answer = fetch_bounded(client, &url, MAX_PYPI_PROJECT_BYTES).await?;
    Ok(answer.and_then(|body| {
        let body = body.ok_or_else(|| "HTTP status 404".to_string())?;
        // The text of the error can quote the answer.
        serde_json::from_slice(&body).map_err(|_| "its answer has another form".to_string())
    }))
}

enum Failure {
    Transient(Box<Transient>),
    /// The answer is of no use.
    Final(String),
    NoAnswer(String),
}

async fn try_fetch_bounded(
    client: &reqwest::Client,
    url: &Url,
    max_bytes: usize,
) -> std::result::Result<Option<Vec<u8>>, Failure> {
    let failed = |err: reqwest::Error| match Transient::of_error(&err) {
        Some(transient) => Failure::Transient(Box::new(transient)),
        None => Failure::NoAnswer(format_error_chain(&err.without_url())),
    };
    let too_large = || {
        Failure::Final(format!(
            "metadata response exceeds maximum size of {max_bytes} bytes"
        ))
    };
    let mut response = client.get(url.clone()).send().await.map_err(failed)?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(match Transient::of_response(&response) {
            Some(transient) => Failure::Transient(Box::new(transient)),
            None if status.is_server_error() => {
                Failure::NoAnswer(format!("unexpected HTTP status {status}"))
            }
            None => Failure::Final(format!("unexpected HTTP status {status}")),
        });
    }
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if response.content_length().is_some_and(|len| len > limit) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    loop {
        let chunk = response.chunk().await;
        let chunk = chunk.map_err(|err| failed(err.with_url(response.url().clone())))?;
        let Some(chunk) = chunk else {
            return Ok(Some(body));
        };
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
}
