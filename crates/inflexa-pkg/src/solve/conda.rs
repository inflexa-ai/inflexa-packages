use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rattler_conda_types::version_spec::{EqualityOperator, RangeOperator};
use rattler_conda_types::{
    Channel, GenericVirtualPackage, MatchSpec, Matches, PackageName, PackageRecord, RepoDataRecord,
    Subdir, Version, VersionSpec, VersionWithSource,
};
use rattler_networking::LazyClient;
use rattler_repodata_gateway::{
    ChannelRelationsMode, Gateway, GatewayError, RepoData, RepoDataSource, Source,
};
use rattler_solve::resolvo::Solver;
use rattler_solve::{ChannelPriority, RepoDataIter, SolveError, SolverImpl, SolverTask};
use reqwest_middleware::ClientBuilder;

use crate::config::{R_BASE, is_forbidden_tools_r_package};
use crate::error::{PkgError, Result, format_error_chain};
use crate::retry::RetryRequests;
use crate::solve::explain::{
    DropLimit, Facts, Kept, MoveExplanation, Relaxed, RootItem, RootSolver, Settled,
    explain_conflict, limit_error, settle, unexplained_conflict,
};
use crate::solve::older::is_newer;
use crate::solve::pypi::versioned_pypi_names;
use crate::solve::result::{
    ConflictRoot, Dropped, Ecosystem, MoveAdvice, Moved, Older, PackageVersion, Requirement,
    RequirementSource, SolveConflict,
};
use crate::solve::wheels::WithWheels;
use crate::solve::{CONNECT_TIMEOUT, READ_TIMEOUT, strip_url_credentials};

const MAX_CONCURRENT_REQUESTS: usize = 16;
const MAX_CONCURRENT_IO: usize = 16;

/// The most R packages of the base that a solve drops. On the base of 2026-12-28, the requests that
/// ended dropped at most 6, and `r-sf` dropped 204 in 8 minutes.
const MAX_DROPPED_R_PACKAGES: usize = 20;
/// A group has more R packages than the limit, thus one group can be sufficient for the stop.
const FIRST_R_GROUP: usize = 32;

pub struct CondaSolveInput<'a> {
    pub environment: &'a str,
    pub subdir: Subdir,
    pub channels: &'a [Channel],
    pub r2_channel: Option<&'a Channel>,
    /// It comes before each other channel.
    pub private_channel: Option<&'a Channel>,
    /// The `previous_records` that the project built. A channel replaces one of them only with a newer
    /// version, and the base only with its own version.
    pub kept: Option<&'a BTreeMap<PackageName, Version>>,
    /// The rule of `kept` does not hold.
    pub are_replaceable: bool,
    pub virtual_packages: &'a [GenericVirtualPackage],
    /// The R of `default`, for a solve of `tools`: it is there.
    pub r_of_default: Option<&'a GenericVirtualPackage>,
    /// No R package is a candidate.
    pub refuses_r_packages: bool,
    /// The lowest version and build number of each package that is a candidate.
    pub(super) not_lower: Option<&'a HashMap<&'a PackageName, Release<'a>>>,
    pub base_records: &'a [RepoDataRecord],
    /// Each one is preferred to the base record of its name.
    pub previous_records: &'a [RepoDataRecord],
    /// Candidates without a preference.
    pub released_records: &'a [RepoDataRecord],
    pub requested: &'a [MatchSpec],
    /// Give the moves, the drops, and the minimal chain of a conflict. Without them, the records and
    /// the outcome are the same.
    pub explains: bool,
    /// For a second solve. The version of each wheel is a version of the base, after the conda packages of
    /// the base. The solution has the wheels that it uses.
    pub(super) with_wheels: Option<WithWheels<'a>>,
    /// Whether the solve can drop a base package. When it cannot, a request that needs a drop is a
    /// conflict.
    pub may_drop: bool,
}

pub struct CondaSolveOutput {
    pub records: Vec<RepoDataRecord>,
    pub dropped: Vec<Dropped>,
    pub moved: Vec<Moved>,
    /// Without their requests.
    pub older: Vec<Older>,
    /// A newer version or build of a requested package is a candidate.
    pub has_newer: bool,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only the tests of the lazy relaxed query read the count of queries"
        )
    )]
    pub relaxed_queries: usize,
}

impl CondaSolveInput<'_> {
    fn is_wheel(&self, name: &PackageName) -> bool {
        self.with_wheels.is_some_and(|of| of.wheels.contains(name))
    }
}

impl CondaSolveOutput {
    pub(super) fn unchanged(records: Vec<RepoDataRecord>) -> Self {
        Self {
            records,
            dropped: Vec::new(),
            moved: Vec::new(),
            older: Vec::new(),
            has_newer: false,
            relaxed_queries: 0,
        }
    }
}

type RootSpec = RootItem<PackageName>;

#[cfg(test)]
thread_local! {
    /// The solves of this thread since the last `SOLVES.take()`.
    static SOLVES: Cell<usize> = const { Cell::new(0) };
}

pub fn build_gateway(cache_dir: &Path) -> Result<Gateway> {
    let http_client = reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|err| PkgError::Network {
            target: "http-client".to_string(),
            detail: err.to_string(),
        })?;
    Ok(Gateway::builder()
        .with_client(LazyClient::from(
            ClientBuilder::new(http_client).with(RetryRequests).build(),
        ))
        .with_cache_dir(cache_dir.join("repodata"))
        .with_max_concurrent_requests(MAX_CONCURRENT_REQUESTS)
        .with_max_concurrent_io(MAX_CONCURRENT_IO)
        .finish())
}

pub async fn solve_conda(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
) -> Result<CondaSolveOutput> {
    if input.base_records.is_empty() && input.requested.is_empty() {
        return Ok(CondaSolveOutput::unchanged(Vec::new()));
    }

    if input.requested.is_empty() && input.r2_channel.is_none() {
        return Ok(CondaSolveOutput::unchanged(input.base_records.to_vec()));
    }

    let sources = sources_of(gateway, input).await?;
    let wheels = input.with_wheels.iter().flat_map(|of| of.wheels.records());
    let base_versions: BTreeMap<PackageName, VersionWithSource> = input
        .base_records
        .iter()
        .chain(wheels)
        .map(|record| {
            (
                record.package_record.name.clone(),
                record.package_record.version.clone(),
            )
        })
        .collect();
    // A package of conda stays before a wheel does.
    let (wheels, mut base_sorted): (Vec<PackageName>, Vec<PackageName>) = base_versions
        .keys()
        .cloned()
        .partition(|name| input.is_wheel(name));
    base_sorted.extend(wheels);
    let unused_sorted = unused_of(input);
    let unused_names: BTreeSet<&PackageName> = unused_sorted.iter().collect();

    let mut root = CondaRoot {
        selected: BTreeMap::new(),
        gateway,
        sources: &sources,
        input,
        base_versions: &base_versions,
        candidates: Candidates::default(),
        relaxed_candidates: tokio::sync::OnceCell::new(),
        relaxed_queries: AtomicUsize::new(0),
        locked: preferred_records(input),
        stored: stored_records(input),
    };
    root.candidates = root.query(input.requested).await?;
    let facts = Facts::new(&root, input.requested.len());
    let facts = match input.with_wheels {
        Some(of) => facts.with_limit(of.max_solves),
        None => facts,
    };
    let project = facts.with_project(&[]);
    let settle_base =
        async |base: &[PackageName], unused: &[PackageName], held: Option<&PackageName>| {
            let settled = settle(&facts, base, unused, held, input.explains).await?;
            Ok::<_, PkgError>(match settled {
                Settled::Solved {
                    output: mut records,
                    moves,
                } => {
                    let moved = moved_entries(input, &base_versions, &records, moves);
                    preserve_base_purls(&mut records, input.base_records);
                    Some((records, moved))
                }
                Settled::NoSolution(_) => None,
            })
        };

    // Tier 1: pin each base version, else prefer the base versions and report each move.
    if let Some((records, moved)) = settle_base(&base_sorted, &unused_sorted, None).await? {
        return Ok(CondaSolveOutput {
            older: root.older_in(&records),
            has_newer: root.has_newer(&records),
            records,
            dropped: Vec::new(),
            moved,
            relaxed_queries: root.relaxed_queries.load(Ordering::Relaxed),
        });
    }

    if !input.may_drop {
        let root = conda_root(input.environment, input.subdir, input.requested);
        return Err(unexplained_conflict(root));
    }

    // Check whether the requested specs alone are satisfiable. If not, report Tier 4 conflict.
    if facts.fails(&project).await? {
        return Err(root.conflict(&facts, &project, &[]).await);
    }

    let r_packages = r_packages(input.base_records);
    let r_base = base_versions
        .keys()
        .find(|name| !r_packages.is_empty() && name.as_normalized() == R_BASE);
    let held: Vec<RootSpec> = r_base.cloned().map(RootSpec::Pinned).into_iter().collect();
    if let Some(r_base) = r_base {
        let with_r = [&project[..], &held].concat();
        if facts.fails(&with_r).await? {
            let reason = format!(
                "The base has R {} and packages for it. `solve` drops no package of the base for another version of R.",
                base_versions[r_base]
            );
            let conflict = root.conflict(&facts, &project, &held).await;
            return Err(root.stopped(&facts, conflict, &reason).await);
        }
    }

    // Tier 2: find a deterministic inclusion-minimal drop set over sorted unused catalog packages.
    let limit = DropLimit {
        needed_by: dependents(input.base_records, &r_packages, &unused_sorted),
        counted: r_packages,
        most: MAX_DROPPED_R_PACKAGES,
        first: FIRST_R_GROUP,
    };
    let Kept {
        names: kept_unused,
        must_leave,
    } = facts
        .keep_maximal(&held, &unused_sorted, Some(&limit))
        .await?;
    if must_leave.len() > limit.most {
        let kept = [facts.with_project(&kept_unused), held].concat();
        // `kept` solves, thus the chain has this package.
        let first = must_leave.first().cloned().map(RootSpec::Base);
        let conflict = root.conflict(&facts, &kept, first.as_slice()).await;
        return Err(root.too_many_drops(&facts, conflict, &must_leave).await);
    }
    let kept_set: BTreeSet<&PackageName> = kept_unused.iter().collect();
    // The pin of R is last: `explain` prefers the first items, thus a cause has it only when the other
    // ones are not sufficient.
    let root_specs = [facts.with_project(&kept_unused), held].concat();
    let mut dropped = Vec::new();
    if input.explains {
        let failed = facts.with_project(&unused_sorted);
        facts
            .solve_unforced(unused_sorted.iter().cloned(), &failed)
            .await?;
        let forcing = facts.forcing(&failed);
        for name in unused_sorted.iter().filter(|name| !kept_set.contains(name)) {
            let explanation = facts
                .explain(&[RootSpec::Base(name.clone())], &root_specs, &forcing)
                .await?;
            dropped.push(Dropped {
                name: name.as_normalized().to_string(),
                version: base_versions[name].to_string(),
                ecosystem: Ecosystem::Conda,
                environment: input.environment.to_string(),
                platform: input.subdir.to_string(),
                reason: explanation.derivation.text,
                needed_by: explanation
                    .set
                    .iter()
                    .map(|item| requirement(item, input.requested, &base_versions))
                    .collect(),
            });
        }
    }

    let final_base: Vec<PackageName> = base_sorted
        .iter()
        .filter(|name| !unused_names.contains(name) || kept_set.contains(name))
        .cloned()
        .collect();
    let Some((records, moved)) = settle_base(&final_base, &kept_unused, r_base).await? else {
        return Err(root.conflict(&facts, &root_specs, &[]).await);
    };

    Ok(CondaSolveOutput {
        older: root.older_in(&records),
        has_newer: root.has_newer(&records),
        records,
        dropped,
        moved,
        relaxed_queries: root.relaxed_queries.load(Ordering::Relaxed),
    })
}

