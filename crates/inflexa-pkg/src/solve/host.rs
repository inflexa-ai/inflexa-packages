//! The packages that the build of a recipe gets in its `host` environment.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use rattler_conda_types::{
    Channel, GenericVirtualPackage, MatchSpec, PackageName, RepoDataRecord, Subdir, Version,
};
use rattler_lock::LockFile;
use rattler_repodata_gateway::{ChannelRelationsMode, Gateway, RepoData, Source};
use rattler_solve::SolveError;

use super::conda::{build_gateway, build_sources, map_gateway_error, pinned, run_resolvo};
use super::resolve_target_platforms;
use crate::config::DefaultChannels;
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
        })
    }

    /// The packages of a `host`, or the reason why no set of packages has each requirement. A
    /// package has another version than the lock only when no solution has the version of the lock
    /// beside the other ones that stay.
    pub(crate) async fn solve(
        &self,
        host: &[MatchSpec],
    ) -> Result<std::result::Result<Vec<RepoDataRecord>, String>> {
        let repodata = self.query(host).await?;
        let locked: Vec<PackageName> = self.lock.keys().cloned().collect();
        if let Ok(records) = self.resolve(&repodata, host, &locked)? {
            return Ok(Ok(records));
        }
        let free = match self.resolve(&repodata, host, &[])? {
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
        let (moved, mut kept): (Vec<PackageName>, Vec<PackageName>) =
            locked.into_iter().partition(|name| moved.contains(name));
        keep_maximal_unused(&mut kept, &moved, &|trial| {
            Ok(self.resolve(&repodata, host, trial)?.is_ok())
        })?;
        self.resolve(&repodata, host, &kept)
    }

    /// The gateway follows the requirements of the records of the channels only. Thus the names that
    /// a record of the lock or of the project needs are in the query too.
    async fn query(&self, host: &[MatchSpec]) -> Result<Vec<RepoData>> {
        let mut local: HashMap<&PackageName, Vec<&RepoDataRecord>> = HashMap::new();
        for record in self.lock.values().chain(&self.own) {
            let of_name = local.entry(&record.package_record.name).or_default();
            of_name.push(record);
        }
        let mut next: Vec<PackageName> = host
            .iter()
            .filter_map(|spec| spec.name.as_exact().cloned())
            .collect();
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
    /// package.
    fn resolve(
        &self,
        repodata: &[RepoData],
        host: &[MatchSpec],
        kept: &[PackageName],
    ) -> Result<std::result::Result<Vec<RepoDataRecord>, String>> {
        let constraints = kept.iter().filter_map(|name| {
            let of_lock = self.lock.get(name)?;
            Some(pinned(name, of_lock.package_record.version.version()))
        });
        let locked: Vec<&RepoDataRecord> = self.lock.values().copied().collect();
        let solved = run_resolvo(
            repodata,
            &locked,
            &self.own,
            &self.virtual_packages,
            host,
            constraints.collect(),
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
