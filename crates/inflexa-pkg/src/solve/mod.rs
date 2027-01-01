mod conda;
mod explain;
#[cfg(test)]
mod explain_random;
mod gives_way;
mod hint;
mod host;
mod older;
mod openblas;
mod pypi;
mod replaced;
mod result;
mod wheels;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rattler_conda_types::{
    BuildNumberSpec, Channel, GenericVirtualPackage, MatchSpec, OrdOperator, PackageName,
    RepoDataRecord, Subdir, Version,
};
use rattler_lock::{
    Channel as LockChannel, CondaPackageData, LockFile, LockFileBuilder, PlatformData, PypiIndexes,
    PypiPackageData,
};
use rattler_repodata_gateway::Gateway;
use serde::Deserialize;
use serde::de::value::{Error as SerdeValueError, StrDeserializer};
use tempfile::TempDir;
use url::Url;

use crate::config::{
    ChannelConfig, DEFAULT_PYPI_INDEX, R_BASE, is_forbidden_tools_r_package, is_r_itself,
    is_supported_platform,
};
use crate::error::{PkgError, Result, write_atomic};
pub(crate) use crate::lockfile::strip_url_credentials;
use crate::lockfile::without_credentials;
pub use crate::lockfile::{MAX_LOCK_BYTES, read_lockfile};
use crate::lockfile::{extract_env_records, normalize_lexical_path};
use crate::project::{ProjectManifest, RequestPlace};
use crate::solve::conda::{
    CondaSolveInput, CondaSolveOutput, holders, pinned, requested_releases, solve_conda, virtual_r,
};
pub(crate) use crate::solve::conda::{build_gateway, conda_root, map_gateway_error};
pub(crate) use crate::solve::hint::{conda_request_hint, gives_package};
pub(crate) use crate::solve::host::{HostSolveInput, HostSolver, with_libraries};
use crate::solve::openblas::check_openblas;
use crate::solve::pypi::{
    PypiSolveInput, PypiSolveOutput, conda_changes_require_pypi_resolve, solve_pypi,
};
pub(crate) use crate::solve::pypi::{
    build_target_environment, conda_names, depends_on_python, pypi_names, python_providers,
    required_names,
};
use crate::solve::replaced::CondaChanges;
pub use crate::solve::result::{
    ConflictRoot, Dropped, Ecosystem, KeptWheel, Moved, Older, Requirement, RequirementSource,
    SolveConflict, SolveResult, SolveSummary, Solver, Suggestion,
};
pub(crate) use crate::solve::result::{nullable, section};
use crate::solve::wheels::{Before, Comparison, Packages, UsedWheel, Wheels, WithWheels};
/// Each search has at most three trials of its environment. On the catalog, a trial of `default` takes
/// 2 s, and one of `tools` can search minutes for the packages to drop. A `project.toml` has no limit
/// for its requests.
pub const MAX_SEARCHES_FOR_NEWER: usize = 10;
/// A conda solve of the catalog takes 0.1 s to 0.5 s.
pub const MAX_SOLVES_FOR_HOLDERS: usize = 40;
/// The conda solves of a second solution with the wheels of the environment. `plan` and `lock` solve apart,
/// and a count gives the two one result on each machine. Of 60 random packages of conda-forge, one took 151
/// solves, and each other one a maximum of 5.
const MAX_SOLVES_WITH_WHEELS: usize = 20;
/// Only a safety net for the complete second solution, with its requests to PyPI: no count stops one solve of
/// the solver. `plan` and `lock` can differ when it ends one of them.
const MAX_TIME_WITH_WHEELS: Duration = Duration::from_secs(60);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct SolveRequest {
    pub base_lock_path: PathBuf,
    pub output_lock_path: PathBuf,
    pub envs_dir: PathBuf,
    pub config: ChannelConfig,
    pub manifest: ProjectManifest,
    pub platforms: Option<Vec<Subdir>>,
    pub cache_dir: Option<PathBuf>,
    pub installed: InstalledProject,
    /// The most solves that find who holds a replaced package down. `0` for a caller that does not
    /// report the moves.
    pub solves_for_holders: usize,
    /// The requests whose older version the result reports. `None` for each request.
    pub reports_older_of: Option<BTreeSet<RequestPlace>>,
    /// The most requests that get a search for a newer version. `0` when the caller does more than this
    /// solve, because a search proves its result only for one solve.
    pub searches_for_newer: usize,
    /// The PyPI requests that the caller gives to conda when PyPI cannot give them. The conflict of one
    /// of them says so, and it has no hint for the conda package of the same name.
    pub for_conda: BTreeSet<RequestPlace>,
}

/// What earlier installs put into the project. Empty for a solve from the base alone.
#[derive(Debug, Clone, Default)]
pub struct InstalledProject {
    /// The packages that the project built, with their place in `custom-pkgs/default/` as their
    /// URL. This channel comes before each other channel of `default` and of the named
    /// environments, and the lock of a named environment has the place in its own folder.
    pub private_channel: Option<Channel>,
    /// The packages of `default` that the project built and that no request replaces. No channel
    /// gives one of them in the same version or in an older one.
    pub kept: BTreeMap<PackageName, Version>,
    /// The rule of `kept` does not hold: `plan` finds the packages that a request could replace.
    pub are_replaceable: bool,
    pub environments: Vec<InstalledEnv>,
    /// The requests of the active generation that no removal names.
    pub requests: BTreeSet<RequestPlace>,
}

