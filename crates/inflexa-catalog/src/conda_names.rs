//! The list of the conda packages whose Python packages have another name.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::str::FromStr;

use futures_util::stream::{self, StreamExt, TryStreamExt};
use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use uv_normalize::PackageName;

use crate::dag_common::build_http_client;
use crate::{CatalogError, Result};

const SUBDIRS: [&str; 3] = ["linux-64", "linux-aarch64", "noarch"];
/// `current_repodata.json` of `linux-64` has about 92 MB.
const MAX_BODY_BYTES: usize = 512 * 1024 * 1024;
const TIMEOUT_SECS: u64 = 300;
const WORKERS: usize = 8;
/// parselmouth reads a new archive some hours after its upload.
const MAX_ARCHIVES: usize = 5;

pub struct CondaNamesSource<'a> {
    /// The Python packages of each conda package, over all its versions. A name can be false for the
    /// version of today, thus it only selects the packages to ask for.
    pub map_url: &'a str,
    /// The Python packages of one archive are at `<url>/<sha256>`.
    pub archives_url: &'a str,
    pub channel_url: &'a str,
}

pub const PARSELMOUTH: [CondaNamesSource<'static>; 2] = [
    CondaNamesSource {
        map_url: "https://raw.githubusercontent.com/prefix-dev/parselmouth/main/files/v0/conda-forge/compressed_mapping.json",
        archives_url: "https://conda-mapping.prefix.dev/hash-v0",
        channel_url: "https://conda.anaconda.org/conda-forge",
    },
    CondaNamesSource {
        map_url: "https://raw.githubusercontent.com/prefix-dev/parselmouth/main/files/v0/bioconda/compressed_mapping.json",
        archives_url: "https://conda-mapping.prefix.dev/hash-v0",
        channel_url: "https://conda.anaconda.org/bioconda",
    },
];

#[derive(Deserialize)]
struct Repodata {
    #[serde(default)]
    packages: BTreeMap<String, Archive>,
    #[serde(default, rename = "packages.conda")]
    conda_packages: BTreeMap<String, Archive>,
}

#[derive(Deserialize)]
struct Archive {
    name: String,
    sha256: Option<String>,
    #[serde(default)]
    timestamp: u64,
}

#[derive(Deserialize)]
struct ArchiveNames {
    pypi_normalized_names: Option<Vec<String>>,
}

struct Answer<T> {
    body: T,
    date: Option<String>,
}

/// `None` when the server does not have `url`.
async fn get_json<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
) -> Result<Option<Answer<T>>> {
    let failed = |detail: String| CatalogError::Dag(format!("{url}: {detail}"));
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|err| failed(err.to_string()))?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NOT_FOUND => return Ok(None),
        status => return Err(failed(format!("HTTP {}", status.as_u16()))),
    }
    let date = response.headers().get(reqwest::header::DATE);
    let date = date.and_then(|date| Some(date.to_str().ok()?.to_string()));
    let mut raw = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| failed(err.to_string()))?
    {
        if raw.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(failed(format!("more than {MAX_BODY_BYTES} bytes")));
        }
        raw.extend_from_slice(&chunk);
    }
    let body = serde_json::from_slice(&raw).map_err(|err| failed(err.to_string()))?;
    Ok(Some(Answer { body, date }))
}

async fn get_required<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
) -> Result<Answer<T>> {
    get_json(client, url)
        .await?
        .ok_or_else(|| CatalogError::Dag(format!("{url}: HTTP 404")))
}

fn normalized<S: AsRef<str>>(names: &[S]) -> BTreeSet<PackageName> {
    names
        .iter()
        .filter_map(|name| PackageName::from_str(name.as_ref()).ok())
        .collect()
}

/// The archives of each package of `wanted`, the newest one first.
async fn read_archives(
    client: &reqwest::Client,
    channel_url: &str,
    wanted: &BTreeMap<String, BTreeSet<PackageName>>,
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut found: BTreeMap<String, Vec<(u64, String, String)>> = BTreeMap::new();
    for subdir in SUBDIRS {
        let url = format!("{channel_url}/{subdir}/current_repodata.json");
        let repodata: Repodata = get_required(client, &url).await?.body;
        let archives = repodata.packages.into_iter().chain(repodata.conda_packages);
        for (file, archive) in archives {
            if let Some(sha256) = archive.sha256
                && wanted.contains_key(&archive.name)
            {
                let of_package = found.entry(archive.name).or_default();
                of_package.push((archive.timestamp, file, sha256));
            }
        }
    }
    Ok(found
        .into_iter()
        .map(|(name, mut archives)| {
            archives.sort_by(|a, b| b.cmp(a));
            let newest = archives.into_iter().map(|(_, _, sha256)| sha256);
            (name, newest.collect())
        })
        .collect())
}

