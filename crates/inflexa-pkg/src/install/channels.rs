//! The channels of an install: the packages that the project built, and the versions of a lock.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use rattler_conda_types::{Channel, ChannelConfig, PackageName, RepoDataRecord, Subdir, Version};
use url::Url;

use super::sources::Recipe;
use super::{CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, PROJECT_LOCK, Plan, generation_name};
use crate::error::{PkgError, Result};
use crate::fetch::{link_or_copy, pypi_file_name};
use crate::lockfile::{EnvPlatformRecords, read_lockfile, require_env_records};
use crate::materialize::conda::index_custom_conda_archives;
use crate::repodata::{RepodataRecords, write_repodata};
use crate::solve::{InstalledEnv, InstalledProject};

/// A package that the project built, with its place in the new generation as its URL. `plan` also
/// makes one for each package that it will build, whose archive does not exist yet.
#[derive(Clone)]
pub(super) struct PrivatePackage {
    pub(super) record: RepoDataRecord,
    pub(super) archive: PathBuf,
}

/// What the project has from its earlier installs, and the packages that this install built.
#[derive(Clone)]
pub(super) struct Installed {
    /// The packages of `default` that the project built, by their file name.
    pub(super) private: BTreeMap<String, PrivatePackage>,
    /// The packages that the active generation has and the base does not have.
    environments: Vec<InstalledEnv>,
    /// The names in `default` of the active generation, also those that the base gives.
    names: Option<BTreeSet<String>>,
    /// The packages of `default` that the project built before and that this install keeps, when the
    /// solver does not need another version.
    kept: BTreeMap<PackageName, Version>,
    /// A channel can replace the packages of `kept`, as with a request for each one.
    pub(super) are_replaceable: bool,
}

impl Installed {
    pub(super) fn read(dir: &InstallDir, plan: &Plan) -> Result<Self> {
        let custom_pkgs = custom_pkgs_of(dir, plan);
        let mut private = BTreeMap::new();
        let mut environments = Vec::new();
        let mut names = None;
        if let Some(active) = plan.active(dir) {
            environments = read_environments(&active, plan.platform)?;
            names = environments
                .iter()
                .find(|env| env.environment == "default")
                .map(|env| env.conda.iter().map(name_of).collect());
            for env in &mut environments {
                let archives = active.join(CUSTOM_PKGS_DIR).join(&env.environment);
                let own = place_own_packages(env, plan, &custom_pkgs)?;
                if env.environment == "default" && !own.is_empty() {
                    let place = custom_pkgs.join("default");
                    add_packages(&mut private, &archives, &place, |name| own.contains(name))?;
                }
                keep_archives_of(env, &archives)?;
            }
        }
        Ok(Self {
            private,
            environments,
            names,
            kept: BTreeMap::new(),
            are_replaceable: false,
        })
    }

    /// Give each request of this install its source: `new` has the packages that this install
    /// builds, and each package that the project built before and that a request or a build of this
    /// install replaces is removed.
    pub(super) fn select(&mut self, plan: &Plan, new: BTreeMap<String, PrivatePackage>) {
        let is_root = |name: &str| plan.roots.iter().any(|root| root.name == name);
        let build = |name: &str| plan.builds.iter().find(|build| build.name == name);
        self.private.retain(|_, package| {
            let package = &package.record.package_record;
            let name = package.name.as_normalized();
            // An exact request for the old version of a dependency can need the old archive.
            !is_root(name)
                && build(name).is_none_or(|build| build.version != package.version.to_string())
        });
        if let Some(env) = self.default_env() {
            env.conda.retain(|record| {
                let name = record.package_record.name.as_normalized();
                let is_replaced = is_root(name) && is_own(&record.url, plan.generation, "default");
                build(name).is_none() && !is_replaced
            });
        }
        self.kept = self
            .default_records()
            .filter(|record| is_own(&record.url, plan.generation, "default"))
            .map(|record| &record.package_record)
            .map(|package| (package.name.clone(), package.version.version().clone()))
            .collect();
        // The solver prefers these records to the ones of the base, also with an equal version.
        let records = new.values().map(|package| package.record.clone());
        if let Some(env) = self.default_env() {
            env.conda.extend(records);
        } else {
            self.environments.push(InstalledEnv {
                environment: "default".to_string(),
                platform: plan.platform,
                conda: records.collect(),
                pypi: Vec::new(),
            });
        }
        self.private.extend(new);
    }

    fn default_env(&mut self) -> Option<&mut InstalledEnv> {
        self.environments
            .iter_mut()
            .find(|env| env.environment == "default")
    }

    /// The packages of `default` that the base does not give.
    pub(super) fn default_records(&self) -> impl Iterator<Item = &RepoDataRecord> {
        self.environments
            .iter()
            .filter(|env| env.environment == "default")
            .flat_map(|env| &env.conda)
    }