/// The names of the base that no request has, in their order.
fn unused_of(input: &CondaSolveInput<'_>) -> Vec<PackageName> {
    let requested: HashSet<&PackageName> = input
        .requested
        .iter()
        .filter_map(|spec| spec.name.as_exact())
        .collect();
    let base = input.base_records.iter().map(|of| &of.package_record.name);
    let unused: BTreeSet<&PackageName> = base.filter(|name| !requested.contains(name)).collect();
    unused.into_iter().cloned().collect()
}

/// `r-base` of `records` for the solve of another environment.
pub(super) fn virtual_r(records: &[RepoDataRecord]) -> Option<GenericVirtualPackage> {
    let mut packages = records.iter().map(|record| &record.package_record);
    let r = packages.find(|package| package.name.as_normalized() == R_BASE)?;
    Some(GenericVirtualPackage {
        name: r.name.clone(),
        version: r.version.version().clone(),
        build_string: r.build.clone(),
    })
}

pub(super) type Release<'a> = (&'a Version, u64);

fn release(package: &PackageRecord) -> Release<'_> {
    (package.version.version(), package.build_number)
}

/// The version and the build number of each requested package in `records`.
pub(super) fn requested_releases<'a>(
    requested: &[MatchSpec],
    records: &'a [RepoDataRecord],
) -> HashMap<&'a PackageName, Release<'a>> {
    let names: HashSet<&PackageName> = requested
        .iter()
        .filter_map(|spec| spec.name.as_exact())
        .collect();
    records
        .iter()
        .map(|record| (&record.package_record.name, release(&record.package_record)))
        .filter(|(name, _)| names.contains(name))
        .collect()
}

pub(super) fn at_least(name: &PackageName, version: &Version) -> MatchSpec {
    let mut spec = MatchSpec::from(name.clone());
    spec.version = Some(VersionSpec::Range(
        RangeOperator::GreaterEquals,
        version.clone(),
    ));
    spec
}

/// The packages of the base that need `r-base`.
fn r_packages(base: &[RepoDataRecord]) -> BTreeSet<PackageName> {
    let needs_r = |record: &&RepoDataRecord| {
        record
            .package_record
            .depends
            .iter()
            .any(|dep| PackageName::from_matchspec_str_unchecked(dep).as_normalized() == R_BASE)
    };
    base.iter()
        .filter(needs_r)
        .map(|record| record.package_record.name.clone())
        .collect()
}

/// The packages of `of` and `unused` that need each package of `of`.
fn dependents(
    base: &[RepoDataRecord],
    of: &BTreeSet<PackageName>,
    unused: &[PackageName],
) -> BTreeMap<PackageName, Vec<PackageName>> {
    let unused: BTreeSet<&PackageName> = unused.iter().collect();
    let mut dependents: BTreeMap<PackageName, Vec<PackageName>> = BTreeMap::new();
    for record in base {
        let package = &record.package_record;
        if !of.contains(&package.name) || !unused.contains(&package.name) {
            continue;
        }
        for dep in &package.depends {
            let needed = PackageName::from_matchspec_str_unchecked(dep);
            if of.contains(&needed) {
                let names = dependents.entry(needed).or_default();
                names.push(package.name.clone());
            }
        }
    }
    dependents
}

async fn sources_of(gateway: &Gateway, input: &CondaSolveInput<'_>) -> Result<Vec<Source>> {
    let mut sources = Vec::new();
    if let Some(private) = input.private_channel {
        sources.push(Source::Channel(private.clone()));
    }
    sources.extend(build_sources(gateway, input.r2_channel, input.channels, input.subdir).await?);
    Ok(sources)
}

/// A minimal set of the requests that excludes a version, as indexes, and the derivation.
pub(super) struct Holders {
    pub requests: Vec<usize>,
    pub derivation: String,
}

/// For each package of `lower`, the requests that exclude its version in the base and each newer
/// one. `None` when the requests permit one of them, and no entry after the error that stopped the
/// search.
/// `solves` has the count of solves that are left.
pub(super) async fn holders(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
    lower: &[(PackageName, Version)],
    solves: &Cell<usize>,
) -> (BTreeMap<PackageName, Option<Holders>>, Option<PkgError>) {
    let mut found = BTreeMap::new();
    let searched = find_holders(gateway, input, lower, solves, &mut found).await;
    (found, searched.err())
}

async fn find_holders(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
    lower: &[(PackageName, Version)],
    solves: &Cell<usize>,
    found: &mut BTreeMap<PackageName, Option<Holders>>,
) -> Result<()> {
    if lower.is_empty() {
        return Ok(());
    }
    if solves.get() == 0 {
        return Err(limit_error());
    }
    let sources = sources_of(gateway, input).await?;
    let not_lower = lower.iter().map(|(name, version)| at_least(name, version));
    let requested: Vec<MatchSpec> = input.requested.iter().cloned().chain(not_lower).collect();
    let of_requests = CondaSolveInput {
        base_records: &[],
        requested: &requested,
        with_wheels: None,
        ..*input
    };
    let base_versions = BTreeMap::new();
    let mut root = CondaRoot {
        selected: BTreeMap::new(),
        gateway,
        sources: &sources,
        input: &of_requests,
        base_versions: &base_versions,
        candidates: Candidates::default(),
        relaxed_candidates: tokio::sync::OnceCell::new(),
        relaxed_queries: AtomicUsize::new(0),
        locked: preferred_records(&of_requests),
        stored: stored_records(input),
    };
    // The channel of each package must be the one of the solution, thus only the requests select it.
    root.candidates = root.query(input.requested).await?;
    let root = root.with_each_version().await?;
    let facts = Facts::new(&root, input.requested.len()).with_limit(solves.get());
    let explained = explain_lower(&facts, lower, found).await;
    solves.set(solves.get() - facts.solves());
    explained
}

async fn explain_lower(
    facts: &Facts<'_, PackageName, CondaRoot<'_>>,
    lower: &[(PackageName, Version)],
    found: &mut BTreeMap<PackageName, Option<Holders>>,
) -> Result<()> {
    let requests = facts.with_project(&[]);
    for (index, (name, _)) in lower.iter().enumerate() {
        let not_lower = [RootSpec::Project(requests.len() + index)];
        if !facts.fails(&[&not_lower, &requests[..]].concat()).await? {
            found.insert(name.clone(), None);
            continue;
        }
        let explanation = facts.explain(&not_lower, &requests, &[]).await?;
        let of_set = explanation.set.iter().filter_map(|item| match item {
            RootSpec::Project(index) => Some(*index),
            RootSpec::Base(_) | RootSpec::Pinned(_) => None,
        });
        let holders = Holders {
            requests: of_set.collect(),
            derivation: explanation.derivation.text,
        };
        found.insert(name.clone(), Some(holders));
    }
    Ok(())
}

fn preferred_records<'a>(input: &CondaSolveInput<'a>) -> Vec<&'a RepoDataRecord> {
    let previous: HashSet<&PackageName> = input
        .previous_records
        .iter()
        .map(|record| &record.package_record.name)
        .collect();
    let base = input.base_records.iter();
    input
        .previous_records
        .iter()
        .chain(base.filter(|record| !previous.contains(&record.package_record.name)))
        .collect()
}

/// The archives that the base and the project have.
fn stored_records<'a>(input: &CondaSolveInput<'a>) -> Vec<&'a RepoDataRecord> {
    let of_project = input.previous_records.iter().chain(input.released_records);
    input.base_records.iter().chain(of_project).collect()
}

/// What the channels answer to one query.
#[derive(Default)]
struct Candidates<'a> {
    repodata: Vec<RepoData>,
    /// The archives of `CondaRoot::stored` that the solver does not take from `repodata`.
    additional: Vec<&'a RepoDataRecord>,
}

/// The conda solve of one environment and platform over root items.
struct CondaRoot<'a> {
    /// The channel of a requested package in each solve of an explanation. Empty for the solves
    /// that make the lock.
    selected: BTreeMap<PackageName, Option<String>>,
    gateway: &'a Gateway,
    sources: &'a [Source],
    input: &'a CondaSolveInput<'a>,
    base_versions: &'a BTreeMap<PackageName, VersionWithSource>,
    candidates: Candidates<'a>,
    /// The candidates with each version of each relaxable request, which the relaxed solve of
    /// `pin-base` needs. Only a relaxed solve queries them.
    relaxed_candidates: tokio::sync::OnceCell<Candidates<'a>>,
    relaxed_queries: AtomicUsize,
    locked: Vec<&'a RepoDataRecord>,
    stored: Vec<&'a RepoDataRecord>,
}

impl<'a> CondaRoot<'a> {
    /// Whether the package of the project counts, and not this one of a channel, which has the same
    /// version or an older one. `locked` has the package of the project, thus it is a candidate. It
    /// hides no channel: strict priority reads only the records of the channels.
    fn is_kept(&self, record: &RepoDataRecord) -> bool {
        let package = &record.package_record;
        let version = package.version.version();
        let is_of_base = || {
            let base = self.base_versions.get(&package.name);
            base.is_some_and(|base| base.version() == version)
        };
        let kept = self.input.kept.and_then(|kept| kept.get(&package.name));
        if self.input.are_replaceable {
            let private = self.input.private_channel;
            let private = private.map(|channel| channel.base_url.to_string());
            return kept == Some(version) && record.channel == private;
        }
        kept.is_some_and(|kept| version == kept || (version < kept && !is_of_base()))
    }

    fn is_refused(&self, package: &PackageRecord) -> bool {
        let least = self.input.not_lower.and_then(|of| of.get(&package.name));
        let is_r = || is_forbidden_tools_r_package(package.name.as_normalized());
        least.is_some_and(|least| release(package) < *least)
            || (self.input.refuses_r_packages && is_r())
    }

    fn is_candidate(&self, record: &RepoDataRecord) -> bool {
        let selected = self.selected.get(&record.package_record.name);
        !self.is_kept(record)
            && selected.is_none_or(|channel| *channel == record.channel)
            && !self.is_refused(&record.package_record)
    }