/// The solver prefers each version of these packages to the version of the base.
#[derive(Debug, Clone)]
pub struct InstalledEnv {
    pub environment: String,
    pub platform: Subdir,
    pub conda: Vec<RepoDataRecord>,
    pub pypi: Vec<PypiPackageData>,
    /// Candidates without a preference: archives of the project that a removal lets go of, in the version
    /// of the base, and the ones of bioconda for a requested package.
    pub released: Vec<RepoDataRecord>,
}

impl InstalledProject {
    fn env(&self, environment: &str, platform: Subdir) -> Option<&InstalledEnv> {
        self.environments
            .iter()
            .find(|env| env.environment == environment && env.platform == platform)
    }
}

fn own_archive_url(url: &Url, environment: &str) -> Url {
    let name = url.path_segments().and_then(|mut path| path.next_back());
    name.and_then(|name| url.join(&format!("../{environment}/{name}")).ok())
        .unwrap_or_else(|| url.clone())
}

struct TargetPlatform {
    data: PlatformData,
    virtual_packages: Vec<GenericVirtualPackage>,
}

struct SolvedPlatformPackages {
    conda: Vec<RepoDataRecord>,
    pypi: Vec<PypiPackageData>,
}

impl SolvedPlatformPackages {
    fn as_packages(&self) -> Packages<'_> {
        Packages {
            conda: &self.conda,
            pypi: &self.pypi,
        }
    }
}

/// The packages of an environment on each platform, by the name of the platform.
type SolvedEnv = BTreeMap<String, SolvedPlatformPackages>;
/// The R of a `default` on each platform that has one.
type ROfDefault = BTreeMap<String, GenericVirtualPackage>;

fn r_of(default: &SolvedEnv) -> ROfDefault {
    let solved = default.iter();
    solved
        .filter_map(|(platform, of)| Some((platform.clone(), virtual_r(&of.conda)?)))
        .collect()
}

/// One environment on one platform.
struct EnvInput<'a> {
    name: &'a str,
    target: &'a TargetPlatform,
    before: Before<'a>,
    base_indexes: &'a [Url],
    requested_conda: &'a [MatchSpec],
    requested_pypi: &'a [pep508_rs::Requirement],
    explains: bool,
}

/// What a solve does to the base.
#[derive(Default)]
struct Changes {
    dropped: Vec<Dropped>,
    moved: Vec<Moved>,
    older: Vec<Older>,
}

pub async fn solve_project(request: SolveRequest) -> Result<SolveSummary> {
    validate_named_env_output_paths(
        &request.output_lock_path,
        &request.envs_dir,
        &request.manifest,
    )?;

    let base_lock = read_lockfile(&request.base_lock_path)?;

    let target_platforms = resolve_target_platforms(&base_lock, request.platforms.as_deref())?;

    let temp_cache;
    let cache_dir: &Path = match request.cache_dir.as_deref() {
        Some(dir) => dir,
        None => {
            temp_cache = TempDir::new().map_err(|source| PkgError::Io {
                path: "<temp-cache>".to_string(),
                source,
            })?;
            temp_cache.path()
        }
    };

    let gateway = build_gateway(cache_dir)?;

    let mut changes = Changes::default();

    let mut solver = ProjectSolver {
        gateway: &gateway,
        base_lock: &base_lock,
        targets: &target_platforms,
        config: &request.config,
        manifest: &request.manifest,
        cache_dir,
        installed: &request.installed,
        solves_for_holders: Cell::new(request.solves_for_holders),
        for_conda: &request.for_conda,
        reports_older_of: request.reports_older_of.as_ref(),
        r_of_tools: None,
    };
    let default_solved = solver
        .env_or_hint(
            "default",
            &request.manifest.default_conda,
            &request.manifest.default_pypi,
            &mut changes,
        )
        .await?;
    let r_of_default = r_of(&default_solved);

    let include_tools =
        base_lock.environment("tools").is_some() || !request.manifest.tools_conda.is_empty();
    let tools_solved = if include_tools {
        solver
            .tools(
                &r_of_default,
                &request.manifest.tools_conda,
                true,
                Some(&mut changes),
            )
            .await?
    } else {
        BTreeMap::new()
    };
    solver.r_of_tools = Some(r_of_default);

    // Solve all Tier 3 named environments in memory before writing any lockfile to disk.
    let mut rendered_named_locks: BTreeMap<String, (PathBuf, String)> = BTreeMap::new();
    for (env_name, env_manifest) in &request.manifest.envs {
        let named_solved = solver
            .env_or_hint(
                env_name,
                &env_manifest.conda,
                &env_manifest.pypi,
                &mut changes,
            )
            .await?;

        let lock = render_lockfile(
            &target_platforms,
            &[(env_name.as_str(), &named_solved, true)],
            &request.config,
        )?;
        let path = request.envs_dir.join(format!("{env_name}.lock"));
        rendered_named_locks.insert(env_name.clone(), (path, lock));
    }

    let mut primary_envs: Vec<(&str, &SolvedEnv, bool)> = vec![("default", &default_solved, true)];
    if include_tools {
        primary_envs.push(("tools", &tools_solved, false));
    }
    let primary_rendered = render_lockfile(&target_platforms, &primary_envs, &request.config)?;

    let mut older = changes.older;
    if let Some(places) = &request.reports_older_of {
        older.retain(|of| of.because.is_some() || places.contains(&of.place()));
    }
    solver
        .search_newer(&mut older, request.searches_for_newer, &changes.dropped)
        .await;

    write_atomic(&request.output_lock_path, &primary_rendered)?;
    let mut envs = BTreeMap::new();
    for (env_name, (path, content)) in rendered_named_locks {
        write_atomic(&path, &content)?;
        envs.insert(env_name, path.display().to_string());
    }

    Ok(SolveSummary {
        lock: request.output_lock_path.display().to_string(),
        platforms: target_platforms
            .iter()
            .map(|target| target.data.subdir.to_string())
            .collect(),
        envs,
        dropped: changes.dropped,
        moved: changes.moved,
        older,
    })
}

