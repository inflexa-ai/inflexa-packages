//! A layer: the files of the complete environment of a project that the ready environment of the
//! base does not have, and a whiteout for each path of a package that moves. The kernel shows the two
//! folders as one prefix (`ARCHITECTURE.md`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use rattler_conda_types::prefix_record::PathType;
use rattler_conda_types::{PackageName, PackageRecord, PrefixRecord, RepoDataRecord, Subdir};
use rattler_digest::{Sha256, Sha256Hash, compute_bytes_digest};
use serde_json::Value;

use super::conda::conda_destinations;
use super::pypi::WheelSource;
use super::{FILES_SINCE, Planned};
use crate::elf_audit::Roots;
use crate::error::{self, PkgError, canonical_dir, read_file_bounded};
use crate::extract::sha256_hex;
use crate::load_check::{CheckCategory, InstalledPackages, PrefixReader, conda_files};
use crate::lockfile::{
    EnvPlatformRecords, MAX_LOCK_BYTES, extract_env_records, parse_lockfile, pypi_sha256,
};

/// `Err` is the reason in one line why only the complete environment is correct.
pub(crate) type OrComplete<T> = std::result::Result<T, String>;

const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

/// Whether `manifest.json` says that the ready environment `folder` is for this prefix and this
/// `base.lock`, with our files.
fn check_manifest(
    base: &Path,
    environment: &str,
    folder: &str,
    lock: &str,
    target_prefix: &Path,
) -> OrComplete<()> {
    let text =
        read_file_bounded(&base.join("manifest.json"), MAX_MANIFEST_BYTES).map_err(reason)?;
    let manifest: Value =
        serde_json::from_str(&text).map_err(|err| format!("`manifest.json`: {err}"))?;
    let text_at = |keys: &[&str]| {
        let value = keys.iter().try_fold(&manifest, |value, key| value.get(key));
        value
            .and_then(Value::as_str)
            .ok_or_else(|| format!("`manifest.json` has no text `{}`", keys.join(".")))
    };

    let prefix = Path::new(text_at(&["environments", environment, "prefix"])?);
    if prefix != target_prefix {
        let (prefix, target_prefix) = (prefix.display(), target_prefix.display());
        return Err(format!(
            "`{folder}` is made for `{prefix}`, not for `{target_prefix}`"
        ));
    }
    let sha256 = compute_bytes_digest::<Sha256>(lock.as_bytes());
    if text_at(&["base_lock", "sha256"])? != sha256_hex(&sha256) {
        return Err("`manifest.json` is of another `base.lock`".to_string());
    }
    let maker = text_at(&["inflexa_pkg_version"])?;
    let own = env!("CARGO_PKG_VERSION");
    let release_of = |text| release(text).ok_or_else(|| format!("`{text}` is no release"));
    let [of, since, to] = [
        release_of(maker)
            .map_err(|err| format!("`inflexa_pkg_version` of `manifest.json`: {err}"))?,
        release_of(FILES_SINCE)?,
        release_of(own)?,
    ];
    if !writes_our_files(of, since, to) {
        return Err(format!(
            "`inflexa-pkg` {maker} made `{folder}`, and {own} can write other files"
        ));
    }
    Ok(())
}

type Release = [u64; 3];

/// Before its release, a change has a `since` that is newer than `own`, and reads what it made itself.
fn writes_our_files(maker: Release, since: Release, own: Release) -> bool {
    maker == own || (since <= maker && maker < own)
}

/// The numbers of a text such as `0.5.0`, and of no other spelling of them.
fn release(text: &str) -> Option<Release> {
    let numbers: Vec<u64> = text
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let release @ [major, minor, patch] = numbers.try_into().ok()?;
    (text == format!("{major}.{minor}.{patch}")).then_some(release)
}

