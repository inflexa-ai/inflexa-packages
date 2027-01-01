//! The packages that the build of a recipe gets in its `host` environment.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use rattler_conda_types::{
    Channel, GenericVirtualPackage, MatchSpec, PackageName, RepoDataRecord, Subdir, Version,
};
use rattler_lock::LockFile;
use rattler_repodata_gateway::{ChannelRelationsMode, Gateway, RepoData, Source};
use rattler_solve::SolveError;
use url::Url;

use super::conda::{Wanted, build_gateway, build_sources, map_gateway_error, pinned, run_resolvo};
use super::resolve_target_platforms;
use crate::config::{DefaultChannels, is_forbidden_tools_r_package};
use crate::error::{PkgError, Result};

pub(crate) struct HostSolver<'a> {
    gateway: Gateway,
    sources: Vec<Source>,
    subdir: Subdir,
    virtual_packages: Vec<GenericVirtualPackage>,
    lock: BTreeMap<PackageName, &'a RepoDataRecord>,
    own: Vec<&'a RepoDataRecord>,
    own_versions: HashSet<(&'a PackageName, &'a Version)>,
    built: HashSet<&'a PackageName>,
    recipes: Vec<&'a RepoDataRecord>,
}

pub(crate) struct HostSolveInput<'a> {
    pub(crate) base_lock: &'a LockFile,
    pub(crate) subdir: Subdir,
    pub(crate) channels: &'a DefaultChannels,
    pub(crate) cache_dir: &'a Path,
    /// The new lock.
    pub(crate) lock: Vec<&'a RepoDataRecord>,
    /// The packages that the project built. No channel gives one of them in the same version.
    pub(crate) own: Vec<&'a RepoDataRecord>,
    /// The packages that this install builds. No channel gives a package with one of these names.
    pub(crate) builds: Vec<&'a RepoDataRecord>,
    /// The packages that this install can build too, when a `host` needs them.
    pub(crate) recipes: Vec<&'a RepoDataRecord>,
}

pub(crate) struct Host {
    pub(crate) records: Vec<RepoDataRecord>,
    /// Whether each library of the lock that is in `records` has the version of the lock.
    pub(crate) has_libraries_of_lock: bool,
    /// The packages of `HostSolveInput::recipes` that are in `records`.
    pub(crate) of_recipes: Vec<PackageName>,
}

/// A build links a library, and R loads it from the project. `r-base` is no library here, because
/// each recipe has its exact version.
fn is_library(name: &PackageName) -> bool {
    !is_forbidden_tools_r_package(name.as_normalized())
}

/// The planned package of a recipe that no request needs. Its build links the libraries of `lock`,
/// thus it does not go beside another version of a library that `host` or the package names.
pub(crate) fn with_libraries(
    mut package: RepoDataRecord,
    host: &[MatchSpec],
    lock: &[RepoDataRecord],
) -> RepoDataRecord {
    let record = &mut package.package_record;
    let depends = record.depends.iter();
    let needs: HashSet<PackageName> = depends
        .map(|spec| PackageName::from_matchspec_str_unchecked(spec))
        .chain(host.iter().filter_map(|spec| spec.name.as_exact().cloned()))
        .collect();
    let linked = lock.iter().map(|of| &of.package_record);
    let linked = linked.filter(|of| is_library(&of.name) && needs.contains(&of.name));
    let constrains = linked.map(|of| format!("{} =={}", of.name.as_normalized(), of.version));
    record.constrains.extend(constrains);
    package
}

impl<'a> HostSolver<'a> {
    pub(crate) async fn new(input: HostSolveInput<'a>) -> Result<Self> {
        let gateway = build_gateway(input.cache_dir)?;
        let channels = input.channels;
        let r2_channel = channels.r2_channel.as_ref();
        let of_channels: &[Channel] = &channels.conda_channels;
        let sources = build_sources(&gateway, r2_channel, of_channels, input.subdir).await?;
        let targets = resolve_target_platforms(input.base_lock, Some(&[input.subdir]))?;
        let name_of = |record: &&'a RepoDataRecord| &record.package_record.name;
        let own = input.own.iter().chain(&input.builds);
        Ok(Self {
            gateway,
            sources,
            subdir: input.subdir,
            virtual_packages: targets
                .into_iter()
                .flat_map(|target| target.virtual_packages)
                .collect(),
            lock: input
                .lock
                .iter()
                .map(|record| (record.package_record.name.clone(), *record))
                .collect(),
            own_versions: own
                .clone()
                .map(|record| (name_of(record), record.package_record.version.version()))
                .collect(),
            own: own.copied().collect(),
            built: input.builds.iter().map(name_of).collect(),
            recipes: input.recipes,
        })
    }