    /// The channel of an archive, from its URL: a record of a lock can be without its channel.
    fn channel_of(&self, record: &RepoDataRecord) -> Option<String> {
        let url = strip_url_credentials(&record.url).join("..").ok()?;
        let input = self.input;
        let first = input.private_channel.into_iter().chain(input.r2_channel);
        first
            .chain(input.channels)
            .find(|channel| strip_url_credentials(channel.base_url.url()) == url)
            .map(Channel::canonical_name)
    }

    /// The conflict of `items` with `fixed`. When `fixed` is not empty, `items` alone solve, thus `fixed`
    /// is a part of each minimal chain.
    async fn conflict(
        &self,
        facts: &Facts<'_, PackageName, CondaRoot<'_>>,
        items: &[RootSpec],
        fixed: &[RootSpec],
    ) -> PkgError {
        let input = self.input;
        let root = conda_root(input.environment, input.subdir, input.requested);
        if !input.explains {
            return unexplained_conflict(root);
        }
        let query_error = match self.with_each_version().await {
            Ok(each_version) => {
                // The candidates are not the ones of `facts`, thus the answers are other ones.
                let forcing = facts.forcing(&[items, fixed].concat());
                let facts = Facts::new(&each_version, input.requested.len());
                return explain_conflict(root, &facts, fixed, items, &forcing, |item| {
                    requirement(item, input.requested, self.base_versions)
                })
                .await;
            }
            Err(err) => err,
        };
        let known = facts.smallest_failed(&[items, fixed].concat());
        let of_base = known.into_iter().flatten().filter(|item| {
            let is_fixed = || fixed.iter().any(|of| base_name(of) == base_name(item));
            base_name(item).is_some() && !is_fixed()
        });
        // The chain has each item of a known conflict, thus it cannot solve.
        let mut chain = facts.with_project(&[]);
        chain.extend(of_base);
        chain.extend_from_slice(fixed);
        match facts.derivation(&chain).await {
            Ok(reason) => {
                let chain = chain
                    .iter()
                    .map(|item| requirement(item, input.requested, self.base_versions))
                    .collect();
                let reason = format!(
                    "{}\n\nThe query for the other versions of the requested packages failed ({query_error}). Thus the chain has each request of the project and is not minimal.",
                    reason.as_ref().map_or("", |reason| reason.text.trim_end())
                );
                PkgError::Conflict(Box::new(SolveConflict::new(root, chain, reason)))
            }
            Err(err) => err,
        }
    }

    /// The conflict of a request that needs the drop of `must_leave`, which are more R packages than a
    /// solve drops.
    async fn too_many_drops(
        &self,
        facts: &Facts<'_, PackageName, CondaRoot<'_>>,
        conflict: PkgError,
        must_leave: &BTreeSet<PackageName>,
    ) -> PkgError {
        let names: Vec<String> = must_leave
            .iter()
            .map(|name| format!("`{}`", name.as_source()))
            .collect();
        let line = format!(
            "`solve` drops at most {MAX_DROPPED_R_PACKAGES} R packages of the base, and this project needs the drop of more. Among them are {}.",
            names.join(", ")
        );
        self.stopped(facts, conflict, &line).await
    }

    /// The package of the one request of the project in the chain of `conflict`.
    fn one_requested(&self, conflict: &SolveConflict) -> Option<&PackageName> {
        let mut of_project = conflict
            .chain
            .iter()
            .filter(|item| item.source == RequirementSource::Project);
        let request = of_project.next().filter(|_| of_project.next().is_none())?;
        let mut requested = self.input.requested.iter();
        let spec = requested.find(|spec| Requirement::conda(spec) == *request)?;
        spec.name.as_exact()
    }

    /// Adds `line` to the reason of a conflict that keeps the R packages of the base, and the PyPI
    /// name of its request.
    async fn stopped(
        &self,
        facts: &Facts<'_, PackageName, CondaRoot<'_>>,
        err: PkgError,
        line: &str,
    ) -> PkgError {
        let PkgError::Conflict(mut conflict) = err else {
            return err;
        };
        if !self.input.explains {
            return PkgError::Conflict(conflict);
        }
        conflict.reason = format!("{}\n{line}", conflict.reason.trim_end());
        if let Some(name) = self.one_requested(&conflict) {
            // Only a solution knows the version and the channel of a request.
            let mut records = match facts.attempt(&facts.with_project(&[])).await {
                Ok(records) => records.unwrap_or_default(),
                Err(err) => return err,
            };
            preserve_base_purls(&mut records, self.input.base_records);
            conflict.wheel = records
                .iter()
                .find(|record| record.package_record.name == *name)
                .and_then(|record| versioned_pypi_names(record).into_iter().next())
                .and_then(|name| pep508_rs::PackageName::from_str(name.as_ref()).ok());
        }
        PkgError::Conflict(conflict)
    }

    /// The solver of an explanation. The gateway gives only the records of a requested package
    /// that its request permits, but a set without that request also needs the other versions.
    /// Each set must see the same records, else its chain is not minimal. Thus the requests of the
    /// project select the channel of each package one time, and strict channel priority does not
    /// select it again for each set.
    async fn with_each_version(&self) -> Result<CondaRoot<'a>> {
        let names: Vec<MatchSpec> = self
            .input
            .requested
            .iter()
            .map(|spec| match spec.name.as_exact() {
                Some(name) => MatchSpec::from(name.clone()),
                None => spec.clone(),
            })
            .collect();
        let requested: HashSet<&PackageName> = self
            .input
            .requested
            .iter()
            .filter_map(|spec| spec.name.as_exact())
            .collect();
        let mut selected = BTreeMap::new();
        for record in self.candidates.repodata.iter().flat_map(RepoData::iter) {
            let name = &record.package_record.name;
            if requested.contains(name) && !selected.contains_key(name) && !self.is_kept(record) {
                selected.insert(name.clone(), record.channel.clone());
            }
        }
        for record in &self.candidates.additional {
            let name = &record.package_record.name;
            if requested.contains(name)
                && !selected.contains_key(name)
                && let Some(channel) = self.channel_of(record)
            {
                selected.insert(name.clone(), Some(channel));
            }
        }
        let mut root = CondaRoot {
            selected,
            gateway: self.gateway,
            sources: self.sources,
            input: self.input,
            base_versions: self.base_versions,
            candidates: Candidates::default(),
            relaxed_candidates: tokio::sync::OnceCell::new(),
            relaxed_queries: AtomicUsize::new(0),
            locked: self.locked.clone(),
            stored: self.stored.clone(),
        };
        root.candidates = root.query(&names).await?;
        Ok(root)
    }

    /// The gateway goes from an archive of a channel to its dependencies, and it does not know the
    /// stored ones. Thus the query has the names of those too.
    async fn query(&self, requested: &[MatchSpec]) -> Result<Candidates<'a>> {
        let of_requests: HashSet<&PackageName> = requested
            .iter()
            .filter_map(|spec| spec.name.as_exact())
            .collect();
        let packages = self.stored.iter().map(|of| &of.package_record);
        let depends = packages.clone().flat_map(|package| &package.depends);
        let names: BTreeSet<PackageName> = depends
            .map(|spec| PackageName::from_matchspec_str_unchecked(spec))
            .chain(packages.map(|package| package.name.clone()))
            .filter(|name| !of_requests.contains(name))
            .collect();
        let specs = requested.iter().cloned();
        let repodata = self
            .gateway
            .query(
                self.sources.to_vec(),
                [self.input.subdir, Subdir::NoArch],
                specs.chain(names.into_iter().map(MatchSpec::from)),
            )
            .channel_relations(ChannelRelationsMode::Disabled)
            .recursive(true)
            .await
            .map(|output| output.repodata)
            .map_err(|err| map_gateway_error(err, self.input.environment))?;
        Ok(Candidates {
            additional: self.additional(requested, &repodata),
            repodata,
        })
    }

    /// The stored archives that no channel lists any more, or that strict channel priority hides in
    /// `repodata`, the answer for `requested`. The answer also omits each version that a request
    /// excludes, and such an archive is no candidate. A package of the private channel hides each
    /// other archive.
    fn additional(
        &self,
        requested: &[MatchSpec],
        repodata: &[RepoData],
    ) -> Vec<&'a RepoDataRecord> {
        let mut requests: HashMap<&PackageName, Vec<&MatchSpec>> = HashMap::new();
        for spec in requested {
            if let Some(name) = spec.name.as_exact() {
                requests.entry(name).or_default().push(spec);
            }
        }
        let is_excluded = |record: &RepoDataRecord| {
            requests
                .get(&record.package_record.name)
                .is_some_and(|specs| !specs.iter().any(|spec| spec.matches(record)))
        };
        let names: HashSet<&PackageName> = self
            .stored
            .iter()
            .map(|of| &of.package_record.name)
            .collect();
        let mut channels: HashMap<&PackageName, &Option<String>> = HashMap::new();
        let mut taken = HashSet::new();
        for record in repodata.iter().flat_map(RepoData::iter) {
            let package = &record.package_record;
            if names.contains(&package.name)
                && self.is_candidate(record)
                && *channels.entry(&package.name).or_insert(&record.channel) == &record.channel
            {
                taken.extend(package.sha256);
            }
        }
        let private = self.input.private_channel;
        let private = private.map(|channel| channel.base_url.to_string());
        let is_hidden = |name: &PackageName| {
            private.is_some() && channels.get(name).is_some_and(|of| **of == private)
        };
        let is_additional = |record: &&RepoDataRecord| {
            let package = &record.package_record;
            !self.is_kept(record)
                && !self.is_refused(package)
                && !is_excluded(record)
                && !is_hidden(&package.name)
                && package.sha256.is_none_or(|sha256| taken.insert(sha256))
        };
        self.stored.iter().copied().filter(is_additional).collect()
    }

    /// The requests without a version whose package in `records` is older than the newest one that the
    /// solver could take from the channels.
    fn older_in(&self, records: &[RepoDataRecord]) -> Vec<Older> {
        let input = self.input;
        if !input.explains {
            return Vec::new();
        }
        let specs = input.requested.iter();
        let specs = specs.filter(|spec| matches!(spec.version, None | Some(VersionSpec::Any)));
        let names: HashSet<&PackageName> = specs.filter_map(|spec| spec.name.as_exact()).collect();
        let solved: HashMap<&PackageName, &VersionWithSource> = records
            .iter()
            .map(|record| (&record.package_record.name, &record.package_record.version))
            .filter(|(name, _)| names.contains(name))
            .collect();
        let mut newest: HashMap<&PackageName, &VersionWithSource> = HashMap::new();
        for PackageRecord { name, version, .. } in self.candidates_of(&names) {
            if solved.get(name).is_some_and(|of| is_newer(version, of)) {
                let newest = newest.entry(name).or_insert(version);
                *newest = version.max(newest);
            }
        }
        let older = newest.into_iter().map(|(name, newest)| Older {
            name: name.as_normalized().to_string(),
            version: solved[name].to_string(),
            newest: newest.to_string(),
            ecosystem: Ecosystem::Conda,
            environment: input.environment.to_string(),
            platform: input.subdir.to_string(),
            request: None,
            searched: false,
            hint: None,
            because: None,
        });
        let mut older: Vec<Older> = older.collect();
        older.sort_by(|a, b| a.name.cmp(&b.name));
        older
    }

    /// The candidates for the packages `names`. Strict channel priority: only the first channel with
    /// a name counts.
    fn candidates_of(&self, names: &HashSet<&PackageName>) -> Vec<&PackageRecord> {
        let mut channels: HashMap<&PackageName, &Option<String>> = HashMap::new();
        let records = self.candidates.repodata.iter().flat_map(RepoData::iter);
        let of_channel = records.filter(|record| {
            let name = &record.package_record.name;
            names.contains(name)
                && self.is_candidate(record)
                && *channels.entry(name).or_insert(&record.channel) == &record.channel
        });
        of_channel.map(|record| &record.package_record).collect()
    }

    fn has_newer(&self, records: &[RepoDataRecord]) -> bool {
        let solved = requested_releases(self.input.requested, records);
        let of_channels = self.candidates_of(&solved.keys().copied().collect());
        let stored = self.candidates.additional.iter();
        let mut candidates = of_channels
            .into_iter()
            .chain(stored.map(|record| &record.package_record));
        candidates.any(|of| solved.get(&of.name).is_some_and(|than| *than < release(of)))
    }

    fn resolve(
        &self,
        candidates: &Candidates<'a>,
        items: &[RootSpec],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<Vec<RepoDataRecord>, Vec<String>>> {
        // No package must need a wheel, thus its version is a limit and not a requirement.
        let (of_wheels, items): (Vec<&RootSpec>, Vec<&RootSpec>) = items
            .iter()
            .partition(|item| base_name(item).is_some_and(|name| self.input.is_wheel(name)));
        let limits = of_wheels.into_iter().filter_map(|item| match item {
            RootSpec::Pinned(name) => Some(pinned(name, self.base_versions[name].version())),
            RootSpec::Project(_) | RootSpec::Base(_) => None,
        });
        let specs: Vec<MatchSpec> = items
            .into_iter()
            .map(|item| match item {
                RootSpec::Project(index) if relaxed.is_some_and(|r| r.index == *index) => {
                    let mut spec = relaxed_spec(&self.input.requested[*index]);
                    if let Some(newer_than) = relaxed.and_then(|r| r.newer_than.as_deref()) {
                        spec.version = Some(VersionSpec::Range(
                            RangeOperator::Greater,
                            // `newer_than` is the version of a solved record, thus it parses.
                            Version::from_str(newer_than).expect("a record version parses"),
                        ));
                    }
                    spec
                }
                RootSpec::Project(index) => self.input.requested[*index].clone(),
                RootSpec::Base(name) => MatchSpec::from(name.clone()),
                RootSpec::Pinned(name) => pinned(name, self.base_versions[name].version()),
            })
            .collect();
        let input = self.input;
        let virtual_packages = input.virtual_packages.iter().chain(input.r_of_default);
        #[cfg(test)]
        SOLVES.set(SOLVES.get() + 1);
        let of_wheels = input.with_wheels.iter().flat_map(|of| of.wheels.records());
        let of_wheels: Vec<&RepoDataRecord> = of_wheels.collect();
        let until = input.with_wheels.map(|of| of.until);
        let timeout = until.map(|until| until.saturating_duration_since(Instant::now()));
        match run_resolvo(
            &candidates.repodata,
            &[&self.locked[..], &of_wheels].concat(),
            &[&candidates.additional[..], &of_wheels].concat(),
            &virtual_packages.cloned().collect::<Vec<_>>(),
            Wanted {
                specs: &specs,
                constraints: limits.collect(),
                timeout,
            },
            |record| self.is_candidate(record),
        ) {
            Ok(records) => Ok(Ok(records)),
            Err(SolveError::Unsolvable(reasons)) => Ok(Err(reasons)),
            Err(
                other @ (SolveError::UnsupportedOperations(_)
                | SolveError::ParseMatchSpecError(_)
                | SolveError::DuplicateRecords(_)
                | SolveError::Cancelled),
            ) => Err(PkgError::Solve(other.to_string())),
        }
    }
}

