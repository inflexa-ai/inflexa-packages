use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, LazyLock, Once};

use futures_util::{StreamExt, TryStreamExt};
use rattler_conda_types::{
    GenericVirtualPackage, MatchSpec, PackageName as CondaName, PackageRecord, ParseStrictness,
    RepoDataRecord, Subdir,
};
use rattler_lock::{PackageHashes, PypiDistributionData, PypiPackageData, UrlOrPath, Verbatim};
use tokio::sync::Semaphore;
use url::Url;
use uv_cache::Cache;
use uv_client::{
    AuthIntegration, BaseClientBuilder, ExtraMiddleware, MetadataFormat, OwnedArchive,
    RegistryClient, RegistryClientBuilder,
};
use uv_configuration::{
    BuildKind, BuildOptions, BuildOutput, Constraints, DependencyModifiers, NoBinary, NoBuild,
    NoSources,
};
use uv_distribution::{ArchiveMetadata, DistributionDatabase};
use uv_distribution_filename::DistFilename;
use uv_distribution_types::{
    BuildableSource, BuiltDist, CachedDist, ConfigSettings, DependencyMetadata, Dist,
    ExtraBuildRequires, ExtraBuildVariables, File, Index, IndexCapabilities, IndexLocations,
    IndexMetadata, IndexUrl, InstalledDist, InstalledDistKind, InstalledRegistryDist, Name,
    PackageConfigSettings, RemoteSource, Requirement, RequirementSource, RequiresPython,
    ResolvedDist, SourceDist, StaticMetadata, VerbatimFile,
};
use uv_git::GitResolver;
use uv_normalize::PackageName;
use uv_pep440::{Operator, Version, VersionSpecifier, VersionSpecifiers};
use uv_pep508::{MarkerEnvironment, MarkerEnvironmentBuilder, VerbatimUrl};
use uv_platform_tags::Tags;
use uv_pypi_types::{
    Conflicts, HashAlgorithm, HashDigest, ResolutionMetadata, ResolverMarkerEnvironment,
    VerbatimParsedUrl,
};
use uv_python_interpreter::{Interpreter, PythonEnvironment};
use uv_resolver::{
    DefaultResolverProvider, Exclusions, FlatIndex, InMemoryIndex, Manifest, MetadataResponse,
    Options, PackageVersionsResult, Preference, Preferences, PythonRequirement, ResolveError,
    Resolver, ResolverEnvironment, ResolverOutput, ResolverProvider, VariantsJsonResponse,
    WheelMetadataResult,
};
use uv_resolver_types::MetadataUnavailable;
use uv_static::TarBackend;
use uv_types::{
    AnyErrorBuild, BuildArena, BuildContext, BuildIsolation, BuildStack, HashStrategy,
    InstalledPackagesProvider, ResolvedRequirements, SourceBuildTrait,
};
use uv_workspace::WorkspaceCache;

use crate::error::{PkgError, Result, format_error_chain};
use crate::lockfile::{
    DEFAULT_GLIBC_VERSION, DEFAULT_OSX_VERSION, build_uv_platform_tags, parse_major_minor_version,
    strip_url_credentials,
};
use crate::project::RequestPlace;
use crate::retry::RetryRequests;
use crate::solve::explain::{
    Explanation, Facts, MoveExplanation, Relaxed, RootItem, RootSolver, Settled, explain_conflict,
    settle, unexplained_conflict,
};
use crate::solve::gives_way::GivesWay;
use crate::solve::replaced::CondaChanges;
use crate::solve::result::{
    ConflictRoot, Dropped, Ecosystem, MoveAdvice, Moved, Older, PackageVersion,
    Requirement as SolveRequirement, SolveConflict,
};
use crate::solve::wheels::UsedWheel;
use crate::solve::{CONNECT_TIMEOUT, READ_TIMEOUT};

static INIT_UV_PREVIEW: Once = Once::new();

pub struct PypiSolveInput<'a> {
    pub environment: &'a str,
    pub subdir: Subdir,
    pub python_version: &'a str,
    pub virtual_packages: &'a [GenericVirtualPackage],
    pub indexes: &'a [Url],
    /// The indexes of the base environment. A base package of another index comes only from that
    /// index.
    pub base_indexes: &'a [Url],
    pub conda_records: &'a [RepoDataRecord],
    pub conda_requests: &'a [MatchSpec],
    pub base_conda: &'a [RepoDataRecord],
    pub base_packages: &'a [PypiPackageData],
    /// The version of each one is preferred to the version of the base.
    pub previous_packages: &'a [PypiPackageData],
    /// Python has the same `major.minor` as in the base. The base has a wheel of each of its source
    /// archives, for its own Python only.
    pub has_base_python: bool,
    pub requested: &'a [pep508_rs::Requirement],
    pub cache_dir: &'a Path,
    /// With it, the solve gives the moves, the drops, and the minimal chain of a conflict. Without
    /// it, the packages and the outcome are the same.
    pub conda_changes: Option<&'a CondaChanges<'a>>,
    /// Whether the solve can drop a base package. When it cannot, a request that needs a drop is a
    /// conflict.
    pub may_drop: bool,
    /// As in `SolveRequest`.
    pub for_conda: &'a BTreeSet<RequestPlace>,
    /// As in `SolveRequest`. The index gives no list for another request.
    pub reports_older_of: Option<&'a BTreeSet<RequestPlace>>,
    /// The environment keeps each of them, in a version that the packages of conda permit.
    pub(super) used_wheels: &'a [UsedWheel],
}

pub struct PypiSolveOutput {
    pub packages: Vec<PypiPackageData>,
    /// The packages of `conda_records` that leave the environment, because a wheel replaces them.
    pub replaced: Vec<CondaName>,
    pub dropped: Vec<Dropped>,
    pub moved: Vec<Moved>,
    /// Without their requests.
    pub older: Vec<Older>,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only the tests of the cost read the count of solves"
        )
    )]
    pub solves: usize,
}

const MAX_CONCURRENT_LISTS: usize = 16;

type RootReq = RootItem<PackageName>;

pub(crate) fn conda_changes_require_pypi_resolve(
    base_conda: &[RepoDataRecord],
    solved_conda: &[RepoDataRecord],
    base_pypi: &[PypiPackageData],
) -> bool {
    if base_pypi.is_empty() {
        return false;
    }
    let base_installed = CondaInstalledPackages::from_conda_records(base_conda);
    let solved_installed = CondaInstalledPackages::from_conda_records(solved_conda);
    if base_installed.versions() != solved_installed.versions() {
        return true;
    }
    base_pypi.iter().any(|pkg| {
        PackageName::from_str(pkg.name().as_ref())
            .is_ok_and(|name| solved_installed.contains(&name))
    })
}