    /// The packages of a `host`, or the reason why no set of packages has each requirement. A
    /// package has another version than the lock only when no solution has the version of the lock
    /// beside the other ones that stay. The libraries stay before the R packages, and a recipe is
    /// used only when a library cannot stay without it.
    pub(crate) async fn solve(
        &self,
        host: &[MatchSpec],
    ) -> Result<std::result::Result<Host, String>> {
        let repodata = self.query(host).await?;
        let locked: Vec<PackageName> = self.lock.keys().cloned().collect();
        if let Ok(records) = self.resolve(&repodata, host, &locked, &[])? {
            return Ok(Ok(Host {
                records,
                has_libraries_of_lock: true,
                of_recipes: Vec::new(),
            }));
        }
        let libraries: Vec<PackageName> =
            locked.iter().filter(|of| is_library(of)).cloned().collect();
        let kept = match self.keep_most(&repodata, host, &[], &libraries, &self.recipes)? {
            Ok(kept) => kept,
            Err(reason) => return Ok(Err(reason)),
        };
        let recipes = match self.necessary_recipes(&repodata, host, &kept)? {
            Ok(recipes) => recipes,
            Err(reason) => return Ok(Err(reason)),
        };
        let has_libraries_of_lock = kept.len() == libraries.len();
        let kept = match self.keep_most(&repodata, host, &kept, &locked, &recipes)? {
            Ok(kept) => kept,
            Err(reason) => return Ok(Err(reason)),
        };
        let records = self.resolve(&repodata, host, &kept, &recipes)?;
        Ok(records.map(|records| Host {
            of_recipes: {
                let is_used = |of: &&&RepoDataRecord| records.iter().any(|by| by.url == of.url);
                let used = recipes.iter().filter(is_used);
                used.map(|of| of.package_record.name.clone()).collect()
            },
            records,
            has_libraries_of_lock,
        }))
    }

    /// A minimal set of recipes with which `host` has each package of `kept` in the version of the
    /// lock. The solver can take a recipe where the package of a channel fits too, because it
    /// compares the build numbers.
    fn necessary_recipes(
        &self,
        repodata: &[RepoData],
        host: &[MatchSpec],
        kept: &[PackageName],
    ) -> Result<std::result::Result<Vec<&RepoDataRecord>, String>> {
        let records = match self.resolve(repodata, host, kept, &self.recipes)? {
            Ok(records) => records,
            Err(reason) => return Ok(Err(reason)),
        };
        let in_solution: HashSet<&Url> = records.iter().map(|record| &record.url).collect();
        let (used, unused): (Vec<&RepoDataRecord>, Vec<&RepoDataRecord>) = self
            .recipes
            .iter()
            .partition(|recipe| in_solution.contains(&recipe.url));
        let names = |of: &[&RepoDataRecord]| -> Vec<PackageName> {
            let names = of.iter().map(|record| record.package_record.name.clone());
            names.collect()
        };
        let without = |names: &[PackageName]| -> Vec<&RepoDataRecord> {
            let names: HashSet<&PackageName> = names.iter().collect();
            let recipes = self.recipes.iter().copied();
            recipes
                .filter(|recipe| !names.contains(&recipe.package_record.name))
                .collect()
        };
        let mut unnecessary = names(&unused);
        keep_maximal_unused(&mut unnecessary, &names(&used), &|trial| {
            let solved = self.resolve(repodata, host, kept, &without(trial))?;
            Ok(solved.is_ok())
        })?;
        Ok(Ok(without(&unnecessary)))
    }

    /// `fixed`, and as many packages of `names` as possible that `host` can have in the version of the
    /// lock, or the reason why `host` has no solution with `fixed`.
    fn keep_most(
        &self,
        repodata: &[RepoData],
        host: &[MatchSpec],
        fixed: &[PackageName],
        names: &[PackageName],
        recipes: &[&RepoDataRecord],
    ) -> Result<std::result::Result<Vec<PackageName>, String>> {
        let free = match self.resolve(repodata, host, fixed, recipes)? {
            Ok(records) => records,
            Err(reason) => return Ok(Err(reason)),
        };
        let moved: HashSet<&PackageName> = free
            .iter()
            .map(|record| &record.package_record)
            .filter(|package| {
                let of_lock = self.lock.get(&package.name);
                of_lock.is_some_and(|of| of.package_record.version != package.version)
            })
            .map(|package| &package.name)
            .collect();
        let names = names.iter().cloned();
        let (moved, mut kept): (Vec<PackageName>, Vec<PackageName>) =
            names.partition(|name| moved.contains(name));
        keep_maximal_unused(&mut kept, &moved, &|trial| {
            Ok(self.resolve(repodata, host, trial, recipes)?.is_ok())
        })?;
        Ok(Ok(kept))
    }