impl RootSolver<PackageName> for CondaRoot<'_> {
    type Output = Vec<RepoDataRecord>;
    type Failure = Vec<String>;

    async fn solve(
        &self,
        items: &[RootSpec],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<Vec<RepoDataRecord>, Vec<String>>> {
        let candidates = match relaxed {
            None => &self.candidates,
            Some(_) => {
                self.relaxed_candidates
                    .get_or_try_init(|| async {
                        self.relaxed_queries.fetch_add(1, Ordering::Relaxed);
                        let relaxed: Vec<MatchSpec> = self
                            .input
                            .requested
                            .iter()
                            .enumerate()
                            .map(|(index, spec)| {
                                if self.relaxable(index) {
                                    relaxed_spec(spec)
                                } else {
                                    spec.clone()
                                }
                            })
                            .collect();
                        self.query(&relaxed).await
                    })
                    .await?
            }
        };
        self.resolve(candidates, items, relaxed)
    }

    fn derivation(failure: &Vec<String>) -> String {
        failure.join("\n")
    }

    /// `rattler_solve` gives only a text. Each line of its first level starts with a root
    /// requirement of the conflict, after an optional label: `├─ (A) numpy ==2.5.5 can be ...`.
    fn named_in(failure: &Vec<String>) -> BTreeSet<PackageName> {
        failure
            .iter()
            .flat_map(|text| text.lines())
            .filter_map(|line| {
                let line = line
                    .strip_prefix("├─ ")
                    .or_else(|| line.strip_prefix("└─ "))?;
                let mut words = line.split_whitespace();
                let name = words.find(|word| !word.starts_with('('))?;
                PackageName::from_str(name).ok()
            })
            .collect()
    }

    fn name(name: &PackageName) -> String {
        name.as_source().to_string()
    }

    fn requested(&self, index: usize) -> Option<&PackageName> {
        self.input.requested[index].name.as_exact()
    }

    fn base_in(&self, records: &Vec<RepoDataRecord>) -> Vec<RootSpec> {
        records
            .iter()
            .filter_map(|record| {
                let package = &record.package_record;
                let base = self.base_versions.get(&package.name)?;
                Some(if base.version() == package.version.version() {
                    RootSpec::Pinned(package.name.clone())
                } else {
                    RootSpec::Base(package.name.clone())
                })
            })
            .collect()
    }

    fn explains_move(&self, name: &PackageName) -> bool {
        !self.input.is_wheel(name)
    }

    fn relaxable(&self, index: usize) -> bool {
        let spec = &self.input.requested[index];
        spec.version.is_some()
            && spec
                .name
                .as_exact()
                .is_some_and(|name| !self.base_versions.contains_key(name))
    }

    fn excluding_request(&self, name: &PackageName) -> Option<usize> {
        let base = self.base_versions.get(name)?;
        self.input.requested.iter().position(|spec| {
            spec.name.as_exact() == Some(name)
                && spec
                    .version
                    .as_ref()
                    .is_some_and(|version| !version.matches(base.version()))
        })
    }

    fn version_in(&self, records: &Vec<RepoDataRecord>, index: usize) -> Option<String> {
        let name = self.input.requested[index].name.as_exact()?;
        records
            .iter()
            .find(|record| &record.package_record.name == name)
            .map(|record| record.package_record.version.to_string())
    }
}

fn moved_entries(
    input: &CondaSolveInput<'_>,
    base_versions: &BTreeMap<PackageName, VersionWithSource>,
    records: &[RepoDataRecord],
    moves: Vec<MoveExplanation<PackageName>>,
) -> Vec<Moved> {
    moves
        .into_iter()
        .map(|found| {
            let package = |version: &VersionWithSource| PackageVersion {
                ecosystem: Ecosystem::Conda,
                name: found.moved.as_normalized().to_string(),
                version: version.to_string(),
            };
            let from = package(&base_versions[&found.moved]);
            // A moved package is a root requirement (by name or of the project), thus each solution
            // holds it.
            let to = records
                .iter()
                .find(|record| record.package_record.name == found.moved)
                .expect("a moved package is in the solution");
            let to = package(&to.package_record.version);
            let needed_by = found
                .explanation
                .set
                .iter()
                .map(|item| requirement(item, input.requested, base_versions))
                .collect();
            let advice = MoveAdvice::new(found.pin.map(|(index, version)| {
                let mut pin = input.requested[index].clone();
                pin.version = Some(VersionSpec::Exact(
                    EqualityOperator::Equals,
                    // `version` is the version of a solved record, thus it parses.
                    Version::from_str(&version).expect("a record version parses"),
                ));
                Requirement::conda(&pin)
            }));
            Moved::new(
                from,
                to,
                input.environment,
                input.subdir,
                found.explanation.derivation.text,
                needed_by,
                advice,
            )
        })
        .collect()
}

/// A spec without its version. It keeps the other fields, its build included.
fn relaxed_spec(spec: &MatchSpec) -> MatchSpec {
    let mut relaxed = spec.clone();
    relaxed.version = None;
    relaxed
}

pub(crate) fn conda_root(
    environment: &str,
    subdir: Subdir,
    requested: &[MatchSpec],
) -> ConflictRoot {
    ConflictRoot {
        environment: environment.to_string(),
        platform: subdir.to_string(),
        ecosystem: Ecosystem::Conda,
        requested: requested.iter().map(Requirement::conda).collect(),
    }
}

fn base_name(item: &RootSpec) -> Option<&PackageName> {
    match item {
        RootSpec::Base(name) | RootSpec::Pinned(name) => Some(name),
        RootSpec::Project(_) => None,
    }
}

fn requirement(
    item: &RootSpec,
    requested: &[MatchSpec],
    base_versions: &BTreeMap<PackageName, VersionWithSource>,
) -> Requirement {
    match item {
        RootSpec::Project(index) => Requirement::conda(&requested[*index]),
        RootSpec::Base(name) => Requirement::base_lock(name.as_normalized()),
        RootSpec::Pinned(name) => {
            Requirement::base_pin(name.as_normalized(), &base_versions[name].to_string())
        }
    }
}

fn preserve_base_purls(solved: &mut [RepoDataRecord], base_records: &[RepoDataRecord]) {
    let mut base_purls = BTreeMap::new();
    for base in base_records {
        if let Some(purls) = &base.package_record.purls {
            base_purls.insert(base.package_record.name.clone(), purls.clone());
        }
    }
    for record in solved {
        if record.package_record.purls.is_none()
            && let Some(purls) = base_purls.get(&record.package_record.name)
        {
            record.package_record.purls = Some(purls.clone());
        }
    }
}