pub async fn solve_pypi(input: &PypiSolveInput<'_>) -> Result<PypiSolveOutput> {
    let explains = input.conda_changes.is_some();
    let has_no_wheel = input.base_packages.is_empty() && input.used_wheels.is_empty();
    if has_no_wheel && input.requested.is_empty() {
        return Ok(PypiSolveOutput {
            packages: Vec::new(),
            replaced: Vec::new(),
            dropped: Vec::new(),
            moved: Vec::new(),
            older: Vec::new(),
            solves: 0,
        });
    }

    INIT_UV_PREVIEW.call_once(|| {
        // `uv-preview` panics on resolution if its process-global state is uninitialized.
        // An `Err` here means another caller already finalized global preview state.
        if uv_preview::set(uv_preview::Preview::default()).is_err() {}
    });

    let requested_uv = convert_requested_pypi(input.requested)?;

    let (markers, tags, requires_python, python_req, env) =
        build_target_environment(input.subdir, input.python_version, input.virtual_packages)?;
    let locations = build_index_locations(input.indexes)?;
    let cache = Cache::from_path(input.cache_dir.join("uv"));
    let base_client = BaseClientBuilder::default()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        // Disable ambient credential probing (~/.netrc, UV_CREDENTIALS_DIR, HF_TOKEN, cloud signers).
        .auth_integration(AuthIntegration::NoAuthMiddleware)
        .extra_middleware(ExtraMiddleware(vec![Arc::new(RetryRequests)]));
    let client = RegistryClientBuilder::new(base_client, cache.clone())
        .index_locations(locations.clone())
        .build()
        .map_err(|err| PkgError::Network {
            target: "pypi".to_string(),
            detail: format_error_chain(&err),
        })?;

    let gives_way = GivesWay::new(input, &requested_uv, &markers)?;
    let conda_installed =
        CondaInstalledPackages::from_conda_records(input.conda_records).without(gives_way.names());
    let constraints = Constraints::from_requirements(
        conda_installed
            .requirements()
            .chain(gives_way.constraints())
            .chain(own_index_requirements(input)?),
    );
    let (preferences, dependency_metadata, locked_sdists, base_versions) = extract_base_state(
        input.base_packages,
        input.previous_packages,
        input.has_base_python,
        &conda_installed,
        &env,
    )?;
    require_package_lists(input, &client).await?;
    let requested_names: BTreeSet<&PackageName> =
        requested_uv.iter().map(|req| &req.name).collect();
    let base_sorted: Vec<PackageName> = base_versions.keys().cloned().collect();
    let unused_sorted: Vec<PackageName> = base_sorted
        .iter()
        .filter(|name| !requested_names.contains(name))
        .cloned()
        .collect();

    let locked_sdist_names: HashSet<PackageName> =
        locked_sdists.iter().map(|(name, _)| name.clone()).collect();

    let ctx = NoBuildContext {
        cache,
        git: GitResolver::default(),
        build_arena: BuildArena::default(),
        capabilities: IndexCapabilities::default(),
        dependency_metadata,
        // `NoBuildResolverProvider` enforces `NoBuild::All` on every non-locked-sdist package
        // and blocks every unlocked sdist version before `DistributionDatabase` can build.
        build_options: BuildOptions::new(NoBinary::None, NoBuild::None),
        config_settings: ConfigSettings::default(),
        config_settings_package: PackageConfigSettings::default(),
        sources: NoSources::default(),
        locations,
        workspace_cache: WorkspaceCache::default(),
        extra_build_requires: ExtraBuildRequires::default(),
        extra_build_variables: ExtraBuildVariables::default(),
    };

    let runner = PypiSolveRunner {
        client: &client,
        ctx: &ctx,
        requires_python: &requires_python,
        python_req: &python_req,
        env: &env,
        markers: &markers,
        tags: &tags,
        preferences: &preferences,
        conda_installed,
        constraints,
        no_build_options: BuildOptions::new(NoBinary::None, NoBuild::All),
        allow_sdist_options: BuildOptions::new(NoBinary::None, NoBuild::None),
        locked_sdist_names: Arc::new(locked_sdist_names),
        locked_sdists: Arc::new(locked_sdists),
        flat_index: FlatIndex::default(),
        in_memory: InMemoryIndex::default(),
        hasher: HashStrategy::default(),
        downloads_semaphore: Arc::new(Semaphore::new(16)),
    };

    let used_wheels = input.used_wheels.iter().flat_map(|wheel| {
        let by_name = std::iter::once(VersionSpecifiers::empty());
        by_name.chain(wheel.permitted.iter().cloned()).map(|limit| {
            Requirement::from(uv_pep508::Requirement::<VerbatimParsedUrl> {
                name: wheel.name.clone(),
                extras: Box::new([]),
                version_or_url: Some(uv_pep508::VersionOrUrl::VersionSpecifier(limit)),
                marker: uv_pep508::MarkerTree::TRUE,
                origin: None,
            })
        })
    });
    let used_wheels: Vec<Requirement> = used_wheels.collect();
    let root = PypiRoot {
        runner: &runner,
        requested: &requested_uv,
        base_versions: &base_versions,
        used_wheels: &used_wheels,
        environment: input.environment,
        subdir: input.subdir,
    };
    let facts = Facts::new(&root, requested_uv.len());
    let settle_base = async |base: &[PackageName], unused: &[PackageName]| {
        let settled = settle(&facts, base, unused, None, explains).await?;
        Ok::<_, PkgError>(match settled {
            Settled::Solved { output, moves } => {
                let mut moved = moved_entries(input, &gives_way, &base_versions, &output, moves);
                let packages = convert_resolution(output, input.base_packages)?;
                if explains {
                    moved.extend(gives_way.moves(input, &packages));
                }
                Ok((packages, moved))
            }
            Settled::NoSolution(err) => Err(err),
        })
    };
    let conflict = async |items: &[RootReq]| {
        if !explains {
            return unexplained_conflict(pypi_root(input));
        }
        let conflict = explain_conflict(pypi_root(input), &facts, &[], items, &[], |item| {
            requirement(item, input.requested, &base_versions)
        });
        let err = gives_way.explain(conflict.await, input);
        with_absence(err, input).await
    };

    // Tier 1: pin each base version, else prefer the base versions and report each move.
    let tier1_conflict = match settle_base(&base_sorted, &unused_sorted).await? {
        Ok((packages, moved)) => {
            return Ok(PypiSolveOutput {
                older: older_in(input, &client, &runner.conda_installed, &packages).await?,
                packages,
                replaced: gives_way.conda_names(),
                dropped: Vec::new(),
                moved,
                solves: facts.solves(),
            });
        }
        Err(err) => err,
    };

    if !input.may_drop {
        let mut conflict = SolveConflict::new(pypi_root(input), Vec::new(), String::new());
        let named = PypiRoot::named_in(&tier1_conflict);
        conflict.named = named.iter().map(ToString::to_string).collect();
        return Err(PkgError::Conflict(Box::new(conflict)));
    }

    // Check whether the requested packages alone are satisfiable. If not, report Tier 4 conflict.
    let project = facts.with_project(&[]);
    if facts.fails(&project).await? {
        return Err(conflict(&project).await);
    }

    // Tier 2: the packages that the conflict names give way to the other ones, when these solve.
    let named = PypiRoot::named_in(&tier1_conflict);
    let (named, mut order): (Vec<PackageName>, Vec<PackageName>) = unused_sorted
        .iter()
        .cloned()
        .partition(|name| named.contains(name));
    if !named.is_empty() && !facts.fails(&facts.with_project(&order)).await? {
        order.extend(named);
    } else {
        order.clone_from(&unused_sorted);
    }
    let mut kept_unused = facts.keep_maximal(&[], &order, None).await?.names;
    kept_unused.sort();
    let kept_set: BTreeSet<&PackageName> = kept_unused.iter().collect();
    let root_reqs = facts.with_project(&kept_unused);
    let mut dropped = Vec::new();
    if explains {
        let failed = facts.with_project(&unused_sorted);
        facts
            .solve_unforced(unused_sorted.iter().cloned(), &failed)
            .await?;
        let forcing = facts.forcing(&failed);
        for name in unused_sorted.iter().filter(|name| !kept_set.contains(name)) {
            let explanation = facts
                .explain(&[RootReq::Base(name.clone())], &root_reqs, &forcing)
                .await?;
            dropped.push(Dropped {
                name: name.to_string(),
                version: base_versions[name].to_string(),
                ecosystem: Ecosystem::Pypi,
                environment: input.environment.to_string(),
                platform: input.subdir.to_string(),
                needed_by: needed_by(input, &gives_way, &explanation, &base_versions),
                reason: explanation.derivation.text,
            });
        }
    }

    let final_base: Vec<PackageName> = base_sorted
        .iter()
        .filter(|name| requested_names.contains(name) || kept_set.contains(name))
        .cloned()
        .collect();
    match settle_base(&final_base, &kept_unused).await? {
        Ok((packages, moved)) => Ok(PypiSolveOutput {
            older: older_in(input, &client, &runner.conda_installed, &packages).await?,
            packages,
            replaced: gives_way.conda_names(),
            dropped,
            moved,
            solves: facts.solves(),
        }),
        Err(_) => Err(conflict(&root_reqs).await),
    }
}

/// Each turn of `with_absence` is a complete solve, and it can take away only one package of the base.
const MAX_TURNS_OF_ABSENCE: usize = 16;

/// Say in a conflict of one request of `for_conda` that PyPI has no solution for it. The packages of the
/// environment that exclude the request leave first, and the other ones stay: one of them can give a
/// dependency that has no wheel. When the request can fail because of another one of `for_conda` that PyPI
/// does not have, the result is the conflict of that one.
async fn with_absence(err: PkgError, input: &PypiSolveInput<'_>) -> PkgError {
    let PkgError::Conflict(mut conflict) = err else {
        return err;
    };
    let is_for_conda = |request: &SolveRequirement| {
        input
            .for_conda
            .contains(&RequestPlace::pypi(input.environment, request.name.clone()))
    };
    if let [one] = &conflict.chain[..] {
        // `one` can fail only because it needs another request, and the chain has the first of the two by name.
        // When `one` cannot ask conda, it can also need a dependency that the package of conda brings.
        let is_named = |name: &String| !is_for_conda(one) || conflict.named.contains(name);
        let others = input.requested.iter().filter(|req| {
            let other = SolveRequirement::pypi(req);
            other != *one && is_for_conda(&other) && is_named(&other.name)
        });
        let others: Vec<_> = others.cloned().collect();
        if !others.is_empty() {
            let of_others = PypiSolveInput {
                requested: &others,
                reports_older_of: Some(&BTreeSet::new()),
                ..*input
            };
            match Box::pin(solve_pypi(&of_others)).await {
                Err(PkgError::Conflict(mut of)) if of.absent_with_python.is_some() => {
                    of.root = conflict.root;
                    return PkgError::Conflict(of);
                }
                Ok(_) | Err(PkgError::Conflict(_)) => {}
                Err(err) => return err,
            }
        }
    }
    let request = match &conflict.chain[..] {
        [one] if is_for_conda(one) => {
            let mut requested = input.requested.iter();
            requested.find(|req| SolveRequirement::pypi(req) == *one)
        }
        _ => None,
    };
    let Some(request) = request else {
        return PkgError::Conflict(conflict);
    };
    let mut conda = input.conda_records.to_vec();
    let mut packages = input.base_packages.to_vec();
    for _ in 0..MAX_TURNS_OF_ABSENCE {
        let alone = PypiSolveInput {
            conda_records: &conda,
            base_packages: &packages,
            previous_packages: &[],
            requested: std::slice::from_ref(request),
            conda_changes: None,
            may_drop: false,
            ..*input
        };
        let named = match Box::pin(solve_pypi(&alone)).await {
            Ok(_) => return PkgError::Conflict(conflict),
            Err(PkgError::Conflict(of_alone)) => of_alone.named,
            Err(err) => return err,
        };
        let before = conda.len() + packages.len();
        conda.retain(|record| {
            let names = pypi_names(record);
            !names.iter().any(|name| named.contains(name.as_ref()))
        });
        packages.retain(|package| !named.contains(package.name().as_ref()));
        if conda.len() + packages.len() == before {
            conflict.absent_with_python = Some(input.python_version.to_string());
            break;
        }
    }
    PkgError::Conflict(conflict)
}

/// The version of each package of a resolution.
fn output_versions(output: &ResolverOutput) -> BTreeMap<&PackageName, &Version> {
    output
        .base_dists()
        .map(|(_, annotated)| (&annotated.name, &annotated.version))
        .collect()
}

