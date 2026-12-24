//! The channels of an install: the packages that the project built, and the versions of a lock.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use rattler_conda_types::{Channel, ChannelConfig, RepoDataRecord, Subdir};
use url::Url;

use super::{CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, PROJECT_LOCK, Plan, generation_name};
use crate::error::{PkgError, Result};
use crate::fetch::{link_or_copy, pypi_file_name};
use crate::lockfile::{EnvPlatformRecords, read_lockfile, require_env_records};
use crate::materialize::conda::index_custom_conda_archives;
use crate::repodata::{RepodataRecords, write_repodata};
use crate::solve::{InstalledEnv, InstalledProject};

/// A package that the project built, with its place in the new generation as its URL.
pub(super) struct PrivatePackage {
    pub(super) record: RepoDataRecord,
    pub(super) archive: PathBuf,
}

/// What the project has from its earlier installs, and the packages that this install built.
pub(super) struct Installed {
    /// The packages of `default` that the project built, by their file name.
    pub(super) private: BTreeMap<String, PrivatePackage>,
    /// The packages that the active generation has and the base does not have.
    environments: Vec<InstalledEnv>,
}

impl Installed {
    pub(super) fn read(dir: &InstallDir, plan: &Plan) -> Result<Self> {
        let custom_pkgs = custom_pkgs_of(dir, plan);
        let mut private = BTreeMap::new();
        let mut environments = Vec::new();
        if let Some(active) = plan.active(dir) {
            environments = read_environments(&active, plan.platform)?;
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
        })
    }

    /// Give each request of this install its source: remove the packages that the project built
    /// before and that a request or a build of this install replaces. `built` is the folder with
    /// the archives of this install, which does not exist in `plan`. Until then an old archive
    /// stays, because another package of the project can need it.
    pub(super) fn select(
        &mut self,
        dir: &InstallDir,
        plan: &Plan,
        built: Option<&Path>,
    ) -> Result<()> {
        let is_root = |name: &str| plan.roots.iter().any(|root| root.name == name);
        let build = |name: &str| plan.builds.iter().find(|build| build.name == name);
        self.private.retain(|_, package| {
            let package = &package.record.package_record;
            let name = package.name.as_normalized();
            match build(name) {
                None => !is_root(name),
                // An exact request for the old version of a dependency can need the old archive.
                Some(build) => {
                    built.is_none()
                        || !(is_root(name) || build.version == package.version.to_string())
                }
            }
        });
        if let Some(env) = self.default_env() {
            env.conda.retain(|record| {
                let name = record.package_record.name.as_normalized();
                match build(name) {
                    None => !(is_root(name) && is_own(&record.url, plan.generation, "default")),
                    Some(_) => built.is_none(),
                }
            });
        }
        let Some(built) = built else {
            return Ok(());
        };
        let mut new = BTreeMap::new();
        let place = custom_pkgs_of(dir, plan).join("default");
        add_packages(&mut new, built, &place, |_| true)?;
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
        Ok(())
    }

    fn default_env(&mut self) -> Option<&mut InstalledEnv> {
        self.environments
            .iter_mut()
            .find(|env| env.environment == "default")
    }

    /// Whether `default` of the project has the package, and the base does not give it.
    pub(super) fn has(&self, name: &str, version: &str) -> bool {
        let environments = self.environments.iter();
        environments
            .filter(|env| env.environment == "default")
            .flat_map(|env| &env.conda)
            .any(|record| {
                let package = &record.package_record;
                package.name.as_normalized() == name && package.version.to_string() == version
            })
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
            environments: self.environments.clone(),
        })
    }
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

/// Write the channels of the build below `dir`, with the highest priority first: the packages that
/// the project built, with their archives, and then the packages of `records`, one channel for each
/// place that they come from. A package that this install builds again stays in its old version:
/// another package of these channels can need it, and the builder does not know that it must build
/// the new one first. The result has the path of each channel in `dir`.
pub(super) fn write_build_channels(
    dir: &Path,
    records: &[RepoDataRecord],
    installed: &Installed,
    platform: Subdir,
) -> Result<Vec<String>> {
    let private = &installed.private;
    let mut channels = Vec::new();
    let own: BTreeSet<&Url> = private
        .values()
        .map(|package| &package.record.url)
        .collect();
    if !private.is_empty() {
        let mut subdirs = empty_subdirs(platform);
        for package in private.values() {
            let subdir = &package.record.package_record.subdir;
            let folder = dir.join("private").join(subdir);
            super::create_dir(&folder)?;
            let name = package.record.identifier.to_file_name();
            link_or_copy(&package.archive, &folder.join(name))?;
            insert(&mut subdirs, &package.record)?;
        }
        for (subdir, records) in subdirs {
            write_repodata(&dir.join("private"), &subdir, None, records)?;
        }
        channels.push("private".to_string());
    }

    let mut sources: BTreeMap<Url, BTreeMap<String, RepodataRecords>> = BTreeMap::new();
    let of_a_channel = |record: &&RepoDataRecord| !own.contains(&record.url);
    for record in records.iter().filter(of_a_channel) {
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
        channels.push(name);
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
