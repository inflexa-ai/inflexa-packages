mod archive;
pub mod bounded;
pub mod cli;
pub mod config;
pub mod elf_audit;
pub mod error;
pub mod exceptions;
pub mod extract;
pub mod fetch;
pub mod install;
pub mod licenses;
pub mod load_check;
pub mod lockfile;
pub mod lost_names;
pub mod materialize;
pub mod output;
pub mod project;
pub mod rendered;
pub mod repair;
pub mod repodata;
pub mod retry;
pub mod sbom;
pub mod solve;

use std::ffi::OsString;
use std::path::Path;

use clap::Parser;
use clap::error::ErrorKind;

use crate::cli::{
    Cli, Commands, ElfAuditArgs, ExtractArgs, FetchArgs, LoadCheckArgs, MaterializeArgs, SbomArgs,
    SolveArgs,
};
use crate::config::{ChannelConfig, parse_supported_platform};
use crate::elf_audit::{ElfAuditRequest, ElfAuditResult};
use crate::error::{EXIT_OK, PkgError, Result};
use crate::exceptions::{Exception, read_exceptions};
use crate::extract::{ExtractRequest, ExtractResult, ExtractSource, ExtractSummary};
use crate::fetch::{FetchRequest, FetchResult, FetchSummary};
use crate::load_check::{LoadCheckRequest, LoadCheckResult};
use crate::materialize::{MaterializeRequest, MaterializeResult, MaterializeSummary};
use crate::output::{CliOutput, emit, error_json, render_schema};
use crate::project::ProjectManifest;
use crate::sbom::{SbomRequest, SbomResult, SbomSummary};
use crate::solve::{SolveRequest, SolveResult, SolveSummary};

pub async fn run_args<I, T>(args: I) -> CliOutput
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                return CliOutput {
                    stdout: err.to_string(),
                    stderr: String::new(),
                    code: EXIT_OK,
                };
            }
            let err = PkgError::Usage(err.to_string());
            // `clap` refused the arguments, thus no parsed `--json` flag exists. A usage error
            // is still a result for a caller that asked for JSON.
            let json = args.iter().skip(1).any(|arg| arg == "--json");
            return CliOutput {
                stdout: if json {
                    error_json(&err)
                } else {
                    String::new()
                },
                stderr: format!("{err}\n"),
                code: err.code(),
            };
        }
    };

    match cli.command {
        Commands::Solve(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<SolveResult>();
            }
            let output_path = args.output.clone();
            let run = execute_solve(args).await;
            emit(output.json, run, |run| {
                let stale_lock = output_path
                    .is_file()
                    .then(|| output_path.display().to_string());
                SolveResult::from_run(run, stale_lock)
            })
        }
        Commands::Fetch(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<FetchResult>();
            }
            emit(
                output.json,
                execute_fetch(args).await,
                FetchResult::from_run,
            )
        }
        Commands::Materialize(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<MaterializeResult>();
            }
            emit(
                output.json,
                execute_materialize(args).await,
                MaterializeResult::from_run,
            )
        }
        Commands::Extract(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<ExtractResult>();
            }
            emit(
                output.json,
                execute_extract(args).await,
                ExtractResult::from_run,
            )
        }
        Commands::LoadCheck(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<LoadCheckResult>();
            }
            emit(
                output.json,
                execute_load_check(args).await,
                LoadCheckResult::from_run,
            )
        }
        Commands::ElfAudit(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<ElfAuditResult>();
            }
            emit(
                output.json,
                execute_elf_audit(args),
                ElfAuditResult::from_run,
            )
        }
        Commands::Sbom(args) => {
            let output = args.output_args;
            if output.json_schema {
                return schema_output::<SbomResult>();
            }
            emit(output.json, execute_sbom(args).await, SbomResult::from_run)
        }
        Commands::Install(step) => install::cli::run(step).await,
    }
}

pub(crate) fn schema_output<T: schemars::JsonSchema>() -> CliOutput {
    CliOutput {
        stdout: render_schema::<T>(),
        stderr: String::new(),
        code: EXIT_OK,
    }
}

pub(crate) fn parse_cli_platform(raw: Option<&str>) -> Result<Option<rattler_conda_types::Subdir>> {
    raw.map(parse_supported_platform)
        .transpose()
        .map_err(|err| PkgError::Usage(format!("invalid --platform {err}")))
}

fn parse_cli_platforms(
    raw_platforms: &[String],
) -> Result<Option<Vec<rattler_conda_types::Subdir>>> {
    if raw_platforms.is_empty() {
        return Ok(None);
    }
    let mut parsed = Vec::with_capacity(raw_platforms.len());
    for raw in raw_platforms {
        let platform = parse_supported_platform(raw)
            .map_err(|err| PkgError::Usage(format!("invalid --platform {err}")))?;
        if !parsed.contains(&platform) {
            parsed.push(platform);
        }
    }
    Ok(Some(parsed))
}