/// What one source says about its channel.
struct OfChannel {
    /// Each package that the source knows, also one with no Python package.
    packages: BTreeSet<String>,
    /// The Python packages of each package that gives another one than its own name.
    rows: BTreeMap<String, BTreeSet<PackageName>>,
    /// The packages with no row because the source knows none of their newest archives.
    unknown: Vec<String>,
    date: String,
}

async fn read_channel(
    client: &reqwest::Client,
    source: &CondaNamesSource<'_>,
) -> Result<OfChannel> {
    let map: Answer<BTreeMap<String, Option<Vec<String>>>> =
        get_required(client, source.map_url).await?;
    let Some(date) = map.date else {
        return Err(CatalogError::Dag(format!(
            "{}: the answer has no date",
            source.map_url
        )));
    };
    let packages = map.body.keys().cloned().collect();
    let of_all_versions: BTreeMap<String, BTreeSet<PackageName>> = map
        .body
        .into_iter()
        .filter_map(|(conda, names)| Some((conda, normalized(&names?))))
        .collect();
    let archives = read_archives(client, source.channel_url, &of_all_versions).await?;

    let own_name = |conda: &str| PackageName::from_str(conda).ok();
    let given_by_own_name: BTreeSet<PackageName> = archives
        .keys()
        .filter_map(|conda| own_name(conda).filter(|name| of_all_versions[conda].contains(name)))
        .collect();
    // `solve` always counts the own name, thus only another name needs a row.
    let has_other_name = |conda: &str, names: &BTreeSet<PackageName>| {
        let own = own_name(conda);
        names.iter().any(|name| Some(name) != own.as_ref())
    };

    let asked = archives
        .iter()
        .filter(|(conda, _)| has_other_name(conda, &of_all_versions[*conda]));
    let answers: Vec<(&String, Option<BTreeSet<PackageName>>)> = stream::iter(asked)
        .map(|(conda, archives)| async move {
            for sha256 in archives.iter().take(MAX_ARCHIVES) {
                let url = format!("{}/{sha256}", source.archives_url);
                if let Some(answer) = get_json::<ArchiveNames>(client, &url).await? {
                    let names = answer.body.pypi_normalized_names.unwrap_or_default();
                    return Ok((conda, Some(normalized(&names))));
                }
            }
            Ok::<_, CatalogError>((conda, None))
        })
        .buffered(WORKERS)
        .try_collect()
        .await?;

    let mut rows = BTreeMap::new();
    let mut unknown = Vec::new();
    for (conda, names) in answers {
        let Some(mut names) = names else {
            unknown.push(conda.clone());
            continue;
        };
        if names.len() > 1 {
            // An archive can hold a vendored copy of another project.
            let own = own_name(conda);
            names.retain(|name| Some(name) == own.as_ref() || !given_by_own_name.contains(name));
        }
        if has_other_name(conda, &names) {
            rows.insert(conda.clone(), names);
        }
    }
    Ok(OfChannel {
        packages,
        rows,
        unknown,
        date,
    })
}

/// Write the list to `out`, and give the packages with no row because the source knows none of their
/// newest archives. A package has the row of the first source that knows its name.
pub async fn write_conda_names(
    sources: &[CondaNamesSource<'_>],
    out: &Path,
) -> Result<Vec<String>> {
    let client = &build_http_client(TIMEOUT_SECS)?;
    let mut packages = BTreeSet::new();
    let mut rows = BTreeMap::new();
    let mut unknown = Vec::new();
    let mut dates = Vec::new();
    for source in sources {
        let of_channel = read_channel(client, source).await?;
        let is_new = |name: &String| !packages.contains(name);
        let new = of_channel.rows.into_iter().filter(|(name, _)| is_new(name));
        rows.extend(new);
        unknown.extend(of_channel.unknown.into_iter().filter(is_new));
        packages.extend(of_channel.packages);
        dates.push(of_channel.date);
    }
    let mut text = format!(
        "# The Python packages of each conda package of conda-forge and bioconda that gives another one than its own name.\n\
         # `inflexa-catalog conda-names` writes this file from the data of https://github.com/prefix-dev/parselmouth\n\
         # (BSD-3-Clause, see LICENSE), read on {}.\n",
        dates.join(" and ")
    );
    for (conda, names) in rows {
        text.push_str(&conda);
        for name in &names {
            text.push(' ');
            text.push_str(name.as_ref());
        }
        text.push('\n');
    }
    fs::write(out, text).map_err(|source| CatalogError::Io {
        path: out.display().to_string(),
        source,
    })?;
    Ok(unknown)
}
