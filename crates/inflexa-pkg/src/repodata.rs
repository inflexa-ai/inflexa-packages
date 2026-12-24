use std::collections::BTreeSet;
use std::path::Path;
use std::str::FromStr;

use rattler_conda_types::{Channel, MatchSpec, PackageName, RepoDataRecord, Subdir};
use rattler_repodata_gateway::{ChannelRelationsMode, GatewayError, RepoData, Source};

use crate::error::{PkgError, Result, write_atomic};
use crate::solve::{build_gateway, map_gateway_error};

/// The records of one subdir, by the file name of the archive.
pub type RepodataRecords = serde_json::Map<String, serde_json::Value>;

/// Write `<channel_dir>/<subdir>/repodata.json`. With `base_url` (CEP 15), the archives are there and
/// not beside the index.
pub fn write_repodata(
    channel_dir: &Path,
    subdir: &str,
    base_url: Option<&str>,
    records: RepodataRecords,
) -> Result<()> {
    let mut info = serde_json::json!({ "subdir": subdir });
    if let Some(base_url) = base_url {
        info["base_url"] = base_url.into();
    }
    let (conda, tar_bz2): (RepodataRecords, RepodataRecords) = records
        .into_iter()
        .partition(|(file, _)| file.ends_with(".conda"));
    let doc = serde_json::json!({
        "info": info,
        "packages": tar_bz2,
        "packages.conda": conda,
        "repodata_version": 2,
    });
    write_atomic(
        &channel_dir.join(subdir).join("repodata.json"),
        &doc.to_string(),
    )
}

/// The records of the packages `names` in `subdirs`, for each channel in the order of `channels`.
/// A subdir that a channel does not have has no record.
pub async fn records_of(
    channels: &[Channel],
    subdirs: &[Subdir],
    names: &BTreeSet<String>,
    cache_dir: &Path,
) -> Result<Vec<Vec<RepoDataRecord>>> {
    let specs = names
        .iter()
        .map(|name| {
            PackageName::from_str(name)
                .map(MatchSpec::from)
                .map_err(|err| PkgError::Usage(format!("`{name}` is not a package name: {err}")))
        })
        .collect::<Result<Vec<_>>>()?;
    let gateway = build_gateway(cache_dir)?;
    let mut found = Vec::with_capacity(channels.len());
    for channel in channels {
        let mut records = Vec::new();
        for subdir in subdirs {
            let answer = gateway
                .query([Source::Channel(channel.clone())], [*subdir], specs.clone())
                .channel_relations(ChannelRelationsMode::Disabled)
                .recursive(false)
                .await;
            match answer {
                Ok(answer) => {
                    records.extend(answer.repodata.iter().flat_map(RepoData::iter).cloned());
                }
                Err(GatewayError::SubdirNotFoundError(_)) => {}
                Err(err) => return Err(map_gateway_error(err, &channel.canonical_name())),
            }
        }
        found.push(records);
    }
    Ok(found)
}
