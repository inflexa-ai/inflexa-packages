use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::error::{
    EXIT_ATTESTATION, EXIT_CONFLICT, EXIT_ERROR, EXIT_NETWORK, EXIT_NOT_IMPLEMENTED, EXIT_OK,
    EXIT_REPAIR, EXIT_USAGE, exit_codes_help,
};
use crate::load_check::DEFAULT_R_BATCH_SIZE;
use crate::materialize::{DEFAULT_ENV_PREFIX, TOOLS_ENV_PREFIX};
use crate::repair::Repair;

#[derive(Debug, Parser)]
#[command(
    name = "inflexa-pkg",
    version,
    about = "Static orchestrator binary for Inflexa package environments",
    after_help = exit_codes_help(&[
        EXIT_OK, EXIT_ERROR, EXIT_USAGE, EXIT_CONFLICT, EXIT_NETWORK, EXIT_NOT_IMPLEMENTED,
        EXIT_ATTESTATION, EXIT_REPAIR,
    ])
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Resolve `project.toml` against a base `pixi.lock` with Tier 1-4 conflict resolution
    Solve(SolveArgs),
    /// Download the archives of one environment of a lockfile that the base catalog does not have
    Fetch(FetchArgs),
    /// Assemble `/opt/env` or `/opt/tools` offline from a solved lockfile, `pkg-cache/`, and `custom-pkgs/`
    Materialize(MaterializeArgs),
    /// Extract verified `.conda`, `.tar.bz2`, and `.whl` archives into an unpacked `pkg-cache/` directory
    Extract(ExtractArgs),
    /// Run offline Python, R, and CLI import/load checks on a prefix
    LoadCheck(LoadCheckArgs),
    /// Audit ELF binaries and shared libraries in a prefix
    ElfAudit(ElfAuditArgs),
    /// Emit a deterministic CycloneDX 1.6 SBOM from a solved lockfile
    Sbom(SbomArgs),
    /// Install packages into one project, in steps that run in containers of their own
    #[command(subcommand)]
    Install(InstallStep),
}

#[derive(Debug, Subcommand)]
pub enum InstallStep {
    /// Add the requests to the project, solve what needs no build, and write the recipes
    Plan(Box<InstallPlanArgs>),
    /// Build the planned recipes. It runs code of strangers
    Build(InstallBuildArgs),
    /// Solve the project with the built packages, and collect each archive
    Lock(InstallLockArgs),
    /// Write the new packages as layers on the ready environments of the base, for `check --ready`
    Layer(InstallLayerArgs),
    /// Load the new packages. It runs code of strangers, and it is no security gate
    Check(InstallCheckArgs),
    /// Make the checked generation the active one
    Activate(InstallActivateArgs),
}

#[derive(Debug, Args)]
pub struct InstallDirArgs {
    /// The folder of the project, with its generations `gen-<N>`
    #[arg(long, required_unless_present = "json_schema")]
    pub project: Option<PathBuf>,

    /// The name of this install: each step uses `<project>/.install-<id>`
    #[arg(long, required_unless_present = "json_schema")]
    pub id: Option<String>,
}

