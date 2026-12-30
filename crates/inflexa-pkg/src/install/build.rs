use std::ffi::OsString;
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use rattler_conda_types::Subdir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::channels::local_channel;
use super::failure::{Knowledge, OfRecipe, SILENCE};
use super::jobs::{CPU_COUNT, jobs};
use super::log::{Outcome, run};
use super::{read_json, write_json};
use crate::error::{PkgError, Result, canonical_dir, sanitize_single_line};
use crate::output::Report;

const BUILD_FILE: &str = "build.json";
pub(super) const RECIPES_DIR: &str = "recipes";
const BUILDER: &str = "rattler-build";

const GIB: u64 = 1 << 30;
/// A source that is not larger builds with no check of the disk: the disk that its build needs depends
/// more on the packages of `host` and on the compilers.
const LARGE_SOURCE: u64 = GIB;

/// What the build reads. `plan` writes it only when a package needs a build.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BuildInput {
    pub(super) platform: Subdir,
    /// Each one comes after the recipes of the packages that it needs.
    pub(super) recipes: Vec<RecipeInput>,
    /// The channels of each recipe, after its own ones: a URL, or a path in the input folder. The
    /// first one has the highest priority.
    pub(super) channels: Vec<String>,
    /// For the cause of a failure.
    pub(super) knowledge: Knowledge,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecipeInput {
    pub(super) name: String,
    pub(super) facts: OfRecipe,
    /// The channels with the `host` that the plan solved, and with nothing else.
    pub(super) channels: Vec<String>,
}