/// The new packages of a project, and the ready environment that has each other one.
pub(super) struct OnReady {
    pub(super) ready: PathBuf,
    pub(super) new: EnvPlatformRecords,
    /// The `.dist-info` and `.data` folders of the wheels of the ready environment, where the complete
    /// environment refuses a path of another package.
    folders_of_wheels: HashSet<PathBuf>,
    /// The paths of the ready environment that the complete one does not have, because their package
    /// has another archive in the project. A new package can have them.
    gone: HashSet<PathBuf>,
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
        let lock = read_file_bounded(&lock, MAX_LOCK_BYTES).map_err(reason)?;
        check_manifest(base, environment, folder, &lock, target_prefix)?;
        let lock = parse_lockfile(&lock).map_err(|err| format!("`base.lock`: {err}"))?;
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
        let moved: HashSet<&PackageName> = conda
            .iter()
            .filter(|record| !is_kept(sha256_of(record), &of_project))
            .map(|record| &record.package_record.name)
            .collect();
        let names_of_project: HashSet<&PackageName> = project
            .conda
            .iter()
            .map(|record| &record.package_record.name)
            .collect();
        let absent = moved
            .difference(&names_of_project)
            .map(|name| name.as_normalized().to_string());
        let absent_wheels = pypi
            .iter()
            .filter(|package| !is_kept(pypi_sha256(package), &wheels_of_project))
            .map(|package| package.name().to_string());
        if let Some(name) = absent.chain(absent_wheels).min() {
            return Err(format!(
                "the project does not have the package `{name}` of the base"
            ));
        }
        // It decides the paths and the first lines of the other Python packages.
        if moved.iter().any(|name| name.as_normalized() == "python") {
            return Err("the project has another `python` than the base".to_string());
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
        let sharing = sharing_a_path(&installed.conda);
        if let Some(name) = moved.iter().find(|name| sharing.contains(**name)) {
            let name = name.as_normalized();
            return Err(format!(
                "`{name}` of the base moves, and it shares a path with another package"
            ));
        }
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
        let mut on_ready = Self {
            ready,
            new,
            folders_of_wheels,
            gone: HashSet::new(),
        };
        on_ready.gone = on_ready.paths_of(&moved, &installed.conda)?;
        Ok(on_ready)
    }

    /// The paths of the packages `moved`, and each folder that has nothing else.
    fn paths_of(
        &self,
        moved: &HashSet<&PackageName>,
        installed: &[PrefixRecord],
    ) -> OrComplete<HashSet<PathBuf>> {
        let (moved, kept): (Vec<_>, Vec<_>) = installed
            .iter()
            .partition(|record| moved.contains(record.name()));
        let empty_folders = |records: &[&PrefixRecord]| -> HashSet<PathBuf> {
            let paths = records.iter().flat_map(|record| &record.paths_data.paths);
            paths
                .filter(|path| path.path_type == PathType::Directory)
                .map(|path| path.relative_path.clone())
                .collect()
        };
        let records = moved.iter().map(|record| record.file_name());
        let records = records.map(|name| Path::new("conda-meta").join(name));
        let files = moved.iter().flat_map(|record| conda_files(record));
        let mut gone: HashSet<PathBuf> = files.map(Path::to_path_buf).chain(records).collect();
        if gone.is_empty() {
            return Ok(gone);
        }

        let mut folders: BTreeSet<PathBuf> = gone
            .iter()
            .flat_map(|path| path.ancestors().skip(1).map(Path::to_path_buf))
            .collect();
        for folder in empty_folders(&moved) {
            folders.extend(folder.ancestors().map(Path::to_path_buf));
        }
        folders.remove(Path::new(""));
        let is_other = |path: &Path| {
            let path = path.display();
            format!("`{path}` of the base is not as its package has it")
        };
        for path in &gone {
            if self.kind(path)? != Some(false) {
                return Err(is_other(path));
            }
        }
        for folder in &folders {
            if self.kind(folder)? != Some(true) {
                return Err(is_other(folder));
            }
        }
        let kept_folders = empty_folders(&kept);
        // A folder comes after the ones above it, thus the last one is the first to look at.
        for folder in folders.into_iter().rev() {
            if !kept_folders.contains(&folder) && self.has_only(&folder, &gone)? {
                gone.insert(folder);
            }
        }
        Ok(gone)
    }