fn read_optional_exceptions(path: Option<&Path>) -> Result<Vec<Exception>> {
    path.map_or_else(|| Ok(Vec::new()), read_exceptions)
}

async fn execute_load_check(args: LoadCheckArgs) -> Result<load_check::LoadCheckSummary> {
    let mut request =
        LoadCheckRequest::new(args.prefixes, args.pkg_cache, args.r_batch_size, args.jobs)?;
    request.exceptions = read_optional_exceptions(args.exceptions.as_deref())?;
    load_check::run_load_check(request).await
}

fn execute_elf_audit(args: ElfAuditArgs) -> Result<elf_audit::ElfAuditSummary> {
    let mut request = ElfAuditRequest::new(args.prefixes, args.pkg_cache)?;
    request.exceptions = read_optional_exceptions(args.exceptions.as_deref())?;
    elf_audit::audit_prefixes(&request)
}

async fn execute_sbom(args: SbomArgs) -> Result<SbomSummary> {
    let platforms = parse_cli_platforms(&args.platforms)?;

    let environments = if args.environments.is_empty() {
        None
    } else {
        let mut deduped = Vec::with_capacity(args.environments.len());
        for name in args.environments {
            if !deduped.contains(&name) {
                deduped.push(name);
            }
        }
        Some(deduped)
    };

    sbom::generate_sbom(SbomRequest {
        lockfile_path: args.lockfile,
        output_path: args.output,
        platforms,
        environments,
        pkg_cache: args.pkg_cache,
        attestations: args.attestations,
    })
    .await
}

async fn execute_solve(args: SolveArgs) -> Result<SolveSummary> {
    let cli_platforms = parse_cli_platforms(&args.platforms)?;

    let config = match args.config.as_deref() {
        Some(path) => ChannelConfig::from_file(path)?,
        None => ChannelConfig::default(),
    };
    let manifest = ProjectManifest::from_file(&args.project)?;
    let platforms = cli_platforms.or_else(|| manifest.platforms.clone());

    let envs_dir = args.envs_dir.unwrap_or_else(|| {
        args.output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join("envs")
    });

    let request = SolveRequest {
        base_lock_path: args.base_lock,
        output_lock_path: args.output,
        envs_dir,
        config,
        manifest,
        platforms,
        cache_dir: args.cache_dir,
        installed: solve::InstalledProject::default(),
        solves_for_holders: solve::MAX_SOLVES_FOR_HOLDERS,
        reports_older_of: None,
        searches_for_newer: solve::MAX_SEARCHES_FOR_NEWER,
        for_conda: std::collections::BTreeSet::new(),
    };

    solve::solve_project(request).await
}

async fn execute_fetch(args: FetchArgs) -> Result<FetchSummary> {
    let platform = parse_cli_platform(args.platform.as_deref())?;
    let out_dir = args
        .out
        .ok_or_else(|| PkgError::Usage("`--out` is required".to_string()))?;
    fetch::fetch_archives(FetchRequest {
        lock_path: args.lock,
        base_lock_path: args.base_lock,
        environment: args.env,
        platform,
        out_dir,
        local_dirs: Vec::new(),
    })
    .await
}

async fn execute_materialize(args: MaterializeArgs) -> Result<MaterializeSummary> {
    let platform = parse_cli_platform(args.platform.as_deref())?;

    let pkg_cache_dir = args
        .pkg_cache
        .ok_or_else(|| PkgError::Usage("`--pkg-cache` is required".to_string()))?;
    let request = MaterializeRequest {
        lock_path: args.lock,
        pkg_cache_dir,
        custom_pkgs_dir: args.custom_pkgs,
        environment: args.env,
        prefix: args.prefix,
        platform,
        base: args.base,
    };

    materialize::materialize_prefix(request).await
}

async fn execute_extract(args: ExtractArgs) -> Result<ExtractSummary> {
    let platform = parse_cli_platform(args.platform.as_deref())?;

    let out_dir = args
        .out
        .ok_or_else(|| PkgError::Usage("`--out` is required".to_string()))?;

    let source = if !args.archives.is_empty() {
        ExtractSource::Archives(args.archives)
    } else if let Some(lock_path) = args.lock {
        if args.archives_dirs.is_empty() {
            return Err(PkgError::Usage(
                "at least one `--archives-dir` is required with `--lock`".to_string(),
            ));
        }
        let environments = if args.envs.is_empty() {
            vec!["default".to_string()]
        } else {
            let mut deduped = Vec::with_capacity(args.envs.len());
            for name in args.envs {
                if !deduped.contains(&name) {
                    deduped.push(name);
                }
            }
            deduped
        };
        ExtractSource::Lockfile {
            lock_path,
            archives_dirs: args.archives_dirs,
            environments,
            built_wheels: args.wheels,
        }
    } else {
        return Err(PkgError::Usage(
            "either `--lock` (with `--archives-dir`) or `--archive` is required".to_string(),
        ));
    };

    extract::extract_pkg_cache(ExtractRequest {
        source,
        out_dir,
        platform,
    })
    .await
}
