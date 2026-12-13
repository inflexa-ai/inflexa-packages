pub mod cli;
pub mod config;
pub mod elf_audit;
pub mod error;
pub mod load_check;
mod lockfile;
pub mod materialize;
pub mod project;
pub mod sbom;
pub mod solve;

use std::ffi::OsString;
use std::path::Path;

use clap::Parser;
use clap::error::ErrorKind;

use crate::cli::{
    Cli, Commands, ElfAuditArgs, LoadCheckArgs, MaterializeArgs, SbomArgs, SolveArgs,
};
use crate::config::{ChannelConfig, parse_supported_platform};
use crate::elf_audit::ElfAuditRequest;
use crate::error::{PkgError, Result};
use crate::load_check::LoadCheckRequest;
use crate::materialize::{MaterializeRequest, MaterializeSummary};
use crate::project::ProjectManifest;
use crate::sbom::{SbomRequest, SbomSummary};
use crate::solve::{SolveRequest, SolveSummary};

pub async fn run_args<I, T>(args: I) -> Result<Option<String>>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                return Ok(Some(err.to_string()));
            }
            return Err(PkgError::Usage(err.to_string()));
        }
    };

    match cli.command {
        Commands::Solve(solve_args) => {
            let summary = execute_solve(solve_args).await?;
            Ok(Some(summary.format_report()))
        }
        Commands::Materialize(materialize_args) => {
            let summary = execute_materialize(materialize_args).await?;
            Ok(Some(summary.format_report()))
        }
        Commands::LoadCheck(args) => {
            let summary = execute_load_check(args).await?;
            Ok(Some(summary.format_report()))
        }
        Commands::ElfAudit(args) => {
            let summary = execute_elf_audit(args)?;
            Ok(Some(summary.format_report()))
        }
        Commands::Sbom(sbom_args) => {
            let summary = execute_sbom(sbom_args).await?;
            Ok(Some(summary.format_report()))
        }
    }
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

async fn execute_load_check(args: LoadCheckArgs) -> Result<load_check::LoadCheckSummary> {
    let request = LoadCheckRequest::new(args.prefixes, args.r_batch_size, args.jobs)?;
    load_check::run_load_check(request).await
}

fn execute_elf_audit(args: ElfAuditArgs) -> Result<elf_audit::ElfAuditSummary> {
    let request = ElfAuditRequest::new(args.prefixes)?;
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
    };

    solve::solve_project(request).await
}

async fn execute_materialize(args: MaterializeArgs) -> Result<MaterializeSummary> {
    let platform = match args.platform.as_deref() {
        Some(raw) => Some(
            parse_supported_platform(raw)
                .map_err(|err| PkgError::Usage(format!("invalid --platform {err}")))?,
        ),
        None => None,
    };

    let request = MaterializeRequest {
        lock_path: args.lock,
        pkg_cache_dir: args.pkg_cache,
        custom_pkgs_dir: args.custom_pkgs,
        environment: args.env,
        prefix: args.prefix,
        platform,
    };

    materialize::materialize_prefix(request).await
}