impl BuildInput {
    pub(super) fn write(&self, dir: &Path) -> Result<()> {
        write_json(&dir.join(BUILD_FILE), self)
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BuildSummary {
    pub archives: Vec<String>,
}

impl Report for BuildSummary {
    fn format_report(&self) -> String {
        format!("built {} packages\n", self.archives.len())
    }
}

/// An estimate of the disk that the builds can use, from the unpacked sizes of their sources. The
/// archive, the unpacked source, and the package of each one stay until the last build. A build then
/// needs 4 more copies of `reactome.db`, and about 5 of a source that does not compress (2026-12-30).
fn disk_of_builds(sources: &[u64]) -> u64 {
    let largest = sources.iter().copied().max().unwrap_or(0);
    if largest <= LARGE_SOURCE {
        return 0;
    }
    let all = sources.iter().copied().fold(0, u64::saturating_add);
    all.saturating_mul(3)
        .saturating_add(largest.saturating_mul(4))
}

/// The builds share one disk, and a full disk stops the last one of them after all the others.
fn refuse_small_disk(needed: u64, free: u64) -> Result<()> {
    if needed <= free {
        return Ok(());
    }
    // `needed` goes up and `free` goes down, thus the two numbers are never equal.
    let needed = (u128::from(needed) * 10).div_ceil(GIB.into());
    let free = u128::from(free) * 10 / u128::from(GIB);
    let gib = |tenths: u128| format!("{}.{} GiB", tenths / 10, tenths % 10);
    Err(PkgError::Install(format!(
        "the builds can use {} of disk, and the disk of Docker has {} free: free some space, then run this install again",
        gib(needed),
        gib(free)
    )))
}

/// Build each recipe of `input`, and write only the archives to `out`. The build scripts are code
/// of strangers, thus the container of this step mounts these two folders only.
pub async fn build(input: &Path, out: &Path) -> Result<BuildSummary> {
    let input = canonical_dir(input, "`--in`")?;
    let out = canonical_dir(out, "`--out`")?;
    if !input.join(BUILD_FILE).exists() {
        return Ok(BuildSummary {
            archives: Vec::new(),
        });
    }
    let BuildInput {
        platform,
        recipes,
        channels,
        knowledge,
    } = read_json(&input.join(BUILD_FILE))?;
    let jobs = jobs(std::env::var_os(CPU_COUNT).as_deref())?;
    let io_error = |source| PkgError::Io {
        path: std::env::temp_dir().display().to_string(),
        source,
    };
    let work = tempfile::tempdir().map_err(io_error)?;
    let sources = recipes.iter().filter_map(|recipe| recipe.facts.unpacked);
    let needed = disk_of_builds(&sources.collect::<Vec<_>>());
    if needed > 0 {
        let free = fs4::available_space(work.path()).map_err(io_error)?;
        refuse_small_disk(needed, free)?;
    }
    let mut args: Vec<OsString> = [
        "build",
        "--no-config",
        "--target-platform",
        platform.as_str(),
        "--noarch-build-platform",
        platform.as_str(),
        "--package-format",
        "conda",
        "--channel-priority",
        "strict",
        "--color",
        "never",
        "--log-style",
        "plain",
        "--error-overlapping-files",
        "--output-dir",
    ]
    .map(OsString::from)
    .into();
    args.push(work.path().into());
    // One run for each recipe, because each one has its own channels. The output folder is the first
    // channel of each run, thus a build gets the packages before it.
    for RecipeInput {
        name: recipe,
        facts: about,
        channels: of_recipe,
    } in recipes
    {
        let mut of_run: Vec<OsString> = Vec::new();
        for channel in of_recipe.iter().chain(&channels) {
            let channel = if channel.contains("://") {
                channel.clone()
            } else {
                local_channel(&input.join(channel))?.base_url.to_string()
            };
            of_run.extend(["--channel".into(), channel.into()]);
        }
        of_run.push("--recipe".into());
        of_run.push(
            input
                .join(RECIPES_DIR)
                .join(&recipe)
                .join("recipe.yaml")
                .into(),
        );
        let run = async |jobs: NonZeroUsize| -> Result<Outcome> {
            let mut command = Command::new(BUILDER);
            command.args(&args).args(&of_run);
            if jobs > NonZeroUsize::MIN {
                // One build with a jobserver. `MAKEFLAGS` of this process does not reach a script.
                command.arg("--parallel-builds").arg(format!("1:{jobs}"));
            }
            command
                // `rattler-build` gives it to the script. Without it, a script gets the cores of the
                // machine.
                .env(CPU_COUNT, jobs.to_string())
                .stdin(Stdio::null());
            // `stdout` of this step holds its own result.
            run(&mut command, SILENCE, &mut std::io::stderr())
                .await
                .map_err(|source| PkgError::Io {
                    path: BUILDER.to_string(),
                    source,
                })
        };
        let mut jobs = if knowledge.needs_one_job(&recipe) {
            NonZeroUsize::MIN
        } else {
            jobs
        };
        let mut builds = 0;
        loop {
            builds += 1;
            let (status, facts) = match run(jobs).await? {
                Outcome::Ended(status, _) if status.success() => break,
                Outcome::Ended(status, facts) => (Some(status), Some(facts)),
                Outcome::Silent => (None, None),
            };
            let failure = knowledge.not_built(&recipe, &about, facts.as_ref(), builds);
            // The rules of some packages do not name each file that they need, thus such a package can
            // build only with one job.
            let Some(status) = status
                .filter(|_: &ExitStatus| jobs > NonZeroUsize::MIN)
                .filter(|_| failure.can_pass_with_one_job())
            else {
                return Err(PkgError::NotBuilt(Box::new(failure)));
            };
            eprintln!(
                "the build of `{}` failed with {jobs} jobs ({status}), thus it runs again with one job",
                sanitize_single_line(&recipe)
            );
            jobs = NonZeroUsize::MIN;
        }
    }
    let mut archives = Vec::new();
    for subdir in [Subdir::NoArch, platform] {
        for archive in conda_archives(&work.path().join(subdir.as_str()))? {
            let name = archive
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            fs::copy(&archive, out.join(&name)).map_err(|source| PkgError::Io {
                path: out.join(&name).display().to_string(),
                source,
            })?;
            archives.push(name);
        }
    }
    archives.sort();
    Ok(BuildSummary { archives })
}

fn conda_archives(dir: &Path) -> Result<Vec<PathBuf>> {
    let io_error = |source| PkgError::Io {
        path: dir.display().to_string(),
        source,
    };
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut archives = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_error)? {
        let path = entry.map_err(io_error)?.path();
        if path.extension().is_some_and(|ext| ext == "conda") {
            archives.push(path);
        }
    }
    Ok(archives)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_large_source_needs_a_part_of_the_disk() {
        for (sources, needed) in [
            (vec![], 0),
            (vec![GIB; 20], 0),
            (vec![GIB + 1], 7 * (GIB + 1)),
            (vec![2 * GIB], 14 * GIB),
            (vec![GIB, 2 * GIB, 3 * GIB], 30 * GIB),
            (vec![u64::MAX, 1], u64::MAX),
        ] {
            assert_eq!(disk_of_builds(&sources), needed, "{sources:?}");
        }
    }

    #[test]
    fn the_error_of_a_small_disk_never_has_two_equal_numbers() {
        for (needed, free) in [(0, 0), (GIB, GIB)] {
            refuse_small_disk(needed, free).expect("the disk has room");
        }
        for (needed, free, numbers) in [
            (
                7 * GIB,
                7 * GIB - 1,
                "use 7.0 GiB of disk, and the disk of Docker has 6.9 GiB free",
            ),
            (
                7 * GIB + 1,
                7 * GIB,
                "use 7.1 GiB of disk, and the disk of Docker has 7.0 GiB free",
            ),
        ] {
            let err = refuse_small_disk(needed, free).expect_err("the disk is too small");
            assert!(matches!(err, PkgError::Install(_)), "{err:?}");
            assert!(err.to_string().contains(numbers), "{err}");
        }
    }
}