fn moved_entries(
    input: &PypiSolveInput<'_>,
    gives_way: &GivesWay<'_>,
    base_versions: &BTreeMap<PackageName, Version>,
    output: &ResolverOutput,
    moves: Vec<MoveExplanation<PackageName>>,
) -> Vec<Moved> {
    let solved = output_versions(output);
    moves
        .into_iter()
        .map(|found| {
            let package = |version: &Version| PackageVersion {
                ecosystem: Ecosystem::Pypi,
                name: found.moved.to_string(),
                version: version.to_string(),
            };
            let from = package(&base_versions[&found.moved]);
            // A moved package is a root requirement (by name or of the project), thus each solution
            // holds it.
            let to = solved.get(&found.moved);
            let to = package(to.expect("a moved package is in the solution"));
            let needed_by = needed_by(input, gives_way, &found.explanation, base_versions);
            let advice = MoveAdvice::new(found.pin.map(|(index, version)| {
                let mut pin = input.requested[index].clone();
                pin.version_or_url = Some(pep508_rs::VersionOrUrl::VersionSpecifier(
                    // `version` is the version of a solved package, thus `==<version>` parses.
                    pep440_rs::VersionSpecifiers::from_str(&format!("=={version}"))
                        .expect("an exact pin of a solved version parses"),
                ));
                SolveRequirement::pypi(&pin)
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

/// The minimal set of the solver, then the conda requests that take part in its conflict.
fn needed_by(
    input: &PypiSolveInput<'_>,
    gives_way: &GivesWay<'_>,
    explanation: &Explanation<PackageName>,
    base_versions: &BTreeMap<PackageName, Version>,
) -> Vec<SolveRequirement> {
    let is_request = |item: &RootReq| matches!(item, RootItem::Project(_));
    let has_request = explanation.set.iter().any(is_request);
    let conda = input.conda_changes.into_iter().flat_map(|changes| {
        changes.requests_for(&explanation.derivation.named, gives_way, has_request)
    });
    let set = explanation.set.iter();
    set.map(|item| requirement(item, input.requested, base_versions))
        .chain(conda)
        .collect()
}

fn pypi_root(input: &PypiSolveInput<'_>) -> ConflictRoot {
    ConflictRoot {
        environment: input.environment.to_string(),
        platform: input.subdir.to_string(),
        ecosystem: Ecosystem::Pypi,
        requested: input.requested.iter().map(SolveRequirement::pypi).collect(),
    }
}

fn requirement(
    item: &RootReq,
    requested: &[pep508_rs::Requirement],
    base_versions: &BTreeMap<PackageName, Version>,
) -> SolveRequirement {
    match item {
        RootReq::Project(index) => SolveRequirement::pypi(&requested[*index]),
        RootReq::Base(name) => SolveRequirement::base_lock(name.as_ref()),
        RootReq::Pinned(name) => {
            SolveRequirement::base_pin(name.as_ref(), &base_versions[name].to_string())
        }
    }
}

/// The PyPI solve of one environment and platform over root items.
struct PypiRoot<'a> {
    runner: &'a PypiSolveRunner<'a>,
    requested: &'a [uv_pep508::Requirement<VerbatimParsedUrl>],
    base_versions: &'a BTreeMap<PackageName, Version>,
    used_wheels: &'a [Requirement],
    environment: &'a str,
    subdir: Subdir,
}

impl PypiRoot<'_> {
    /// The requirements of `items`: the project requirements first, then the base packages, as
    /// the order of `items` gives them. A relaxed project requirement keeps its extras and its
    /// marker, and loses only its version constraint.
    fn requirements(&self, items: &[RootReq], relaxed: Option<&Relaxed>) -> Vec<Requirement> {
        let mut project = Vec::new();
        let mut base = Vec::new();
        for item in items {
            match item {
                RootReq::Project(index) => {
                    let mut req = self.requested[*index].clone();
                    if let Some(relaxed) = relaxed.filter(|r| r.index == *index) {
                        req.version_or_url = relaxed.newer_than.as_deref().map(|version| {
                            uv_pep508::VersionOrUrl::VersionSpecifier(newer_than(version))
                        });
                    }
                    project.push(Requirement::from(req));
                }
                RootReq::Base(name) => base.push(base_requirement(name, None)),
                RootReq::Pinned(name) => {
                    base.push(base_requirement(name, Some(&self.base_versions[name])));
                }
            }
        }
        project.extend(base);
        project.extend(self.used_wheels.iter().cloned());
        project
    }
}

impl RootSolver<PackageName> for PypiRoot<'_> {
    type Output = ResolverOutput;
    type Failure = Box<uv_resolver::NoSolutionError>;

    async fn solve(
        &self,
        items: &[RootReq],
        relaxed: Option<&Relaxed>,
    ) -> Result<std::result::Result<ResolverOutput, Self::Failure>> {
        match self
            .runner
            .resolve(&self.requirements(items, relaxed))
            .await
        {
            Ok(output) => Ok(Ok(output)),
            Err(ResolveError::NoSolution(err)) => Ok(Err(err)),
            Err(err) => Err(map_resolve_error(err, self.environment, self.subdir)),
        }
    }

    fn derivation(failure: &Self::Failure) -> String {
        // uv writes the color codes of a terminal into its text.
        anstream::adapter::strip_str(&failure.to_string()).to_string()
    }

    fn named_in(failure: &Self::Failure) -> BTreeSet<PackageName> {
        failure.packages().cloned().collect()
    }

    fn requested(&self, index: usize) -> Option<&PackageName> {
        Some(&self.requested[index].name)
    }

    fn name(name: &PackageName) -> String {
        name.to_string()
    }

    fn base_in(&self, output: &ResolverOutput) -> Vec<RootReq> {
        output_versions(output)
            .into_iter()
            .filter_map(|(name, version)| {
                let base = self.base_versions.get(name)?;
                Some(if base == version {
                    RootReq::Pinned(name.clone())
                } else {
                    RootReq::Base(name.clone())
                })
            })
            .collect()
    }

    fn relaxable(&self, index: usize) -> bool {
        let req = &self.requested[index];
        req.version_or_url.is_some() && !self.base_versions.contains_key(&req.name)
    }

    fn excluding_request(&self, name: &PackageName) -> Option<usize> {
        let base = self.base_versions.get(name)?;
        self.requested.iter().position(|req| {
            &req.name == name
                && matches!(
                    &req.version_or_url,
                    Some(uv_pep508::VersionOrUrl::VersionSpecifier(specifiers))
                        if !specifiers.contains(base)
                )
        })
    }

    fn version_in(&self, output: &ResolverOutput, index: usize) -> Option<String> {
        output_versions(output)
            .get(&self.requested[index].name)
            .map(ToString::to_string)
    }
}

pub(crate) fn depends_on_python(record: &RepoDataRecord) -> bool {
    record
        .package_record
        .depends
        .iter()
        .any(|dep| matches!(dep.split_whitespace().next(), Some("python" | "python_abi")))
}

/// The names of the packages that a conda package requires.
pub(crate) fn required_names(package: &PackageRecord) -> impl Iterator<Item = String> {
    package.depends.iter().filter_map(|depend| {
        let spec = MatchSpec::from_str(depend, ParseStrictness::Lenient).ok()?;
        Some(spec.name.as_exact()?.as_normalized().to_string())
    })
}

/// The PyPI packages of the conda packages of conda-forge and bioconda that give another one than their own name.
static PYPI_NAMES: LazyLock<HashMap<&str, Vec<PackageName>>> = LazyLock::new(|| {
    include_str!("conda_names/names.txt")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut names = line.split(' ');
            let conda = names.next()?;
            // `inflexa-catalog conda-names` writes only normalized names.
            let names = names.map(|name| PackageName::from_str(name).expect("PyPI name"));
            Some((conda, names.collect()))
        })
        .collect()
});

/// The PyPI packages in the metadata of a conda package: of its record, else of the list.
pub(super) fn metadata_names(record: &RepoDataRecord) -> Vec<PackageName> {
    match &record.package_record.purls {
        Some(purls) => purls
            .iter()
            .filter(|purl| purl.package_type() == "pypi")
            .filter_map(|purl| PackageName::from_str(purl.name()).ok())
            .collect(),
        None => PYPI_NAMES
            .get(record.package_record.name.as_normalized())
            .cloned()
            .unwrap_or_default(),
    }
}

/// The conda packages that can give the PyPI package `name`: the one of the same name, and then the ones
/// of the list that give no other project.
pub(crate) fn conda_names(name: &str) -> Vec<String> {
    let gives = |names: &Vec<PackageName>| names.iter().any(|of| of.as_ref() == name);
    let is_own = PYPI_NAMES.get(name).is_none_or(gives);
    let rows = PYPI_NAMES
        .iter()
        .filter(|(conda, names)| **conda != name && names.len() == 1 && gives(names));
    let mut names: Vec<String> = rows.map(|(conda, _)| conda.to_string()).collect();
    names.sort();
    names.splice(0..0, is_own.then(|| name.to_string()));
    names
}

/// The PyPI packages that a conda package gives, the ones of the list before its own name.
pub(crate) fn pypi_names(record: &RepoDataRecord) -> Vec<PackageName> {
    let mut names = metadata_names(record);
    let conda_name = record.package_record.name.as_normalized();
    // PyPI can have one project under two names, and the archive has only one of them: the conda
    // package `cvxpy-base` has the metadata of `cvxpy`.
    if record.package_record.purls.is_none()
        && conda_name != "python"
        && depends_on_python(record)
        && let Ok(own) = PackageName::from_str(conda_name)
        && !names.contains(&own)
    {
        names.push(own);
    }
    names
}

/// The conda package that gives each Python package, and its version. The PyPI solve does not see a
/// conda package whose version is not one of PEP 440. The order of `records` is another one in a
/// solution than in its lock, thus the first name in conda decides between two packages.
pub(crate) fn python_providers(
    records: &[RepoDataRecord],
) -> BTreeMap<PackageName, (&RepoDataRecord, Version)> {
    let mut records: Vec<&RepoDataRecord> = records.iter().collect();
    records.sort_by_key(|record| record.package_record.name.as_normalized());
    let mut providers = BTreeMap::new();
    for record in records {
        let Ok(version) = Version::from_str(&record.package_record.version.to_string()) else {
            continue;
        };
        for name in pypi_names(record) {
            providers.entry(name).or_insert((record, version.clone()));
        }
    }
    providers
}

/// The names of `pypi_names` that have the version of the conda package. An archive with metadata of
/// its own name can also have other packages with versions of their own: `rpy2` 3.6.9 has
/// `rpy2-rinterface` 3.6.7. The channel does not tell these versions.
pub(crate) fn versioned_pypi_names(record: &RepoDataRecord) -> Vec<PackageName> {
    let own = PackageName::from_str(record.package_record.name.as_normalized()).ok();
    match own.filter(|own| metadata_names(record).contains(own)) {
        Some(own) => vec![own],
        None => pypi_names(record),
    }
}

#[derive(Clone, Default)]
struct CondaInstalledPackages {
    by_name: Arc<BTreeMap<PackageName, InstalledDist>>,
}

impl CondaInstalledPackages {
    fn from_conda_records(records: &[RepoDataRecord]) -> Self {
        let installed = python_providers(records)
            .into_iter()
            .map(|(name, (_, version))| {
                let path = PathBuf::from(format!("/conda/{name}-{version}.dist-info"));
                let dist =
                    InstalledDist::from(InstalledDistKind::Registry(InstalledRegistryDist {
                        name: name.clone(),
                        version,
                        path: path.into_boxed_path(),
                        cache_info: None,
                        build_info: None,
                    }));
                (name, dist)
            });
        Self {
            by_name: Arc::new(installed.collect()),
        }
    }

    fn without<'a>(mut self, names: impl Iterator<Item = &'a PackageName>) -> Self {
        let by_name = Arc::make_mut(&mut self.by_name);
        for name in names {
            by_name.remove(name);
        }
        self
    }

    fn contains(&self, name: &PackageName) -> bool {
        self.by_name.contains_key(name)
    }

    fn versions(&self) -> BTreeMap<&PackageName, &Version> {
        self.by_name
            .iter()
            .map(|(name, dist)| (name, dist.version()))
            .collect()
    }

    fn requirements(&self) -> impl Iterator<Item = Requirement> {
        self.by_name.values().filter_map(|dist| {
            let spec =
                VersionSpecifier::from_version(Operator::Equal, dist.version().clone()).ok()?;
            let pep_req = uv_pep508::Requirement::<VerbatimParsedUrl> {
                name: dist.name().clone(),
                extras: Box::new([]),
                version_or_url: Some(uv_pep508::VersionOrUrl::VersionSpecifier(
                    VersionSpecifiers::from(spec),
                )),
                marker: uv_pep508::MarkerTree::TRUE,
                origin: None,
            };
            Some(Requirement::from(pep_req))
        })
    }
}

