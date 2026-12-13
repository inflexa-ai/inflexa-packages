use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::error::EXIT_CODES_HELP;

#[derive(Debug, Parser)]
#[command(
    name = "inflexa-pkg",
    version,
    about = "Static orchestrator binary for Inflexa package environments",
    after_help = EXIT_CODES_HELP
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Resolve `project.toml` against a base `pixi.lock` with Tier 1-4 conflict resolution
    Solve(SolveArgs),
    /// Assemble `/opt/env` or `/opt/tools` offline from a solved lockfile (tracked in #13)
    Materialize,
    /// Run offline Python, R, and CLI import/load checks on a prefix (tracked in #14)
    LoadCheck,
    /// Audit ELF binaries and shared libraries in a prefix (tracked in #14)
    ElfAudit,
    /// Emit a deterministic CycloneDX 1.6 SBOM from a solved lockfile (tracked in #15)
    Sbom,
}

#[derive(Debug, Args)]
pub struct SolveArgs {
    /// Path to the base lockfile in `pixi.lock` format
    #[arg(long, default_value = "pixi.lock")]
    pub base_lock: PathBuf,

    /// Path to the project package manifest (`project.toml`)
    #[arg(long, default_value = "project.toml")]
    pub project: PathBuf,

    /// Output path for the solved `project.lock`
    #[arg(long, default_value = "project.lock")]
    pub output: PathBuf,

    /// Directory for Tier 3 named environment lockfiles (`envs/<name>.lock`)
    #[arg(long)]
    pub envs_dir: Option<PathBuf>,

    /// Optional TOML channel configuration file
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Target platform(s) to solve (repeatable; defaults to `project.toml` or `base.lock`)
    #[arg(long = "platform")]
    pub platforms: Vec<String>,

    /// Optional cache directory for repodata and PyPI metadata
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,
}