pub(super) async fn build_sources(
    gateway: &Gateway,
    r2_channel: Option<&Channel>,
    channels: &[Channel],
    target_subdir: Subdir,
) -> Result<Vec<Source>> {
    let mut sources = Vec::with_capacity(channels.len() + usize::from(r2_channel.is_some()));

    if let Some(r2) = r2_channel {
        let r2_label = r2.canonical_name();
        let r2_label = r2_label.as_str();
        // `rattler_repodata_gateway` treats 404 as an empty subdir only when `platform != NoArch`.
        // Probe `noarch` first so an empty R2 channel returns empty subdirs instead of failing.
        match gateway
            .names([r2.clone()], [Subdir::NoArch])
            .channel_relations(ChannelRelationsMode::Disabled)
            .await
        {
            Ok(_) => {
                sources.push(Source::Channel(r2.clone()));
            }
            Err(GatewayError::SubdirNotFoundError(_)) if target_subdir == Subdir::NoArch => {}
            Err(GatewayError::SubdirNotFoundError(_)) => {
                let target_names = gateway
                    .names([r2.clone()], [target_subdir])
                    .channel_relations(ChannelRelationsMode::Disabled)
                    .await
                    .map_err(|err| map_gateway_error(err, r2_label))?;
                if !target_names.is_empty() {
                    let name_set: HashSet<PackageName> = target_names.iter().cloned().collect();
                    let names: Vec<String> = target_names
                        .into_iter()
                        .map(|name| name.as_normalized().to_string())
                        .collect();
                    sources.push(Source::Custom(Arc::new(SingleSubdirChannelSource {
                        gateway: gateway.clone(),
                        channel: r2.clone(),
                        allowed_subdir: target_subdir,
                        name_set,
                        names,
                    })));
                }
            }
            Err(err) => {
                return Err(map_gateway_error(err, r2_label));
            }
        }
    }

    for channel in channels {
        sources.push(Source::Channel(channel.clone()));
    }

    Ok(sources)
}

struct SingleSubdirChannelSource {
    gateway: Gateway,
    channel: Channel,
    allowed_subdir: Subdir,
    name_set: HashSet<PackageName>,
    names: Vec<String>,
}

#[async_trait]
impl RepoDataSource for SingleSubdirChannelSource {
    async fn fetch_package_records(
        &self,
        platform: Subdir,
        name: &PackageName,
    ) -> std::result::Result<Vec<Arc<RepoDataRecord>>, GatewayError> {
        if platform != self.allowed_subdir || !self.name_set.contains(name) {
            return Ok(Vec::new());
        }
        let spec = MatchSpec::from(name.clone());
        let output = self
            .gateway
            .query([self.channel.clone()], [platform], [spec])
            .channel_relations(ChannelRelationsMode::Disabled)
            .recursive(false)
            .await?;
        let mut records = Vec::new();
        for repodata in &output {
            for record in repodata.iter_arc() {
                records.push(Arc::clone(record));
            }
        }
        Ok(records)
    }

    fn package_names(&self, platform: Subdir) -> Vec<String> {
        if platform == self.allowed_subdir {
            self.names.clone()
        } else {
            Vec::new()
        }
    }
}

pub(super) fn pinned(name: &PackageName, version: &Version) -> MatchSpec {
    let mut spec = MatchSpec::from(name.clone());
    spec.version = Some(VersionSpec::Exact(
        EqualityOperator::Equals,
        version.clone(),
    ));
    spec
}

pub(super) struct Wanted<'a> {
    pub specs: &'a [MatchSpec],
    /// A package of one of them can be absent.
    pub constraints: Vec<MatchSpec>,
    pub timeout: Option<Duration>,
}

/// `more` are candidates beside the ones of the channels.
pub(super) fn run_resolvo(
    repodata: &[RepoData],
    locked_records: &[&RepoDataRecord],
    more: &[&RepoDataRecord],
    virtual_packages: &[GenericVirtualPackage],
    wanted: Wanted<'_>,
    is_candidate: impl Fn(&RepoDataRecord) -> bool,
) -> std::result::Result<Vec<RepoDataRecord>, SolveError> {
    let available = repodata
        .iter()
        .map(|repo| RepoDataIter(repo.iter().filter(|record| is_candidate(record))));
    let task = SolverTask {
        available_packages: available,
        locked_packages: locked_records.to_vec(),
        pinned_packages: Vec::new(),
        additional_packages: more.to_vec(),
        virtual_packages: virtual_packages.to_vec(),
        specs: wanted.specs.to_vec(),
        constraints: wanted.constraints,
        timeout: wanted.timeout,
        channel_priority: ChannelPriority::Strict,
        exclude_newer: None,
        strategy: rattler_solve::SolveStrategy::Highest,
        dependency_overrides: Vec::new(),
        excluded_candidates: Default::default(),
        cancellation_token: None,
    };
    let result = Solver.solve(task)?;
    Ok(result.records)
}

pub(crate) fn map_gateway_error(err: GatewayError, target: &str) -> PkgError {
    PkgError::Network {
        target: target.to_string(),
        detail: format_error_chain(&err),
    }
}

#[cfg(test)]
mod tests {
    use rattler_conda_types::ParseStrictness;
    use serde_json::json;

    use super::*;
    use crate::solve::wheels::{Before, Wheels};

    const INDEPENDENT: [&str; 6] = [
        "indep-1", "indep-2", "indep-3", "indep-4", "indep-5", "indep-6",
    ];

    fn write_channel(dir: &Path) -> Channel {
        let packages: Vec<(&str, &str, Vec<&str>)> = [
            ("core", "1.0.0", vec![]),
            ("core", "2.0.0", vec![]),
            ("slot", "1.0.0", vec![]),
            ("slot", "2.0.0", vec![]),
            ("alpha", "1.0.0", vec!["core ==1.0.0"]),
            ("alpha", "2.0.0", vec!["core >=2.0.0", "slot ==1.0.0"]),
            ("beta", "1.0.0", vec!["core ==1.0.0"]),
            ("beta", "2.0.0", vec!["core >=2.0.0", "slot ==2.0.0"]),
            ("slot2", "1.0.0", vec![]),
            ("slot2", "2.0.0", vec![]),
            ("delta", "1.0.0", vec!["core ==1.0.0"]),
            ("delta", "2.0.0", vec!["core >=2.0.0", "slot2 ==1.0.0"]),
            ("gamma", "1.0.0", vec!["core ==1.0.0"]),
            ("gamma", "2.0.0", vec!["core >=2.0.0", "slot2 ==2.0.0"]),
            ("zeta", "1.01", vec![]),
            ("zeta", "2.0", vec![]),
        ]
        .into_iter()
        .chain(INDEPENDENT.map(|name| (name, "1.0.0", vec![])))
        .collect();
        let packages: Vec<(&str, &str, &str, Vec<&str>)> = packages
            .into_iter()
            .map(|(name, version, depends)| (name, version, "h0_0", depends))
            .collect();
        write_repodata(dir, &packages)
    }

    /// A `file://` channel of `(name, version, build, depends)` records for `linux-64`.
    fn write_repodata(dir: &Path, records: &[(&str, &str, &str, Vec<&str>)]) -> Channel {
        let packages: serde_json::Map<String, serde_json::Value> = records
            .iter()
            .map(|(name, version, build, depends)| {
                (
                    format!("{name}-{version}-{build}.conda"),
                    json!({
                        "name": name,
                        "version": version,
                        "build": build,
                        "build_number": 0,
                        "subdir": "linux-64",
                        "depends": depends,
                        "size": 1024,
                    }),
                )
            })
            .collect();
        for (subdir, packages) in [("linux-64", packages), ("noarch", serde_json::Map::new())] {
            let sub_dir = dir.join(subdir);
            fs_err::create_dir_all(&sub_dir).expect("channel subdir");
            let repodata = json!({
                "info": { "subdir": subdir },
                "packages": {},
                "packages.conda": packages,
            });
            fs_err::write(sub_dir.join("repodata.json"), repodata.to_string())
                .expect("repodata.json");
        }
        let url = url::Url::from_directory_path(dir).expect("file URL");
        Channel::from_url(url)
    }

    fn base_records_at_one(channel: &Channel, dir: &Path, names: &[&str]) -> Vec<RepoDataRecord> {
        rattler_conda_types::RepoData::from_path(dir.join("channel/linux-64/repodata.json"))
            .expect("repodata")
            .into_repo_data_records(channel)
            .into_iter()
            .filter(|record| record.package_record.version.to_string() == "1.0.0")
            .filter(|record| names.contains(&record.package_record.name.as_normalized()))
            .collect()
    }

