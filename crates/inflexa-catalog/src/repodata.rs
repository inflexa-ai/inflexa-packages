use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use rattler_conda_types::{RepoData, Version};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::dag_common::{
    VALID_SUBDIRS, is_valid_platform, normalize_channel_url, parse_conda_version,
    redact_channel_url,
};
use crate::r_sources::is_valid_sha256;
use crate::{CatalogError, Result, read_bytes_bounded};

pub const MAX_REPODATA_BYTES: usize = 64 * 1024 * 1024;
pub const REPODATA_TIMEOUT_SECS: u64 = 30;
pub const PROBE_TIMEOUT_SECS: u64 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveArchiveRecord {
    pub name: String,
    pub version: String,
    pub version_key: Version,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LiveChannelIndex {
    /// The highest build number of each version, by subdir and name.
    pub versions: BTreeMap<String, BTreeMap<String, BTreeMap<Version, u64>>>,
    pub files: BTreeMap<String, BTreeMap<String, LiveArchiveRecord>>,
}

impl LiveChannelIndex {
    pub fn has(&self, subdir: &str, name: &str, version: &Version) -> bool {
        self.build_number(subdir, name, version).is_some()
    }

    /// The highest build number that the channel has of this version.
    pub fn build_number(&self, subdir: &str, name: &str, version: &Version) -> Option<u64> {
        self.versions.get(subdir)?.get(name)?.get(version).copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReproducibilityFinding {
    pub subdir: String,
    pub name: String,
    pub version: String,
    pub filename: String,
    pub rebuilt_sha256: String,
    pub published_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileOutcome {
    NotPublished,
    PublishedIdentical { published_sha256: String },
    PublishedDifferent(ReproducibilityFinding),
}

pub async fn fetch_subdir_repodata(
    client: &reqwest::Client,
    norm_channel: &str,
    subdir: &str,
) -> Result<Option<RepoData>> {
    let redacted = redact_channel_url(norm_channel);
    let parsed = Url::parse(norm_channel)
        .map_err(|err| CatalogError::Dag(format!("invalid channel URL {redacted}: {err}")))?;

    let raw = if parsed.scheme() == "file" {
        let path = Path::new(parsed.path()).join(subdir).join("repodata.json");
        if !path.exists() {
            return Ok(None);
        }
        read_bytes_bounded(&path, MAX_REPODATA_BYTES).map_err(|err| {
            CatalogError::Dag(format!(
                "failed reading repodata for {subdir} from {redacted}: {err}"
            ))
        })?
    } else {
        let url = format!("{norm_channel}/{subdir}/repodata.json");
        let mut resp = client
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|err| {
                CatalogError::Dag(format!(
                    "failed to fetch repodata for {subdir} from {redacted} ({})",
                    reqwest_error_kind(&err)
                ))
            })?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if status != reqwest::StatusCode::OK {
            return Err(CatalogError::Dag(format!(
                "channel {redacted} subdir {subdir} returned HTTP {}",
                status.as_u16()
            )));
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|err| {
            CatalogError::Dag(format!(
                "failed reading repodata body for {subdir} from {redacted} ({})",
                reqwest_error_kind(&err)
            ))
        })? {
            if buf.len().saturating_add(chunk.len()) > MAX_REPODATA_BYTES {
                return Err(CatalogError::Dag(format!(
                    "repodata for {subdir} from {redacted} exceeds {MAX_REPODATA_BYTES} bytes"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        buf
    };

    let repodata = parse_repodata_bytes(&raw, subdir, &redacted)?;
    Ok(Some(repodata))
}

pub fn parse_repodata_bytes(raw: &[u8], expected_subdir: &str, label: &str) -> Result<RepoData> {
    let val: serde_json::Value = serde_json::from_slice(raw).map_err(|err| {
        CatalogError::Dag(format!(
            "invalid repodata JSON for {expected_subdir} from {label}: {err}"
        ))
    })?;
    let Some(obj) = val.as_object() else {
        return Err(CatalogError::Dag(format!(
            "repodata for {expected_subdir} from {label} is not a JSON object"
        )));
    };
    for key in ["packages", "packages.conda"] {
        if let Some(section) = obj.get(key)
            && !section.is_object()
        {
            return Err(CatalogError::Dag(format!(
                "repodata section {key:?} for {expected_subdir} from {label} is not a JSON object"
            )));
        }
    }
    let repodata: RepoData = serde_json::from_value(val).map_err(|err| {
        CatalogError::Dag(format!(
            "invalid repodata JSON structure for {expected_subdir} from {label}: {err}"
        ))
    })?;
    Ok(repodata)
}

pub async fn fetch_channel_index(
    client: &reqwest::Client,
    norm_channel: &str,
) -> Result<LiveChannelIndex> {
    let mut index = LiveChannelIndex::default();
    for subdir in VALID_SUBDIRS {
        index.versions.insert(subdir.to_string(), BTreeMap::new());
        index.files.insert(subdir.to_string(), BTreeMap::new());

        let Some(repodata) = fetch_subdir_repodata(client, norm_channel, subdir).await? else {
            continue;
        };
        index_subdir_repodata(&mut index, subdir, &repodata)?;
    }
    Ok(index)
}

pub fn index_subdir_repodata(
    index: &mut LiveChannelIndex,
    subdir: &str,
    repodata: &RepoData,
) -> Result<()> {
    let versions_sd = index.versions.entry(subdir.to_string()).or_default();
    let files_sd = index.files.entry(subdir.to_string()).or_default();

    for (filename, rec) in repodata
        .packages
        .iter()
        .chain(repodata.conda_packages.iter())
    {
        let name = rec.name.as_normalized().to_ascii_lowercase();
        let ver_raw = rec.version.to_string();
        if name.is_empty() || ver_raw.is_empty() {
            continue;
        }
        let ver_key = parse_conda_version(&ver_raw)?;
        let highest = versions_sd
            .entry(name.clone())
            .or_default()
            .entry(ver_key.clone())
            .or_default();
        *highest = rec.build_number.max(*highest);
        let sha256 = rec.sha256.map(hex::encode);
        files_sd.insert(
            filename.to_file_name(),
            LiveArchiveRecord {
                name,
                version: ver_raw,
                version_key: ver_key,
                sha256,
            },
        );
    }
    Ok(())
}

/// Probe whether a conda channel has initialized `noarch/repodata.json` (`KF12`, `KF28`).
pub async fn probe_channel(
    client: &reqwest::Client,
    channel_url: &str,
    platform: &str,
) -> Result<&'static str> {
    if !is_valid_platform(platform) {
        return Err(CatalogError::Dag(format!(
            "unsupported platform: {platform:?}"
        )));
    }
    let norm = normalize_channel_url(channel_url)?;
    let redacted = redact_channel_url(&norm);
    let parsed = Url::parse(&norm)
        .map_err(|err| CatalogError::Dag(format!("invalid channel URL {redacted}: {err}")))?;

    if parsed.scheme() == "file" {
        let chan_dir = Path::new(parsed.path());
        if !chan_dir.is_dir() {
            return Err(CatalogError::Dag(format!(
                "local file:// channel does not exist: {}",
                chan_dir.display()
            )));
        }
        return Ok(if chan_dir.join("noarch/repodata.json").is_file() {
            "ready"
        } else {
            "empty"
        });
    }

    let mut noarch_status = 404u16;
    for sd in ["noarch", platform] {
        let url = format!("{norm}/{sd}/repodata.json");
        let resp = client.head(&url).send().await.map_err(|err| {
            CatalogError::Dag(format!(
                "failed checking channel {redacted} subdir {sd}: {}",
                reqwest_error_kind(&err)
            ))
        })?;
        let code = resp.status().as_u16();
        if code != 200 && code != 404 {
            return Err(CatalogError::Dag(format!(
                "channel {redacted} subdir {sd} returned HTTP {code}"
            )));
        }
        if sd == "noarch" {
            noarch_status = code;
        }
    }

    // `rattler_repodata_gateway` requires `noarch/repodata.json` on every channel,
    // while tolerating an absent target-arch subdir (404) when `noarch` is 200 (KF12).
    Ok(if noarch_status == 200 {
        "ready"
    } else {
        "empty"
    })
}

/// Validate a downloaded `repodata.json` file strictly (`smoke-install.sh`).
pub fn validate_repodata_file(subdir: &str, path: &Path, label: &str) -> Result<RepoData> {
    validate_repodata_bytes(
        subdir,
        &read_bytes_bounded(path, MAX_REPODATA_BYTES)?,
        label,
    )
}

/// Read `<dir>/<subdir>/repodata.json.zst` of each subdir that has one.
pub fn read_compressed_indexes(dir: &Path) -> Result<BTreeMap<&'static str, RepoData>> {
    let mut indexes = BTreeMap::new();
    for subdir in VALID_SUBDIRS {
        let path = dir.join(subdir).join("repodata.json.zst");
        if !path.exists() {
            continue;
        }
        let label = path.display().to_string();
        let failed = |source| CatalogError::Io {
            path: label.clone(),
            source,
        };
        let file = fs::File::open(&path).map_err(failed)?;
        let decoder = zstd::stream::read::Decoder::new(file).map_err(failed)?;
        let mut raw = Vec::new();
        let limit = MAX_REPODATA_BYTES as u64;
        decoder
            .take(limit + 1)
            .read_to_end(&mut raw)
            .map_err(failed)?;
        if raw.len() > MAX_REPODATA_BYTES {
            let why = format!("{label} exceeds {MAX_REPODATA_BYTES} bytes");
            return Err(CatalogError::Dag(why));
        }
        indexes.insert(subdir, validate_repodata_bytes(subdir, &raw, &label)?);
    }
    Ok(indexes)
}

fn validate_repodata_bytes(subdir: &str, raw: &[u8], label: &str) -> Result<RepoData> {
    let val: serde_json::Value = serde_json::from_slice(raw)
        .map_err(|err| CatalogError::Dag(format!("invalid repodata JSON at {label}: {err}")))?;
    let info_subdir = val
        .get("info")
        .and_then(|v| v.get("subdir"))
        .and_then(serde_json::Value::as_str);
    let has_packages = val
        .get("packages")
        .is_some_and(serde_json::Value::is_object);
    let has_conda = val
        .get("packages.conda")
        .is_some_and(serde_json::Value::is_object);
    if info_subdir != Some(subdir) {
        return Err(CatalogError::Dag(format!(
            "repodata info.subdir mismatch at {label}: expected {subdir:?}, got {info_subdir:?}"
        )));
    }
    if !has_packages {
        return Err(CatalogError::Dag(format!(
            "invalid repodata JSON structure at {label}: missing or non-object `packages`"
        )));
    }
    if !has_conda {
        return Err(CatalogError::Dag(format!(
            "invalid repodata JSON structure at {label}: missing or non-object `packages.conda`"
        )));
    }
    serde_json::from_value(val)
        .map_err(|err| CatalogError::Dag(format!("invalid repodata JSON at {label}: {err}")))
}

/// Verify that every expected `<subdir>/<filename>.conda` appears in `<dir>/<subdir>-repodata.json`.
pub fn check_expected_archives_in_repodata(
    dir: &Path,
    expected_file: &Path,
) -> Result<Vec<String>> {
    let raw = fs::read_to_string(expected_file).map_err(|source| CatalogError::Io {
        path: expected_file.display().to_string(),
        source,
    })?;
    let expected_lines: Vec<&str> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if expected_lines.is_empty() {
        return Ok(Vec::new());
    }

    let mut by_subdir: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for sd in VALID_SUBDIRS {
        let fpath = dir.join(format!("{sd}-repodata.json"));
        let repodata = validate_repodata_file(sd, &fpath, &fpath.display().to_string())?;
        let names: BTreeSet<String> = repodata
            .conda_packages
            .keys()
            .map(|k| k.to_file_name())
            .collect();
        by_subdir.insert(sd, names);
    }

    let mut missing = Vec::new();
    for rel in expected_lines {
        let Some((sd, fn_name)) = rel.split_once('/') else {
            return Err(CatalogError::Dag(format!(
                "invalid expected archive entry: {rel:?}"
            )));
        };
        let present = by_subdir.get(sd).is_some_and(|set| set.contains(fn_name));
        if !present {
            missing.push(rel.to_string());
        }
    }
    Ok(missing)
}

/// Reconcile a rebuilt `.conda` archive against live published repodata (`C295`).
///
/// The published channel is the only output cache: a rebuild that produces a different `sha256`
/// for an already-published `(name, version, filename)` NEVER overwrites it, reports a
/// reproducibility finding, and instructs the caller to use the published artifact.
pub fn reconcile_archive_against_published(
    subdir: &str,
    filename: &str,
    expected_name: &str,
    expected_version: &str,
    rebuilt_sha256: &str,
    live: &LiveChannelIndex,
) -> Result<ReconcileOutcome> {
    let Some(live_rec) = live.files.get(subdir).and_then(|m| m.get(filename)) else {
        return Ok(ReconcileOutcome::NotPublished);
    };

    let exp_ver_key = parse_conda_version(expected_version)?;
    if live_rec.name != expected_name.to_ascii_lowercase() || live_rec.version_key != exp_ver_key {
        return Err(CatalogError::Dag(format!(
            "live channel repodata filename collision for {subdir}/{filename}: live has {}=={}, expected {}=={}",
            live_rec.name, live_rec.version, expected_name, expected_version
        )));
    }
    let Some(published_sha256) = live_rec.sha256.as_deref() else {
        return Err(CatalogError::Dag(format!(
            "live channel repodata entry {subdir}/{filename} is missing sha256"
        )));
    };
    if !is_valid_sha256(published_sha256) {
        return Err(CatalogError::Dag(format!(
            "live channel repodata entry {subdir}/{filename} has invalid sha256 {published_sha256:?}"
        )));
    }
    if published_sha256 == rebuilt_sha256 {
        return Ok(ReconcileOutcome::PublishedIdentical {
            published_sha256: published_sha256.to_string(),
        });
    }
    Ok(ReconcileOutcome::PublishedDifferent(
        ReproducibilityFinding {
            subdir: subdir.to_string(),
            name: expected_name.to_ascii_lowercase(),
            version: expected_version.to_string(),
            filename: filename.to_string(),
            rebuilt_sha256: rebuilt_sha256.to_string(),
            published_sha256: published_sha256.to_string(),
        },
    ))
}

fn reqwest_error_kind(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "Timeout"
    } else if err.is_connect() {
        "ConnectError"
    } else if err.is_redirect() {
        "RedirectError"
    } else if err.is_body() {
        "BodyError"
    } else if err.is_decode() {
        "DecodeError"
    } else {
        "RequestError"
    }
}
