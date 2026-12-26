//! A layer: the files of the complete environment of a project that the ready environment of the
//! base does not have. The kernel shows the two folders as one prefix (`ARCHITECTURE.md`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rattler_conda_types::package::FileMode;
use rattler_conda_types::{PackageName, PackageRecord, PrefixRecord, RepoDataRecord, Subdir};
use rattler_digest::Sha256Hash;

use super::Planned;
use super::conda::conda_destinations;
use super::pypi::WheelSource;
use crate::elf_audit::Roots;
use crate::error::{PkgError, Result, canonical_dir, read_file_bounded};
use crate::load_check::{CheckCategory, InstalledPackages, PrefixReader, conda_files};
use crate::lockfile::{EnvPlatformRecords, extract_env_records, pypi_sha256, read_lockfile};

/// `Err` is the reason in one line why only the complete environment is correct.
pub(crate) type OrComplete<T> = std::result::Result<T, String>;

const MAX_PREFIX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// The new packages of a project, and the ready environment that has each other one.
pub(super) struct OnReady {
    pub(super) ready: PathBuf,
    pub(super) new: EnvPlatformRecords,
    /// The `.dist-info` and `.data` folders of the wheels of the ready environment, where the complete
    /// environment refuses a path of another package.
    folders_of_wheels: HashSet<PathBuf>,
}

impl OnReady {
    /// An error of the base is a reason, because the complete environment does not read these files.
    pub(super) fn split(
        base: &Path,
        environment: &str,
        platform: Subdir,
        target_prefix: &Path,
        project: &EnvPlatformRecords,
    ) -> OrComplete<Self> {
        let folder = match environment {
            "default" => "base-env",
            "tools" => "base-tools",
            _ => return Err("the base has no named environment".to_string()),
        };
        let lock = base.join("base.lock");
        let ready = base.join(folder);
        if !lock.is_file() || !ready.is_dir() {
            let base = base.display();
            return Err(format!("`{base}` has no `base.lock` and `{folder}`"));
        }
        let ready = canonical_dir(&ready, "--base").map_err(reason)?;
        let lock = read_lockfile(&lock).map_err(|err| format!("`base.lock`: {err}"))?;
        let (conda, pypi) = extract_env_records(&lock, environment, platform).map_err(reason)?;
        if conda.is_empty() {
            return Err(format!("`base.lock` has no package for `{platform}`"));
        }

        let sha256_of = |record: &RepoDataRecord| record.package_record.sha256;
        let of_project: HashSet<Sha256Hash> = project.conda.iter().filter_map(sha256_of).collect();
        let wheels_of_project: HashSet<Sha256Hash> =
            project.pypi.iter().filter_map(pypi_sha256).collect();
        let is_kept = |sha256: Option<Sha256Hash>, of_project: &HashSet<Sha256Hash>| {
            sha256.is_some_and(|sha256| of_project.contains(&sha256))
        };
        let changed = conda
            .iter()
            .filter(|record| !is_kept(sha256_of(record), &of_project))
            .map(|record| record.package_record.name.as_normalized().to_string());
        let changed_wheels = pypi
            .iter()
            .filter(|package| !is_kept(pypi_sha256(package), &wheels_of_project))
            .map(|package| package.name().to_string());
        if let Some(name) = changed.chain(changed_wheels).next() {
            return Err(format!(
                "the project does not have the package `{name}` of the base"
            ));
        }
        let names = project
            .conda
            .iter()
            .map(|of| of.package_record.name.as_normalized());
        let names_of_wheels = project.pypi.iter().map(|package| package.name().as_ref());
        if let Some(name) = first_repeated(names).or_else(|| first_repeated(names_of_wheels)) {
            return Err(format!("the project has two packages `{name}`"));
        }

        let reader = PrefixReader {
            roots: Roots {
                prefix: &ready,
                pkg_cache: None,
            },
            category: CheckCategory::Cli,
        };
        let mut unread = Vec::new();
        let records = reader.conda_records(&mut unread);
        let installed = InstalledPackages::read(&reader, records, &mut unread);
        if let Some(failure) = unread.first() {
            return Err(format!("`{folder}/{}`: {}", failure.target, failure.detail));
        }
        if let Some(difference) = installed.difference(&conda, &pypi) {
            return Err(format!(
                "`{folder}` is not the environment of `base.lock`: {difference}"
            ));
        }
        if !is_made_for(&ready, &installed.conda, target_prefix).map_err(reason)? {
            let prefix = target_prefix.display();
            return Err(format!(
                "no file shows that `{folder}` is made for `{prefix}`"
            ));
        }
        let sharing = sharing_a_path(&installed.conda);
        let order = |records: &[RepoDataRecord]| -> Vec<_> {
            let records = records.iter().map(|record| &record.package_record);
            PackageRecord::sort_topologically(records.collect::<Vec<_>>())
                .into_iter()
                .map(|record| record.name.clone())
                .filter(|name| sharing.contains(name))
                .collect()
        };
        if order(&conda) != order(&project.conda) {
            return Err(
                "a new package changes the order of packages of the base that share a path"
                    .to_string(),
            );
        }

        let of_base: HashSet<Sha256Hash> = conda.iter().filter_map(sha256_of).collect();
        let wheels_of_base: HashSet<Sha256Hash> = pypi.iter().filter_map(pypi_sha256).collect();
        // The last wheel wins a path that two of them have.
        let kept_wheels = project.pypi.iter().filter_map(pypi_sha256);
        let kept_wheels = kept_wheels.filter(|sha256| wheels_of_base.contains(sha256));
        if !kept_wheels.eq(pypi.iter().filter_map(pypi_sha256)) {
            return Err("the project has the wheels of the base in another order".to_string());
        }
        let new_conda = project.conda.iter();
        let new_conda = new_conda.filter(|record| !is_kept(sha256_of(record), &of_base));
        let new_pypi = project.pypi.iter();
        let new_pypi = new_pypi.filter(|package| !is_kept(pypi_sha256(package), &wheels_of_base));
        let new = EnvPlatformRecords {
            conda: new_conda.cloned().collect(),
            pypi: new_pypi.cloned().collect(),
            virtual_packages: project.virtual_packages.clone(),
        };
        let wheels = installed.wheels.iter();
        let wheels = wheels.filter_map(|dist_info| dist_info.strip_prefix(&ready).ok());
        let folders_of_wheels = wheels
            .flat_map(|dist_info| [dist_info.to_path_buf(), dist_info.with_extension("data")])
            .collect();
        Ok(Self {
            ready,
            new,
            folders_of_wheels,
        })
    }

