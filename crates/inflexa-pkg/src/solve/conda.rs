use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use rattler_conda_types::{
    Channel, GenericVirtualPackage, MatchSpec, PackageName, RepoDataRecord, Subdir,
};
use rattler_networking::LazyClient;
use rattler_repodata_gateway::{
    ChannelRelationsMode, Gateway, GatewayError, RepoData, RepoDataSource, Source,
};
use rattler_solve::resolvo::Solver;
use rattler_solve::{ChannelPriority, RepoDataIter, SolveError, SolverImpl, SolverTask};

use crate::error::{PkgError, Result, format_error_chain};
use crate::solve::explain::{RootItem, explain, explain_conflict};
use crate::solve::result::{ConflictRoot, Dropped, Ecosystem, Requirement};
use crate::solve::{CONNECT_TIMEOUT, READ_TIMEOUT};

const MAX_CONCURRENT_REQUESTS: usize = 16;
const MAX_CONCURRENT_IO: usize = 16;

pub struct CondaSolveInput<'a> {
    pub environment: &'a str,
    pub subdir: Subdir,
    pub channels: &'a [Channel],
    pub r2_channel: Option<&'a Channel>,
    pub virtual_packages: &'a [GenericVirtualPackage],
    pub base_records: &'a [RepoDataRecord],
    pub requested: &'a [MatchSpec],
}

pub struct CondaSolveOutput {
    pub records: Vec<RepoDataRecord>,
    pub dropped: Vec<Dropped>,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only the test of the Tier 2 explanation cost reads the count of solves"
        )
    )]
    pub explain_solves: usize,
}

type RootSpec = RootItem<PackageName>;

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
        .with_client(LazyClient::from(http_client))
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
        return Ok(CondaSolveOutput {
            records: Vec::new(),
            dropped: Vec::new(),
            explain_solves: 0,
        });
    }

    if input.requested.is_empty() && input.r2_channel.is_none() {
        return Ok(CondaSolveOutput {
            records: input.base_records.to_vec(),
            dropped: Vec::new(),
            explain_solves: 0,
        });
    }

    let sources = build_sources(gateway, input.r2_channel, input.channels, input.subdir).await?;

    let mut requested_names = BTreeSet::new();
    for spec in input.requested {
        if let Some(exact) = spec.name.as_exact() {
            requested_names.insert(exact.clone());
        }
    }

    let mut unused_versions = BTreeMap::new();
    for record in input.base_records {
        let name = &record.package_record.name;
        if !requested_names.contains(name) {
            unused_versions.insert(name.clone(), record.package_record.version.to_string());
        }
    }
    let unused_sorted: Vec<PackageName> = unused_versions.keys().cloned().collect();

    let all_specs = build_specs(input.requested, &unused_sorted);
    let repodata = gateway
        .query(sources, [input.subdir, Subdir::NoArch], all_specs.clone())
        .channel_relations(ChannelRelationsMode::Disabled)
        .recursive(true)
        .await
        .map_err(|err| map_gateway_error(err, input.environment))?;

    let locked_refs: Vec<&RepoDataRecord> = input.base_records.iter().collect();
    let solve = async |items: &[RootSpec]| -> Result<Option<String>> {
        let specs = specs_of(items, input.requested);
        match run_resolvo(&repodata, &locked_refs, input.virtual_packages, &specs) {
            Ok(_) => Ok(None),
            Err(SolveError::Unsolvable(reasons)) => Ok(Some(reasons.join("\n"))),
            Err(err) => Err(PkgError::Solve(err.to_string())),
        }
    };
    let project: Vec<RootSpec> = (0..input.requested.len()).map(RootSpec::Project).collect();

    // Tier 1: soft-prefer `base.lock` versions while keeping all catalog packages.
    match run_resolvo(&repodata, &locked_refs, input.virtual_packages, &all_specs) {
        Ok(mut records) => {
            preserve_base_purls(&mut records, input.base_records);
            return Ok(CondaSolveOutput {
                records,
                dropped: Vec::new(),
                explain_solves: 0,
            });
        }
        Err(SolveError::Unsolvable(_)) => {}
        Err(err) => return Err(PkgError::Solve(err.to_string())),
    }

    // Check whether the requested specs alone are satisfiable. If not, report Tier 4 conflict.
    if solve(&project).await?.is_some() {
        return Err(explain_conflict(
            conda_root(input.environment, input.subdir, input.requested),
            &[],
            &project,
            &solve,
            |item| requirement(item, input.requested),
        )
        .await);
    }

    // Tier 2: find a deterministic inclusion-minimal drop set over sorted unused catalog packages.
    let mut kept_unused = Vec::new();
    keep_maximal_unused(&mut kept_unused, &unused_sorted, &|trial| {
        let specs = build_specs(input.requested, trial);
        match run_resolvo(&repodata, &locked_refs, input.virtual_packages, &specs) {
            Ok(_) => Ok(true),
            Err(SolveError::Unsolvable(_)) => Ok(false),
            Err(err) => Err(PkgError::Solve(err.to_string())),
        }
    })?;

    let kept_set: BTreeSet<&PackageName> = kept_unused.iter().collect();
    let root_specs: Vec<RootSpec> = project
        .iter()
        .cloned()
        .chain(kept_unused.iter().cloned().map(RootSpec::Base))
        .collect();
    let mut dropped = Vec::new();
    let mut explain_solves = 0;
    for (name, version) in unused_versions
        .iter()
        .filter(|(name, _)| !kept_set.contains(name))
    {
        let explanation = explain(&[RootSpec::Base(name.clone())], &root_specs, &solve).await?;
        explain_solves += explanation.solves;
        dropped.push(Dropped {
            name: name.as_normalized().to_string(),
            version: version.clone(),
            ecosystem: Ecosystem::Conda,
            environment: input.environment.to_string(),
            platform: input.subdir.to_string(),
            reason: explanation.derivation,
            needed_by: explanation
                .set
                .iter()
                .map(|item| requirement(item, input.requested))
                .collect(),
        });
    }

    let final_specs = build_specs(input.requested, &kept_unused);
    let mut records = match run_resolvo(
        &repodata,
        &locked_refs,
        input.virtual_packages,
        &final_specs,
    ) {
        Ok(records) => records,
        Err(SolveError::Unsolvable(_)) => {
            return Err(explain_conflict(
                conda_root(input.environment, input.subdir, input.requested),
                &[],
                &root_specs,
                &solve,
                |item| requirement(item, input.requested),
            )
            .await);
        }
        Err(
            other @ (SolveError::UnsupportedOperations(_)
            | SolveError::ParseMatchSpecError(_)
            | SolveError::DuplicateRecords(_)
            | SolveError::Cancelled),
        ) => return Err(PkgError::Solve(other.to_string())),
    };
    preserve_base_purls(&mut records, input.base_records);

    Ok(CondaSolveOutput {
        records,
        dropped,
        explain_solves,
    })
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

