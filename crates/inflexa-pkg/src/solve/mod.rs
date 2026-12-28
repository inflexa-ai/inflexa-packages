mod conda;
pub(crate) mod defective;
mod explain;
#[cfg(test)]
mod explain_random;
mod gives_way;
mod hint;
mod host;
mod openblas;
mod pypi;
mod replaced;
mod result;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rattler_conda_types::{
    Channel, GenericVirtualPackage, PackageName, RepoDataRecord, Subdir, Version,
};
use rattler_lock::{
    Channel as LockChannel, CondaPackageData, LockFile, LockFileBuilder, PlatformData, PypiIndexes,
    PypiPackageData,
};
use serde::Deserialize;
use serde::de::value::{Error as SerdeValueError, StrDeserializer};
use tempfile::TempDir;
use url::Url;

use crate::config::{
    ChannelConfig, DEFAULT_PYPI_INDEX, is_forbidden_tools_r_package, is_supported_platform,
};
use crate::error::{PkgError, Result, write_atomic};
pub(crate) use crate::lockfile::strip_url_credentials;
pub use crate::lockfile::{MAX_LOCK_BYTES, read_lockfile};
use crate::lockfile::{extract_env_records, normalize_lexical_path};
use crate::project::ProjectManifest;
use crate::solve::conda::{Candidates, CondaSolveInput, conda_root, holders, solve_conda};
pub(crate) use crate::solve::conda::{build_gateway, map_gateway_error};
use crate::solve::defective::{Lost, Packages, Preferred, corrected, reasons_of};
pub(crate) use crate::solve::host::{HostSolveInput, HostSolver};
use crate::solve::openblas::check_openblas;
use crate::solve::pypi::{
    PypiSolveInput, PypiSolveOutput, conda_changes_require_pypi_resolve, pypi_root, solve_pypi,
};
pub(crate) use crate::solve::pypi::{build_target_environment, pypi_names};
use crate::solve::replaced::CondaChanges;
use crate::solve::result::defect;
pub(crate) use crate::solve::result::nullable;
pub use crate::solve::result::{
    ConflictRoot, Corrected, Dropped, Ecosystem, Moved, Requirement, RequirementSource,
    SolveConflict, SolveResult, SolveSummary, Solver, Suggestion,
};
/// A conda solve of the catalog takes 0.1 s to 0.5 s.
pub const MAX_SOLVES_FOR_HOLDERS: usize = 40;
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
    /// Each package of the active generation, also the ones that the install lets go of. `corrected`
    /// compares with it, and with the base for an environment that is not here.
    pub active: Vec<InstalledEnv>,
}

/// The solver prefers each version of these packages to the version of the base.
#[derive(Debug, Clone)]
pub struct InstalledEnv {
    pub environment: String,
    pub platform: Subdir,
    pub conda: Vec<RepoDataRecord>,
    pub pypi: Vec<PypiPackageData>,
}

impl InstalledProject {
    fn records(
        &self,
        environment: &str,
        platform: Subdir,
    ) -> (&[RepoDataRecord], &[PypiPackageData]) {
        find_env(&self.environments, environment, platform)
            .map_or((&[], &[]), |env| (&env.conda, &env.pypi))
    }
}

fn find_env<'a>(
    environments: &'a [InstalledEnv],
    environment: &str,
    platform: Subdir,
) -> Option<&'a InstalledEnv> {
    let mut environments = environments.iter();
    environments.find(|env| env.environment == environment && env.platform == platform)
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

/// What a solve does to the base.
#[derive(Default)]
struct Changes {
    dropped: Vec<Dropped>,
    moved: Vec<Moved>,
    corrected: Vec<Corrected>,
}

impl Changes {
    fn extend(&mut self, more: Self) {
        self.dropped.extend(more.dropped);
        self.moved.extend(more.moved);
        self.corrected.extend(more.corrected);
    }
}

/// The input of one environment on one platform.
struct EnvInput<'a> {
    target: &'a TargetPlatform,
    conda: CondaSolveInput<'a>,
    base_pypi: &'a [PypiPackageData],
    previous_pypi: &'a [PypiPackageData],
    requested_pypi: &'a [pep508_rs::Requirement],
}

struct SolvedEnv {
    packages: SolvedPlatformPackages,
    changes: Changes,
}