    /// The R packages that a new package may not move: the ones of the project, and the ones of
    /// `base` that no earlier install removed.
    pub(super) fn r_versions(&self, base: &[RepoDataRecord]) -> BTreeMap<String, Version> {
        let is_there = |name: &String| self.names.as_ref().is_none_or(|names| names.contains(name));
        versions_of(base.iter().chain(self.default_records()))
            .filter(|(name, _)| name.starts_with("r-") && is_there(name))
            .collect()
    }

    /// The input of the solver. `index` receives the index of the private channel.
    pub(super) fn for_solver(&self, index: &Path, platform: Subdir) -> Result<InstalledProject> {
        let private_channel = if self.private.is_empty() {
            None
        } else {
            let mut subdirs = empty_subdirs(platform);
            let mut base_url = None;
            for package in self.private.values() {
                base_url = package.record.url.join(".").ok();
                insert(&mut subdirs, &package.record)?;
            }
            for (subdir, records) in subdirs {
                write_repodata(index, &subdir, base_url.as_ref().map(Url::as_str), records)?;
            }
            Some(local_channel(index)?)
        };
        Ok(InstalledProject {
            private_channel,
            kept: self.kept.clone(),
            are_replaceable: self.are_replaceable,
            environments: self.environments.clone(),
        })
    }
}

pub(super) fn versions_of<'a>(
    records: impl IntoIterator<Item = &'a RepoDataRecord>,
) -> impl Iterator<Item = (String, Version)> {
    records.into_iter().map(|record| {
        (
            name_of(record),
            record.package_record.version.version().clone(),
        )
    })
}

fn name_of(record: &RepoDataRecord) -> String {
    record.package_record.name.as_normalized().to_string()
}

/// The archives of the build in the folder `built`.
pub(super) fn built_packages(
    dir: &InstallDir,
    plan: &Plan,
    built: &Path,
) -> Result<BTreeMap<String, PrivatePackage>> {
    let mut packages = BTreeMap::new();
    let place = custom_pkgs_of(dir, plan).join("default");
    add_packages(&mut packages, built, &place, |_| true)?;
    Ok(packages)
}

/// The packages that `plan` will build, for the solver only.
pub(super) fn planned_packages(
    dir: &InstallDir,
    plan: &Plan,
    recipes: &[&Recipe],
) -> Result<BTreeMap<String, PrivatePackage>> {
    let place = custom_pkgs_of(dir, plan).join("default");
    recipes
        .iter()
        .map(|recipe| {
            let (package_record, identifier) = recipe.record(plan.platform)?;
            let file_name = identifier.to_file_name();
            let archive = place.join(&file_name);
            let record = RepoDataRecord {
                package_record,
                identifier,
                url: file_url(&archive)?,
                channel: None,
            };
            Ok((file_name, PrivatePackage { record, archive }))
        })
        .collect()
}

fn custom_pkgs_of(dir: &InstallDir, plan: &Plan) -> PathBuf {
    dir.project
        .join(generation_name(plan.generation))
        .join(CUSTOM_PKGS_DIR)
}

/// Whether the project built the package of `url`, a URL of the lock of a generation.
pub(super) fn is_own(url: &Url, generation: u64, environment: &str) -> bool {
    // The end of the path only: the project can be at another place in each run.
    let place = format!(
        "/{}/{CUSTOM_PKGS_DIR}/{environment}/",
        generation_name(generation)
    );
    let path = url.path();
    url.scheme() == "file" && path[..=path.rfind('/').unwrap_or(0)].ends_with(&place)
}

/// Give each package of `env` that the project built its place in the new generation. The result
/// has the names of their archives.
fn place_own_packages(
    env: &mut InstalledEnv,
    plan: &Plan,
    custom_pkgs: &Path,
) -> Result<BTreeSet<String>> {
    let mut own = BTreeSet::new();
    for record in &mut env.conda {
        if is_own(&record.url, plan.generation - 1, &env.environment) {
            let name = record.identifier.to_file_name();
            record.url = file_url(&custom_pkgs.join(&env.environment).join(&name))?;
            own.insert(name);
        }
    }
    Ok(own)
}

/// Remove each package that has no archive in `archives`. It came from the base, thus the base of
/// this install decides its version.
fn keep_archives_of(env: &mut InstalledEnv, archives: &Path) -> Result<()> {
    let io_error = |source| PkgError::Io {
        path: archives.display().to_string(),
        source,
    };
    let mut names = BTreeSet::new();
    // A copy of a project can lose a folder that is empty.
    if archives.is_dir() {
        for entry in fs::read_dir(archives).map_err(io_error)? {
            names.insert(entry.map_err(io_error)?.file_name());
        }
    }
    let has = |name: &str| names.contains(OsStr::new(name));
    env.conda
        .retain(|record| has(&record.identifier.to_file_name()));
    env.pypi
        .retain(|package| pypi_file_name(package).is_some_and(|name| has(&name)));
    Ok(())
}

fn file_url(path: &Path) -> Result<Url> {
    Url::from_file_path(path)
        .map_err(|()| PkgError::Install(format!("`{}` is not an absolute path", path.display())))
}