    /// The gateway follows the requirements of the records of the channels only. Thus the names that
    /// a record of the lock needs are in the query too. A package of a channel can need a package
    /// that only this install has, thus each of these is in the query.
    async fn query(&self, host: &[MatchSpec]) -> Result<Vec<RepoData>> {
        let mut local: HashMap<&PackageName, Vec<&RepoDataRecord>> = HashMap::new();
        for record in self.lock.values().chain(&self.own).chain(&self.recipes) {
            let of_name = local.entry(&record.package_record.name).or_default();
            of_name.push(record);
        }
        let of_install = self.own.iter().chain(&self.recipes);
        let of_install = of_install.map(|record| record.package_record.name.clone());
        let of_host = host.iter().filter_map(|spec| spec.name.as_exact().cloned());
        let mut next: Vec<PackageName> = of_host.chain(of_install).collect();
        let mut names = BTreeSet::new();
        while let Some(name) = next.pop() {
            if !names.insert(name.clone()) {
                continue;
            }
            for record in local.get(&name).into_iter().flatten() {
                // The solver parses each requirement. A wrong name here only adds a name to the query.
                let depends = record.package_record.depends.iter();
                next.extend(depends.map(|spec| PackageName::from_matchspec_str_unchecked(spec)));
            }
        }
        let specs = names.into_iter().map(MatchSpec::from);
        self.gateway
            .query(self.sources.clone(), [self.subdir, Subdir::NoArch], specs)
            .channel_relations(ChannelRelationsMode::Disabled)
            .recursive(true)
            .await
            .map(|output| output.repodata)
            .map_err(|err| map_gateway_error(err, "the packages of a build"))
    }

    /// Solve `host` with each package of `kept` in the version of the lock, when the solution has the
    /// package, and with `recipes` beside the packages of the channels.
    fn resolve(
        &self,
        repodata: &[RepoData],
        host: &[MatchSpec],
        kept: &[PackageName],
        recipes: &[&RepoDataRecord],
    ) -> Result<std::result::Result<Vec<RepoDataRecord>, String>> {
        let constraints = kept.iter().filter_map(|name| {
            let of_lock = self.lock.get(name)?;
            Some(pinned(name, of_lock.package_record.version.version()))
        });
        let locked: Vec<&RepoDataRecord> = self.lock.values().copied().collect();
        let more: Vec<&RepoDataRecord> = self.own.iter().chain(recipes).copied().collect();
        let solved = run_resolvo(
            repodata,
            &locked,
            &more,
            &self.virtual_packages,
            Wanted {
                specs: host,
                constraints: constraints.collect(),
                timeout: None,
            },
            |record| {
                let package = &record.package_record;
                !self.built.contains(&package.name)
                    && !self
                        .own_versions
                        .contains(&(&package.name, package.version.version()))
            },
        );
        match solved {
            Ok(records) => Ok(Ok(records)),
            Err(SolveError::Unsolvable(reasons)) => Ok(Err(reasons.join("\n"))),
            Err(
                other @ (SolveError::UnsupportedOperations(_)
                | SolveError::ParseMatchSpecError(_)
                | SolveError::DuplicateRecords(_)
                | SolveError::Cancelled),
            ) => Err(PkgError::Solve(other.to_string())),
        }
    }
}

fn keep_maximal_unused(
    kept: &mut Vec<PackageName>,
    candidates: &[PackageName],
    is_solvable: &dyn Fn(&[PackageName]) -> Result<bool>,
) -> Result<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    let mut trial = Vec::with_capacity(kept.len() + candidates.len());
    trial.extend(kept.iter().cloned());
    trial.extend(candidates.iter().cloned());
    if is_solvable(&trial)? {
        kept.extend(candidates.iter().cloned());
        return Ok(());
    }
    if candidates.len() == 1 {
        return Ok(());
    }
    let mid = candidates.len() / 2;
    keep_maximal_unused(kept, &candidates[..mid], is_solvable)?;
    keep_maximal_unused(kept, &candidates[mid..], is_solvable)?;
    Ok(())
}