#[derive(Debug, Args)]
pub struct InstallPlanArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    #[command(flatten)]
    pub dir: InstallDirArgs,

    /// The lockfile of the base image
    #[arg(long, default_value = "/base/base.lock")]
    pub base_lock: PathBuf,

    /// The lock of the R packages of the catalog
    #[arg(long, default_value = "/usr/local/share/inflexa/r-lock.json")]
    pub r_lock: PathBuf,

    /// The cache of the package indexes
    #[arg(long, default_value = "/cache")]
    pub cache_dir: PathBuf,

    /// TOML channel configuration; the default adds the channel of Inflexa to `solve`
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Target platform subdir (defaults to the current host platform)
    #[arg(long)]
    pub platform: Option<String>,

    /// The named environment of `--conda`, `--pypi`, and `--remove` (defaults to `/opt/env`)
    #[arg(long)]
    pub env: Option<String>,

    /// A conda package, such as `numpy` or `numpy >=2.5` (repeatable)
    #[arg(long)]
    pub conda: Vec<String>,

    /// A PyPI package, such as `polars` or `polars[numpy]>=1` (repeatable)
    #[arg(long)]
    pub pypi: Vec<String>,

    /// A command-line tool of conda-forge or bioconda for `/opt/tools` (repeatable)
    #[arg(long)]
    pub tool: Vec<String>,

    /// An R package of CRAN (repeatable)
    #[arg(long)]
    pub cran: Vec<String>,

    /// An R package of Bioconductor (repeatable)
    #[arg(long)]
    pub bioc: Vec<String>,

    /// An R package of GitHub, `owner/repo[/subdir][@ref]` (repeatable)
    #[arg(long)]
    pub github: Vec<String>,

    /// Take the request for a package out of the project, by its name, or by `conda:<name>`,
    /// `pypi:<name>`, or `tool:<name>` (repeatable)
    #[arg(long)]
    pub remove: Vec<String>,

    /// Build each new R package, also when a channel has it
    #[arg(long)]
    pub build: bool,

    /// Change the recipe of an R package that this install builds (repeatable):
    /// `r-<name>=library:<library>`, `r-<name>=package:r-<name>`, or `r-<name>=script`. The result of a
    /// failed `build` has the possible ones, and the project keeps the ones of a successful install.
    /// `r-<name>=data:<R code>` runs the code at the end of the build with the network, and the files that
    /// it writes below `~` become a part of the package
    #[arg(long = "repair")]
    pub repairs: Vec<Repair>,

    /// The result of a failed `build` of the same requests that has one possible repair. The plan takes
    /// it, and the repairs of that build
    #[arg(long)]
    pub after: Option<PathBuf>,

    /// The claims of a person about each license that is not clear (exit code 6). Only a person can make
    /// a claim, and never an agent. The JSON file has `schema` 1 and `attestations`, a list with
    /// `ecosystem`, `name`, and `license_sha256` of the result, `claim` (`owner`, `organization`, or
    /// `license-permits-use`), `person` (an opaque id), and `date` (YYYY-MM-DD)
    #[arg(long)]
    pub attestations: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct InstallBuildArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// The folder `build/in` of the install
    #[arg(long = "in", required_unless_present = "json_schema")]
    pub input: Option<PathBuf>,

    /// The folder `build/out` of the install
    #[arg(long, required_unless_present = "json_schema")]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct InstallLockArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    #[command(flatten)]
    pub dir: InstallDirArgs,

    /// The lockfile of the base image
    #[arg(long, default_value = "/base/base.lock")]
    pub base_lock: PathBuf,

    /// The cache of the package indexes
    #[arg(long, default_value = "/cache")]
    pub cache_dir: PathBuf,

    /// The channel configuration of `plan`
    #[arg(long)]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct InstallLayerArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    #[command(flatten)]
    pub dir: InstallDirArgs,

    /// The base image, with `base.lock`, `manifest.json`, `pkg-cache/`, `base-env/`, and `base-tools/`
    #[arg(long, default_value = "/base")]
    pub base: PathBuf,

    /// An empty folder that receives the layer of `default`
    #[arg(long, default_value = DEFAULT_ENV_PREFIX)]
    pub env_prefix: PathBuf,

    /// An empty folder that receives the layer of `tools`
    #[arg(long, default_value = TOOLS_ENV_PREFIX)]
    pub tools_prefix: PathBuf,
}

#[derive(Debug, Args)]
pub struct InstallCheckArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    #[command(flatten)]
    pub dir: InstallDirArgs,

    /// The lockfile of the base image
    #[arg(long, default_value = "/base/base.lock")]
    pub base_lock: PathBuf,

    /// The unpacked packages of the base image
    #[arg(long, default_value = "/base/pkg-cache")]
    pub pkg_cache: PathBuf,

    /// The accepted failures of the catalog
    #[arg(long, default_value = "/usr/local/share/inflexa/check-exceptions.toml")]
    pub exceptions: PathBuf,

    /// The prefix of this environment is complete and stays as it is: the layer of `layer` on the
    /// ready environment of the base. `default` or `tools` (repeatable)
    #[arg(long, value_parser = ["default", "tools"])]
    pub ready: Vec<String>,

    /// An empty folder that receives `default` and then each named environment
    #[arg(long, default_value = DEFAULT_ENV_PREFIX)]
    pub env_prefix: PathBuf,

    /// An empty folder that receives `tools`
    #[arg(long, default_value = TOOLS_ENV_PREFIX)]
    pub tools_prefix: PathBuf,
}

#[derive(Debug, Args)]
pub struct InstallActivateArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    #[command(flatten)]
    pub dir: InstallDirArgs,

    /// The JSON result of `check`
    #[arg(long, required_unless_present = "json_schema")]
    pub check: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Args)]
pub struct OutputArgs {
    /// Print the result as one JSON document on stdout, and the human text on stderr
    #[arg(long, conflicts_with = "json_schema")]
    pub json: bool,

    /// Print the JSON Schema of the `--json` result and exit
    #[arg(long)]
    pub json_schema: bool,
}

#[derive(Debug, Args)]
pub struct SbomArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// Path to the solved lockfile in `pixi.lock` format
    #[arg(long, default_value = "pixi.lock")]
    pub lockfile: PathBuf,

    /// Output path for the CycloneDX 1.6 JSON SBOM
    #[arg(long, default_value = "sbom.cdx.json")]
    pub output: PathBuf,

    /// Target platform(s) to include (repeatable; defaults to all platforms in the lockfile)
    #[arg(long = "platform")]
    pub platforms: Vec<String>,

    /// Environment(s) to include (repeatable; defaults to all environments in the lockfile)
    #[arg(long = "environment")]
    pub environments: Vec<String>,

    /// Read the metadata and the license files of unpacked PyPI wheels from `pkg-cache/` offline (zero network requests)
    #[arg(long)]
    pub pkg_cache: Option<PathBuf>,

    /// The `attestations.json` of a generation. The SBOM names each claim, and an attested package can
    /// have no license
    #[arg(long)]
    pub attestations: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct SolveArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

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

