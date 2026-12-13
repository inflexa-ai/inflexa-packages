mod conda;
mod pypi;

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rattler_conda_types::{GenericVirtualPackage, RepoDataRecord, Subdir};
use rattler_lock::{
    Channel as LockChannel, CondaPackageData, LockFile, LockFileBuilder, PlatformData, PypiIndexes,
    PypiPackageData,
};
use serde::Deserialize;
use serde::de::value::{Error as SerdeValueError, StrDeserializer};
use tempfile::TempDir;
use url::Url;

use crate::config::{ChannelConfig, is_forbidden_tools_r_package, is_supported_platform};
use crate::error::{PkgError, Result, read_file_bounded, write_atomic};
use crate::project::ProjectManifest;
use crate::solve::conda::{CondaSolveInput, build_gateway, solve_conda};
use crate::solve::pypi::{PypiSolveInput, conda_changes_require_pypi_resolve, solve_pypi};

pub const MAX_LOCK_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct SolveRequest {
    pub base_lock_path: PathBuf,
    pub output_lock_path: PathBuf,
    pub envs_dir: PathBuf,
    pub config: ChannelConfig,
    pub manifest: ProjectManifest,
    pub platforms: Option<Vec<Subdir>>,
    pub cache_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct SolveSummary {
    pub output_lock: PathBuf,
    pub named_locks: BTreeMap<String, PathBuf>,
    pub dropped_packages: Vec<DroppedReport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedReport {
    pub environment: String,
    pub platform: Subdir,
    pub ecosystem: Ecosystem,
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecosystem {
    Conda,
    Pypi,
}

impl SolveSummary {
    pub fn format_report(&self) -> String {
        let mut out = String::new();
        for dropped in &self.dropped_packages {
            if !dropped.packages.is_empty() {
                let kind = match dropped.ecosystem {
                    Ecosystem::Conda => "conda",
                    Ecosystem::Pypi => "pypi",
                };
                out.push_str(&format!(
                    "tier 2: dropped unused {kind} catalog package(s) from `{}` ({}): {}\n",
                    dropped.environment,
                    dropped.platform,
                    dropped.packages.join(", ")
                ));
            }
        }
        out.push_str(&format!(
            "solved lockfile: {}\n",
            self.output_lock.display()
        ));
        for (name, path) in &self.named_locks {
            out.push_str(&format!("solved named env `{name}`: {}\n", path.display()));
        }
        out
    }
}

struct TargetPlatform {
    data: PlatformData,
    virtual_packages: Vec<GenericVirtualPackage>,
}

struct SolvedPlatformPackages {
    conda: Vec<RepoDataRecord>,
    pypi: Vec<PypiPackageData>,
}

pub fn read_lockfile(path: &Path) -> Result<LockFile> {
    let raw = read_file_bounded(path, MAX_LOCK_BYTES)?;
    LockFile::from_str_with_base_directory(&raw, None)
        .map_err(|err| PkgError::Lock(err.to_string()))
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

    let mut dropped_packages = Vec::new();

    let default_solved = solve_default_like_env(
        &gateway,
        &base_lock,
        &target_platforms,
        &request.config,
        "default",
        &request.manifest.default_conda,
        &request.manifest.default_pypi,
        cache_dir,
        &mut dropped_packages,
    )
    .await?;

    let include_tools =
        base_lock.environment("tools").is_some() || !request.manifest.tools_conda.is_empty();
    let mut tools_solved = BTreeMap::new();
    if include_tools {
        for target in &target_platforms {
            let (base_conda, base_pypi) =
                extract_env_records(&base_lock, "tools", target.data.subdir)?;
            if !base_pypi.is_empty() {
                let names: Vec<&str> = base_pypi.iter().map(|pkg| pkg.name().as_ref()).collect();
                return Err(PkgError::Lock(format!(
                    "environment `tools` ({}) must not contain PyPI packages in base lockfile: {}",
                    target.data.subdir,
                    names.join(", ")
                )));
            }
            let conda_out = solve_conda(
                &gateway,
                &CondaSolveInput {
                    environment: "tools",
                    subdir: target.data.subdir,
                    channels: &request.config.tools.conda_channels,
                    r2_channel: None,
                    virtual_packages: &target.virtual_packages,
                    base_records: &base_conda,
                    requested: &request.manifest.tools_conda,
                },
            )
            .await?;

            validate_tools_records(&conda_out.records, target.data.subdir)?;

            if !conda_out.dropped_unused.is_empty() {
                dropped_packages.push(DroppedReport {
                    environment: "tools".to_string(),
                    platform: target.data.subdir,
                    ecosystem: Ecosystem::Conda,
                    packages: conda_out.dropped_unused,
                });
            }

            tools_solved.insert(
                target.data.name.as_str().to_string(),
                SolvedPlatformPackages {
                    conda: conda_out.records,
                    pypi: Vec::new(),
                },
            );
        }
    }

    // Solve all Tier 3 named environments in memory before writing any lockfile to disk.
    let mut rendered_named_locks: BTreeMap<String, (PathBuf, String)> = BTreeMap::new();
    for (env_name, env_manifest) in &request.manifest.envs {
        let named_solved = solve_default_like_env(
            &gateway,
            &base_lock,
            &target_platforms,
            &request.config,
            env_name,
            &env_manifest.conda,
            &env_manifest.pypi,
            cache_dir,
            &mut dropped_packages,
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
    let mut named_locks = BTreeMap::new();
    for (env_name, (path, content)) in rendered_named_locks {
        write_atomic(&path, &content)?;
        named_locks.insert(env_name, path);
    }

    Ok(SolveSummary {
        output_lock: request.output_lock_path,
        named_locks,
        dropped_packages,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal helper threading shared solve inputs without an extra wrapper struct"
)]
async fn solve_default_like_env(
    gateway: &rattler_repodata_gateway::Gateway,
    base_lock: &LockFile,
    target_platforms: &[TargetPlatform],
    config: &ChannelConfig,
    env_name: &str,
    requested_conda: &[rattler_conda_types::MatchSpec],
    requested_pypi: &[pep508_rs::Requirement],
    cache_dir: &Path,
    dropped_packages: &mut Vec<DroppedReport>,
) -> Result<BTreeMap<String, SolvedPlatformPackages>> {
    let mut solved = BTreeMap::new();
    for target in target_platforms {
        let (base_conda, base_pypi) =
            extract_env_records(base_lock, "default", target.data.subdir)?;
        let conda_out = solve_conda(
            gateway,
            &CondaSolveInput {
                environment: env_name,
                subdir: target.data.subdir,
                channels: &config.default.conda_channels,
                r2_channel: config.default.r2_channel.as_ref(),
                virtual_packages: &target.virtual_packages,
                base_records: &base_conda,
                requested: requested_conda,
            },
        )
        .await?;

        if !conda_out.dropped_unused.is_empty() {
            dropped_packages.push(DroppedReport {
                environment: env_name.to_string(),
                platform: target.data.subdir,
                ecosystem: Ecosystem::Conda,
                packages: conda_out.dropped_unused,
            });
        }

        let base_python = find_python_version(&base_conda);
        let solved_python = find_python_version(&conda_out.records);
        let pypi_packages = if requested_pypi.is_empty()
            && base_python == solved_python
            && !conda_changes_require_pypi_resolve(&base_conda, &conda_out.records, &base_pypi)
        {
            base_pypi
        } else {
            let py_ver = solved_python
                .or(base_python)
                .unwrap_or_else(|| "3.12.0".to_string());
            let pypi_out = solve_pypi(&PypiSolveInput {
                environment: env_name,
                subdir: target.data.subdir,
                python_version: &py_ver,
                virtual_packages: &target.virtual_packages,
                indexes: &config.default.pypi_indexes,
                conda_records: &conda_out.records,
                base_packages: &base_pypi,
                requested: requested_pypi,
                cache_dir,
            })
            .await?;
            if !pypi_out.dropped_unused.is_empty() {
                dropped_packages.push(DroppedReport {
                    environment: env_name.to_string(),
                    platform: target.data.subdir,
                    ecosystem: Ecosystem::Pypi,
                    packages: pypi_out.dropped_unused,
                });
            }
            pypi_out.packages
        };

        solved.insert(
            target.data.name.as_str().to_string(),
            SolvedPlatformPackages {
                conda: conda_out.records,
                pypi: pypi_packages,
            },
        );
    }
    Ok(solved)
}

fn validate_tools_records(records: &[RepoDataRecord], subdir: Subdir) -> Result<()> {
    for record in records {
        let name = record.package_record.name.as_normalized();
        if is_forbidden_tools_r_package(name) {
            return Err(PkgError::Conflict {
                environment: "tools".to_string(),
                platform: subdir.to_string(),
                detail: format!(
                    "resolved `tools` environment contains forbidden R package {name:?}; `tools` must contain zero R packages"
                ),
            });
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

fn extract_env_records(
    base_lock: &LockFile,
    env_name: &str,
    subdir: Subdir,
) -> Result<(Vec<RepoDataRecord>, Vec<PypiPackageData>)> {
    let Some(env) = base_lock.environment(env_name) else {
        return Ok((Vec::new(), Vec::new()));
    };
    let Some(platform) = base_lock
        .platforms()
        .find(|platform| platform.subdir() == subdir)
    else {
        return Ok((Vec::new(), Vec::new()));
    };

    let mut conda = Vec::new();
    if let Some(packages) = env.conda_packages(platform) {
        for pkg in packages {
            match pkg {
                CondaPackageData::Binary(binary) => {
                    let record = RepoDataRecord::try_from(binary.as_ref()).map_err(|err| {
                        PkgError::Lock(format!(
                            "failed to read `{env_name}` ({subdir}) conda record {:?}: {err}",
                            binary.location.as_str()
                        ))
                    })?;
                    conda.push(record);
                }
                CondaPackageData::Source(source) => {
                    return Err(PkgError::Lock(format!(
                        "unsupported conda source entry {:?} in `{env_name}` ({subdir})",
                        source.location.as_str()
                    )));
                }
            }
        }
    }

    let mut pypi = Vec::new();
    if let Some(packages) = env.pypi_packages(platform) {
        for pkg in packages {
            match pkg {
                PypiPackageData::Distribution(_) => pypi.push(pkg.clone()),
                PypiPackageData::Source(source) => {
                    return Err(PkgError::Lock(format!(
                        "unsupported PyPI source entry {:?} in `{env_name}` ({subdir})",
                        source.location.inner().as_str()
                    )));
                }
            }
        }
    }

    Ok((conda, pypi))
}

fn find_python_version(records: &[RepoDataRecord]) -> Option<String> {
    records
        .iter()
        .find(|record| record.package_record.name.as_normalized() == "python")
        .map(|record| record.package_record.version.to_string())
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
    let mut cleaned = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => cleaned.push(prefix.as_os_str()),
            Component::RootDir => cleaned.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = cleaned.pop();
            }
            Component::Normal(part) => cleaned.push(part),
        }
    }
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

pub(crate) fn strip_url_credentials(url: &Url) -> Url {
    let mut clean = url.clone();
    if !clean.username().is_empty() || clean.password().is_some() {
        // `Url::set_username` and `set_password` fail only on cannot-be-a-base URLs without host authority.
        clean.set_username("").ok();
        clean.set_password(None).ok();
    }
    clean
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