/// Solves an environment of a project with the inputs that each environment shares.
struct ProjectSolver<'a> {
    gateway: &'a rattler_repodata_gateway::Gateway,
    base_lock: &'a LockFile,
    targets: &'a [TargetPlatform],
    config: &'a ChannelConfig,
    manifest: &'a ProjectManifest,
    cache_dir: &'a Path,
    installed: &'a InstalledProject,
    /// The solves that `holders` can still do.
    solves_for_holders: Cell<usize>,
    for_conda: &'a BTreeSet<RequestPlace>,
    reports_older_of: Option<&'a BTreeSet<RequestPlace>>,
    /// The R of `default` with which `tools` solved. None until then.
    r_of_tools: Option<ROfDefault>,
}

impl ProjectSolver<'_> {
    /// `env`, with a hint in its conflict.
    async fn env_or_hint(
        &self,
        env_name: &str,
        requested_conda: &[rattler_conda_types::MatchSpec],
        requested_pypi: &[pep508_rs::Requirement],
        changes: &mut Changes,
    ) -> Result<SolvedEnv> {
        match self
            .env(
                env_name,
                requested_conda,
                requested_pypi,
                true,
                Some(changes),
            )
            .await
        {
            Ok(solved) => Ok(solved),
            Err(err) => Err(self
                .with_hint(err, env_name, requested_conda, requested_pypi)
                .await),
        }
    }

    /// Solves `default` or a named environment, which starts from `default` of the base. Without
    /// `changes`, the solve explains nothing, and its packages are the ones of the first solution.
    /// Without `may_drop`, a request that needs the drop of a base package is a conflict.
    async fn env(
        &self,
        env_name: &str,
        requested_conda: &[rattler_conda_types::MatchSpec],
        requested_pypi: &[pep508_rs::Requirement],
        may_drop: bool,
        mut changes: Option<&mut Changes>,
    ) -> Result<SolvedEnv> {
        let mut solved = BTreeMap::new();
        let base_indexes = base_indexes(self.base_lock);
        for target in self.targets {
            let (base_conda, base_pypi) =
                extract_env_records(self.base_lock, "default", target.data.subdir)?;
            let of = EnvInput {
                name: env_name,
                target,
                before: Before {
                    base_conda: &base_conda,
                    base_pypi: &base_pypi,
                    installed: self.installed.env(env_name, target.data.subdir),
                },
                base_indexes: &base_indexes,
                requested_conda,
                requested_pypi,
                explains: changes.is_some(),
            };
            let (packages, of_target) = self.env_on_platform(&of, may_drop).await?;
            if let Some(changes) = &mut changes {
                changes.dropped.extend(of_target.dropped);
                changes.moved.extend(of_target.moved);
                changes.older.extend(of_target.older);
            }
            solved.insert(target.data.name.as_str().to_string(), packages);
        }
        Ok(solved)
    }

    /// The first solution knows no wheel. The second one has the wheels that can stay, and it is the result
    /// only when it is not worse. Thus a solve without an explanation, which counts only for its outcome
    /// and for the version of a request, needs no second one.
    async fn env_on_platform(
        &self,
        of: &EnvInput<'_>,
        may_drop: bool,
    ) -> Result<(SolvedPlatformPackages, Changes)> {
        let input = self.conda_input(of, may_drop);
        let conda_out = solve_conda(self.gateway, &input).await?;
        let first = self.with_pypi(of, &input, conda_out, &[]).await?;
        if !of.explains {
            return Ok(first);
        }
        let second = tokio::time::timeout(MAX_TIME_WITH_WHEELS, self.env_with_wheels(of, &first.0));
        match second.await {
            Ok(Ok(Some(second))) => Ok(second),
            // The environment has its solution, thus no error of the second solve counts.
            Ok(Ok(None) | Err(_)) | Err(_) => Ok(first),
        }
    }

    /// The solution with the wheels of the environment. `None` when no wheel can stay, when one of them cannot
    /// serve in this solution, or when it is worse than `first`.
    async fn env_with_wheels(
        &self,
        of: &EnvInput<'_>,
        first: &SolvedPlatformPackages,
    ) -> Result<Option<(SolvedPlatformPackages, Changes)>> {
        let wheels = Wheels::new(of.before, &first.conda, of.requested_conda)?;
        if wheels.is_empty() {
            return Ok(None);
        }
        let releases = requested_releases(of.requested_conda, &first.conda);
        let input = CondaSolveInput {
            not_lower: Some(&releases),
            with_wheels: Some(WithWheels {
                wheels: &wheels,
                max_solves: MAX_SOLVES_WITH_WHEELS,
                until: Instant::now() + MAX_TIME_WITH_WHEELS,
            }),
            ..self.conda_input(of, false)
        };
        let mut conda_out = solve_conda(self.gateway, &input).await?;
        let Some(used) = wheels.used_in(&mut conda_out.records) else {
            return Ok(None);
        };
        let (packages, mut changes) = self.with_pypi(of, &input, conda_out, &used).await?;
        let comparison = Comparison::new(
            of.before,
            (of.requested_conda, of.requested_pypi),
            first.as_packages(),
            packages.as_packages(),
            &wheels,
        )?;
        let older = comparison.older(of.name, of.target.data.subdir);
        changes.older.extend(older);
        Ok(comparison.is_not_worse().then_some((packages, changes)))
    }

    fn conda_input<'b>(&'b self, of: &EnvInput<'b>, may_drop: bool) -> CondaSolveInput<'b> {
        let installed = of.before.installed;
        CondaSolveInput {
            environment: of.name,
            subdir: of.target.data.subdir,
            channels: &self.config.default.conda_channels,
            r2_channel: self.config.default.r2_channel.as_ref(),
            private_channel: self.installed.private_channel.as_ref(),
            kept: (of.name == "default").then_some(&self.installed.kept),
            are_replaceable: self.installed.are_replaceable,
            virtual_packages: &of.target.virtual_packages,
            r_of_default: None,
            refuses_r_packages: false,
            not_lower: None,
            base_records: of.before.base_conda,
            previous_records: installed.map_or(&[], |env| &env.conda),
            released_records: installed.map_or(&[], |env| &env.released),
            requested: of.requested_conda,
            explains: of.explains,
            with_wheels: None,
            may_drop,
        }
    }

    /// The packages of `conda_out`, which is the solution of `conda_input`, with the ones of PyPI.
    async fn with_pypi(
        &self,
        of: &EnvInput<'_>,
        conda_input: &CondaSolveInput<'_>,
        mut conda_out: CondaSolveOutput,
        used_wheels: &[UsedWheel],
    ) -> Result<(SolvedPlatformPackages, Changes)> {
        let Before {
            base_conda,
            base_pypi,
            installed,
        } = of.before;
        let subdir = of.target.data.subdir;
        check_openblas(
            of.name,
            subdir,
            of.requested_conda,
            base_conda,
            &conda_out.records,
        )?;
        if let Some(private) = conda_input.private_channel {
            let own = private.base_url.to_string();
            for record in &mut conda_out.records {
                if record.channel.as_ref() == Some(&own) {
                    // The index of the private channel is a temporary folder.
                    record.channel = None;
                    record.url = own_archive_url(&record.url, of.name);
                }
            }
        }

        let conda_changes = if of.explains {
            let changes = CondaChanges::new(
                of.name,
                subdir,
                of.requested_conda,
                base_conda,
                base_pypi,
                &conda_out,
            );
            let held_down = changes.held_down();
            let left = &self.solves_for_holders;
            let (holders, error) = holders(self.gateway, conda_input, &held_down, left).await;
            Some(changes.with_holders(held_down, holders, error))
        } else {
            None
        };

        let base_python = find_python_version(base_conda);
        let solved_python = find_python_version(&conda_out.records);
        let pypi_out = if of.requested_pypi.is_empty()
            && used_wheels.is_empty()
            && base_python == solved_python
            && !conda_changes_require_pypi_resolve(base_conda, &conda_out.records, base_pypi)
        {
            PypiSolveOutput {
                packages: base_pypi.to_vec(),
                replaced: Vec::new(),
                dropped: Vec::new(),
                moved: Vec::new(),
                older: Vec::new(),
                solves: 0,
            }
        } else {
            let py_ver = solved_python
                .or(base_python)
                .unwrap_or_else(|| "3.12.0".to_string());
            solve_pypi(&PypiSolveInput {
                environment: of.name,
                subdir,
                python_version: &py_ver,
                virtual_packages: &of.target.virtual_packages,
                indexes: &self.config.default.pypi_indexes,
                base_indexes: of.base_indexes,
                conda_records: &conda_out.records,
                conda_requests: of.requested_conda,
                base_conda,
                base_packages: base_pypi,
                previous_packages: installed.map_or(&[], |env| &env.pypi),
                has_base_python: python_minor(&conda_out.records)
                    .is_none_or(|minor| Some(minor) == python_minor(base_conda)),
                requested: of.requested_pypi,
                cache_dir: self.cache_dir,
                conda_changes: conda_changes.as_ref(),
                may_drop: conda_input.may_drop,
                for_conda: self.for_conda,
                reports_older_of: self.reports_older_of,
                used_wheels,
            })
            .await?
        };
        let replaced = conda_changes
            .as_ref()
            .map(|changes| changes.moves(&pypi_out.packages))
            .unwrap_or_default();
        let is_replaced = |name: &str| {
            let mut names = pypi_out.replaced.iter();
            names.any(|of| of.as_normalized() == name)
        };
        // The move to the wheel names the version of the base too.
        conda_out.moved.retain(|moved| !is_replaced(&moved.name));
        conda_out
            .records
            .retain(|record| !is_replaced(record.package_record.name.as_normalized()));
        let changes = Changes {
            dropped: [conda_out.dropped, pypi_out.dropped].concat(),
            moved: [conda_out.moved, replaced, pypi_out.moved].concat(),
            older: [conda_out.older, pypi_out.older].concat(),
        };
        let packages = SolvedPlatformPackages {
            conda: conda_out.records,
            pypi: pypi_out.packages,
        };
        Ok((packages, changes))
    }

    /// `env` with other requests than the project, without an explanation. The R of `default` is an
    /// input of `tools`, thus `tools` must have a solution with the R of the trial.
    async fn trial(
        &self,
        env_name: &str,
        requested_conda: &[rattler_conda_types::MatchSpec],
        requested_pypi: &[pep508_rs::Requirement],
        may_drop: bool,
    ) -> Result<SolvedEnv> {
        let solved = self
            .env(env_name, requested_conda, requested_pypi, may_drop, None)
            .await?;
        if env_name == "default" {
            let r = r_of(&solved);
            if self.r_of_tools.as_ref() != Some(&r) {
                // Before `tools` is solved, a drop there is one of the project and not of the trial.
                let may_drop = may_drop || self.r_of_tools.is_none();
                self.tools(&r, &self.manifest.tools_conda, may_drop, None)
                    .await?;
            }
        }
        Ok(solved)
    }

    /// Solves `tools`. A tool starts the R of `default`, because `/opt/env/bin` is first on `PATH`.
    async fn tools(
        &self,
        r_of_default: &ROfDefault,
        requested: &[rattler_conda_types::MatchSpec],
        may_drop: bool,
        mut changes: Option<&mut Changes>,
    ) -> Result<SolvedEnv> {
        let mut solved = BTreeMap::new();
        for target in self.targets {
            let (base_conda, base_pypi) =
                extract_env_records(self.base_lock, "tools", target.data.subdir)?;
            if !base_pypi.is_empty() {
                let names: Vec<&str> = base_pypi.iter().map(|pkg| pkg.name().as_ref()).collect();
                return Err(PkgError::Lock(format!(
                    "environment `tools` ({}) must not contain PyPI packages in base lockfile: {}",
                    target.data.subdir,
                    names.join(", ")
                )));
            }
            let r = r_of_default.get(target.data.name.as_str());
            let previous = self.installed.env("tools", target.data.subdir);
            let input = CondaSolveInput {
                environment: "tools",
                subdir: target.data.subdir,
                channels: &self.config.tools.conda_channels,
                r2_channel: None,
                private_channel: None,
                kept: None,
                are_replaceable: false,
                virtual_packages: &target.virtual_packages,
                r_of_default: r,
                refuses_r_packages: false,
                not_lower: None,
                base_records: &base_conda,
                previous_records: previous.map_or(&[], |env| &env.conda),
                released_records: previous.map_or(&[], |env| &env.released),
                requested,
                explains: changes.is_some(),
                with_wheels: None,
                may_drop,
            };
            let conda_out = solve_tools(self.gateway, &input)
                .await
                .and_then(|out| validate_tools_records(&out.records, &input).map(|()| out))
                .map_err(|err| with_r_of_default(err, r))?;
            if let Some(changes) = &mut changes {
                changes.dropped.extend(conda_out.dropped);
                changes.moved.extend(conda_out.moved);
                changes.older.extend(conda_out.older);
            }

            solved.insert(
                target.data.name.as_str().to_string(),
                SolvedPlatformPackages {
                    conda: conda_out.records,
                    pypi: Vec::new(),
                },
            );
        }
        Ok(solved)
    }
}

