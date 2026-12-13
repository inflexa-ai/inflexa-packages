pub mod cli;
pub mod config;
pub mod error;
pub mod project;
pub mod solve;

use std::ffi::OsString;
use std::path::Path;

use clap::Parser;
use clap::error::ErrorKind;

use crate::cli::{Cli, Commands, SolveArgs};
use crate::config::{ChannelConfig, parse_supported_platform};
use crate::error::{PkgError, Result};
use crate::project::ProjectManifest;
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
        Commands::Materialize => Err(PkgError::NotImplemented {
            command: "materialize",
            issue: 13,
        }),
        Commands::LoadCheck => Err(PkgError::NotImplemented {
            command: "load-check",
            issue: 14,
        }),
        Commands::ElfAudit => Err(PkgError::NotImplemented {
            command: "elf-audit",
            issue: 14,
        }),
        Commands::Sbom => Err(PkgError::NotImplemented {
            command: "sbom",
            issue: 15,
        }),
    }
}

async fn execute_solve(args: SolveArgs) -> Result<SolveSummary> {
    let cli_platforms = if args.platforms.is_empty() {
        None
    } else {
        let mut parsed = Vec::with_capacity(args.platforms.len());
        for raw in &args.platforms {
            let platform = parse_supported_platform(raw)
                .map_err(|err| PkgError::Usage(format!("invalid --platform {err}")))?;
            if !parsed.contains(&platform) {
                parsed.push(platform);
            }
        }
        Some(parsed)
    };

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