    fn has_only(&self, folder: &Path, gone: &HashSet<PathBuf>) -> OrComplete<bool> {
        let fail = |err: io::Error| format!("`{}`: {err}", self.ready.join(folder).display());
        for entry in fs::read_dir(self.ready.join(folder)).map_err(fail)? {
            if !gone.contains(&folder.join(entry.map_err(fail)?.file_name())) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether `hide` can write into `prefix`. The prefix exists after this and stays empty.
    pub(super) fn can_hide(&self, prefix: &Path) -> OrComplete<()> {
        if self.gone.is_empty() {
            return Ok(());
        }
        let probe = prefix.join(".whiteout");
        let try_it = || {
            fs::create_dir_all(prefix)?;
            write_whiteout(&probe)?;
            fs::remove_file(&probe)
        };
        let fail = |err| format!("`{}` takes no whiteout: {err}", prefix.display());
        try_it().map_err(fail)
    }

    /// Hide each path that is gone and that no new package has.
    pub(super) fn hide(&self, prefix: &Path) -> error::Result<()> {
        let mut hidden = BTreeSet::new();
        for path in &self.gone {
            let mut above: Vec<&Path> = path.ancestors().collect();
            // The last one is the prefix.
            above.pop();
            // A whiteout or a new file hides all that is below it, and a new folder does not.
            let first = above.into_iter().rev().find(|path| {
                let is_folder = prefix.join(path).symlink_metadata();
                self.gone.contains(*path) && !is_folder.is_ok_and(|meta| meta.is_dir())
            });
            hidden.extend(first);
        }
        for path in hidden {
            let path = prefix.join(path);
            let write = || match path.symlink_metadata() {
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    fs::create_dir_all(path.parent().unwrap_or(prefix))?;
                    write_whiteout(&path)
                }
                of => of.map(|_| ()),
            };
            write().map_err(|source| PkgError::Io {
                path: path.display().to_string(),
                source,
            })?;
        }
        Ok(())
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
        // The ready environment can have the link of `link_proj_data_for_r`, and no record names it.
        for folder in ["share/proj", "lib/R/share"] {
            if self.gone.contains(Path::new(folder))
                && !new.iter().any(|path| path.starts_with(folder))
            {
                return Err(format!("the project has no `{folder}`"));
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

    /// `None` when the ready environment does not have the path or it is gone, else whether it is a real
    /// folder.
    fn kind(&self, path: &Path) -> OrComplete<Option<bool>> {
        if self.gone.contains(path) {
            return Ok(None);
        }
        let path = self.ready.join(path);
        match fs::symlink_metadata(&path) {
            Ok(meta) => Ok(Some(meta.is_dir())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("`{}`: {err}", path.display())),
        }
    }
}

/// The mark of overlayfs for a path that the folders below do not show: a character device 0/0. Linux
/// needs no right for it.
#[cfg(target_os = "linux")]
fn write_whiteout(path: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, FileType, Mode, mknodat};
    Ok(mknodat(
        CWD,
        path,
        FileType::CharacterDevice,
        Mode::empty(),
        0,
    )?)
}

#[cfg(not(target_os = "linux"))]
fn write_whiteout(_: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

fn reason(err: PkgError) -> String {
    err.to_string()
}

fn first_repeated<'a>(mut names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut seen = HashSet::new();
    names.find(|name| !seen.insert(*name))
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

#[cfg(test)]
mod tests {
    use super::super::FILES_SINCE;
    use super::{release, writes_our_files};

    #[test]
    fn scenario_only_a_release_with_the_same_files_gives_a_layer() {
        for (maker, since, own, wanted) in [
            ("0.5.0", "0.6.0", "0.8.0", false),
            ("0.6.0", "0.6.0", "0.8.0", true),
            ("0.7.3", "0.6.0", "0.8.0", true),
            ("0.8.0", "0.6.0", "0.8.0", true),
            ("0.8.1", "0.6.0", "0.8.0", false),
            ("0.10.0", "0.6.0", "0.8.0", false),
            // Before the release of a change of the files.
            ("0.8.0", "0.8.1", "0.8.0", true),
            ("0.7.3", "0.8.1", "0.8.0", false),
            ("0.8.1", "0.8.1", "0.8.0", false),
        ] {
            let [of, from, to] = [maker, since, own].map(|text| release(text).expect("a release"));
            let is_ours = writes_our_files(of, from, to);
            assert_eq!(is_ours, wanted, "{maker} for {since} to {own}");
        }
    }

    #[test]
    fn a_release_has_one_spelling() {
        assert_eq!(release("0.10.2"), Some([0, 10, 2]));
        assert!(release(FILES_SINCE).is_some());
        assert!(release(env!("CARGO_PKG_VERSION")).is_some());
        for text in [
            "",
            "0.5",
            "0.5.0.0",
            "0.05.0",
            "+0.5.0",
            "0.5.0rc1",
            "0.5.0-rc.1",
            "0.5.0 ",
            "v0.5.0",
        ] {
            assert_eq!(release(text), None, "{text}");
        }
    }
}