/// The solver permits an old version of a tool when the newest one cannot use the R of `default`. A
/// person does not get this old version: the solution without that R shows the newer one, and it is
/// the result, or its conflict.
pub(crate) async fn solve_tools(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
) -> Result<CondaSolveOutput> {
    if input.r_of_default.is_none() {
        return solve_conda(gateway, input).await;
    }
    let with_r = CondaSolveInput {
        refuses_r_packages: true,
        ..*input
    };
    // The comparison permits drops also in a trial, because the real run compares with them.
    let without_r = CondaSolveInput {
        r_of_default: None,
        explains: false,
        may_drop: true,
        ..*input
    };
    let keeps_base = CondaSolveInput {
        may_drop: false,
        ..with_r
    };
    let mut other = None;
    let mut may_drop = false;
    let solved = match solve_conda(gateway, &keeps_base).await {
        Ok(solved) => solved,
        Err(err) if !matches!(err, PkgError::Conflict(_)) => return Err(err),
        Err(_) if requests_alone(gateway, &with_r).await?.is_none() => {
            return solve_without_r(gateway, input).await;
        }
        Err(err) if !input.may_drop => return Err(err),
        Err(_) => {
            may_drop = true;
            // The search for the packages that an old version drops takes minutes.
            if let Some(alone) = requests_alone(gateway, &without_r).await?
                && refusal(gateway, input, &alone.records).await?.is_some()
            {
                let solved = solution(gateway, &without_r).await?;
                if let Some(solved) = &solved
                    && let Some(err) = refusal(gateway, input, &solved.records).await?
                {
                    return Err(err);
                }
                other = Some(solved);
            }
            solve_conda(gateway, &with_r).await?
        }
    };
    if !solved.has_newer {
        return Ok(solved);
    }
    let other = match other {
        Some(other) => other,
        None => solution(gateway, &without_r).await?,
    };
    let Some(other) = other.filter(|of| has_newer(input, &of.records, &solved.records)) else {
        return Ok(solved);
    };
    if let Some(err) = refusal(gateway, input, &other.records).await? {
        return Err(err);
    }
    if validate_tools_records(&other.records, input).is_err()
        || has_newer(input, &solved.records, &other.records)
    {
        return Ok(solved);
    }
    // Without a drop, this is the solve of `other`, or it has no solution.
    let result = CondaSolveInput {
        explains: input.explains,
        may_drop,
        ..without_r
    };
    Ok(solution(gateway, &result).await?.unwrap_or(solved))
}

