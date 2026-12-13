use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use futures_util::stream::{self, StreamExt};
use reqwest::StatusCode;
use serde::Deserialize;
use url::Url;
use uv_pypi_types::Metadata23;

use crate::error::{PkgError, Result, format_error_chain};
use crate::sbom::license::PypiLicenseMetadata;
use crate::solve::{CONNECT_TIMEOUT, READ_TIMEOUT, strip_url_credentials};

const MAX_CONCURRENT_FETCHES: usize = 16;
const MAX_PEP658_BYTES: usize = 2 * 1024 * 1024;
const MAX_PYPI_JSON_BYTES: usize = 4 * 1024 * 1024;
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

pub(crate) async fn fetch_pypi_licenses(
    queries: &[PypiArtifactQuery],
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
                if query.url.path().ends_with(".whl") {
                    let mut meta_url = strip_url_for_sbom(&query.url);
                    let meta_path = format!("{}.metadata", meta_url.path());
                    meta_url.set_path(&meta_path);
                    let redacted_meta_url = redact_url_for_error(&meta_url);
                    if let Some(bytes) =
                        fetch_bounded_opt_404(client, &meta_url, MAX_PEP658_BYTES).await?
                    {
                        let parsed =
                            Metadata23::parse(&bytes).map_err(|err| PkgError::Network {
                                target: redacted_meta_url.clone(),
                                detail: format!("failed to parse PEP 658 wheel METADATA: {err}"),
                            })?;
                        verify_metadata_identity(
                            &redacted_meta_url,
                            &query.name,
                            &query.version,
                            parsed.name.as_str(),
                            parsed.version.as_str(),
                        )?;
                        return Ok(Phase1Outcome::Resolved {
                            canonical_location: query.canonical_location.clone(),
                            metadata: PypiLicenseMetadata {
                                license_expression: parsed.license_expression,
                                license: parsed.license,
                                classifiers: parsed.classifiers,
                            },
                        });
                    }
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
                unique_json_keys.insert(key.clone());
                fallback_links.push((canonical_location, key));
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
                                            &redacted_api_url,
                                            &key.name,
                                            &key.version,
                                            actual_name,
                                            actual_version,
                                        )?;
                                        PypiLicenseMetadata {
                                            license_expression: info.license_expression,
                                            license: info.license,
                                            classifiers: info.classifiers.unwrap_or_default(),
                                        }
                                    }
                                    None => PypiLicenseMetadata::default(),
                                }
                            }
                            None => PypiLicenseMetadata::default(),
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
            let metadata = json_by_key.get(&key).cloned().unwrap_or_default();
            resolved.insert(canonical_location, metadata);
        }
    }

    Ok(resolved)
}

fn verify_metadata_identity(
    target: &str,
    expected_name: &str,
    expected_version: &str,
    actual_name: &str,
    actual_version: &str,
) -> Result<()> {
    let exp_name = pep508_rs::PackageName::from_str(expected_name).map_err(|err| {
        PkgError::Lock(format!(
            "invalid locked PyPI package name {expected_name:?}: {err}"
        ))
    })?;
    let act_name =
        pep508_rs::PackageName::from_str(actual_name.trim()).map_err(|err| PkgError::Network {
            target: target.to_string(),
            detail: format!("invalid package Name {actual_name:?} in remote metadata: {err}"),
        })?;
    if exp_name != act_name {
        return Err(PkgError::Network {
            target: target.to_string(),
            detail: format!(
                "remote metadata package Name {actual_name:?} does not match locked package {expected_name:?}"
            ),
        });
    }

    let exp_version = pep440_rs::Version::from_str(expected_version).map_err(|err| {
        PkgError::Lock(format!(
            "invalid locked PyPI version {expected_version:?} for {expected_name}: {err}"
        ))
    })?;
    let act_version =
        pep440_rs::Version::from_str(actual_version.trim()).map_err(|err| PkgError::Network {
            target: target.to_string(),
            detail: format!("invalid package Version {actual_version:?} in remote metadata: {err}"),
        })?;
    if exp_version != act_version {
        return Err(PkgError::Network {
            target: target.to_string(),
            detail: format!(
                "remote metadata Version {actual_version:?} does not match locked version {expected_version:?} for {expected_name}"
            ),
        });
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

async fn fetch_bounded_opt_404(
    client: &reqwest::Client,
    url: &Url,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>> {
    let target = redact_url_for_error(url);
    let mut response = client.get(url.clone()).send().await.map_err(|err| {
        let clean_err = err.without_url();
        PkgError::Network {
            target: target.clone(),
            detail: format_error_chain(&clean_err),
        }
    })?;

    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(PkgError::Network {
            target,
            detail: format!("unexpected HTTP status {status}"),
        });
    }

    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if let Some(len) = response.content_length()
        && len > max_u64
    {
        return Err(PkgError::Network {
            target,
            detail: format!("metadata response exceeds maximum size of {max_bytes} bytes"),
        });
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        let clean_err = err.without_url();
        PkgError::Network {
            target: target.clone(),
            detail: format_error_chain(&clean_err),
        }
    })? {
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(PkgError::Network {
                target,
                detail: format!("metadata response exceeds maximum size of {max_bytes} bytes"),
            });
        }
        body.extend_from_slice(&chunk);
    }

    Ok(Some(body))
}
