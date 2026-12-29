//! `takedowns.toml`: each package that the catalog and the public channel must not have.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rattler_conda_types::{PackageName, RepoData};
use rattler_lock::LockFile;
use serde::Deserialize;

use crate::dag_common::{is_valid_conda_pkg_name, is_valid_subdir, parse_conda_archive_filename};
use crate::dag_plan::load_recipes;
use crate::r_lock::{RLock, conda_name};
use crate::repodata::LiveChannelIndex;
use crate::{CatalogError, Result, read_file_bounded};

/// The keys of a bucket, one for each line. 200 000 keys of 100 bytes fit.
pub const MAX_KEYS_BYTES: usize = 32 * 1024 * 1024;
const MAX_TAKEDOWNS_BYTES: usize = 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Takedown {
    /// The conda name.
    package: String,
    reason: String,
    /// `<subdir>/<file>`, without a test prefix.
    files: BTreeSet<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    takedown: Vec<Takedown>,
}

#[derive(Debug)]
pub struct Takedowns(BTreeMap<String, Takedown>);

impl Takedowns {
    pub fn read(path: &Path) -> Result<Self> {
        let text = read_file_bounded(path, MAX_TAKEDOWNS_BYTES)?;
        let file: File =
            toml::from_str(&text).map_err(|err| CatalogError::Toml(err.to_string()))?;
        let mut rows = BTreeMap::new();
        for row in file.takedown {
            let name = row.package.clone();
            if !is_valid_conda_pkg_name(&name) {
                return Err(refuse(&name, "it is not a conda name"));
            }
            if row.reason.trim().is_empty() {
                return Err(refuse(&name, "the reason is empty"));
            }
            if row.files.is_empty() {
                return Err(refuse(&name, "it has no file"));
            }
            for file in &row.files {
                let (subdir, archive) = file.split_once('/').unwrap_or_default();
                let of = parse_conda_archive_filename(archive, true, "takedowns.toml")?.name;
                if !is_valid_subdir(subdir) || of != name {
                    let why = format!("{file:?} is not a file of this package");
                    return Err(refuse(&name, &why));
                }
            }
            if rows.insert(name.clone(), row).is_some() {
                return Err(refuse(&name, "it has two rows"));
            }
        }
        Ok(Self(rows))
    }

    /// Stop when the catalog has a package of a row.
    pub fn check(&self, r_lock: &RLock, recipes_dir: &Path, lock: &LockFile) -> Result<()> {
        for row in &r_lock.packages {
            self.refuse_package(&conda_name(&row.name), "r-lock.json has it")?;
        }
        for name in load_recipes(recipes_dir)?.keys() {
            self.refuse_package(name, "python-recipes/ has it")?;
        }
        for (_, environment) in lock.environments() {
            for (_, packages) in environment.conda_packages_by_platform() {
                for package in packages {
                    self.refuse_package(package.name().as_normalized(), "pixi.lock has it")?;
                }
            }
        }
        Ok(())
    }