impl InstalledPackagesProvider for CondaInstalledPackages {
    fn iter(&self) -> impl Iterator<Item = &InstalledDist> {
        self.by_name.values()
    }

    fn get_packages(&self, name: &PackageName) -> Vec<&InstalledDist> {
        self.by_name.get(name).into_iter().collect()
    }
}

struct PypiSolveRunner<'a> {
    client: &'a uv_client::RegistryClient,
    ctx: &'a NoBuildContext,
    requires_python: &'a RequiresPython,
    python_req: &'a PythonRequirement,
    env: &'a ResolverEnvironment,
    markers: &'a MarkerEnvironment,
    tags: &'a Tags,
    preferences: &'a Preferences,
    conda_installed: CondaInstalledPackages,
    constraints: Constraints,
    no_build_options: BuildOptions,
    allow_sdist_options: BuildOptions,
    locked_sdist_names: Arc<HashSet<PackageName>>,
    locked_sdists: Arc<HashSet<(PackageName, Version)>>,
    flat_index: FlatIndex,
    /// Each solve shares these version lists, and the first solve that reads the index of a package
    /// decides which yanked versions its list permits. That solve has the request and the pin of the
    /// package, or its request excludes the base version. Thus each solve has the same candidates, and
    /// `Facts` needs that.
    in_memory: InMemoryIndex,
    hasher: HashStrategy,
    downloads_semaphore: Arc<Semaphore>,
}

impl PypiSolveRunner<'_> {
    async fn resolve(
        &self,
        requirements: &[Requirement],
    ) -> std::result::Result<ResolverOutput, ResolveError> {
        let manifest = Manifest::new(
            requirements.to_vec(),
            self.constraints.clone(),
            DependencyModifiers::default(),
            self.preferences.clone(),
            None,
            BTreeMap::new(),
            Exclusions::default(),
            Vec::new(),
        );
        let options = Options::default();
        let allowed_yanks =
            uv_resolver::AllowedYanks::from_manifest(&manifest, self.env, options.dependency_mode);
        let db_no_build =
            DistributionDatabase::new(self.client, self.ctx, Arc::clone(&self.downloads_semaphore));
        let inner_no_build = DefaultResolverProvider::new(
            db_no_build,
            &self.flat_index,
            Some(self.tags),
            self.requires_python,
            allowed_yanks.clone(),
            &self.hasher,
            options.exclude_newer.clone(),
            self.ctx.locations(),
            &self.no_build_options,
            self.ctx.capabilities(),
            options.minimum_libc_version,
        );
        let db_allow_sdist =
            DistributionDatabase::new(self.client, self.ctx, Arc::clone(&self.downloads_semaphore));
        let inner_allow_sdist = DefaultResolverProvider::new(
            db_allow_sdist,
            &self.flat_index,
            Some(self.tags),
            self.requires_python,
            allowed_yanks,
            &self.hasher,
            options.exclude_newer.clone(),
            self.ctx.locations(),
            &self.allow_sdist_options,
            self.ctx.capabilities(),
            options.minimum_libc_version,
        );
        let provider = NoBuildResolverProvider {
            inner_no_build,
            inner_allow_sdist,
            conda_installed: self.conda_installed.clone(),
            locked_sdist_names: Arc::clone(&self.locked_sdist_names),
            locked_sdists: Arc::clone(&self.locked_sdists),
        };
        let resolver = Resolver::new_custom_io(
            manifest,
            options,
            &self.hasher,
            self.env.clone(),
            self.markers,
            Some(self.tags.clone()),
            self.python_req,
            Conflicts::empty(),
            &self.in_memory,
            self.ctx.git(),
            self.ctx.capabilities(),
            self.ctx.locations(),
            provider,
            self.conda_installed.clone(),
        );
        resolver.resolve().await
    }
}

struct NoBuildResolverProvider<'a> {
    inner_no_build: DefaultResolverProvider<'a, NoBuildContext>,
    inner_allow_sdist: DefaultResolverProvider<'a, NoBuildContext>,
    conda_installed: CondaInstalledPackages,
    locked_sdist_names: Arc<HashSet<PackageName>>,
    locked_sdists: Arc<HashSet<(PackageName, Version)>>,
}

impl ResolverProvider for NoBuildResolverProvider<'_> {
    async fn get_package_versions<'io>(
        &'io self,
        package_name: &'io PackageName,
        index: Option<&'io IndexMetadata>,
    ) -> PackageVersionsResult {
        let provider = if self.locked_sdist_names.contains(package_name) {
            &self.inner_allow_sdist
        } else {
            &self.inner_no_build
        };
        provider.get_package_versions(package_name, index).await
    }

    async fn get_or_build_wheel_metadata<'io>(&'io self, dist: &'io Dist) -> WheelMetadataResult {
        match dist {
            Dist::Built(_) => self.inner_no_build.get_or_build_wheel_metadata(dist).await,
            Dist::Source(sdist) => {
                let allowed = sdist.version().is_some_and(|version| {
                    self.locked_sdists
                        .contains(&(sdist.name().clone(), version.clone()))
                });
                if allowed {
                    self.inner_allow_sdist
                        .get_or_build_wheel_metadata(dist)
                        .await
                } else {
                    // Return non-fatal `Unavailable` rather than fatal `Error` so PubGrub can
                    // backtrack past unlocked sdist versions and let Tier 2 drop conflicting ones.
                    Ok(MetadataResponse::Unavailable(
                        MetadataUnavailable::InconsistentMetadata(Arc::new(
                            uv_distribution::Error::NoBuild,
                        )),
                    ))
                }
            }
        }
    }

    async fn get_wheel_variant_metadata<'io>(
        &'io self,
        wheel: &'io BuiltDist,
    ) -> std::result::Result<
        Option<uv_distribution_types::VariantsJsonContent>,
        uv_distribution::Error,
    > {
        self.inner_no_build.get_wheel_variant_metadata(wheel).await
    }

    async fn get_installed_metadata<'io>(
        &'io self,
        dist: &'io InstalledDist,
    ) -> WheelMetadataResult {
        if self.conda_installed.contains(dist.name()) {
            let metadata = ResolutionMetadata {
                name: dist.name().clone(),
                version: dist.version().clone(),
                requires_dist: Box::new([]),
                requires_python: None,
                provides_extra: Box::new([]),
                dynamic: false,
            };
            return Ok(MetadataResponse::Found(ArchiveMetadata::from_metadata23(
                metadata,
            )));
        }
        self.inner_no_build.get_installed_metadata(dist).await
    }

    async fn fetch_variants_json<'io>(
        &'io self,
        package_name: &'io PackageName,
        file: &'io VerbatimFile,
        index: &'io IndexUrl,
    ) -> std::result::Result<VariantsJsonResponse, uv_client::Error> {
        self.inner_no_build
            .fetch_variants_json(package_name, file, index)
            .await
    }

    fn with_reporter(self, reporter: Arc<dyn uv_distribution::Reporter>) -> Self {
        Self {
            inner_no_build: self.inner_no_build.with_reporter(Arc::clone(&reporter)),
            inner_allow_sdist: self.inner_allow_sdist.with_reporter(reporter),
            conda_installed: self.conda_installed,
            locked_sdist_names: self.locked_sdist_names,
            locked_sdists: self.locked_sdists,
        }
    }
}

pub(crate) fn build_target_environment(
    subdir: Subdir,
    python_version_str: &str,
    virtual_packages: &[GenericVirtualPackage],
) -> Result<(
    MarkerEnvironment,
    Tags,
    RequiresPython,
    PythonRequirement,
    ResolverEnvironment,
)> {
    let py_ver = Version::from_str(python_version_str).map_err(|err| {
        PkgError::Solve(format!(
            "invalid Python version {python_version_str:?} for PyPI solve: {err}"
        ))
    })?;
    let release = py_ver.release();
    let py_major = u8::try_from(release.first().copied().unwrap_or(3)).map_err(|_| {
        PkgError::Solve(format!(
            "Python major version out of range: {python_version_str:?}"
        ))
    })?;
    let py_minor = u8::try_from(release.get(1).copied().unwrap_or(12)).map_err(|_| {
        PkgError::Solve(format!(
            "Python minor version out of range: {python_version_str:?}"
        ))
    })?;
    let py_short = format!("{py_major}.{py_minor}");

    let glibc = extract_virtual_version(virtual_packages, "__glibc", DEFAULT_GLIBC_VERSION);
    let osx = extract_virtual_version(virtual_packages, "__osx", DEFAULT_OSX_VERSION);

    let (_uv_platform, tags) = build_uv_platform_tags(subdir, (py_major, py_minor), glibc, osx)?;

    let (os_name, platform_machine, platform_system, sys_platform) = if subdir == Subdir::Linux64 {
        ("posix", "x86_64", "Linux", "linux")
    } else if subdir == Subdir::LinuxAarch64 {
        ("posix", "aarch64", "Linux", "linux")
    } else if subdir == Subdir::OsxArm64 {
        ("posix", "arm64", "Darwin", "darwin")
    } else if subdir == Subdir::Osx64 {
        ("posix", "x86_64", "Darwin", "darwin")
    } else {
        return Err(PkgError::Usage(format!(
            "unsupported platform {subdir:?} for PyPI resolution"
        )));
    };

    let markers = MarkerEnvironment::try_from(MarkerEnvironmentBuilder {
        implementation_name: "cpython",
        implementation_version: python_version_str,
        os_name,
        platform_machine,
        platform_python_implementation: "CPython",
        platform_release: "5.15.0",
        platform_system,
        platform_version: "",
        python_full_version: python_version_str,
        python_version: &py_short,
        sys_platform,
    })
    .map_err(|err| PkgError::Solve(format!("failed to build PyPI marker environment: {err}")))?;

    let requires_python =
        RequiresPython::greater_than_equal_version(&py_ver.only_release().without_trailing_zeros());
    let python_req = PythonRequirement::from_marker_environment(&markers, requires_python.clone());
    let env = ResolverEnvironment::specific(ResolverMarkerEnvironment::from(markers.clone()));
    Ok((markers, tags, requires_python, python_req, env))
}