fn requirement(item: &RootSpec, requested: &[MatchSpec]) -> Requirement {
    match item {
        RootSpec::Project(index) => Requirement::conda(&requested[*index]),
        RootSpec::Base(name) => Requirement::base_lock(name.as_normalized()),
    }
}

fn specs_of(items: &[RootSpec], requested: &[MatchSpec]) -> Vec<MatchSpec> {
    items
        .iter()
        .map(|item| match item {
            RootSpec::Project(index) => requested[*index].clone(),
            RootSpec::Base(name) => MatchSpec::from(name.clone()),
        })
        .collect()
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

async fn build_sources(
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

fn build_specs(requested: &[MatchSpec], unused_names: &[PackageName]) -> Vec<MatchSpec> {
    let mut specs = Vec::with_capacity(requested.len() + unused_names.len());
    specs.extend(requested.iter().cloned());
    for name in unused_names {
        specs.push(MatchSpec::from(name.clone()));
    }
    specs
}

fn run_resolvo(
    repodata: &[RepoData],
    locked_records: &[&RepoDataRecord],
    virtual_packages: &[GenericVirtualPackage],
    specs: &[MatchSpec],
) -> std::result::Result<Vec<RepoDataRecord>, SolveError> {
    let available = repodata.iter().map(|repo| RepoDataIter(repo.iter()));
    let task = SolverTask {
        available_packages: available,
        locked_packages: locked_records.to_vec(),
        pinned_packages: Vec::new(),
        additional_packages: Vec::new(),
        virtual_packages: virtual_packages.to_vec(),
        specs: specs.to_vec(),
        constraints: Vec::new(),
        timeout: None,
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

fn map_gateway_error(err: GatewayError, target: &str) -> PkgError {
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

    const INDEPENDENT: [&str; 6] = [
        "indep-1", "indep-2", "indep-3", "indep-4", "indep-5", "indep-6",
    ];

    fn write_channel(dir: &Path) -> Channel {
        let packages: serde_json::Map<String, serde_json::Value> = [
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
        ]
        .into_iter()
        .chain(INDEPENDENT.map(|name| (name, "1.0.0", vec![])))
        .map(|(name, version, depends)| {
            (
                format!("{name}-{version}-h0_0.conda"),
                json!({
                    "name": name,
                    "version": version,
                    "build": "h0_0",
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

    // `core >=2.0` drops `beta` (against the kept `alpha`) and `gamma` (against the kept `delta`).
    // Each explanation searches 9 candidates: QuickXplain uses 6 and 7 solves, where a linear
    // filter uses 11 each.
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
        let requested =
            [MatchSpec::from_str("core >=2.0", ParseStrictness::Lenient).expect("spec")];
        let gateway = build_gateway(&tmp.path().join("cache")).expect("gateway");
        let out = solve_conda(
            &gateway,
            &CondaSolveInput {
                environment: "default",
                subdir: Subdir::Linux64,
                channels: &[channel],
                r2_channel: None,
                virtual_packages: &[],
                base_records: &base_records,
                requested: &requested,
            },
        )
        .await
        .expect("solve");
        let dropped: Vec<&str> = out.dropped.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(dropped, ["beta", "gamma"]);
        assert_eq!(out.explain_solves, 13);
    }
}