    /// Stop when a publication has an archive (`<subdir>/<file>.conda`) of a package of a row.
    pub fn refuse_archives<'a>(&self, archives: impl Iterator<Item = &'a String>) -> Result<()> {
        for archive in archives {
            let (_, filename) = archive.split_once('/').unwrap_or_default();
            let name = parse_conda_archive_filename(filename, false, "the manifest")?.name;
            self.refuse_package(&name, &format!("the publication has {archive}"))?;
        }
        Ok(())
    }

    fn refuse_package(&self, name: &str, why: &str) -> Result<()> {
        match self.0.get(name) {
            Some(row) => Err(refuse(name, &format!("{why} ({})", row.reason))),
            None => Ok(()),
        }
    }

    fn archives(&self) -> BTreeSet<&str> {
        let files = self.0.values().flat_map(|row| &row.files);
        files.map(String::as_str).collect()
    }

    /// Each file that a deletion takes from one target, in the order of the deletion: the archives,
    /// then the source beside each one.
    pub fn files(&self) -> Vec<String> {
        let archives = self.archives();
        let sources: BTreeSet<_> = archives.iter().map(|archive| source_of(archive)).collect();
        let archives = archives.iter().map(|archive| (*archive).to_string());
        archives.chain(sources).collect()
    }

    /// The keys of the bucket that are a file of a row, below any prefix. A file of a package of a
    /// row that `files` does not name stops the run, and the error names each such file.
    pub fn search<'a>(&self, keys: impl Iterator<Item = &'a str>) -> Result<BTreeSet<&'a str>> {
        let files = BTreeSet::from_iter(self.files());
        let mut found = BTreeSet::new();
        let mut unnamed = Vec::new();
        for key in keys {
            let (directory, file) = key.rsplit_once('/').unwrap_or(("", key));
            let archive = match file.strip_suffix(".source.tar.gz") {
                Some(stem) => format!("{stem}.conda"),
                None => file.to_string(),
            };
            let Ok(parsed) = parse_conda_archive_filename(&archive, true, "the bucket") else {
                continue;
            };
            if !self.0.contains_key(&parsed.name) {
                continue;
            }
            let subdir = directory.rsplit('/').next().unwrap_or_default();
            if !files.contains(&format!("{subdir}/{file}")) {
                unnamed.push(key);
            } else {
                found.insert(key);
            }
        }
        if unnamed.is_empty() {
            return Ok(found);
        }
        Err(CatalogError::Dag(format!(
            "the bucket has files that `files` of takedowns.toml does not name: {}",
            unnamed.join(", ")
        )))
    }

    /// Stop when the index of a target has a package that needs one of a row, and that has no row.
    pub fn check_dependents(&self, indexes: &BTreeMap<&str, RepoData>) -> Result<()> {
        for (subdir, index) in indexes {
            for (file, record) in index.packages.iter().chain(&index.conda_packages) {
                if self.0.contains_key(record.name.as_normalized()) {
                    continue;
                }
                let file = format!("{subdir}/{}", file.to_file_name());
                for dependency in &record.depends {
                    let needed = PackageName::from_matchspec_str(dependency).map_err(|err| {
                        CatalogError::Dag(format!("{file} needs {dependency:?}: {err}"))
                    })?;
                    let why = format!("{file} needs it, and has no row");
                    self.refuse_package(needed.as_normalized(), &why)?;
                }
            }
        }
        Ok(())
    }

    /// Stop when the bucket has an archive of the target below `root` that has no row, and that the
    /// index of the target does not name. An index run makes such an archive public, for example one
    /// of a publication that stopped. A target without an index gets no index run.
    pub fn check_not_indexed<'a>(
        &self,
        indexes: &BTreeMap<&str, RepoData>,
        keys: impl Iterator<Item = &'a str>,
        root: &str,
    ) -> Result<()> {
        if indexes.is_empty() {
            return Ok(());
        }
        let gone = self.archives();
        let mut indexed = BTreeSet::new();
        for (subdir, index) in indexes {
            for (file, _) in index.packages.iter().chain(&index.conda_packages) {
                indexed.insert(format!("{subdir}/{}", file.to_file_name()));
            }
        }
        let other: Vec<&str> = keys
            .filter(|key| {
                let archive = key.strip_prefix(root).unwrap_or_default();
                let (subdir, file) = archive.split_once('/').unwrap_or_default();
                is_valid_subdir(subdir)
                    && !file.contains('/')
                    && (file.ends_with(".conda") || file.ends_with(".tar.bz2"))
                    && !gone.contains(archive)
                    && !indexed.contains(archive)
            })
            .collect();
        if other.is_empty() {
            return Ok(());
        }
        Err(CatalogError::Dag(format!(
            "the index of the target does not name these files, and its next index makes them public: {}. Complete the publication to this target first",
            other.join(", ")
        )))
    }
}

/// Stop when the two indexes of a target have another difference than the files of the rows. The
/// result is the number of the packages that stay.
pub fn compare_indexes(
    takedowns: &Takedowns,
    before: &LiveChannelIndex,
    after: &LiveChannelIndex,
) -> Result<usize> {
    let gone = takedowns.archives();
    let archives = |index: &LiveChannelIndex| {
        let mut archives = BTreeMap::new();
        for (subdir, files) in &index.files {
            for (file, record) in files {
                archives.insert(format!("{subdir}/{file}"), record.sha256.clone());
            }
        }
        archives
    };
    let mut expected = archives(before);
    expected.retain(|archive, _| !gone.contains(archive.as_str()));
    let after = archives(after);
    let other: BTreeSet<&str> = expected
        .keys()
        .chain(after.keys())
        .filter(|archive| expected.get(*archive) != after.get(*archive))
        .map(String::as_str)
        .collect();
    if other.is_empty() {
        return Ok(expected.len());
    }
    Err(CatalogError::Dag(format!(
        "the index has other changes than the take-down: {}",
        Vec::from_iter(other).join(", ")
    )))
}

fn source_of(archive: &str) -> String {
    let stem = archive.strip_suffix(".conda");
    let stem = stem
        .or_else(|| archive.strip_suffix(".tar.bz2"))
        .unwrap_or(archive);
    format!("{stem}.source.tar.gz")
}

fn refuse(name: &str, why: &str) -> CatalogError {
    CatalogError::Dag(format!("takedowns.toml: {name}: {why}"))
}