fn convert_requested_pypi(
    requested: &[pep508_rs::Requirement],
) -> Result<Vec<uv_pep508::Requirement<VerbatimParsedUrl>>> {
    let mut out = Vec::with_capacity(requested.len());
    for req in requested {
        if matches!(req.version_or_url, Some(pep508_rs::VersionOrUrl::Url(_))) {
            return Err(PkgError::Project(format!(
                "direct URL PyPI requirement {:?} is forbidden",
                req.name
            )));
        }
        let parsed = uv_pep508::Requirement::<VerbatimParsedUrl>::from_str(&req.to_string())
            .map_err(|err| {
                PkgError::Project(format!(
                    "invalid PyPI requirement {:?}: {err}",
                    req.to_string()
                ))
            })?;
        out.push(parsed);
    }
    Ok(out)
}

fn extract_virtual_version(
    virtual_packages: &[GenericVirtualPackage],
    pkg_name: &str,
    default: (u16, u16),
) -> (u16, u16) {
    for vp in virtual_packages {
        if vp.name.as_normalized() == pkg_name
            && let Some(parsed) = parse_major_minor_version(&vp.version.to_string())
        {
            return parsed;
        }
    }
    default
}

fn build_index_locations(indexes: &[Url]) -> Result<IndexLocations> {
    let mut uv_indexes = Vec::with_capacity(indexes.len());
    for (idx, url) in indexes.iter().enumerate() {
        let index_url = index_url(url)?;
        // `IndexLocations::indexes()` queries extra indexes before the default index, so mark
        // only the last entry as default to preserve declared priority order (`indexes[0..n]`).
        if idx + 1 == indexes.len() {
            uv_indexes.push(Index::from_index_url(index_url));
        } else {
            uv_indexes.push(Index::from_extra_index_url(index_url));
        }
    }
    IndexLocations::new(uv_indexes, Vec::new(), Vec::new(), false)
        .map_err(|err| PkgError::Config(format!("invalid PyPI index configuration: {err}")))
}

fn index_url(url: &Url) -> Result<IndexUrl> {
    VerbatimUrl::parse_url(url.as_str())
        .map(IndexUrl::from)
        .map_err(|err| PkgError::Config(format!("invalid PyPI index URL {url:?}: {err}")))
}

/// The index of a base package, when it is not an index of the base environment.
fn own_index<'a>(input: &PypiSolveInput<'_>, pkg: &'a PypiPackageData) -> Option<&'a Url> {
    let index = pkg.as_wheel()?.index_url.as_ref()?;
    (!input.base_indexes.contains(index)).then_some(index)
}

/// Ask each index of the base packages for one of them.
///
/// uv takes a refusal, and also a login page with HTTP 200, for an index that does not have the
/// package. Tier 2 then drops each base package of that index, with exit code 0.
async fn require_package_lists(input: &PypiSolveInput<'_>, client: &RegistryClient) -> Result<()> {
    let mut asked = BTreeSet::new();
    for pkg in input.base_packages {
        let own = own_index(input, pkg);
        if !asked.insert(own) {
            continue;
        }
        let (name, version) = locked_name_and_version(pkg)?;
        let index = own.map(index_url).transpose()?.map(IndexMetadata::from);
        let answer = client
            .simple_detail(
                &name,
                index.as_ref().map(Into::into),
                &IndexCapabilities::default(),
                &Semaphore::new(1),
            )
            .await;
        let cause = match answer {
            Ok(found) => {
                let listed = found.iter().any(|(_, metadata)| match metadata {
                    MetadataFormat::Simple(list) => OwnedArchive::deserialize(list)
                        .iter()
                        .any(|entry| entry.version == version),
                    MetadataFormat::Flat(_) => false,
                });
                if listed {
                    continue;
                }
                String::new()
            }
            Err(err) => format!(": {}", format_error_chain(&err)),
        };
        let urls: Vec<String> = own
            .map_or(input.indexes, std::slice::from_ref)
            .iter()
            .map(|url| strip_url_credentials(url).to_string())
            .collect();
        return Err(PkgError::Network {
            target: "pypi".to_string(),
            detail: format!(
                "{} does not list `{name}` {version} of the base. Probably the network or a proxy \
                 did not give the package list of this index{cause}",
                urls.join(", ")
            ),
        });
    }
    Ok(())
}

/// The requests without a version whose package is older than the newest release of its index. A
/// release counts also without a wheel, when its author did not withdraw it and it permits the Python of
/// the environment.
async fn older_in(
    input: &PypiSolveInput<'_>,
    client: &RegistryClient,
    conda: &CondaInstalledPackages,
    packages: &[PypiPackageData],
) -> Result<Vec<Older>> {
    if input.conda_changes.is_none() {
        return Ok(Vec::new());
    }
    let python = Version::from_str(input.python_version)
        .map_err(|err| PkgError::Solve(format!("invalid Python version: {err}")))?;
    let wheels = packages.iter().map(locked_name_and_version);
    let wheels = wheels.collect::<Result<BTreeMap<_, _>>>()?;
    let of_conda = conda.versions();
    let mut asked = Vec::new();
    for request in convert_requested_pypi(input.requested)? {
        let has_version = match &request.version_or_url {
            Some(uv_pep508::VersionOrUrl::VersionSpecifier(specifiers)) => !specifiers.is_empty(),
            Some(uv_pep508::VersionOrUrl::Url(_)) => true,
            None => false,
        };
        let name = request.name;
        let solved = wheels.get(&name).or_else(|| of_conda.get(&name).copied());
        let is_reported = input.reports_older_of.is_none_or(|places| {
            places.contains(&RequestPlace::pypi(input.environment, name.to_string()))
        });
        if let Some(solved) = solved.filter(|_| is_reported && !has_version) {
            asked.push((name, solved.clone()));
        }
    }
    let newest = futures_util::stream::iter(asked)
        .map(|(name, solved)| {
            let python = &python;
            async move {
                let newest = newest_release(input, client, &name, &solved, python).await?;
                Ok::<_, PkgError>(newest.map(|newest| Older {
                    name: name.to_string(),
                    version: solved.to_string(),
                    newest: newest.to_string(),
                    ecosystem: Ecosystem::Pypi,
                    environment: input.environment.to_string(),
                    platform: input.subdir.to_string(),
                    request: None,
                    searched: false,
                    hint: None,
                    because: None,
                }))
            }
        })
        .buffered(MAX_CONCURRENT_LISTS);
    let older: Vec<Option<Older>> = newest.try_collect().await?;
    Ok(older.into_iter().flatten().collect())
}

/// The newest release of `name` that a request without a version would take before `solved`. None when no
/// index has the package, because only conda gives it, and when the index does not answer.
async fn newest_release(
    input: &PypiSolveInput<'_>,
    client: &RegistryClient,
    name: &PackageName,
    solved: &Version,
    python: &Version,
) -> Result<Option<Version>> {
    let mut base = input.base_packages.iter();
    let of_base = base.find(|package| package.name().as_ref() == name.as_ref());
    let own = of_base.and_then(|package| own_index(input, package));
    let index = own.map(index_url).transpose()?.map(IndexMetadata::from);
    let answer = client
        .simple_detail(
            name,
            index.as_ref().map(Into::into),
            &IndexCapabilities::default(),
            &Semaphore::new(1),
        )
        .await;
    let lists = match answer {
        Ok(lists) => lists,
        // The list is no part of the solution, thus its error does not stop the solve.
        Err(_) => return Ok(None),
    };
    let is_newer = |version: &Version| {
        version.clone().without_local() > solved.clone().without_local()
            && (solved.any_prerelease() || !version.any_prerelease())
    };
    let mut newest = None;
    for (_, list) in lists {
        let MetadataFormat::Simple(list) = list else {
            continue;
        };
        for release in OwnedArchive::deserialize(&list) {
            let is_permitted = |file: &VerbatimFile| {
                let python_of_file = file.requires_python.as_ref();
                file.yanked.as_ref().is_none_or(|of| !of.is_yanked())
                    && python_of_file.is_none_or(|of| of.contains(python))
            };
            if is_newer(&release.version)
                && newest
                    .as_ref()
                    .is_none_or(|newest| release.version > *newest)
                && release.files.all(name).any(|(_, file)| is_permitted(&file))
            {
                newest = Some(release.version);
            }
        }
    }
    Ok(newest)
}

/// A requirement with an index for each base package whose index is not an index of the base
/// environment. As constraints, uv obeys them also for a package that only a dependency names.
fn own_index_requirements(input: &PypiSolveInput<'_>) -> Result<Vec<Requirement>> {
    // uv ignores a constraint with no specifier, and its index with it.
    let any_version = VersionSpecifiers::from(VersionSpecifier::greater_than_equal_version(
        Version::new([0]),
    ));
    let mut requirements = Vec::new();
    for pkg in input.base_packages {
        let Some(index) = own_index(input, pkg) else {
            continue;
        };
        let (name, _) = locked_name_and_version(pkg)?;
        let mut requirement = base_requirement(&name, None);
        requirement.source = RequirementSource::Registry {
            specifier: any_version.clone(),
            index: Some(IndexMetadata::from(index_url(index)?)),
            conflict: None,
        };
        requirements.push(requirement);
    }
    Ok(requirements)
}