    // `alpha >=2.0` needs `core >=2.0`, thus pass 1 has no solution and `core` moves. `slot` and
    // the independent packages keep their base versions.
    #[tokio::test]
    async fn a_move_costs_a_known_count_of_solves() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let channel = write_channel(&tmp.path().join("channel"));
        let mut names = vec!["core", "slot"];
        names.extend(INDEPENDENT);
        let base_records = base_records_at_one(&channel, tmp.path(), &names);
        let out = run_conda(tmp.path(), channel, &base_records, &["alpha >=2.0"]).await;
        assert!(out.dropped.is_empty());
        let moved = serde_json::to_value(&out.moved).expect("moved");
        assert_eq!(
            moved,
            json!([{
                "name": "core",
                "from": "1.0.0",
                "to": "2.0.0",
                "ecosystem": "conda",
                "to_ecosystem": "conda",
                "to_package": "core",
                "environment": "default",
                "platform": "linux-64",
                "reason": moved[0]["reason"],
                "needed_by": [{ "name": "alpha", "specifier": ">=2.0", "source": "project" }],
                "suggestion": "pin-base",
                "pin": { "name": "alpha", "specifier": "==1.0.0", "source": "project" },
                "warning": null,
            }])
        );
        assert!(
            moved[0]["reason"]
                .as_str()
                .is_some_and(|r| r.contains("core")),
            "{moved}"
        );
        // Pass 1 and the set that its failure names, pass 2, the base alone, the derivation of the
        // move, and 2 relaxed solves of `alpha`: `1.0.0`, then no version newer than `1.0.0` keeps
        // `core`.
        assert_eq!(SOLVES.take(), 7);
        assert_eq!(out.relaxed_queries, 1);
    }

    /// The trial of a hint needs only the records and the outcome.
    #[tokio::test]
    async fn a_solve_without_explanations_gives_the_same_records_with_fewer_solves() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let channel = write_channel(&tmp.path().join("channel"));
        let mut names = vec!["core", "slot", "alpha", "beta", "delta", "gamma"];
        names.extend(INDEPENDENT);
        // `alpha` moves `core` in Tier 1. `core` drops `beta` and `gamma` in Tier 2.
        for (base, request, solves, explained) in [
            (&["core", "slot"][..], "alpha >=2.0", 3, 7),
            (&names[..], "core >=2.0", 14, 22),
        ] {
            let base = base_records_at_one(&channel, tmp.path(), base);
            let solve = async |explains| {
                let channel = channel.clone();
                let subdir = Subdir::Linux64;
                let out = solve_on(tmp.path(), channel, subdir, &base, &[request], explains).await;
                (out, SOLVES.take())
            };
            let ((silent, silent_solves), (full, full_solves)) =
                (solve(false).await, solve(true).await);
            assert_eq!(silent.records, full.records);
            assert!(silent.moved.is_empty() && silent.dropped.is_empty());
            assert!(!full.moved.is_empty());
            assert_eq!(silent.relaxed_queries, 0);
            assert_eq!(
                (silent_solves, full_solves),
                (solves, explained),
                "{request}"
            );
        }
    }

    // The records of `linux-aarch64` in the lockfile of the catalog, and the ones in the solution of
    // `gdal 3.9.*` on conda-forge (2026-12-25).
    #[tokio::test]
    async fn gdal_moves_many_libraries_with_a_known_count_of_solves() {
        let fixture: serde_json::Value = serde_json::from_str(
            &fs_err::read_to_string("tests/fixtures/conda-gdal/records.json").expect("fixture"),
        )
        .expect("JSON");
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dir = tmp.path().join("channel");
        let mut base_records = Vec::new();
        let channel = Channel::from_url(url::Url::from_directory_path(&dir).expect("file URL"));
        for subdir in ["linux-aarch64", "noarch"] {
            let packages: serde_json::Map<String, serde_json::Value> = fixture["records"]
                .as_object()
                .expect("records")
                .iter()
                .filter(|(_, record)| record["subdir"] == subdir)
                .map(|(file, record)| (file.clone(), record.clone()))
                .collect();
            let path = dir.join(subdir).join("repodata.json");
            fs_err::create_dir_all(dir.join(subdir)).expect("channel subdir");
            let repodata = json!({
                "info": { "subdir": subdir },
                "packages": {},
                "packages.conda": packages,
            });
            fs_err::write(&path, repodata.to_string()).expect("repodata.json");
            base_records.extend(
                rattler_conda_types::RepoData::from_path(&path)
                    .expect("repodata")
                    .into_repo_data_records(&channel)
                    .into_iter()
                    .filter(|record| {
                        let file = record.identifier.to_file_name();
                        fixture["base"]
                            .as_array()
                            .expect("base")
                            .contains(&json!(file))
                    }),
            );
        }
        let requested = ["gdal 3.9.*"];
        let subdir = Subdir::LinuxAarch64;
        let out = solve_on(tmp.path(), channel, subdir, &base_records, &requested, true).await;
        let of_gdal = vec![Requirement::conda(
            &MatchSpec::from_str("gdal 3.9.*", ParseStrictness::Lenient).expect("spec"),
        )];
        for (name, needed_by) in out
            .dropped
            .iter()
            .map(|dropped| (&dropped.name, &dropped.needed_by))
            .chain(
                out.moved
                    .iter()
                    .map(|moved| (&moved.name, &moved.needed_by)),
            )
        {
            assert_eq!(needed_by, &of_gdal, "{name}");
        }
        let dropped: Vec<&str> = out.dropped.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            dropped,
            [
                "libharfbuzz",
                "libharfbuzz-devel",
                "libpango",
                "libpango-devel",
                "libraqm",
                "libxml2-16",
                "libxml2-devel",
            ]
        );
        let moved: Vec<&str> = out.moved.iter().map(|m| m.name.as_str()).collect();
        let expected = "
            aws-c-auth aws-c-cal aws-c-common aws-c-compression aws-c-http aws-c-io
            aws-c-s3 aws-c-sdkutils aws-checksums azure-core-cpp azure-identity-cpp
            azure-storage-blobs-cpp azure-storage-common-cpp
            azure-storage-files-datalake-cpp backports.zstd brotli brotli-bin
            brotli-python cairo curl dbus gdk-pixbuf geos giflib glib glib-tools graphviz
            gtk3 harfbuzz hdf5 icu imagemagick json-c libabseil libarchive libarrow
            libbrotlicommon libbrotlidec libbrotlienc libcups libcurl libdeflate
            libgdal-core libgit2 libglib libgoogle-cloud libgoogle-cloud-storage libgrpc
            libhwy libjxl libnetcdf libopentelemetry-cpp libopentelemetry-cpp-headers
            libprotobuf libre2-11 librsvg libsqlite libxkbcommon libxml2 libxslt lxml
            lz4-c matplotlib-base openexr openjph orc pango pcre2 perl proj python r-base
            re2 s2n snappy sqlite xerces-c zstd";
        assert_eq!(moved, expected.split_whitespace().collect::<Vec<_>>());
        // Without a known answer, the 78 moves alone cost about 10 solves each (#47).
        assert_eq!(SOLVES.take(), 108);
    }

    async fn run_conda(
        dir: &Path,
        channel: Channel,
        base_records: &[RepoDataRecord],
        requested: &[&str],
    ) -> CondaSolveOutput {
        solve_on(dir, channel, Subdir::Linux64, base_records, requested, true).await
    }

    async fn solve_on(
        dir: &Path,
        channel: Channel,
        subdir: Subdir,
        base_records: &[RepoDataRecord],
        requested: &[&str],
        explains: bool,
    ) -> CondaSolveOutput {
        try_solve_on(dir, channel, subdir, base_records, requested, explains)
            .await
            .expect("solve")
    }

    async fn try_solve_on(
        dir: &Path,
        channel: Channel,
        subdir: Subdir,
        base_records: &[RepoDataRecord],
        requested: &[&str],
        explains: bool,
    ) -> Result<CondaSolveOutput> {
        let virtual_packages: Vec<GenericVirtualPackage> = ["__glibc", "__linux", "__unix"]
            .iter()
            .zip(["2.28", "4.18", "0"])
            .map(|(name, version)| GenericVirtualPackage {
                name: PackageName::new_unchecked(*name),
                version: Version::from_str(version).expect("version"),
                build_string: "0".parse().expect("build string"),
            })
            .collect();
        let requested: Vec<MatchSpec> = requested
            .iter()
            .map(|spec| MatchSpec::from_str(spec, ParseStrictness::Lenient).expect("spec"))
            .collect();
        let gateway = build_gateway(&dir.join("cache")).expect("gateway");
        solve_conda(
            &gateway,
            &CondaSolveInput {
                environment: "default",
                subdir,
                channels: &[channel],
                r2_channel: None,
                private_channel: None,
                kept: None,
                are_replaceable: false,
                virtual_packages: &virtual_packages,
                r_of_default: None,
                refuses_r_packages: false,
                not_lower: None,
                base_records,
                previous_records: &[],
                released_records: &[],
                requested: &requested,
                explains,
                with_wheels: None,
                may_drop: true,
            },
        )
        .await
    }

    /// `more` packages, and `count` R packages `r-000` and so on that need `r-base` 4.6.2. The first
    /// `old` ones also need `lib <2`. The base has each package of `base` and the R packages.
    fn write_r_channel(
        dir: &Path,
        count: usize,
        old: usize,
        more: &[(&str, &str, Vec<&str>)],
        base: &[(&str, &str)],
    ) -> (Channel, Vec<RepoDataRecord>) {
        let names: Vec<String> = (0..count).map(|index| format!("r-{index:03}")).collect();
        let r_packages = names.iter().enumerate().map(|(index, name)| {
            let mut depends = vec!["r-base ==4.6.2"];
            if index < old {
                depends.push("lib <2");
            }
            (name.as_str(), "1.0.0", "h0_0", depends)
        });
        let more = more
            .iter()
            .map(|(name, version, depends)| (*name, *version, "h0_0", depends.clone()));
        let channel = write_repodata(dir, &more.chain(r_packages).collect::<Vec<_>>());
        let records = rattler_conda_types::RepoData::from_path(dir.join("linux-64/repodata.json"))
            .expect("repodata")
            .into_repo_data_records(&channel)
            .into_iter()
            .filter(|record| {
                let package = &record.package_record;
                let name = package.name.as_normalized();
                names.iter().any(|of_r| of_r == name)
                    || base.contains(&(name, package.version.as_str().as_ref()))
            })
            .collect();
        (channel, records)
    }

    /// Each `demo` makes `count` packages of the base leave, and has its requirement of `needs`. Gives the solves that are not in the solve without the R of `default`.
    async fn more_solves_of_a_tool_that_stops(
        [old, new]: [&str; 2],
        named: &str,
        count: usize,
        may_drop: bool,
    ) -> isize {
        let names: Vec<String> = (0..count).map(|index| format!("tool-{index:02}")).collect();
        let mut more = vec![
            ("r-base", "4.4.3", vec![]),
            ("lib", "1.0.0", vec![]),
            ("lib", "2.0.0", vec![]),
            ("demo", "1.0.0", vec!["lib <2", old]),
            ("demo", "2.0.0", vec!["lib <2", new]),
            ("r-abc", "1.0.0", vec!["r-base"]),
        ];
        let mut base = vec![("lib", "2.0.0")];
        for name in &names {
            more.push((name, "1.0.0", vec!["lib >=2"]));
            base.push((name, "1.0.0"));
        }
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (channel, base) = write_r_channel(&tmp.path().join("channel"), 0, 0, &more, &base);
        let gateway = build_gateway(&tmp.path().join("cache")).expect("gateway");
        let r = GenericVirtualPackage {
            name: PackageName::new_unchecked(R_BASE),
            version: Version::from_str("4.6.2").expect("version"),
            build_string: "h0_0".parse().expect("build string"),
        };
        let demo = MatchSpec::from_str("demo", ParseStrictness::Lenient).expect("spec");
        let input = CondaSolveInput {
            environment: "tools",
            subdir: Subdir::Linux64,
            channels: &[channel],
            r2_channel: None,
            private_channel: None,
            kept: None,
            are_replaceable: false,
            virtual_packages: &[],
            r_of_default: Some(&r),
            refuses_r_packages: false,
            not_lower: None,
            base_records: &base,
            previous_records: &[],
            released_records: &[],
            requested: &[demo],
            explains: true,
            with_wheels: None,
            may_drop,
        };
        let without_r = CondaSolveInput {
            r_of_default: None,
            explains: false,
            ..input
        };
        SOLVES.set(0);
        let solved = solve_conda(&gateway, &without_r).await;
        assert_eq!(solved.is_ok(), may_drop);
        let solves_without_r = SOLVES.take();
        let solved = crate::solve::solve_tools(&gateway, &input).await;
        let Err(PkgError::Conflict(conflict)) = solved else {
            panic!("no conflict");
        };
        assert!(conflict.reason.contains(named), "{}", conflict.reason);
        SOLVES.take().cast_signed() - solves_without_r.cast_signed()
    }

    #[tokio::test]
    async fn a_tool_that_cannot_use_the_r_of_default_stops_without_a_search_for_drops() {
        let mut counts = Vec::new();
        for (needs, named) in [
            (["lib", "r-base <4.5"], "\"r-base\" 4.4.3"),
            (["lib", "r-abc"], "\"r-abc\" 1.0.0"),
            (["r-abc", "r-abc"], "\"r-abc\" 1.0.0"),
        ] {
            let few = more_solves_of_a_tool_that_stops(needs, named, 2, true).await;
            let many = more_solves_of_a_tool_that_stops(needs, named, 30, true).await;
            counts.push([few, many]);
        }
        assert_eq!(counts, [[8, 8], [8, 8], [-1, -57]]);
    }

    #[tokio::test]
    async fn a_trial_that_needs_a_drop_has_one_solve_more_than_the_solve_without_the_r() {
        let needs = ["lib", "r-base"];
        assert_eq!(
            more_solves_of_a_tool_that_stops(needs, "", 2, false).await,
            1
        );
    }

    fn wheel_of_docs() -> Vec<rattler_lock::PypiPackageData> {
        let file = "https://example.com/docs-1.0.0-py3-none-any.whl";
        let lock = format!(
            "version: 6\nenvironments:\n  default:\n    channels: []\n    packages:\n      linux-64:\n      - pypi: {file}\npackages:\n- pypi: {file}\n  name: docs\n  version: 1.0.0\n  sha256: {}\n",
            "0".repeat(64)
        );
        let lock = rattler_lock::LockFile::from_str_with_base_directory(&lock, None).expect("lock");
        let env = crate::lockfile::extract_env_records(&lock, "default", Subdir::Linux64);
        env.expect("environment").1
    }

    fn set_noarch(records: &mut [RepoDataRecord], name: &str) {
        for record in records {
            let package = &mut record.package_record;
            if package.name.as_normalized() == name {
                package.subdir = Subdir::NoArch.to_string();
            }
        }
    }

    /// Each wheel that the solver must refuse costs more solves, and the limit counts them.
    #[test]
    fn a_wheel_that_a_request_excludes_is_not_in_the_second_solve() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let packages = [
            ("python", "3.12.1", "h0_0", vec![]),
            ("docs", "2.0.0", "h0_0", vec!["python"]),
            ("demo", "1.0.0", "h0_0", vec!["python", "docs >=2"]),
        ];
        let channel = write_repodata(tmp.path(), &packages);
        let path = tmp.path().join("linux-64/repodata.json");
        let mut first = rattler_conda_types::RepoData::from_path(path)
            .expect("repodata")
            .into_repo_data_records(&channel);
        set_noarch(&mut first, "docs");
        let before = Before {
            base_conda: &first,
            base_pypi: &wheel_of_docs(),
            installed: None,
        };
        for (request, is_empty) in [("demo", true), ("other", false)] {
            let request = [MatchSpec::from_str(request, ParseStrictness::Lenient).expect("spec")];
            let wheels = Wheels::new(before, &first, &request).expect("wheels");
            assert_eq!(wheels.is_empty(), is_empty, "{request:?}");
        }
    }

    /// `demo` needs `docs`, of which the base has a wheel, and a `core` that moves.
    #[tokio::test]
    async fn the_second_solve_ends_at_each_of_its_limits() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dir = tmp.path().join("channel");
        let needs = vec!["python", "docs", "core >=2"];
        let channel = write_repodata(
            &dir,
            &[
                ("python", "3.12.1", "h0_0", vec![]),
                ("core", "1.0.0", "h0_0", vec![]),
                ("core", "2.0.0", "h0_0", vec![]),
                ("docs", "2.0.0", "h0_0", vec!["python"]),
                ("demo", "1.0.0", "h0_0", needs),
            ],
        );
        let all = rattler_conda_types::RepoData::from_path(dir.join("linux-64/repodata.json"))
            .expect("repodata")
            .into_repo_data_records(&channel);
        let with = |files: &[&str]| -> Vec<RepoDataRecord> {
            let is_in = |of: &&RepoDataRecord| {
                let package = &of.package_record;
                files.contains(
                    &format!("{} {}", package.name.as_normalized(), package.version).as_str(),
                )
            };
            all.iter().filter(is_in).cloned().collect()
        };
        let base = with(&["python 3.12.1", "core 1.0.0"]);
        let mut first = with(&["python 3.12.1", "core 2.0.0", "docs 2.0.0", "demo 1.0.0"]);
        set_noarch(&mut first, "docs");
        let demo = [MatchSpec::from_str("demo", ParseStrictness::Lenient).expect("spec")];
        let before = Before {
            base_conda: &base,
            base_pypi: &wheel_of_docs(),
            installed: None,
        };
        let wheels = Wheels::new(before, &first, &demo).expect("wheels");
        let gateway = build_gateway(&tmp.path().join("cache")).expect("gateway");
        let solve = async |max_solves: usize, until: Instant| {
            let input = CondaSolveInput {
                environment: "default",
                subdir: Subdir::Linux64,
                channels: std::slice::from_ref(&channel),
                r2_channel: None,
                private_channel: None,
                kept: None,
                are_replaceable: false,
                virtual_packages: &[],
                r_of_default: None,
                refuses_r_packages: false,
                not_lower: None,
                base_records: &base,
                previous_records: &[],
                released_records: &[],
                requested: &demo,
                explains: true,
                with_wheels: Some(WithWheels {
                    wheels: &wheels,
                    max_solves,
                    until,
                }),
                may_drop: false,
            };
            SOLVES.set(0);
            solve_conda(&gateway, &input).await.map(|out| out.records)
        };
        let later = Instant::now() + Duration::from_secs(600);
        let mut records = solve(100, later).await.expect("solution");
        let count = SOLVES.take();
        assert!(count > 1, "{count}");
        let used = wheels.used_in(&mut records).expect("wheels");
        assert_eq!(used[0].name.as_ref(), "docs");
        solve(count, later).await.expect("solution");
        let [of_count, of_time] = [
            limit_error(),
            PkgError::Solve(SolveError::Cancelled.to_string()),
        ];
        for (max_solves, until, expected) in [
            (count - 1, later, &of_count),
            (0, later, &of_count),
            (100, Instant::now(), &of_time),
        ] {
            let err = solve(max_solves, until).await.expect_err("a limit");
            assert_eq!(err.to_string(), expected.to_string());
        }
    }

    async fn conflict_of(
        dir: &Path,
        channel: &Channel,
        base: &[RepoDataRecord],
        request: &str,
        explains: bool,
    ) -> (SolveConflict, usize) {
        SOLVES.set(0);
        let subdir = Subdir::Linux64;
        let solved = try_solve_on(dir, channel.clone(), subdir, base, &[request], explains).await;
        match solved {
            Err(PkgError::Conflict(conflict)) => (*conflict, SOLVES.take()),
            Err(err) => panic!("{err}"),
            Ok(out) => panic!("{} drops", out.dropped.len()),
        }
    }

    #[tokio::test]
    async fn scenario_the_count_of_solves_for_another_r_does_not_grow() {
        let start = Instant::now();
        let mut counts = Vec::new();
        for count in [300, 700] {
            let tmp = tempfile::TempDir::new().expect("tempdir");
            let more = [
                ("r-base", "4.5.3", vec![]),
                ("r-base", "4.6.2", vec![]),
                ("forecast", "1.0.0", vec!["r-base <4.6"]),
            ];
            let dir = tmp.path().join("channel");
            let (channel, base) = write_r_channel(&dir, count, 0, &more, &[("r-base", "4.6.2")]);
            assert_eq!(base.len(), count + 1);
            let of_r = Requirement::base_pin("r-base", "4.6.2");
            for request in ["r-base <4.6", "forecast"] {
                let (conflict, solves) =
                    conflict_of(tmp.path(), &channel, &base, request, true).await;
                let spec = MatchSpec::from_str(request, ParseStrictness::Lenient).expect("spec");
                assert_eq!(conflict.chain, [Requirement::conda(&spec), of_r.clone()]);
                assert_eq!(
                    conflict.reason.lines().last(),
                    Some(
                        "The base has R 4.6.2 and packages for it. `solve` drops no package of the base for another version of R."
                    )
                );
                counts.push(solves);
                let (silent, solves) =
                    conflict_of(tmp.path(), &channel, &base, request, false).await;
                assert!(silent.chain.is_empty() && silent.reason.is_empty());
                counts.push(solves);
            }
        }
        assert_eq!(counts, [9, 6, 8, 5, 9, 6, 8, 5]);
        assert!(start.elapsed() < Duration::from_secs(60));
    }

    #[tokio::test]
    async fn scenario_a_library_does_not_stay_in_place_of_r() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let more = [
            ("r-base", "4.5.3", vec![]),
            ("r-base", "4.6.2", vec![]),
            ("lib", "1.0.0", vec![]),
            ("lib", "2.0.0", vec![]),
            ("aaa", "0.9.0", vec!["r-base <4.6"]),
            ("aaa", "1.0.0", vec!["lib <2"]),
        ];
        let base = [("r-base", "4.6.2"), ("lib", "1.0.0"), ("aaa", "1.0.0")];
        let (channel, base) = write_r_channel(&tmp.path().join("channel"), 3, 0, &more, &base);
        let out = run_conda(tmp.path(), channel, &base, &["lib >=2"]).await;
        let dropped: Vec<&str> = out.dropped.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(dropped, ["aaa"]);
        let moved: Vec<&str> = out.moved.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(moved, ["lib"]);
        // `aaa` can stay with another R, thus its cause has the R of the base.
        let spec = MatchSpec::from_str("lib >=2", ParseStrictness::Lenient).expect("spec");
        assert_eq!(
            out.dropped[0].needed_by,
            [Requirement::conda(&spec), Requirement::base_lock("r-000"),]
        );
    }

    #[tokio::test]
    async fn scenario_more_dropped_r_packages_than_the_limit_stop() {
        let more = [
            ("r-base", "4.6.2", vec![]),
            ("lib", "1.0.0", vec![]),
            ("lib", "2.0.0", vec![]),
        ];
        let base = [("r-base", "4.6.2"), ("lib", "1.0.0")];
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (channel, base_records) = write_r_channel(&tmp.path().join("20"), 60, 20, &more, &base);
        let out = run_conda(tmp.path(), channel, &base_records, &["lib >=2"]).await;
        assert_eq!(out.dropped.len(), 20);

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (channel, base_records) = write_r_channel(&tmp.path().join("21"), 60, 21, &more, &base);
        let (conflict, _) = conflict_of(tmp.path(), &channel, &base_records, "lib >=2", true).await;
        let spec = MatchSpec::from_str("lib >=2", ParseStrictness::Lenient).expect("spec");
        assert_eq!(
            conflict.chain,
            [Requirement::conda(&spec), Requirement::base_lock("r-000")]
        );
        let names: Vec<String> = (0..21).map(|index| format!("`r-{index:03}`")).collect();
        assert_eq!(
            conflict.reason.lines().last(),
            Some(
                format!(
                    "`solve` drops at most 20 R packages of the base, and this project needs the drop of more. Among them are {}.",
                    names.join(", ")
                )
                .as_str()
            )
        );
        let (silent, _) = conflict_of(tmp.path(), &channel, &base_records, "lib >=2", false).await;
        assert!(silent.chain.is_empty() && silent.reason.is_empty());
    }

    /// `count` packages `r-x00` and so on that need `r-000`. When `is_old`, each one also has an older
    /// version that does not need it.
    async fn solve_with_dependents(
        count: usize,
        is_old: bool,
    ) -> (Result<CondaSolveOutput>, usize) {
        let names: Vec<String> = (0..count).map(|index| format!("r-x{index:02}")).collect();
        let mut more = vec![
            ("r-base", "4.6.2", vec![]),
            ("lib", "1.0.0", vec![]),
            ("lib", "2.0.0", vec![]),
        ];
        let mut base = vec![("r-base", "4.6.2"), ("lib", "1.0.0")];
        for name in &names {
            more.push((name, "1.0.0", vec!["r-base ==4.6.2", "r-000"]));
            base.push((name, "1.0.0"));
            if is_old {
                more.push((name, "0.9.0", vec!["r-base ==4.6.2"]));
            }
        }
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (channel, base) = write_r_channel(&tmp.path().join("channel"), 40, 1, &more, &base);
        SOLVES.set(0);
        let subdir = Subdir::Linux64;
        let solved = try_solve_on(tmp.path(), channel, subdir, &base, &["lib >=2"], true).await;
        (solved, SOLVES.take())
    }

    #[tokio::test]
    async fn scenario_an_r_package_that_leaves_takes_the_ones_that_need_it() {
        let (solved, solves) = solve_with_dependents(200, false).await;
        let Err(PkgError::Conflict(conflict)) = solved else {
            panic!("no conflict");
        };
        let last = conflict.reason.lines().last().expect("a last line");
        assert_eq!(last.matches("`r-").count(), 21, "{last}");
        assert_eq!(solves, 30);
    }

    #[tokio::test]
    async fn scenario_an_r_package_that_needs_a_dropped_one_can_stay() {
        let (solved, solves) = solve_with_dependents(30, true).await;
        let solved = solved.expect("solve");
        let dropped: Vec<&str> = solved.dropped.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(dropped, ["r-000"]);
        assert_eq!(solved.moved.len(), 31);
        assert_eq!(solves, 49);
    }

    /// Each R package can stay alone with `lib` 2, but the two of a pair need another `slot`.
    #[tokio::test]
    async fn wrong_guesses_in_the_names_of_a_conflict_have_a_limit() {
        const PAIRS: usize = 18;
        let names: Vec<[String; 5]> = (0..PAIRS)
            .map(|pair| ["a", "b", "slot", "r-a", "r-b"].map(|kind| format!("{kind}{pair:02}")))
            .collect();
        let slots: Vec<[String; 2]> = names
            .iter()
            .map(|[_, _, slot, _, _]| [format!("{slot} ==1.0.0"), format!("{slot} ==2.0.0")])
            .collect();
        let mut more = vec![
            ("r-base", "4.6.2", vec![]),
            ("lib", "1.0.0", vec![]),
            ("lib", "2.0.0", vec![]),
        ];
        let mut base = vec![("r-base", "4.6.2"), ("lib", "1.0.0")];
        for ([a, b, slot, r_a, r_b], [first, second]) in names.iter().zip(&slots) {
            for (name, r_name, of_slot) in [(a, r_a, first), (b, r_b, second)] {
                more.push((name, "1.0.0", vec!["lib <2"]));
                more.push((name, "2.0.0", vec![of_slot]));
                more.push((r_name, "1.0.0", vec!["r-base ==4.6.2", name]));
                // The libraries `a` and `b` of a pair conflict too, thus the base does not have them.
                base.push((r_name, "1.0.0"));
            }
            more.push((slot, "1.0.0", vec![]));
            more.push((slot, "2.0.0", vec![]));
        }
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (channel, base) = write_r_channel(&tmp.path().join("channel"), 0, 0, &more, &base);
        let out = run_conda(tmp.path(), channel, &base, &["lib >=2"]).await;
        let dropped: Vec<&str> = out.dropped.iter().map(|d| d.name.as_str()).collect();
        let last: Vec<&str> = names.iter().map(|[_, _, _, _, r_b]| r_b.as_str()).collect();
        assert_eq!(dropped, last);
        assert_eq!(SOLVES.take(), 196);
    }

    #[tokio::test]
    async fn scenario_a_base_without_r_packages_moves_r() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let more = [
            ("r-base", "4.5.3", vec![]),
            ("r-base", "4.6.2", vec!["lib <2"]),
            ("lib", "1.0.0", vec![]),
            ("zlib", "1.0.0", vec!["r-old"]),
            ("r-old", "1.0.0", vec!["r-base >=4.6"]),
        ];
        let base = [("r-base", "4.6.2"), ("zlib", "1.0.0")];
        let (channel, base) = write_r_channel(&tmp.path().join("channel"), 0, 0, &more, &base);
        let out = run_conda(tmp.path(), channel, &base, &["r-base <4.6"]).await;
        let moved: Vec<(&str, &str)> = out
            .moved
            .iter()
            .map(|m| (m.name.as_str(), m.to.as_str()))
            .collect();
        assert_eq!(moved, [("r-base", "4.5.3")]);
        assert_eq!(out.dropped.len(), 1);
    }

    #[tokio::test]
    async fn scenario_each_r_package_moves_with_r() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let more = [
            ("r-base", "4.6.2", vec![]),
            ("r-base", "4.6.3", vec![]),
            ("r-dplyr", "1.0.0", vec!["r-base ==4.6.2"]),
            ("r-dplyr", "1.0.1", vec!["r-base ==4.6.3"]),
        ];
        let base = [("r-base", "4.6.2"), ("r-dplyr", "1.0.0")];
        let (channel, base) = write_r_channel(&tmp.path().join("channel"), 0, 0, &more, &base);
        let out = run_conda(tmp.path(), channel, &base, &["r-base >=4.6.3"]).await;
        assert!(out.dropped.is_empty());
        let moved: Vec<&str> = out.moved.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(moved, ["r-base", "r-dplyr"]);
    }

    // `alpha` forces the move of `core`, and `gamma` the move of `slot2`. Each relaxed solve
    // fails on the other request, and both use one relaxed query.
    #[tokio::test]
    async fn two_relaxed_solves_share_one_relaxed_query() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let channel = write_channel(&tmp.path().join("channel"));
        let base_records = base_records_at_one(&channel, tmp.path(), &["core", "slot", "slot2"]);
        let out = run_conda(
            tmp.path(),
            channel,
            &base_records,
            &["alpha >=2.0", "gamma >=2.0"],
        )
        .await;
        let moved = serde_json::to_value(&out.moved).expect("moved");
        let summary: Vec<_> = moved
            .as_array()
            .expect("moved")
            .iter()
            .map(|m| {
                (
                    m["name"].clone(),
                    m["needed_by"][0]["name"].clone(),
                    m["pin"].clone(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (json!("core"), json!("alpha"), json!(null)),
                (json!("slot2"), json!("gamma"), json!(null)),
            ],
            "{moved}"
        );
        assert_eq!(out.relaxed_queries, 1);
    }

    // The relaxed solve keeps the build of the request, and the pin gives it.
    #[tokio::test]
    async fn a_conda_pin_keeps_the_build_of_the_request() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let channel = write_channel(&tmp.path().join("channel"));
        let base_records = base_records_at_one(&channel, tmp.path(), &["core", "slot"]);
        let out = run_conda(tmp.path(), channel, &base_records, &["alpha >=2.0 h0_0"]).await;
        let moved = serde_json::to_value(&out.moved).expect("moved");
        assert_eq!(
            moved[0]["pin"],
            json!({ "name": "alpha", "specifier": "==1.0.0 h0_0", "source": "project" }),
            "{moved}"
        );
    }

    // Pass 1 pins the version of `eta`, not its build. `omega` needs another build of the base
    // version, which is not a move.
    #[tokio::test]
    async fn a_build_change_at_the_base_version_is_not_a_move() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let dir = tmp.path().join("channel");
        let channel = write_repodata(
            &dir,
            &[
                ("eta", "1.0.0", "h0_0", vec![]),
                ("eta", "1.0.0", "h1_0", vec![]),
                ("omega", "1.0.0", "h0_0", vec!["eta 1.0.0 h1_0"]),
            ],
        );
        let base_records: Vec<RepoDataRecord> =
            rattler_conda_types::RepoData::from_path(dir.join("linux-64/repodata.json"))
                .expect("repodata")
                .into_repo_data_records(&channel)
                .into_iter()
                .filter(|record| record.package_record.build == "h0_0")
                .filter(|record| record.package_record.name.as_normalized() == "eta")
                .collect();
        let out = run_conda(tmp.path(), channel, &base_records, &["omega"]).await;
        assert!(out.moved.is_empty());
        let eta: Vec<&str> = out
            .records
            .iter()
            .filter(|record| record.package_record.name.as_normalized() == "eta")
            .map(|record| record.package_record.build.as_str())
            .collect();
        assert_eq!(eta, ["h1_0"]);
        assert_eq!(SOLVES.take(), 1);
        assert_eq!(out.relaxed_queries, 0);
    }

    // The canonical form of the version `1.01` is `1.1`. A move gives the text of the lockfile.
    #[tokio::test]
    async fn a_move_gives_the_version_text_of_the_lockfile() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let channel = write_channel(&tmp.path().join("channel"));
        let base_records: Vec<RepoDataRecord> = rattler_conda_types::RepoData::from_path(
            tmp.path().join("channel/linux-64/repodata.json"),
        )
        .expect("repodata")
        .into_repo_data_records(&channel)
        .into_iter()
        .filter(|record| record.package_record.version.as_str() == "1.01")
        .collect();
        let out = run_conda(tmp.path(), channel, &base_records, &["zeta >=2"]).await;
        let moved: Vec<(&str, &str, &str)> = out
            .moved
            .iter()
            .map(|m| (m.name.as_str(), m.from.as_str(), m.to.as_str()))
            .collect();
        assert_eq!(moved, [("zeta", "1.01", "2.0")]);
    }

    // `core >=2.0` drops `beta` (against the kept `alpha`) and `gamma` (against the kept `delta`).
    #[tokio::test]
    async fn tier2_drop_explanation_costs_a_known_count_of_solves() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let channel = write_channel(&tmp.path().join("channel"));
        let base_records: Vec<RepoDataRecord> = rattler_conda_types::RepoData::from_path(
            tmp.path().join("channel/linux-64/repodata.json"),
        )
        .expect("repodata")
        .into_repo_data_records(&channel)
        .into_iter()
        .filter(|record| record.package_record.version.to_string() == "1.0.0")
        .filter(|record| {
            !record
                .package_record
                .name
                .as_normalized()
                .starts_with("slot")
        })
        .collect();
        let out = run_conda(tmp.path(), channel, &base_records, &["core >=2.0"]).await;
        let dropped: Vec<&str> = out.dropped.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(dropped, ["beta", "gamma"]);
        // 14 solves without the explanations (`a_solve_without_explanations_...`), then for the drops
        // the base alone, for each one the set without `core` and the derivation, and for `gamma` the
        // cause of `beta`, which is wrong. The last two each give a `reason`: of the request that moves
        // `core`, and of the move of `alpha`.
        assert_eq!(SOLVES.take(), 22);
        // `core >=2.0` names a base package, thus no relaxed solve and no relaxed query.
        assert_eq!(out.relaxed_queries, 0);
    }
}
