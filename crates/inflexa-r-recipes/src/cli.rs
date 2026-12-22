use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::error::{EXIT_CODES_HELP, RecipeError, Result};
use crate::fetch::HttpFetch;
use crate::generate::{GenerateReport, GenerateRequest, generate, validate_request};

#[derive(Debug, Parser)]
#[command(
    name = "inflexa-r-recipes",
    version,
    about = "CRAN, Bioconductor, GitHub, and git R-to-conda recipe generator",
    after_help = EXIT_CODES_HELP
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Write a `recipe.yaml` for each R package of the closure of the roots
    Generate(GenerateArgs),
}

#[derive(Debug, Args)]
pub struct GenerateArgs {
    /// The R sources of the catalog, such as `r-sources.toml`
    #[arg(long)]
    pub sources: Option<PathBuf>,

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

    /// The channel whose existing packages are skipped, as a URL
    #[arg(long)]
    pub channel: Option<String>,

    /// The pinned archives of conda-forge and bioconda whose recipes give the
    /// build facts of the compiled packages, such as `r-published.json`
    #[arg(long)]
    pub published: Option<PathBuf>,

    /// Pin the newest published archive of each compiled package of the
    /// catalog, and write the file of `--published`
    #[arg(long)]
    pub update_published: bool,

    /// The directory that receives `r-<name>/recipe.yaml`
    #[arg(long, default_value = "recipes")]
    pub out: PathBuf,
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
            let report = execute_generate(args).await?;
            Ok(Some(report.to_string()))
        }
    }
}

async fn execute_generate(args: GenerateArgs) -> Result<GenerateReport> {
    let request = validate_request(&GenerateRequest {
        sources_path: args.sources,
        cran_roots: args.cran,
        bioc_roots: args.bioc,
        github_roots: args.github,
        channel: args.channel,
        published_path: args.published,
        update_published: args.update_published,
        out_dir: args.out,
    })?;
    generate(&request, &HttpFetch::new()?).await
}