/// `corrected` has no reasons: `read_reasons` adds them.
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

    let solver = ProjectSolver {
        gateway: &gateway,
        base_lock: &base_lock,
        targets: &target_platforms,
        config: &request.config,
        manifest: &request.manifest,
        cache_dir,
        installed: &request.installed,
        solves_for_holders: Cell::new(request.solves_for_holders),
    };
    let default_solved = solver
        .env_or_hint(
            "default",
            &request.manifest.default_conda,
            &request.manifest.default_pypi,
            &mut changes,
        )
        .await?;

    let include_tools =
        base_lock.environment("tools").is_some() || !request.manifest.tools_conda.is_empty();
    let tools_solved = if include_tools {
        solver
            .tools(&request.manifest.tools_conda, Some(&mut changes))
            .await?
    } else {
        BTreeMap::new()
    };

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

    let mut primary_envs: Vec<(&str, &BTreeMap<String, SolvedPlatformPackages>, bool)> =
        vec![("default", &default_solved, true)];
    if include_tools {
        primary_envs.push(("tools", &tools_solved, false));
    }
    let primary_rendered = render_lockfile(&target_platforms, &primary_envs, &request.config)?;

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
        corrected: changes.corrected,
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
}

impl ProjectSolver<'_> {
    /// `env`, with a hint in its conflict.
    async fn env_or_hint(
        &self,
        env_name: &str,
        requested_conda: &[rattler_conda_types::MatchSpec],
        requested_pypi: &[pep508_rs::Requirement],
        changes: &mut Changes,
    ) -> Result<BTreeMap<String, SolvedPlatformPackages>> {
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
    /// `changes`, the solve explains nothing, and its packages are the same. Without `may_drop`, a
    /// request that needs the drop of a base package is a conflict.
    async fn env(
        &self,
        env_name: &str,
        requested_conda: &[rattler_conda_types::MatchSpec],
        requested_pypi: &[pep508_rs::Requirement],
        may_drop: bool,
        mut changes: Option<&mut Changes>,
    ) -> Result<BTreeMap<String, SolvedPlatformPackages>> {
        let mut solved = BTreeMap::new();
        for target in self.targets {
            let (base_conda, base_pypi) =
                extract_env_records(self.base_lock, "default", target.data.subdir)?;
            let (previous_conda, previous_pypi) =
                self.installed.records(env_name, target.data.subdir);
            let active = find_env(&self.installed.active, env_name, target.data.subdir);
            let input = EnvInput {
                target,
                conda: CondaSolveInput {
                    environment: env_name,
                    subdir: target.data.subdir,
                    channels: &self.config.default.conda_channels,
                    r2_channel: self.config.default.r2_channel.as_ref(),
                    private_channel: self.installed.private_channel.as_ref(),
                    kept: (env_name == "default").then_some(&self.installed.kept),
                    are_replaceable: self.installed.are_replaceable,
                    virtual_packages: &target.virtual_packages,
                    base_records: &base_conda,
                    previous_records: previous_conda,
                    had: active.map_or(&base_conda, |env| &env.conda),
                    requested: requested_conda,
                    explains: changes.is_some(),
                    may_drop,
                },
                base_pypi: &base_pypi,
                previous_pypi,
                requested_pypi,
            };
            let env = self.without_defects(&input).await?;
            if let Some(changes) = &mut changes {
                changes.extend(env.changes);
            }
            solved.insert(target.data.name.as_str().to_string(), env.packages);
        }
        Ok(solved)
    }

    /// Solves without the defective archives. When only the defect loses a package of the base, this is
    /// a conflict that names the defect.
    async fn without_defects(&self, input: &EnvInput<'_>) -> Result<SolvedEnv> {
        let conda = &input.conda;
        let candidates = Candidates::new(self.gateway, conda).await?;
        let preferred = Preferred::new(conda, &candidates.own);
        let solve = async |first: &[_]| {
            self.solve_env(input, &candidates, &preferred.locked, first)
                .await
        };
        if preferred.defective.is_empty() {
            return solve(&[]).await;
        }
        // Only this solve tells what the requests do without a defect. When they do not solve with the
        // defective archives either, the base tells what must stay.
        let silent = EnvInput {
            conda: CondaSolveInput {
                explains: false,
                ..*conda
            },
            ..*input
        };
        let before = match self
            .solve_env(&silent, &candidates, &preferred.with_defective, &[])
            .await
        {
            Ok(env) => Some(env.packages),
            Err(PkgError::Conflict(_)) => None,
            Err(err) => return Err(err),
        };
        let of_base = preferred.of_base(conda);
        let base = Packages::new(conda.base_records, input.base_pypi);
        let solved_before = before.is_some();
        let before = before.as_ref().map_or_else(
            || Packages::new(conda.base_records, input.base_pypi),
            |before| Packages::new(&before.conda, &before.pypi),
        );
        let (conflict, defective) = match solve(&before.stay_first(&base, &of_base)).await {
            Ok(env) => {
                let solved = Packages::new(&env.packages.conda, &env.packages.pypi);
                match before.lost(&base, &solved, &of_base) {
                    Some(lost) => (
                        conflict_of_loss(input, &env.changes, &lost),
                        preferred.defects_of(&lost),
                    ),
                    None => return Ok(env),
                }
            }
            Err(PkgError::Conflict(conflict)) if solved_before => (conflict, preferred.defective),
            Err(PkgError::Conflict(mut conflict)) => {
                conflict.has_defect_beside = true;
                return Err(PkgError::Conflict(conflict));
            }
            Err(err) => return Err(err),
        };
        Err(with_defects(conflict, &defective, conda.explains).await)
    }

    /// `locked` and `first` are the ones of `solve_conda`.
    async fn solve_env(
        &self,
        input: &EnvInput<'_>,
        candidates: &Candidates,
        locked: &[&RepoDataRecord],
        first: &[Vec<PackageName>],
    ) -> Result<SolvedEnv> {
        let EnvInput {
            target,
            conda,
            base_pypi,
            previous_pypi,
            requested_pypi,
        } = input;
        let base_conda = conda.base_records;
        let mut conda_out = solve_conda(self.gateway, conda, candidates, locked, first).await?;
        check_openblas(
            conda.environment,
            conda.subdir,
            conda.requested,
            base_conda,
            &conda_out.records,
        )?;
        if let Some(private) = conda.private_channel {
            let own = private.base_url.to_string();
            for record in &mut conda_out.records {
                if record.channel.as_ref() == Some(&own) {
                    // The index of the private channel is a temporary folder.
                    record.channel = None;
                    record.url = own_archive_url(&record.url, conda.environment);
                }
            }
        }

        let conda_changes = if conda.explains {
            let changes = CondaChanges::new(
                conda.environment,
                conda.subdir,
                conda.requested,
                base_conda,
                base_pypi,
                &conda_out,
            );
            let held_down = changes.held_down();
            let left = &self.solves_for_holders;
            let (holders, error) =
                holders(self.gateway, conda, &candidates.own, &held_down, left).await;
            Some(changes.with_holders(held_down, holders, error))
        } else {
            None
        };

        let base_python = find_python_version(base_conda);
        let solved_python = find_python_version(&conda_out.records);
        let pypi_out = if requested_pypi.is_empty()
            && base_python == solved_python
            && !conda_changes_require_pypi_resolve(base_conda, &conda_out.records, base_pypi)
        {
            PypiSolveOutput {
                packages: base_pypi.to_vec(),
                replaced: Vec::new(),
                dropped: Vec::new(),
                moved: Vec::new(),
                solves: 0,
            }
        } else {
            let py_ver = solved_python
                .or(base_python)
                .unwrap_or_else(|| "3.12.0".to_string());
            solve_pypi(&PypiSolveInput {
                environment: conda.environment,
                subdir: conda.subdir,
                python_version: &py_ver,
                virtual_packages: &target.virtual_packages,
                indexes: &self.config.default.pypi_indexes,
                base_indexes: &base_indexes(self.base_lock),
                conda_records: &conda_out.records,
                conda_requests: conda.requested,
                base_conda,
                base_packages: base_pypi,
                previous_packages: previous_pypi,
                has_base_python: python_minor(&conda_out.records)
                    .is_none_or(|minor| Some(minor) == python_minor(base_conda)),
                requested: requested_pypi,
                cache_dir: self.cache_dir,
                conda_changes: conda_changes.as_ref(),
                may_drop: conda.may_drop,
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
        let mut changes = Changes {
            dropped: conda_out.dropped,
            moved: conda_out.moved,
            corrected: corrected(conda, &candidates.own, &conda_out.records),
        };
        changes.dropped.extend(pypi_out.dropped);
        changes.moved.extend(replaced);
        changes.moved.extend(pypi_out.moved);
        Ok(SolvedEnv {
            packages: SolvedPlatformPackages {
                conda: conda_out.records,
                pypi: pypi_out.packages,
            },
            changes,
        })
    }

    async fn tools(
        &self,
        requested: &[rattler_conda_types::MatchSpec],
        mut changes: Option<&mut Changes>,
    ) -> Result<BTreeMap<String, SolvedPlatformPackages>> {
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
            let (previous_conda, _) = self.installed.records("tools", target.data.subdir);
            let input = CondaSolveInput {
                environment: "tools",
                subdir: target.data.subdir,
                channels: &self.config.tools.conda_channels,
                r2_channel: None,
                private_channel: None,
                kept: None,
                are_replaceable: false,
                virtual_packages: &target.virtual_packages,
                base_records: &base_conda,
                previous_records: previous_conda,
                had: &[],
                requested,
                explains: changes.is_some(),
                may_drop: true,
            };
            let candidates = Candidates::new(self.gateway, &input).await?;
            let locked = Preferred::new(&input, &candidates.own).locked;
            let conda_out = solve_conda(self.gateway, &input, &candidates, &locked, &[]).await?;

            validate_tools_records(&conda_out.records, target.data.subdir, requested)?;
            if let Some(changes) = &mut changes {
                changes.dropped.extend(conda_out.dropped);
                changes.moved.extend(conda_out.moved);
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

/// The conflict of a solve that loses `lost`.
fn conflict_of_loss(input: &EnvInput<'_>, changes: &Changes, lost: &Lost) -> Box<SolveConflict> {
    let EnvInput {
        conda,
        requested_pypi,
        ..
    } = input;
    let root = match lost.ecosystem {
        Ecosystem::Conda => conda_root(conda.environment, conda.subdir, conda.requested),
        Ecosystem::Pypi => pypi_root(conda.environment, conda.subdir, requested_pypi),
    };
    let is_lost =
        |ecosystem: Ecosystem, name: &str| (ecosystem, name) == (lost.ecosystem, &lost.name);
    let dropped = changes.dropped.iter().map(|of| {
        let own = Requirement::base_lock(&of.name);
        (
            is_lost(of.ecosystem, &of.name),
            &of.needed_by,
            own,
            &of.reason,
        )
    });
    let moved = changes.moved.iter().map(|of| {
        let own = Requirement::base_pin(&of.name, &of.from);
        (
            is_lost(of.ecosystem, &of.name),
            &of.needed_by,
            own,
            &of.reason,
        )
    });
    let entry = dropped.chain(moved).find(|(is_lost, ..)| *is_lost);
    // Only a solve that explains nothing has no entry.
    let (chain, reason) = match entry {
        Some((_, needed_by, own, reason)) => {
            let chain: Vec<Requirement> = needed_by.iter().cloned().chain([own]).collect();
            (chain, reason.clone())
        }
        None => (vec![Requirement::base_lock(&lost.name)], String::new()),
    };
    Box::new(SolveConflict::new(root, chain, reason))
}

/// Names the defective archives without which the project does not solve.
async fn with_defects(
    mut conflict: Box<SolveConflict>,
    defective: &[&RepoDataRecord],
    explains: bool,
) -> PkgError {
    let mut sources = conflict.chain.iter().map(|of| of.source);
    if !sources.any(|source| source == RequirementSource::Project) {
        // Each environment starts from the base, thus no other environment is a way out.
        conflict.suggestion = None;
    }
    let packages = defective.iter().map(|of| &of.package_record);
    conflict.defective = packages
        .map(|of| (of.name.clone(), of.version.clone()))
        .collect();
    if explains {
        for (record, reason) in defective.iter().zip(reasons_of(defective).await) {
            conflict.reason = format!(
                "{}\n{}, and the project does not solve without it. A newer base can solve this.",
                conflict.reason.trim_end(),
                defect(record.url.as_str(), reason.as_deref()),
            );
        }
    }
    PkgError::Conflict(conflict)
}

fn validate_tools_records(
    records: &[RepoDataRecord],
    subdir: Subdir,
    requested: &[rattler_conda_types::MatchSpec],
) -> Result<()> {
    for record in records {
        let name = record.package_record.name.as_normalized();
        if is_forbidden_tools_r_package(name) {
            let version = &record.package_record.version;
            return Err(PkgError::Conflict(Box::new(SolveConflict::new(
                conda_root("tools", subdir, requested),
                Vec::new(),
                format!(
                    "resolved `tools` environment contains forbidden R package {name:?} {version}; `tools` must contain zero R packages"
                ),
            ))));
        }
    }
    Ok(())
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

fn python_minor(records: &[RepoDataRecord]) -> Option<(u64, u64)> {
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
    environments: &[(&str, &BTreeMap<String, SolvedPlatformPackages>, bool)],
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
                    let mut clean_record = record.clone();
                    clean_record.url = strip_url_credentials(&clean_record.url);
                    if let Some(ch) = &clean_record.channel
                        && let Ok(parsed) = Url::parse(ch)
                    {
                        clean_record.channel = Some(strip_url_credentials(&parsed).to_string());
                    }
                    builder
                        .add_conda_package(
                            env_name,
                            platform_name,
                            CondaPackageData::from(clean_record),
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