type BasePypiState = (
    Preferences,
    DependencyMetadata,
    HashSet<(PackageName, Version)>,
    BTreeMap<PackageName, Version>,
);

pub(super) fn locked_name_and_version(pkg: &PypiPackageData) -> Result<(PackageName, Version)> {
    let name = PackageName::from_str(pkg.name().as_ref()).map_err(|err| {
        PkgError::Lock(format!(
            "invalid PyPI package name {:?} in the lockfile: {err}",
            pkg.name()
        ))
    })?;
    let raw = pkg.as_wheel().map(|dist| dist.version.to_string());
    let version = Version::from_str(raw.as_deref().unwrap_or_default()).map_err(|err| {
        PkgError::Lock(format!(
            "invalid PyPI version {raw:?} for {name} in the lockfile: {err}"
        ))
    })?;
    Ok((name, version))
}

/// The preferences, the locked sdists, and the version of each base package that the conda
/// packages do not give.
fn extract_base_state(
    base_packages: &[PypiPackageData],
    previous_packages: &[PypiPackageData],
    has_base_python: bool,
    conda_installed: &CondaInstalledPackages,
    env: &ResolverEnvironment,
) -> Result<BasePypiState> {
    let mut pref_list = Vec::new();
    let mut static_entries = Vec::new();
    let mut locked_sdists = HashSet::new();
    let mut base_versions = BTreeMap::new();

    let mut previous_names = HashSet::new();
    for pkg in previous_packages {
        let (name, version) = locked_name_and_version(pkg)?;
        if !conda_installed.contains(&name) && previous_names.insert(name.clone()) {
            pref_list.push(Preference::from_locked(name, version, None, Vec::new()));
        }
    }

    for pkg in base_packages {
        let Some(dist) = pkg.as_wheel() else {
            return Err(PkgError::Lock(format!(
                "unsupported PyPI source entry {:?} in base lockfile",
                pkg.location().inner().as_str()
            )));
        };
        let (name, version) = locked_name_and_version(pkg)?;

        if conda_installed.contains(&name) {
            continue;
        }

        if !previous_names.contains(&name) {
            pref_list.push(Preference::from_locked(
                name.clone(),
                version.clone(),
                None,
                Vec::new(),
            ));
        }

        base_versions.insert(name.clone(), version.clone());

        let filename: Cow<'_, str> = match dist.location.inner() {
            UrlOrPath::Url(url) => {
                let verbatim = VerbatimUrl::parse_url(url.as_str()).map_err(|err| {
                    PkgError::Lock(format!(
                        "invalid PyPI URL {:?} for {name}=={version} in base lock: {err}",
                        url.as_str()
                    ))
                })?;
                Cow::Owned(
                    verbatim
                        .raw()
                        .filename()
                        .map_err(|err| {
                            PkgError::Lock(format!(
                                "PyPI entry {:?} for {name}=={version} in base lock has invalid filename: {err}",
                                url.as_str()
                            ))
                        })?
                        .into_owned(),
                )
            }
            UrlOrPath::Path(path) => Cow::Borrowed(path.file_name().ok_or_else(|| {
                PkgError::Lock(format!(
                    "PyPI entry {:?} for {name}=={version} in base lock has no filename",
                    path.as_str()
                ))
            })?),
        };
        let is_sdist = match DistFilename::try_from_filename_with_reason(&filename, &name) {
            Ok(DistFilename::WheelFilename(_)) => false,
            Ok(DistFilename::SourceDistFilename(_)) => true,
            Err(err) => {
                return Err(PkgError::Lock(format!(
                    "invalid PyPI distribution filename {filename:?} for {name}=={version} in base lock: {err}"
                )));
            }
        };
        if is_sdist && has_base_python {
            let mut uv_requires = Vec::with_capacity(dist.requires_dist.len());
            for req in &dist.requires_dist {
                let parsed = uv_pep508::Requirement::<VerbatimParsedUrl>::from_str(
                    &req.to_string(),
                )
                .map_err(|err| {
                    PkgError::Lock(format!(
                        "invalid `requires_dist` entry {req:?} for locked sdist {name}=={version}: {err}"
                    ))
                })?;
                uv_requires.push(parsed);
            }
            let uv_requires_python = dist
                .requires_python
                .as_ref()
                .map(|spec| {
                    VersionSpecifiers::from_str(&spec.to_string()).map_err(|err| {
                        PkgError::Lock(format!(
                            "invalid `requires_python` {spec:?} for locked sdist {name}=={version}: {err}"
                        ))
                    })
                })
                .transpose()?;
            locked_sdists.insert((name.clone(), version.clone()));
            static_entries.push(StaticMetadata {
                name,
                version: Some(version),
                requires_dist: uv_requires.into_boxed_slice(),
                requires_python: uv_requires_python,
                provides_extra: Box::new([]),
            });
        }
    }

    let preferences = Preferences::from_iter(pref_list, env);
    let dependency_metadata = DependencyMetadata::from_entries(static_entries);
    Ok((
        preferences,
        dependency_metadata,
        locked_sdists,
        base_versions,
    ))
}

/// The specifiers of each version newer than `version`, a solved version. PEP 440 refuses `>`
/// with a local version, and `>V` already excludes each local version of `V`, thus the bound
/// drops the local part.
fn newer_than(version: &str) -> VersionSpecifiers {
    let version = Version::from_str(version)
        .expect("a solved version parses")
        .without_local();
    VersionSpecifiers::from(
        VersionSpecifier::from_version(Operator::GreaterThan, version)
            .expect("`>` takes each version without a local part"),
    )
}

/// A base package by name, or pinned to `version`. The pin is `===`, because PEP 440 `==V`
/// also admits each local variant `V+<label>`, and a variant is a move.
fn base_requirement(name: &PackageName, version: Option<&Version>) -> Requirement {
    let version_or_url = version.map(|version| {
        uv_pep508::VersionOrUrl::VersionSpecifier(VersionSpecifiers::from(
            VersionSpecifier::from_version(Operator::ExactEqual, version.clone())
                .expect("`===` takes each version"),
        ))
    });
    Requirement::from(uv_pep508::Requirement::<VerbatimParsedUrl> {
        name: name.clone(),
        extras: Box::new([]),
        version_or_url,
        marker: uv_pep508::MarkerTree::TRUE,
        origin: None,
    })
}

fn convert_resolution(
    output: ResolverOutput,
    base_packages: &[PypiPackageData],
) -> Result<Vec<PypiPackageData>> {
    let mut base_lookup = BTreeMap::new();
    for pkg in base_packages {
        if let Some(dist) = pkg.as_wheel() {
            base_lookup.insert(dist.location.inner().as_str(), dist);
        }
    }

    let mut result = Vec::with_capacity(output.len());
    for (_, annotated) in output.base_dists() {
        if matches!(annotated.dist, ResolvedDist::Installed { .. }) {
            // Conda-provided Python packages are already recorded in the conda lock section.
            continue;
        }
        let (file, index_url) = extract_file_and_index(&annotated.dist)?;
        let raw_url = file
            .location
            .to_url()
            .map_err(|err| PkgError::Solve(format!("invalid resolved PyPI URL: {err}")))?;
        let url = Url::parse(raw_url.without_credentials().as_str())
            .map_err(|err| PkgError::Solve(format!("failed to parse resolved PyPI URL: {err}")))?;

        let name = pep508_rs::PackageName::from_str(annotated.name.as_ref()).map_err(|err| {
            PkgError::Solve(format!(
                "invalid resolved PyPI package name {:?}: {err}",
                annotated.name
            ))
        })?;
        let version =
            pep440_rs::Version::from_str(&annotated.version.to_string()).map_err(|err| {
                PkgError::Solve(format!(
                    "invalid resolved PyPI version {:?}: {err}",
                    annotated.version
                ))
            })?;

        // Extract hashes from the selected `file`, never `annotated.hashes`, because
        // `annotated.hashes` mixes digests across every wheel and sdist of that release.
        let mut hash = extract_hashes(file.hashes.as_slice(), &url)?;
        if hash.as_ref().and_then(PackageHashes::sha256).is_none()
            && let Some(locked) = base_lookup.get(url.as_str())
        {
            hash = locked.hash.clone();
        }
        if hash.as_ref().and_then(PackageHashes::sha256).is_none() {
            return Err(PkgError::Solve(format!(
                "resolved PyPI artifact {:?} is missing a SHA-256 digest",
                url.as_str()
            )));
        }

        let (requires_dist, requires_python) = if let Some(metadata) = annotated.metadata() {
            let mut reqs = Vec::with_capacity(metadata.requires_dist.len());
            for req in &metadata.requires_dist {
                let converted =
                    pep508_rs::Requirement::from_str(&req.to_string()).map_err(|err| {
                        PkgError::Solve(format!(
                            "failed to convert resolved requirement {req:?} for {name}=={version}: {err}"
                        ))
                    })?;
                reqs.push(converted);
            }
            let py = metadata
                .requires_python
                .as_ref()
                .map(|spec| {
                    pep440_rs::VersionSpecifiers::from_str(&spec.to_string()).map_err(|err| {
                        PkgError::Solve(format!(
                            "failed to convert `requires-python` {spec:?} for {name}=={version}: {err}"
                        ))
                    })
                })
                .transpose()?;
            (reqs, py)
        } else {
            (Vec::new(), None)
        };

        result.push(PypiPackageData::from(PypiDistributionData {
            name,
            version,
            location: Verbatim::from(UrlOrPath::Url(url)),
            index_url,
            hash,
            requires_dist,
            requires_python,
        }));
    }

    result.sort_by(|a, b| {
        a.name()
            .as_ref()
            .cmp(b.name().as_ref())
            .then_with(|| a.location().inner().cmp(b.location().inner()))
    });
    Ok(result)
}