    /// Whether the new packages only add paths, each one of one package.
    pub(super) fn has_room_for(&self, planned: &Planned) -> OrComplete<()> {
        if planned.conda.len() != self.new.conda.len()
            || planned.wheels.len() != self.new.pypi.len()
        {
            return Err(
                "`--custom-pkgs` has an archive that is no new package of the lockfile".to_string(),
            );
        }
        if let Some(wheel) = planned
            .wheels
            .iter()
            .find(|wheel| matches!(wheel.source, WheelSource::CachedDir { .. }))
        {
            let filename = &wheel.filename;
            return Err(format!("the new wheel `{filename}` is in `pkg-cache`"));
        }

        let python = planned.python_info.as_ref();
        let of_conda = planned.sources.values();
        let of_conda = of_conda.flat_map(|source| conda_destinations(source, python));
        let of_wheels = planned.wheels.iter().flat_map(|wheel| {
            let to = &wheel.destinations;
            // The wheel owns these two folders, thus nothing else can be in them.
            let folders = [&to.dist_info_dir, &to.data_dir];
            let files = to.files.iter();
            files
                .filter(move |file| !folders.iter().any(|folder| file.starts_with(folder)))
                .chain(folders)
                .cloned()
        });
        let mut new = HashSet::new();
        for path in of_conda.map(|(path, _)| path).chain(of_wheels) {
            if let Some(path) = new.replace(path) {
                let path = path.display();
                return Err(format!("two new packages have the path `{path}`"));
            }
        }
        let mut ready_folders = HashMap::new();
        for path in &new {
            let mut above = path.ancestors().skip(1);
            let is_taken =
                above.any(|folder| new.contains(folder) || self.folders_of_wheels.contains(folder));
            if is_taken || !self.is_free(path, &mut ready_folders)? {
                let path = path.display();
                return Err(format!(
                    "the new path `{path}` meets a path of another package"
                ));
            }
        }
        // `link_proj_data_for_r` writes below this folder, also when no new package does.
        match self.kind(Path::new("lib/R/share"))? {
            Some(false) => Err("`lib/R/share` of the base is not a real folder".to_string()),
            _ => Ok(()),
        }
    }