/// Each environment of the lockfiles of a generation, by name.
pub(super) fn read_environments(active: &Path, platform: Subdir) -> Result<Vec<InstalledEnv>> {
    let mut locks = vec![active.join(PROJECT_LOCK)];
    let envs = active.join(ENVS_DIR);
    if envs.is_dir() {
        let io_error = |source| PkgError::Io {
            path: envs.display().to_string(),
            source,
        };
        for entry in fs::read_dir(&envs).map_err(io_error)? {
            locks.push(entry.map_err(io_error)?.path());
        }
    }
    let mut environments = Vec::new();
    for path in locks {
        let lock = read_lockfile(&path)?;
        for (name, _) in lock.environments() {
            let EnvPlatformRecords { conda, pypi, .. } =
                require_env_records(&lock, name, platform)?;
            environments.push(InstalledEnv {
                environment: name.to_string(),
                platform,
                conda,
                pypi,
            });
        }
    }
    environments.sort_by(|a, b| a.environment.cmp(&b.environment));
    Ok(environments)
}

fn add_packages(
    packages: &mut BTreeMap<String, PrivatePackage>,
    archives: &Path,
    place: &Path,
    is_private: impl Fn(&str) -> bool,
) -> Result<()> {
    for custom in index_custom_conda_archives(archives)?.into_values() {
        let mut record = custom.record()?;
        let file_name = record.identifier.to_file_name();
        if !is_private(&file_name) {
            continue;
        }
        record.url = file_url(&place.join(&file_name))?;
        packages.insert(
            file_name,
            PrivatePackage {
                record,
                archive: custom.archive_path,
            },
        );
    }
    Ok(())
}

/// Write channels of the build to `folder` in `input`, with the highest priority first: the packages
/// of `records` that the project built, with their archives, and then the other ones, one channel for
/// each place that they come from. The result has the path of each channel in `input`.
pub(super) fn write_build_channels(
    input: &Path,
    folder: &str,
    records: &[&RepoDataRecord],
    installed: &Installed,
    platform: Subdir,
) -> Result<Vec<String>> {
    let dir = input.join(folder);
    let archives: BTreeMap<&Url, &Path> = installed
        .private
        .values()
        .map(|package| (&package.record.url, package.archive.as_path()))
        .collect();
    let (own, of_channels): (Vec<&RepoDataRecord>, Vec<&RepoDataRecord>) = records
        .iter()
        .copied()
        .partition(|record| archives.contains_key(&record.url));
    let mut channels = Vec::new();
    if !own.is_empty() {
        let mut subdirs = empty_subdirs(platform);
        for record in own {
            let folder = dir.join("private").join(&record.package_record.subdir);
            super::create_dir(&folder)?;
            let name = record.identifier.to_file_name();
            link_or_copy(archives[&record.url], &folder.join(name))?;
            insert(&mut subdirs, record)?;
        }
        for (subdir, records) in subdirs {
            write_repodata(&dir.join("private"), &subdir, None, records)?;
        }
        channels.push(format!("{folder}/private"));
    }

    let mut sources: BTreeMap<Url, BTreeMap<String, RepodataRecords>> = BTreeMap::new();
    for record in of_channels {
        // The URL of an archive is `<channel>/<subdir>/<file>`.
        let channel = record
            .url
            .join("../")
            .map_err(|err| PkgError::Lock(format!("`{}` has no channel: {err}", record.url)))?;
        let subdirs = sources
            .entry(channel)
            .or_insert_with(|| empty_subdirs(platform));
        insert(subdirs, record)?;
    }
    for (index, (channel, subdirs)) in sources.into_iter().enumerate() {
        let name = format!("lock-{index}");
        for (subdir, records) in subdirs {
            let base_url = format!("{channel}{subdir}/");
            write_repodata(&dir.join(&name), &subdir, Some(&base_url), records)?;
        }
        channels.push(format!("{folder}/{name}"));
    }
    Ok(channels)
}

fn empty_subdirs(platform: Subdir) -> BTreeMap<String, RepodataRecords> {
    [Subdir::NoArch, platform]
        .map(|subdir| (subdir.to_string(), RepodataRecords::new()))
        .into()
}

fn insert(subdirs: &mut BTreeMap<String, RepodataRecords>, record: &RepoDataRecord) -> Result<()> {
    let package = &record.package_record;
    let Some(records) = subdirs.get_mut(&package.subdir) else {
        return Err(PkgError::Lock(format!(
            "`{}` is for the platform `{}`",
            package.name.as_normalized(),
            package.subdir
        )));
    };
    let value = serde_json::to_value(package)
        .map_err(|err| PkgError::Lock(format!("cannot serialize `{}`: {err}", record.url)))?;
    records.insert(record.identifier.to_file_name(), value);
    Ok(())
}

pub(super) fn local_channel(dir: &Path) -> Result<Channel> {
    let failed = |detail: String| PkgError::Install(format!("`{}`: {detail}", dir.display()));
    let url = Url::from_directory_path(dir).map_err(|()| failed("not absolute".to_string()))?;
    let config = ChannelConfig::default_with_root_dir(dir.to_path_buf());
    Channel::from_str(url.as_str(), &config).map_err(|err| failed(err.to_string()))
}