/// The result for requests that have no solution with the R of `default` and without an R package.
/// Only a tool that excludes this R, and needs none, installs.
async fn solve_without_r(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
) -> Result<CondaSolveOutput> {
    let without_r = CondaSolveInput {
        r_of_default: None,
        ..*input
    };
    let no_r = CondaSolveInput {
        refuses_r_packages: true,
        ..without_r
    };
    if requests_alone(gateway, &no_r).await?.is_some() {
        return solve_conda(gateway, &no_r).await;
    }
    let with = requests_alone(gateway, input).await?;
    let without = requests_alone(gateway, &without_r).await?;
    // The package of the newer tool is the cause, and not the one of a version that is years old.
    let refused = match (with, without) {
        (Some(with), Some(without)) if has_newer(input, &without.records, &with.records) => {
            Some(without)
        }
        (with, without) => with.or(without),
    };
    if let Some(refused) = refused {
        validate_tools_records(&refused.records, input)?;
    }
    solve_conda(gateway, input).await
}

/// Whether `records` have a newer version or build of a requested package than `others`.
fn has_newer(
    input: &CondaSolveInput<'_>,
    records: &[RepoDataRecord],
    others: &[RepoDataRecord],
) -> bool {
    let others = requested_releases(input.requested, others);
    requested_releases(input.requested, records)
        .iter()
        .any(|(name, release)| others.get(name).is_some_and(|other| other < release))
}

