use std::path::Path;

use crate::error::{Result, write_atomic};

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
