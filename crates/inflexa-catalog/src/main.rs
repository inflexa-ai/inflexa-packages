use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use inflexa_catalog::lock::verify_lock_file;
use inflexa_catalog::r_sources::validate_r_sources_file;
use inflexa_catalog::{CatalogError, Result};

fn main() -> ExitCode {
    match run(env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn run<I: Iterator<Item = String>>(mut args: I) -> Result<()> {
    let Some(cmd) = args.next() else {
        return Err(CatalogError::Usage(usage()));
    };

    match cmd.as_str() {
        "check-r-sources" => {
            let Some(path) = parse_path_arg(args, "r-sources.toml")? else {
                println!("{}", usage());
                return Ok(());
            };
            validate_r_sources_file(&path)?;
            println!("r-sources valid: {path:?}");
            Ok(())
        }
        "check-lock" => {
            let Some(path) = parse_path_arg(args, "pixi.lock")? else {
                println!("{}", usage());
                return Ok(());
            };
            verify_lock_file(&path)?;
            println!("lockfile valid: {path:?}");
            Ok(())
        }
        "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(CatalogError::Usage(format!(
            "unknown subcommand {other:?}\n\n{}",
            usage()
        ))),
    }
}

fn parse_path_arg<I: Iterator<Item = String>>(
    mut args: I,
    default: &str,
) -> Result<Option<PathBuf>> {
    let mut path = PathBuf::from(default);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--path" => {
                let value = args.next().ok_or_else(|| {
                    CatalogError::Usage(format!("missing value for --path\n\n{}", usage()))
                })?;
                path = PathBuf::from(value);
            }
            "--help" | "-h" => return Ok(None),
            other => {
                return Err(CatalogError::Usage(format!(
                    "unknown flag {other:?}\n\n{}",
                    usage()
                )));
            }
        }
    }
    Ok(Some(path))
}

fn usage() -> String {
    "\
Usage:
  inflexa-catalog check-r-sources [--path r-sources.toml]
  inflexa-catalog check-lock [--path pixi.lock]"
        .to_string()
}