fn extract_file_and_index(dist: &ResolvedDist) -> Result<(&File, Option<Url>)> {
    match dist {
        ResolvedDist::Installable { dist, .. } => match dist.as_ref() {
            Dist::Built(BuiltDist::Registry(reg)) => {
                let wheel = reg.best_wheel();
                let index = Url::parse(wheel.index.without_credentials().as_str()).ok();
                Ok((&wheel.file, index))
            }
            Dist::Source(SourceDist::Registry(reg)) => {
                let index = Url::parse(reg.index.without_credentials().as_str()).ok();
                Ok((&reg.file, index))
            }
            Dist::Built(BuiltDist::DirectUrl(_) | BuiltDist::Path(_) | BuiltDist::GitPath(_))
            | Dist::Source(
                SourceDist::DirectUrl(_)
                | SourceDist::Path(_)
                | SourceDist::Directory(_)
                | SourceDist::GitPath(_)
                | SourceDist::GitDirectory(_),
            ) => Err(PkgError::Solve(format!(
                "unsupported non-registry PyPI distribution: {dist}"
            ))),
        },
        ResolvedDist::Installed { dist } => Err(PkgError::Solve(format!(
            "unexpected pre-installed PyPI distribution in resolution: {dist}"
        ))),
    }
}

fn extract_hashes(digests: &[HashDigest], url: &Url) -> Result<Option<PackageHashes>> {
    let mut md5 = None;
    let mut sha256 = None;
    for digest in digests {
        match digest.algorithm() {
            HashAlgorithm::Sha256 => {
                let parsed = rattler_digest::parse_digest_from_hex::<rattler_digest::Sha256>(
                    digest.digest(),
                )
                .ok_or_else(|| {
                    PkgError::Solve(format!(
                        "malformed SHA-256 digest {:?} for PyPI artifact {:?}",
                        digest.digest(),
                        url.as_str()
                    ))
                })?;
                if sha256.is_none() {
                    sha256 = Some(parsed);
                }
            }
            HashAlgorithm::Md5 => {
                let parsed =
                    rattler_digest::parse_digest_from_hex::<rattler_digest::Md5>(digest.digest())
                        .ok_or_else(|| {
                        PkgError::Solve(format!(
                            "malformed MD5 digest {:?} for PyPI artifact {:?}",
                            digest.digest(),
                            url.as_str()
                        ))
                    })?;
                if md5.is_none() {
                    md5 = Some(parsed);
                }
            }
            HashAlgorithm::Sha384 | HashAlgorithm::Sha512 | HashAlgorithm::Blake2b256 => {}
        }
    }
    Ok(PackageHashes::from_hashes(md5, sha256))
}

fn map_resolve_error(err: ResolveError, environment: &str, subdir: Subdir) -> PkgError {
    match err {
        ResolveError::Dependencies(inner, ..) => map_resolve_error(*inner, environment, subdir),
        // uv wraps only metadata errors in `Dependencies`, thus a `NoSolution` reaches this
        // function only through a caller that did not explain it with its requirement set.
        ResolveError::NoSolution(no_sol) => PkgError::Solve(format!(
            "unexplained resolution failure in `{environment}` ({subdir}): {no_sol}"
        )),
        ResolveError::Client(client_err) => PkgError::Network {
            target: "pypi".to_string(),
            detail: format_error_chain(&client_err),
        },
        ResolveError::Distribution(
            ref dist_err @ (uv_distribution::Error::Client(_)
            | uv_distribution::Error::Reqwest(_)
            | uv_distribution::Error::ReqwestMiddlewareError(_)),
        ) => PkgError::Network {
            target: "pypi".to_string(),
            detail: format_error_chain(dist_err),
        },
        ResolveError::Dist(_, _, _, ref dist_err)
            if matches!(
                dist_err.as_ref(),
                uv_distribution::Error::Client(_)
                    | uv_distribution::Error::Reqwest(_)
                    | uv_distribution::Error::ReqwestMiddlewareError(_)
            ) =>
        {
            PkgError::Network {
                target: "pypi".to_string(),
                detail: format_error_chain(dist_err.as_ref()),
            }
        }
        other @ (ResolveError::Distribution(_)
        | ResolveError::ChannelClosed
        | ResolveError::UnregisteredTask(_)
        | ResolveError::ConflictingUrls { .. }
        | ResolveError::ConflictingIndexesForEnvironment { .. }
        | ResolveError::ConflictingIndexes(..)
        | ResolveError::DisallowedUrl { .. }
        | ResolveError::DistributionType(_)
        | ResolveError::Dist(..)
        | ResolveError::InvalidVersion(_)
        | ResolveError::UnhashedPackage(_)
        | ResolveError::ConflictingDistribution(_)
        | ResolveError::PackageUnavailable(_)
        | ResolveError::ConflictMarker(_)
        | ResolveError::MismatchedPackageName { .. }) => {
            PkgError::Solve(format_error_chain(&other))
        }
    }
}

struct NoSourceBuild;

impl SourceBuildTrait for NoSourceBuild {
    async fn metadata(&mut self) -> std::result::Result<Option<PathBuf>, AnyErrorBuild> {
        Err(uv_distribution::Error::NoBuild.into())
    }

    async fn wheel<'a>(&'a self, _: &'a Path) -> std::result::Result<String, AnyErrorBuild> {
        Err(uv_distribution::Error::NoBuild.into())
    }
}

struct NoBuildContext {
    cache: Cache,
    git: GitResolver,
    build_arena: BuildArena<NoSourceBuild>,
    capabilities: IndexCapabilities,
    dependency_metadata: DependencyMetadata,
    build_options: BuildOptions,
    config_settings: ConfigSettings,
    config_settings_package: PackageConfigSettings,
    sources: NoSources,
    locations: IndexLocations,
    workspace_cache: WorkspaceCache,
    extra_build_requires: ExtraBuildRequires,
    extra_build_variables: ExtraBuildVariables,
}

impl BuildContext for NoBuildContext {
    type SourceDistBuilder = NoSourceBuild;

    fn tar_backend(&self) -> TarBackend {
        TarBackend::default()
    }

    async fn interpreter(&self) -> &Interpreter {
        // Every unlocked source distribution is rejected by `NoBuildResolverProvider` before
        // `DistributionDatabase` can enter sdist building, and locked catalog sdists are served
        // from `DependencyMetadata`, so `interpreter()` cannot be called during solve.
        unreachable!("sdist building is disabled during inflexa-pkg solve")
    }

    fn cache(&self) -> &Cache {
        &self.cache
    }

    fn git(&self) -> &GitResolver {
        &self.git
    }

    fn build_arena(&self) -> &BuildArena<Self::SourceDistBuilder> {
        &self.build_arena
    }

    fn capabilities(&self) -> &IndexCapabilities {
        &self.capabilities
    }

    fn dependency_metadata(&self) -> &DependencyMetadata {
        &self.dependency_metadata
    }

    fn build_options(&self) -> &BuildOptions {
        &self.build_options
    }