#[derive(Debug, Args)]
pub struct FetchArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// Path to the solved lockfile (`project.lock` or `envs/<name>.lock`)
    #[arg(long, default_value = "project.lock")]
    pub lock: PathBuf,

    /// Path to the base lockfile; an archive of its `default` or `tools` is not downloaded
    #[arg(long, default_value = "pixi.lock")]
    pub base_lock: PathBuf,

    /// Environment name in the lockfile (`default`, `tools`, or a named environment)
    #[arg(long, default_value = "default")]
    pub env: String,

    /// Target platform subdir (defaults to the current host platform)
    #[arg(long)]
    pub platform: Option<String>,

    /// Output directory for `materialize --custom-pkgs` (must not already exist unless empty)
    #[arg(long, required_unless_present = "json_schema")]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct MaterializeArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// Path to the solved lockfile in `pixi.lock` format (`project.lock`, `base.lock`, or `envs/<name>.lock`)
    #[arg(long, default_value = "project.lock")]
    pub lock: PathBuf,

    /// Path to the unpacked immutable `pkg-cache/` directory
    #[arg(long, required_unless_present = "json_schema")]
    pub pkg_cache: Option<PathBuf>,

    /// Optional path to the per-project `custom-pkgs/` directory with `.conda`, `.tar.bz2`, or `.whl` archives for `--env`
    #[arg(long)]
    pub custom_pkgs: Option<PathBuf>,

    /// Environment name in the lockfile to materialize (`default`, `tools`, or a named environment)
    #[arg(long, default_value = "default")]
    pub env: String,

    /// The base image, with `base.lock`, `manifest.json`, `base-env/`, and `base-tools/`: write only
    /// what its ready environment does not have, when the two together are the complete environment
    #[arg(long)]
    pub base: Option<PathBuf>,

    /// Target prefix directory (defaults to `/opt/env` for `default` and `/opt/tools` for `tools`)
    #[arg(long)]
    pub prefix: Option<PathBuf>,

    /// Target platform subdir (defaults to the current host platform)
    #[arg(long)]
    pub platform: Option<String>,
}

#[derive(Debug, Args)]
pub struct ExtractArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// Path to the solved lockfile in `pixi.lock` format (mutually exclusive with `--archive`)
    #[arg(long, conflicts_with = "archives")]
    pub lock: Option<PathBuf>,

    /// Path(s) to content-addressed archive store(s) (`<dir>/conda/<sha256>.{conda,tar.bz2}`, `<dir>/pypi/<sha256>.whl`) (repeatable)
    #[arg(long = "archives-dir", conflicts_with = "archives")]
    pub archives_dirs: Vec<PathBuf>,

    /// Standalone `.conda`, `.tar.bz2`, or `.whl` archive to verify and extract (repeatable; mutually exclusive with `--lock`)
    #[arg(long = "archive", conflicts_with = "lock")]
    pub archives: Vec<PathBuf>,

    /// Target output `pkg-cache/` directory (created fresh; must not already exist unless empty)
    #[arg(long, required_unless_present = "json_schema")]
    pub out: Option<PathBuf>,

    /// Target platform subdir (defaults to the current host platform)
    #[arg(long)]
    pub platform: Option<String>,

    /// Environment(s) to extract from `--lock` (repeatable; defaults to `default`)
    #[arg(long = "env", conflicts_with = "archives")]
    pub envs: Vec<String>,

    /// Prebuilt PyPI `.whl` archive for a locked sdist in `--lock` (repeatable)
    #[arg(long = "wheel", conflicts_with = "archives")]
    pub wheels: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct LoadCheckArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// Materialized prefix to check, such as `/opt/env` or `/opt/tools` (repeatable)
    #[arg(long = "prefix", required_unless_present = "json_schema")]
    pub prefixes: Vec<PathBuf>,

    /// Read-only `pkg-cache/` that `materialize` linked the prefix to in symlink mode; symlinks into it are permitted
    #[arg(long)]
    pub pkg_cache: Option<PathBuf>,

    /// `check-exceptions.toml`: accept each failure that has a row, and fail for each row that has no failure
    #[arg(long)]
    pub exceptions: Option<PathBuf>,

    /// R namespaces loaded per `Rscript` process; one process for all hits the DLL cap of R
    #[arg(long, default_value_t = DEFAULT_R_BATCH_SIZE)]
    pub r_batch_size: usize,

    /// Concurrent child processes; defaults to available CPU parallelism
    #[arg(long)]
    pub jobs: Option<usize>,
}

#[derive(Debug, Args)]
pub struct ElfAuditArgs {
    #[command(flatten)]
    pub output_args: OutputArgs,

    /// Materialized prefix to audit, such as `/opt/env` or `/opt/tools` (repeatable)
    #[arg(long = "prefix", required_unless_present = "json_schema")]
    pub prefixes: Vec<PathBuf>,

    /// Read-only `pkg-cache/` that `materialize` linked the prefix to in symlink mode; symlinks into it are permitted
    #[arg(long)]
    pub pkg_cache: Option<PathBuf>,

    /// `check-exceptions.toml`: accept each failure that has a row, and fail for each row that has no failure
    #[arg(long)]
    pub exceptions: Option<PathBuf>,
}