    /// Whether the ready environment has neither the path, nor a file or a link above it.
    /// `folders` keeps the kind of each folder above the earlier paths.
    fn is_free(
        &self,
        path: &Path,
        folders: &mut HashMap<PathBuf, Option<bool>>,
    ) -> OrComplete<bool> {
        let mut above: Vec<&Path> = path.ancestors().skip(1).collect();
        // The last one is the prefix.
        above.pop();
        for folder in above.into_iter().rev() {
            let kind = match folders.get(folder) {
                Some(kind) => *kind,
                None => {
                    let kind = self.kind(folder)?;
                    folders.insert(folder.to_path_buf(), kind);
                    kind
                }
            };
            match kind {
                None => return Ok(true),
                Some(true) => {}
                Some(false) => return Ok(false),
            }
        }
        Ok(self.kind(path)?.is_none())
    }

    /// `None` when the ready environment does not have the path, else whether it is a real folder.
    fn kind(&self, path: &Path) -> OrComplete<Option<bool>> {
        let path = self.ready.join(path);
        match fs::symlink_metadata(&path) {
            Ok(meta) => Ok(Some(meta.is_dir())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("`{}`: {err}", path.display())),
        }
    }
}

fn reason(err: PkgError) -> String {
    err.to_string()
}

fn first_repeated<'a>(mut names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut seen = HashSet::new();
    names.find(|name| !seen.insert(*name))
}

/// Whether a text file with the path of its prefix has `target_prefix`, and not only a longer path with
/// the same text, such as `/opt/env-old` for `/opt/env`.
fn is_made_for(ready: &Path, conda: &[PrefixRecord], target_prefix: &Path) -> Result<bool> {
    let below_target = format!("{}/", target_prefix.display());
    let is_of_a_path = |before: char| before.is_alphanumeric() || "/._-".contains(before);
    let files = conda.iter().flat_map(|record| &record.paths_data.paths);
    let files = files
        .filter(|path| path.prefix_placeholder.is_some() && path.file_mode == Some(FileMode::Text));
    for file in files {
        let text = read_file_bounded(&ready.join(&file.relative_path), MAX_PREFIX_TEXT_BYTES)?;
        let mut found = text.match_indices(&below_target);
        if found.any(|(at, _)| !text[..at].ends_with(is_of_a_path)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The packages that share a path, or have a file above a path of another one. `rattler` gives the
/// place to one of them, by the order of all packages of the environment.
fn sharing_a_path(installed: &[PrefixRecord]) -> HashSet<PackageName> {
    let paths = installed.iter().flat_map(|record| &record.paths_data.paths);
    let lost: HashSet<&Path> = paths
        .filter_map(|path| path.original_path.as_deref())
        .collect();
    let above: HashSet<&Path> = lost.iter().flat_map(|path| path.ancestors()).collect();
    let is_shared =
        |path: &Path| above.contains(path) || path.ancestors().any(|folder| lost.contains(folder));
    installed
        .iter()
        .filter(|record| {
            let mut paths = record.paths_data.paths.iter();
            paths.any(|path| path.original_path.is_some()) || conda_files(record).any(is_shared)
        })
        .map(|record| record.name().clone())
        .collect()
}
