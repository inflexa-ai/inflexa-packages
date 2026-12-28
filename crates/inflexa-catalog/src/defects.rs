//! The marks of the defective builds in the index of a channel.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::path::Path;

use rattler_conda_types::RepoData;
use rattler_conda_types::compression_level::CompressionLevel;
use rattler_package_streaming::write::write_conda_package;

use crate::corrections::Corrections;
use crate::dag_common::VALID_SUBDIRS;
use crate::{CatalogError, Result};

/// Write the marks of a channel into the new directory `out`, with the paths of the channel:
/// `noarch/patches/inflexa.conda`, the patch of `rattler-index` with each mark of `index`, the
/// index of each subdir, and with the ones that `corrections` adds, and
/// `<subdir>/<stem>.defective.txt` for each new one. A channel without a mark gives no `out`.
///
/// The result is the count of the new marks.
pub fn write_marks(
    index: &BTreeMap<&str, RepoData>,
    corrections: &Corrections,
    out: &Path,
) -> Result<usize> {
    let mut marks: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (subdir, repodata) in index {
        for file in &repodata.removed {
            marks.entry(subdir).or_default().insert(file.to_file_name());
        }
    }
    let mut reasons = BTreeMap::new();
    for (package, version, number, reason) in corrections.defective() {
        let mut older = Vec::new();
        let mut corrected = BTreeSet::new();
        for (subdir, repodata) in index {
            for (file, record) in &repodata.conda_packages {
                if record.name.as_normalized() != package || record.version.version() != version {
                    continue;
                }
                if record.build_number >= number {
                    corrected.insert(*subdir);
                } else {
                    older.push((*subdir, file.to_file_name()));
                }
            }
        }
        // Without the correction on each platform of the old build, a project has no build to go to.
        // A correction can change a package from noarch to compiled, and back.
        let on = |platform| corrected.contains("noarch") || corrected.contains(platform);
        for (subdir, file) in older {
            let is_corrected = match subdir {
                "noarch" => on("linux-64") && on("linux-aarch64"),
                platform => on(platform),
            };
            if is_corrected && marks.entry(subdir).or_default().insert(file.clone()) {
                reasons.insert((subdir, file), reason);
            }
        }
    }
    if marks.is_empty() {
        return Ok(0);
    }
    fs::create_dir(out).map_err(|err| io_error(out, err))?;
    for ((subdir, file), reason) in &reasons {
        let stem = file.strip_suffix(".conda").unwrap_or(file);
        write(
            &out.join(subdir).join(format!("{stem}.defective.txt")),
            &format!("{reason}\n"),
        )?;
    }
    let patches = out.join("noarch/patches");
    fs::create_dir_all(&patches).map_err(|err| io_error(&patches, err))?;
    write_patch(&marks, &patches.join("inflexa.conda"))?;
    Ok(reasons.len())
}

fn write_patch(marks: &BTreeMap<&str, BTreeSet<String>>, path: &Path) -> Result<()> {
    let root = tempfile::tempdir().map_err(|err| io_error(path, err))?;
    let mut files = Vec::new();
    // Only a subdir with a mark: `rattler-index` reads each archive of a new subdir of the patch again.
    for (subdir, files_of_subdir) in marks {
        debug_assert!(VALID_SUBDIRS.contains(subdir));
        let file = root.path().join(subdir).join("patch_instructions.json");
        let instructions = serde_json::json!({
            "patch_instructions_version": 1,
            "packages": {},
            "packages.conda": {},
            "remove": files_of_subdir,
            "revoke": [],
        });
        write(&file, &instructions.to_string())?;
        files.push(file);
    }
    let archive = File::create_new(path).map_err(|err| io_error(path, err))?;
    write_conda_package(
        archive,
        root.path(),
        &files,
        CompressionLevel::Default,
        None,
        "patch",
        None,
        None,
    )
    .map_err(|err| io_error(path, err))
}

fn write(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().unwrap_or(path);
    fs::create_dir_all(dir)
        .and_then(|()| fs::write(path, text))
        .map_err(|err| io_error(path, err))
}

fn io_error(path: &Path, source: std::io::Error) -> CatalogError {
    CatalogError::Io {
        path: path.display().to_string(),
        source,
    }
}
