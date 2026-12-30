use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use inflexa_pkg::error::exit_codes_help;
use inflexa_pkg::repair::Repair;

use crate::error::{EXIT_ERROR, EXIT_NETWORK, EXIT_OK, EXIT_USAGE, RecipeError, Result};
use crate::fetch::HttpFetch;
use crate::generate::{GenerateReport, GenerateRequest, generate, validate_request};
use crate::lock::{LockRequest, lock};

#[derive(Debug, Parser)]
#[command(
    name = "inflexa-r-recipes",
    version,
    about = "CRAN, Bioconductor, GitHub, and git R-to-conda recipe generator",
    after_help = exit_codes_help(&[EXIT_OK, EXIT_ERROR, EXIT_USAGE, EXIT_NETWORK])
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Write a `recipe.yaml` for each R package of the closure of the roots
    Generate(GenerateArgs),
    /// Add to `r-lock.json` what `r-sources.toml` has and the lock does not,
    /// and keep each other row
    Lock(LockArgs),
}

#[derive(Debug, Args)]
pub struct LockArgs {
    #[arg(long, default_value = "r-sources.toml")]
    pub sources: PathBuf,

    #[arg(long, default_value = "r-lock.json")]
    pub lock: PathBuf,

    /// An R package that moves to its newest version (repeatable)
    #[arg(long)]
    pub update: Vec<String>,

    /// Move each package to its newest version
    #[arg(long, conflicts_with = "update")]
    pub update_all: bool,
}

#[derive(Debug, Args)]
pub struct GenerateArgs {
    /// The R sources of the catalog, such as `r-sources.toml`. It needs
    /// `--lock` and goes with no other root
    #[arg(long)]
    pub sources: Option<PathBuf>,

    /// The lock of the catalog, such as `r-lock.json`. With `--sources`, it
    /// gives each package. With other roots, each locked package keeps its
    /// version and gets no recipe
    #[arg(long)]
    pub lock: Option<PathBuf>,

    /// A root of the CRAN index (repeatable), in any case; a name that the
    /// index lacks resolves to the newest archive of the CRAN `Archive/`
    /// directory, in the case that CRAN uses
    #[arg(long = "cran")]
    pub cran: Vec<String>,

    /// A root of the Bioconductor indexes (repeatable)
    #[arg(long = "bioc")]
    pub bioc: Vec<String>,

    /// A GitHub source, `owner/repo[/subdir]` or `owner/repo[/subdir]@ref`
    /// (repeatable); a tag or branch resolves to a commit, which the recipe
    /// pins
    #[arg(long = "github")]
    pub github: Vec<String>,

    /// A change of the recipe of one package (repeatable): `r-<name>=library:<library>`,
    /// `r-<name>=package:r-<name>`, `r-<name>=script`, or `r-<name>=data:<R code>`. One with no effect
    /// is a line of the report
    #[arg(long = "repair", conflicts_with = "sources")]
    pub repairs: Vec<Repair>,

    /// The channel whose existing packages are skipped, as a URL
    #[arg(long)]
    pub channel: Option<String>,

    /// `corrections.toml`, the build number of each corrected package
    #[arg(long)]
    pub corrections: Option<PathBuf>,

    /// The directory that receives `r-<name>/recipe.yaml`
    #[arg(long, default_value = "recipes")]
    pub out: PathBuf,

    /// Print the report as one JSON document, with each package of the closure
    #[arg(long)]
    pub json: bool,
}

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
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                return Ok(Some(err.to_string()));
            }
            return Err(RecipeError::usage(err.to_string()));
        }
    };
    match cli.command {
        Commands::Generate(args) => {
            let json = args.json;
            let report = execute_generate(args).await?;
            Ok(Some(if json {
                report.to_json()
            } else {
                report.to_string()
            }))
        }
        Commands::Lock(args) => {
            let request = LockRequest {
                sources_path: args.sources,
                lock_path: args.lock,
                update: args.update,
                update_all: args.update_all,
            };
            let report = lock(&request, &HttpFetch::new()?).await?;
            Ok(Some(report.to_string()))
        }
    }
}

async fn execute_generate(args: GenerateArgs) -> Result<GenerateReport> {
    let request = validate_request(&GenerateRequest {
        sources_path: args.sources,
        lock_path: args.lock,
        cran_roots: args.cran,
        bioc_roots: args.bioc,
        github_roots: args.github,
        repairs: args.repairs,
        channel: args.channel,
        corrections_path: args.corrections,
        out_dir: args.out,
    })?;
    generate(&request, &HttpFetch::new()?).await
}