async fn solution(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
) -> Result<Option<CondaSolveOutput>> {
    match solve_conda(gateway, input).await {
        Ok(solved) => Ok(Some(solved)),
        Err(PkgError::Conflict(_)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// The conflict of a solution without the R of `default` that has an R package. None when each
/// requested tool can use that R in the version of `records`, or comes in no lower version or build
/// from a solution of all requests with that R and without an R package.
async fn refusal(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
    records: &[RepoDataRecord],
) -> Result<Option<PkgError>> {
    let Err(err) = validate_tools_records(records, input) else {
        return Ok(None);
    };
    let releases = requested_releases(input.requested, records);
    let with_r = CondaSolveInput {
        refuses_r_packages: true,
        not_lower: Some(&releases),
        ..*input
    };
    if requests_alone(gateway, &with_r).await?.is_some() {
        return Ok(None);
    }
    if input.requested.len() == 1 {
        return Ok(Some(err));
    }
    for tool in input.requested {
        let of_tool = requested_releases(std::slice::from_ref(tool), records);
        let Some((name, (version, build_number))) = of_tool.iter().next() else {
            continue;
        };
        let exactly = MatchSpec {
            version: pinned(name, version).version,
            build_number: Some(BuildNumberSpec::new(OrdOperator::Eq, *build_number)),
            ..tool.clone()
        };
        // A tool that can use the R is older only because of another tool.
        let alone = CondaSolveInput {
            requested: &[exactly],
            not_lower: None,
            ..with_r
        };
        let not_older = CondaSolveInput {
            not_lower: Some(&of_tool),
            ..with_r
        };
        if requests_alone(gateway, &alone).await?.is_none()
            && requests_alone(gateway, &not_older).await?.is_none()
        {
            return Ok(Some(err));
        }
    }
    Ok(None)
}

/// The stored archives stay candidates, because a channel can withdraw one.
async fn requests_alone(
    gateway: &Gateway,
    input: &CondaSolveInput<'_>,
) -> Result<Option<CondaSolveOutput>> {
    let stored = [
        input.base_records,
        input.previous_records,
        input.released_records,
    ];
    solution(
        gateway,
        &CondaSolveInput {
            base_records: &[],
            previous_records: &[],
            released_records: &stored.concat(),
            explains: false,
            may_drop: false,
            ..*input
        },
    )
    .await
}

/// Names the R of the project in a conflict about R.
fn with_r_of_default(err: PkgError, r: Option<&GenericVirtualPackage>) -> PkgError {
    let (mut conflict, r) = match (err, r) {
        (PkgError::Conflict(conflict), Some(r)) => (conflict, r),
        (err, _) => return err,
    };
    let is_in_name = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let mut words = conflict.reason.split(|c| !is_in_name(c));
    if words.any(|word| word == R_BASE) {
        conflict.reason = format!(
            "{}\n`tools` uses the R of `default`, which is {}.",
            conflict.reason.trim_end(),
            r.version
        );
    }
    PkgError::Conflict(conflict)
}

fn validate_tools_records(records: &[RepoDataRecord], input: &CondaSolveInput<'_>) -> Result<()> {
    let forbidden = records
        .iter()
        .map(|record| &record.package_record)
        .filter(|package| is_forbidden_tools_r_package(package.name.as_normalized()));
    let requested: Vec<_> = input
        .requested
        .iter()
        .filter_map(|spec| spec.name.as_exact())
        .collect();
    let needed: BTreeSet<PackageName> = records
        .iter()
        .map(|record| &record.package_record)
        .filter(|package| requested.contains(&&package.name))
        .flat_map(|package| &package.depends)
        .map(|spec| PackageName::from_matchspec_str_unchecked(spec))
        .collect();
    let Some(package) = forbidden.min_by_key(|package| {
        let name = &package.name;
        (is_r_itself(name.as_normalized()), !needed.contains(name))
    }) else {
        return Ok(());
    };
    Err(PkgError::Conflict(Box::new(SolveConflict::new(
        conda_root(input.environment, input.subdir, input.requested),
        Vec::new(),
        format!(
            "resolved `tools` environment contains forbidden R package {:?} {}; `tools` must contain zero R packages",
            package.name.as_normalized(),
            package.version
        ),
    ))))
}

fn resolve_target_platforms(
    base_lock: &LockFile,
    requested: Option<&[Subdir]>,
) -> Result<Vec<TargetPlatform>> {
    let mut base_platforms = BTreeMap::new();
    for platform in base_lock.platforms() {
        base_platforms.insert(
            platform.subdir(),
            PlatformData {
                name: platform.name().clone(),
                subdir: platform.subdir(),
                virtual_packages: platform.virtual_packages().to_vec(),
            },
        );
    }

    let selected_subdirs: Vec<Subdir> = match requested {
        Some(list) => list.to_vec(),
        None => {
            if base_platforms.is_empty() {
                return Err(PkgError::Lock(
                    "base lockfile defines no platforms; specify `--platform` or `platforms` in project.toml"
                        .to_string(),
                ));
            }
            base_lock.platforms().map(|p| p.subdir()).collect()
        }
    };

    let mut targets = Vec::with_capacity(selected_subdirs.len());
    for subdir in selected_subdirs {
        if !is_supported_platform(subdir) {
            return Err(PkgError::Lock(format!(
                "unsupported platform {subdir:?}; supported platforms are linux-64, linux-aarch64, osx-64, osx-arm64"
            )));
        }
        let data = match base_platforms.get(&subdir).cloned() {
            Some(existing) => existing,
            None => PlatformData {
                name: subdir.to_string().parse().map_err(|err| {
                    PkgError::Lock(format!("invalid platform name {subdir:?}: {err}"))
                })?,
                subdir,
                virtual_packages: default_virtual_packages(subdir),
            },
        };
        let virtual_packages = parse_virtual_packages(&data.virtual_packages, subdir)?;
        targets.push(TargetPlatform {
            data,
            virtual_packages,
        });
    }
    Ok(targets)
}

fn default_virtual_packages(subdir: Subdir) -> Vec<String> {
    if subdir == Subdir::Linux64 {
        vec![
            "__unix=0".to_string(),
            "__linux=4.18".to_string(),
            "__glibc=2.28".to_string(),
            "__archspec=0=x86_64".to_string(),
        ]
    } else if subdir == Subdir::LinuxAarch64 {
        vec![
            "__unix=0".to_string(),
            "__linux=4.18".to_string(),
            "__glibc=2.28".to_string(),
            "__archspec=0=aarch64".to_string(),
        ]
    } else if subdir == Subdir::OsxArm64 {
        vec![
            "__unix=0".to_string(),
            "__osx=14.0".to_string(),
            "__archspec=0=arm64".to_string(),
        ]
    } else if subdir == Subdir::Osx64 {
        vec![
            "__unix=0".to_string(),
            "__osx=14.0".to_string(),
            "__archspec=0=x86_64".to_string(),
        ]
    } else {
        Vec::new()
    }
}

fn parse_virtual_packages(raw: &[String], subdir: Subdir) -> Result<Vec<GenericVirtualPackage>> {
    let source = if raw.is_empty() {
        default_virtual_packages(subdir)
    } else {
        raw.to_vec()
    };
    let mut out = Vec::with_capacity(source.len());
    for item in source {
        let vp = GenericVirtualPackage::deserialize(StrDeserializer::<SerdeValueError>::new(&item))
            .map_err(|err| {
                PkgError::Lock(format!(
                    "invalid virtual package {item:?} for platform {subdir}: {err}"
                ))
            })?;
        out.push(vp);
    }
    Ok(out)
}

fn base_indexes(lock: &LockFile) -> Vec<Url> {
    lock.environment("default")
        .and_then(|env| Some(env.pypi_indexes()?.indexes.clone()))
        .filter(|indexes| !indexes.is_empty())
        .unwrap_or_else(|| {
            // `rattler_lock` gives this index to a record when the environment names none.
            vec![Url::parse(DEFAULT_PYPI_INDEX).expect("the constant is a URL")]
        })
}

fn find_python_version(records: &[RepoDataRecord]) -> Option<String> {
    records
        .iter()
        .find(|record| record.package_record.name.as_normalized() == "python")
        .map(|record| record.package_record.version.to_string())
}

pub(crate) fn python_minor(records: &[RepoDataRecord]) -> Option<(u64, u64)> {
    let python = records
        .iter()
        .find(|record| record.package_record.name.as_normalized() == "python")?;
    python.package_record.version.as_major_minor()
}

fn validate_named_env_output_paths(
    output_lock_path: &Path,
    envs_dir: &Path,
    manifest: &ProjectManifest,
) -> Result<()> {
    for env_name in manifest.envs.keys() {
        let env_path = envs_dir.join(format!("{env_name}.lock"));
        if paths_collide(&env_path, output_lock_path) {
            return Err(PkgError::Project(format!(
                "named environment `{env_name}` output path `{}` collides with primary lockfile `{}`",
                env_path.display(),
                output_lock_path.display()
            )));
        }
    }
    Ok(())
}

fn normalize_output_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let cleaned = normalize_lexical_path(&abs);
    if let (Some(parent), Some(file_name)) = (cleaned.parent(), cleaned.file_name())
        && let Ok(canonical_parent) = parent.canonicalize()
    {
        return canonical_parent.join(file_name);
    }
    cleaned
}

fn paths_collide(a: &Path, b: &Path) -> bool {
    let na = normalize_output_path(a);
    let nb = normalize_output_path(b);
    if na == nb {
        return true;
    }
    match (na.parent(), nb.parent(), na.file_name(), nb.file_name()) {
        (Some(pa), Some(pb), Some(fa), Some(fb)) if pa == pb => fa
            .to_string_lossy()
            .eq_ignore_ascii_case(&fb.to_string_lossy()),
        _ => false,
    }
}

fn render_lockfile(
    platforms: &[TargetPlatform],
    environments: &[(&str, &SolvedEnv, bool)],
    config: &ChannelConfig,
) -> Result<String> {
    let mut builder = LockFileBuilder::new()
        .with_platforms(platforms.iter().map(|t| t.data.clone()).collect())
        .map_err(|err| PkgError::Lock(err.to_string()))?;

    for &(env_name, per_platform, is_default_like) in environments {
        let lock_channels: Vec<LockChannel> = if is_default_like {
            let mut ch = Vec::new();
            if let Some(r2) = &config.default.r2_channel {
                ch.push(LockChannel::from(
                    strip_url_credentials(r2.base_url.url()).to_string(),
                ));
            }
            for channel in &config.default.conda_channels {
                ch.push(LockChannel::from(
                    strip_url_credentials(channel.base_url.url()).to_string(),
                ));
            }
            ch
        } else {
            config
                .tools
                .conda_channels
                .iter()
                .map(|channel| {
                    LockChannel::from(strip_url_credentials(channel.base_url.url()).to_string())
                })
                .collect()
        };
        builder.set_channels(env_name, lock_channels);

        if is_default_like && !config.default.pypi_indexes.is_empty() {
            builder.set_pypi_indexes(
                env_name,
                PypiIndexes {
                    indexes: config
                        .default
                        .pypi_indexes
                        .iter()
                        .map(strip_url_credentials)
                        .collect(),
                    find_links: Vec::new(),
                },
            );
        }

        for target in platforms {
            let platform_name = target.data.name.as_str();
            builder
                .add_environment_platform(env_name, platform_name)
                .map_err(|err| PkgError::Lock(err.to_string()))?;

            if let Some(solved) = per_platform.get(platform_name) {
                for record in &solved.conda {
                    builder
                        .add_conda_package(
                            env_name,
                            platform_name,
                            CondaPackageData::from(without_credentials(record.clone())),
                        )
                        .map_err(|err| PkgError::Lock(err.to_string()))?;
                }
                for pypi_pkg in &solved.pypi {
                    builder
                        .add_pypi_package(env_name, platform_name, pypi_pkg.clone())
                        .map_err(|err| PkgError::Lock(err.to_string()))?;
                }
            }
        }
    }

    let lock = builder.finish();
    lock.render_to_string().map_err(|source| PkgError::Io {
        path: "<rendered-lockfile>".to_string(),
        source,
    })
}