    fn build_isolation(&self) -> BuildIsolation<'_> {
        BuildIsolation::Isolated
    }

    fn config_settings(&self) -> &ConfigSettings {
        &self.config_settings
    }

    fn config_settings_package(&self) -> &PackageConfigSettings {
        &self.config_settings_package
    }

    fn sources(&self) -> &NoSources {
        &self.sources
    }

    fn locations(&self) -> &IndexLocations {
        &self.locations
    }

    fn workspace_cache(&self) -> &WorkspaceCache {
        &self.workspace_cache
    }

    fn extra_build_requires(&self) -> &ExtraBuildRequires {
        &self.extra_build_requires
    }

    fn extra_build_variables(&self) -> &ExtraBuildVariables {
        &self.extra_build_variables
    }

    #[allow(
        refining_impl_trait,
        reason = "NoBuildContext is private and always returns uv_distribution::Error::NoBuild"
    )]
    async fn resolve<'a>(
        &'a self,
        _: &'a [Requirement],
        _: Option<&'a HashStrategy>,
        _: &'a BuildStack,
    ) -> std::result::Result<ResolvedRequirements, uv_distribution::Error> {
        Err(uv_distribution::Error::NoBuild)
    }

    #[allow(
        refining_impl_trait,
        reason = "NoBuildContext is private and always returns uv_distribution::Error::NoBuild"
    )]
    async fn install<'a>(
        &'a self,
        _: &'a ResolvedRequirements,
        _: &'a PythonEnvironment,
        _: &'a BuildStack,
    ) -> std::result::Result<Vec<CachedDist>, uv_distribution::Error> {
        Err(uv_distribution::Error::NoBuild)
    }

    #[allow(
        refining_impl_trait,
        reason = "NoBuildContext is private and always returns uv_distribution::Error::NoBuild"
    )]
    async fn setup_build<'a>(
        &'a self,
        _: &'a Path,
        _: Option<&'a Path>,
        _: &'a Path,
        _: Option<&'a Path>,
        _: Option<&'a str>,
        _: Option<&'a BuildableSource<'a>>,
        _: &'a NoSources,
        _: BuildKind,
        _: BuildOutput,
        _: BuildStack,
    ) -> std::result::Result<Self::SourceDistBuilder, uv_distribution::Error> {
        Err(uv_distribution::Error::NoBuild)
    }

    #[allow(
        refining_impl_trait,
        reason = "NoBuildContext is private and always returns uv_distribution::Error::NoBuild"
    )]
    async fn direct_build<'a>(
        &'a self,
        _: &'a Path,
        _: Option<&'a Path>,
        _: &'a Path,
        _: NoSources,
        _: BuildKind,
        _: Option<&'a str>,
    ) -> std::result::Result<Option<DistFilename>, uv_distribution::Error> {
        Err(uv_distribution::Error::NoBuild)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::solve::conda::CondaSolveOutput;

    #[test]
    fn newer_than_a_local_version_drops_the_local_part() {
        let specifiers = newer_than("2.5.1+cpu");
        let contains = |version: &str| specifiers.contains(&Version::from_str(version).expect("v"));
        assert!(contains("2.5.2"));
        assert!(!contains("2.5.1"));
        assert!(!contains("2.5.1+cpu"));
        assert!(!contains("2.5.0"));
    }

    /// An index of `(name, version, requires_dist)` wheels.
    async fn serve(wheels: &[(&str, &str, &[&str])]) -> (Url, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut pages: BTreeMap<String, String> = BTreeMap::new();
        let mut files: BTreeMap<&str, Vec<serde_json::Value>> = BTreeMap::new();
        for (index, (name, version, requires)) in wheels.iter().enumerate() {
            let file = format!("{name}-{version}-py3-none-any.whl");
            let requires: String = requires
                .iter()
                .map(|requirement| format!("Requires-Dist: {requirement}\n"))
                .collect();
            pages.insert(
                format!("/files/{file}.metadata"),
                format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n{requires}"),
            );
            files.entry(name).or_default().push(serde_json::json!({
                "filename": file,
                "url": format!("/files/{file}"),
                // uv identifies a wheel by its hash.
                "hashes": { "sha256": format!("{index:064}") },
                "core-metadata": true,
            }));
        }
        for (name, files) in files {
            let page = serde_json::json!({
                "meta": { "api-version": "1.1" }, "name": name, "files": files,
            });
            pages.insert(format!("/simple/{name}/"), page.to_string());
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = vec![0; 8192];
                let read = stream.read(&mut request).await.expect("a request");
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let page = request.split(' ').nth(1).and_then(|path| pages.get(path));
                let (status, body) = page.map_or(("404 Not Found", ""), |page| ("200 OK", page));
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/vnd.pypi.simple.v1+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .await
                    .expect("a response");
            }
        });
        let index = Url::parse(&format!("http://{address}/simple")).expect("index URL");
        (index, server)
    }

    /// The base has `lib` in version 1, eight packages that no request touches, and `users`.
    async fn solve_on_base(users: &[(&str, &str)], explains: bool) -> PypiSolveOutput {
        let others: Vec<String> = (0..8).map(|index| format!("other{index}")).collect();
        let mut wheels: Vec<(&str, &str, &[&str])> = vec![
            ("lib", "1.0", &[]),
            ("lib", "2.0", &[]),
            ("app", "1.0", &["lib>=2"]),
            ("free", "1.0", &["lib>=1"]),
            ("strict", "1.0", &["lib<2"]),
        ];
        wheels.extend(others.iter().map(|name| (name.as_str(), "1.0", &[][..])));
        let (index, server) = serve(&wheels).await;
        let base: Vec<PypiPackageData> = users
            .iter()
            .copied()
            .chain([("lib", "1.0")])
            .chain(others.iter().map(|name| (name.as_str(), "1.0")))
            .map(|(name, version)| {
                let file = format!("{index}/files/{name}-{version}-py3-none-any.whl");
                PypiPackageData::from(PypiDistributionData {
                    name: name.parse().expect("name"),
                    version: version.parse().expect("version"),
                    location: Verbatim::from(UrlOrPath::Url(Url::parse(&file).expect("URL"))),
                    index_url: None,
                    hash: None,
                    requires_dist: Vec::new(),
                    requires_python: None,
                })
            })
            .collect();
        let virtual_packages = [GenericVirtualPackage {
            name: rattler_conda_types::PackageName::new_unchecked("__glibc"),
            version: rattler_conda_types::Version::from_str("2.28").expect("version"),
            build_string: "0".parse().expect("build string"),
        }];
        let cache = tempfile::TempDir::new().expect("tempdir");
        let conda = CondaSolveOutput::unchanged(Vec::new());
        let changes = CondaChanges::new("default", Subdir::Linux64, &[], &[], &base, &conda);
        let solved = solve_pypi(&PypiSolveInput {
            environment: "default",
            subdir: Subdir::Linux64,
            python_version: "3.12.0",
            virtual_packages: &virtual_packages,
            indexes: std::slice::from_ref(&index),
            base_indexes: std::slice::from_ref(&index),
            conda_records: &[],
            conda_requests: &[],
            base_conda: &[],
            base_packages: &base,
            previous_packages: &[],
            has_base_python: true,
            requested: &["app".parse().expect("request")],
            cache_dir: cache.path(),
            conda_changes: explains.then_some(&changes),
            may_drop: true,
            for_conda: &BTreeSet::new(),
            reports_older_of: None,
            used_wheels: &[],
        })
        .await;
        server.abort();
        solved.expect("solve")
    }

    // `app` needs `lib >=2`, and `free` permits it.
    #[tokio::test]
    async fn a_pypi_move_costs_a_known_count_of_solves() {
        let out = solve_on_base(&[("free", "1.0")], true).await;
        assert!(out.dropped.is_empty());
        let moved: Vec<&str> = out.moved.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(moved, ["lib"]);
        // Pass 1 and the set that its failure names, pass 2, the base alone, and the derivation.
        assert_eq!(out.solves, 5);
        assert_eq!(solve_on_base(&[("free", "1.0")], false).await.solves, 3);
    }

    // `strict` permits only `lib <2`, thus Tier 2 drops it.
    #[tokio::test]
    async fn a_pypi_drop_costs_a_known_count_of_solves() {
        let users = [("free", "1.0"), ("strict", "1.0")];
        let out = solve_on_base(&users, true).await;
        let dropped: Vec<&str> = out.dropped.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(dropped, ["strict"]);
        let moved: Vec<&str> = out.moved.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(moved, ["lib"]);
        // Pass 1 and pass 2, each with the set that its failure names, the project alone, the packages
        // that the failure does not name, and the last pass 2. Then the base alone, and the `reason` of
        // `strict` and of `lib`.
        assert_eq!(out.solves, 10);
        assert_eq!(solve_on_base(&users, false).await.solves, 7);
    }

    fn record(name: &str, depends: &[&str], purls: Option<&[&str]>) -> RepoDataRecord {
        let mut record = serde_json::json!({
            "name": name, "version": "1.0", "build": "0", "build_number": 0, "subdir": "noarch",
            "depends": depends, "fn": format!("{name}-1.0-0.conda"),
            "url": format!("https://conda.anaconda.org/conda-forge/noarch/{name}-1.0-0.conda"),
        });
        if let Some(purls) = purls {
            record["purls"] = serde_json::json!(purls);
        }
        serde_json::from_value(record).expect("record")
    }

    fn names(record: &RepoDataRecord) -> Vec<String> {
        pypi_names(record).iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_conda_package_gives_the_names_of_the_list_and_its_own() {
        for (conda, pypi) in [
            ("pytorch", &["torch", "pytorch"][..]),
            ("msgpack-python", &["msgpack", "msgpack-python"]),
            // PyPI has the same project under the two names, and the base has the wheel `cvxpy-base`.
            ("cvxpy-base", &["cvxpy", "cvxpy-base"]),
            (
                "tensorflow-probability",
                &["tfp-nightly", "tensorflow-probability"],
            ),
            // The names of all versions together have `fastjsonschema` for it.
            ("jupyter-sphinx", &["jupyter-sphinx"]),
            ("scanpy", &["scanpy"]),
            ("python", &[]),
        ] {
            let record = record(conda, &["python >=3.12"], None);
            assert_eq!(names(&record), pypi, "{conda}");
        }
        assert!(names(&record("zlib", &["libgcc"], None)).is_empty());
        let in_row = record("python-spake2", &["libgcc"], None);
        assert_eq!(names(&in_row), ["spake2"]);
    }

    #[test]
    fn the_metadata_of_a_record_wins_over_the_list() {
        let other = record("pytorch", &["python"], Some(&["pkg:pypi/other"]));
        assert_eq!(names(&other), ["other"]);
        assert!(names(&record("pytorch", &["python"], Some(&[]))).is_empty());
    }

    #[test]
    fn a_conda_package_that_gives_another_project_is_no_source() {
        for (project, conda) in [
            ("edlib", &["edlib", "python-edlib"][..]),
            ("torch", &["torch", "pytorch"]),
            ("pytorch", &[]),
            ("mappy", &["mappy"]),
            // The conda package `firecloud` has copies of its dependencies.
            ("cffi", &["cffi"]),
        ] {
            assert_eq!(conda_names(project), conda, "{project}");
        }
    }

    #[test]
    fn the_own_name_comes_first_when_it_gives_the_project() {
        assert_eq!(conda_names("docker"), ["docker", "docker-py"]);
        // The conda package `tango` gives `ai2-tango`.
        assert_eq!(conda_names("ai2-tango"), ["ai2-tango", "tango"]);
        assert!(conda_names("tango").is_empty());
    }

    #[test]
    fn the_list_has_the_names_of_the_base() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pixi.lock");
        let lock = crate::lockfile::read_lockfile(&path).expect("pixi.lock");
        let mut compared = 0;
        let mut wrong = BTreeSet::new();
        let mut by_manifest = BTreeSet::new();
        for platform in lock.platforms() {
            let (conda, _) =
                crate::lockfile::extract_env_records(&lock, "default", platform.subdir())
                    .expect("records");
            for mut record in conda {
                let of_lock = names(&record);
                if record.package_record.purls.take().is_none() || of_lock.is_empty() {
                    continue;
                }
                compared += 1;
                let conda_name = record.package_record.name.as_normalized();
                if ["tbb", "tcm"].contains(&conda_name) {
                    let subdir = platform.subdir();
                    by_manifest.insert(format!("{subdir} {conda_name}: {}", of_lock.join(" ")));
                }
                let own = PackageName::from_str(conda_name).map(|name| name.to_string());
                let of_list = names(&record);
                let is_missing = of_lock.iter().any(|name| !of_list.contains(name));
                let is_too_much = of_list
                    .iter()
                    .any(|name| !of_lock.contains(name) && Ok(name) != own.as_ref());
                if is_missing || is_too_much {
                    wrong.insert(record.package_record.name.as_normalized().to_string());
                }
            }
        }
        assert!(compared > 100, "only {compared} packages have PyPI names");
        // The source of the list has not read the one archive of `nbconvert-core` in the channel. It
        // knows no name for `tbb` and `tcm`, which have no Python metadata: `pixi.toml` gives them.
        let expected = BTreeSet::from(["nbconvert-core", "tbb", "tcm"].map(String::from));
        assert_eq!(
            wrong, expected,
            "run `inflexa-catalog conda-names`, and remove a package from `expected` when it has a row now"
        );
        let expected = [
            "linux-64 tbb: tbb",
            "linux-64 tcm: tcmlib",
            "linux-aarch64 tbb: tbb",
            "linux-aarch64 tcm: tcmlib",
        ];
        assert_eq!(by_manifest, BTreeSet::from(expected.map(String::from)));
    }
}
