//! `precheck`: solve the environments of each planned recipe before a compiler starts.
//!
//! `rattler-build --render-only --with-solve` solves the build and host environments of a recipe
//! and finalizes its run dependencies. The pre-check runs it wave by wave, in the build order and
//! with the channels of `build.sh`, and puts the predicted record of each output into a local
//! channel for the later waves. Then it solves the runtime with all outputs.
//!
//! A failed recipe gets a record from its own run requirements, so that the recipes that need it
//! are checked too, and one run reports each failure.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use inflexa_pkg::error::create_dir_all_with_mode;
use serde::{Deserialize, Serialize};

use crate::dag_plan::{DagPlan, read_build_order, read_plan};
use crate::lock::{RuntimePackage, write_lock_channel, write_repodata};
use crate::{CatalogError, Result};

const PLATFORMS: [&str; 2] = ["linux-64", "linux-aarch64"];

const RUNTIME_RECIPE_PREFIX: &str = "runtime-with-";

#[derive(Debug, Clone)]
pub struct PrecheckOptions {
    /// The output directory of `dag-plan`.
    pub plan_dir: PathBuf,
    pub lock: PathBuf,
    /// The target channel when it holds packages.
    pub live_channel: Option<String>,
    pub rattler_build: PathBuf,
    pub work_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrecheckStage {
    /// The build or host environment of the recipe has no solution.
    BuildEnvironment,
    /// The build or host environment holds one of our packages from another channel, or a package
    /// of the runtime that is not the one of the lock. Strict channel priority does not prevent
    /// it: rattler-build does not load the records of the first channel that a direct requirement
    /// excludes, and then takes the next channel.
    ForeignPackage,
    /// The runtime cannot install the output.
    Runtime,
}

impl fmt::Display for PrecheckStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BuildEnvironment => "build environment",
            Self::ForeignPackage => "foreign package",
            Self::Runtime => "runtime",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrecheckFailure {
    pub platform: String,
    pub recipe: String,
    pub stage: PrecheckStage,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct RenderedOutput {
    recipe: RenderedRecipe,
    #[serde(default)]
    finalized_dependencies: Option<FinalizedDependencies>,
}

#[derive(Debug, Deserialize)]
struct RenderedRecipe {
    package: RenderedPackage,
    build: RenderedBuild,
    #[serde(default)]
    requirements: RenderedRequirements,
}

#[derive(Debug, Deserialize)]
struct RenderedPackage {
    name: String,
    version: String,
}

#[derive(Debug, Deserialize)]
struct RenderedBuild {
    #[serde(default)]
    number: u64,
    string: String,
    noarch: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RenderedRequirements {
    #[serde(default)]
    run: Vec<RunRequirement>,
}

/// A requirement of `run` before the solve. A pin has its version only after the solve.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RunRequirement {
    Spec(String),
    Pin { pin_compatible: PinnedPackage },
}

#[derive(Debug, Deserialize)]
struct PinnedPackage {
    name: String,
}

#[derive(Debug, Deserialize)]
struct FinalizedDependencies {
    build: Option<SolvedEnvironment>,
    host: Option<SolvedEnvironment>,
    run: FinalizedRun,
}

#[derive(Debug, Deserialize)]
struct SolvedEnvironment {
    resolved: Vec<ResolvedRecord>,
}

#[derive(Debug, Deserialize)]
struct ResolvedRecord {
    name: String,
    channel: Option<String>,
    url: String,
}

#[derive(Debug, Deserialize)]
struct FinalizedRun {
    depends: Vec<FinalizedSpec>,
    #[serde(default)]
    constraints: Vec<FinalizedSpec>,
}

/// A dependency that the recipe names (`source`), or that rattler-build derives (`spec`).
#[derive(Debug, Deserialize)]
struct FinalizedSpec {
    source: Option<String>,
    spec: Option<String>,
}

impl RenderedOutput {
    fn run_specs(&self) -> Result<(Vec<String>, Vec<String>)> {
        let Some(finalized) = &self.finalized_dependencies else {
            let run = self
                .recipe
                .requirements
                .run
                .iter()
                .map(|entry| match entry {
                    RunRequirement::Spec(spec) => spec.clone(),
                    RunRequirement::Pin { pin_compatible } => pin_compatible.name.clone(),
                });
            return Ok((run.collect(), Vec::new()));
        };
        let texts = |specs: &[FinalizedSpec]| {
            specs
                .iter()
                .map(|entry| entry.spec.clone().or_else(|| entry.source.clone()))
                .collect::<Option<Vec<String>>>()
                .ok_or_else(|| {
                    CatalogError::Dag(format!(
                        "rattler-build gave a run dependency of {} without a spec",
                        self.recipe.package.name
                    ))
                })
        };
        Ok((
            texts(&finalized.run.depends)?,
            texts(&finalized.run.constraints)?,
        ))
    }

    fn resolved(&self) -> impl Iterator<Item = &ResolvedRecord> {
        self.finalized_dependencies
            .iter()
            .flat_map(|finalized| [&finalized.build, &finalized.host])
            .flatten()
            .flat_map(|environment| &environment.resolved)
    }
}

/// The local channel of the predicted outputs.
#[derive(Default)]
struct PredictedChannel {
    subdirs: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
}

impl PredictedChannel {
    fn insert(&mut self, output: &RenderedOutput, platform: &str) -> Result<()> {
        let RenderedPackage { name, version } = &output.recipe.package;
        let RenderedBuild {
            number,
            string,
            noarch,
        } = &output.recipe.build;
        let subdir = if noarch.is_some() { "noarch" } else { platform };
        let (depends, constrains) = output.run_specs()?;
        let mut record = serde_json::json!({
            "name": name,
            "version": version,
            "build": string,
            "build_number": number,
            "subdir": subdir,
            "depends": depends,
            "constrains": constrains,
            // Present and empty: without it, rattler-build tries to download the archive.
            "run_exports": {},
        });
        if let Some(noarch) = noarch {
            record["noarch"] = noarch.as_str().into();
        }
        self.subdirs
            .entry(subdir.to_string())
            .or_default()
            .insert(format!("{name}-{version}-{string}.conda"), record);
        Ok(())
    }

    fn write(&self, dir: &Path) -> Result<()> {
        for subdir in PLATFORMS.into_iter().chain(["noarch"]) {
            let records = self.subdirs.get(subdir).cloned().unwrap_or_default();
            write_repodata(dir, subdir, None, records)?;
        }
        Ok(())
    }
}

struct RattlerBuild<'a> {
    bin: &'a Path,
    platform: &'a str,
    channels: &'a [String],
    width: usize,
}

struct RattlerBuildRun {
    outputs: Vec<RenderedOutput>,
    /// The error of a run that did not complete.
    error: Option<String>,
}

impl RattlerBuild<'_> {
    fn run(&self, recipes: &[PathBuf], extra: &[&str]) -> Result<RattlerBuildRun> {
        let mut command = Command::new(self.bin);
        command.args(["build", "--no-config", "--render-only"]);
        command.args(["--log-style", "plain", "--color", "never"]);
        command.args(["--channel-priority", "strict"]);
        command.args(["--build-platform", self.platform]);
        command.args(["--target-platform", self.platform]);
        command.args(extra);
        for channel in self.channels {
            command.args(["--channel", channel]);
        }
        for recipe in recipes {
            command.arg("--recipe").arg(recipe);
        }
        let output = command.output().map_err(|source| CatalogError::Io {
            path: self.bin.display().to_string(),
            source,
        })?;
        if !output.status.success() {
            return Ok(RattlerBuildRun {
                outputs: Vec::new(),
                error: Some(error_text(&String::from_utf8_lossy(&output.stderr))),
            });
        }
        let outputs = serde_json::from_slice(&output.stdout).map_err(|err| {
            CatalogError::Dag(format!(
                "invalid JSON from rattler-build --render-only: {err}"
            ))
        })?;
        Ok(RattlerBuildRun {
            outputs,
            error: None,
        })
    }

    /// Run rattler-build one time for each entry of `jobs`, with a fixed number of runs at a time.
    fn run_all(&self, jobs: &[Vec<PathBuf>], extra: &[&str]) -> Result<Vec<RattlerBuildRun>> {
        let mut runs = Vec::with_capacity(jobs.len());
        for batch in jobs.chunks(self.width) {
            let results: Vec<Result<RattlerBuildRun>> = std::thread::scope(|scope| {
                let handles: Vec<_> = batch
                    .iter()
                    .map(|recipes| scope.spawn(|| self.run(recipes, extra)))
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle.join().unwrap_or_else(|_| {
                            Err(CatalogError::Dag("a rattler-build thread panicked".into()))
                        })
                    })
                    .collect()
            });
            for run in results {
                runs.push(run?);
            }
        }
        Ok(runs)
    }

    /// Solve `recipes`, keyed by package name. A joint run does not tell why a recipe has no
    /// solution, thus each recipe without an output runs again alone. Returns the error of each
    /// recipe that has no solution.
    fn solve(
        &self,
        recipes: &BTreeMap<String, PathBuf>,
    ) -> Result<(Vec<RenderedOutput>, BTreeMap<String, String>)> {
        let paths: Vec<PathBuf> = recipes.values().cloned().collect();
        let jobs: Vec<Vec<PathBuf>> = paths
            .chunks(paths.len().div_ceil(self.width).max(1))
            .map(<[PathBuf]>::to_vec)
            .collect();
        let mut outputs: Vec<RenderedOutput> = self
            .run_all(&jobs, &["--with-solve", "--continue-on-failure"])?
            .into_iter()
            .flat_map(|run| run.outputs)
            .collect();
        let solved: BTreeSet<&str> = outputs
            .iter()
            .map(|output| output.recipe.package.name.as_str())
            .collect();
        let missing: Vec<(&String, Vec<PathBuf>)> = recipes
            .iter()
            .filter(|(name, _)| !solved.contains(name.as_str()))
            .map(|(name, path)| (name, vec![path.clone()]))
            .collect();
        let (names, jobs): (Vec<&String>, Vec<Vec<PathBuf>>) = missing.into_iter().unzip();
        let mut errors = BTreeMap::new();
        for (name, run) in names
            .into_iter()
            .zip(self.run_all(&jobs, &["--with-solve"])?)
        {
            match run.error {
                Some(error) => {
                    errors.insert(name.clone(), error);
                }
                None => outputs.extend(run.outputs),
            }
        }
        Ok((outputs, errors))
    }
}

/// The error report of rattler-build without its log.
fn error_text(stderr: &str) -> String {
    let report = stderr
        .rfind("\nError:")
        .or_else(|| stderr.rfind("\nerror:"))
        .map_or(stderr, |start| &stderr[start..]);
    report
        .split([' ', '\n'])
        .filter(|word| {
            !word
                .trim_matches(['│', '×', '╰', '─', '▶', '├', '└'])
                .is_empty()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Write `failures` to `path`, and return an error that names each of them.
pub fn report_failures(path: &Path, failures: &[PrecheckFailure]) -> Result<()> {
    let json = serde_json::to_string_pretty(failures)
        .map_err(|err| CatalogError::Dag(format!("failed serializing precheck failures: {err}")))?;
    fs::write(path, format!("{json}\n")).map_err(|source| CatalogError::Io {
        path: path.display().to_string(),
        source,
    })?;
    if failures.is_empty() {
        return Ok(());
    }
    Err(CatalogError::Validation(
        failures
            .iter()
            .map(|failure| {
                format!(
                    "{}/{} ({}): {}",
                    failure.platform, failure.recipe, failure.stage, failure.message
                )
            })
            .collect(),
    ))
}

pub fn precheck(options: &PrecheckOptions) -> Result<Vec<PrecheckFailure>> {
    let plan = read_plan(&options.plan_dir.join("plan.json"))?;
    let own_names = own_names(&plan);
    let mut predicted = PredictedChannel::default();
    let mut failures = Vec::new();
    for platform in PLATFORMS {
        check_platform(options, platform, &own_names, &mut predicted, &mut failures)?;
    }
    Ok(failures)
}

fn own_names(plan: &DagPlan) -> BTreeSet<&str> {
    [
        &plan.targets.linux_64,
        &plan.targets.linux_aarch64,
        &plan.skipped.noarch,
        &plan.skipped.linux_64,
        &plan.skipped.linux_aarch64,
    ]
    .into_iter()
    .flatten()
    .map(String::as_str)
    .collect()
}

fn check_platform(
    options: &PrecheckOptions,
    platform: &str,
    own_names: &BTreeSet<&str>,
    predicted: &mut PredictedChannel,
    failures: &mut Vec<PrecheckFailure>,
) -> Result<()> {
    let recipes_dir = options.plan_dir.join(format!("recipes-{platform}"));
    let order = read_build_order(&recipes_dir)?;
    let lock_channel = options.work_dir.join(format!("lock-channel-{platform}"));
    let runtime = write_lock_channel(&options.lock, platform, &lock_channel)?;

    let runtime_names: BTreeSet<&str> = runtime
        .iter()
        .map(|package| package.name.as_str())
        .collect();

    let predicted_channel = options.work_dir.join("predicted-channel");
    let predicted_url = format!("file://{}", predicted_channel.display());
    let mut own_channels = vec![predicted_url];
    own_channels.extend(options.live_channel.clone());
    let mut channels = own_channels.clone();
    let lock_url = format!("file://{}", lock_channel.display());
    channels.push(lock_url.clone());
    channels.push("conda-forge".to_string());
    let rattler_build = RattlerBuild {
        bin: &options.rattler_build,
        platform,
        channels: &channels,
        width: std::thread::available_parallelism().map_or(1, usize::from),
    };

    let mut fail = |recipe: &str, stage, message| {
        failures.push(PrecheckFailure {
            platform: platform.to_string(),
            recipe: recipe.to_string(),
            stage,
            message,
        });
    };

    for wave in &order.waves {
        predicted.write(&predicted_channel)?;
        let recipes: BTreeMap<String, PathBuf> = wave
            .iter()
            .map(|name| (name.clone(), recipes_dir.join(name).join("recipe.yaml")))
            .collect();
        let (outputs, errors) = rattler_build.solve(&recipes)?;
        for output in &outputs {
            let foreign: BTreeSet<&str> = output
                .resolved()
                .filter(|record| {
                    let sources = if own_names.contains(record.name.as_str()) {
                        own_channels.as_slice()
                    } else if runtime_names.contains(record.name.as_str()) {
                        std::slice::from_ref(&lock_url)
                    } else {
                        return false;
                    };
                    let channel = record.channel.as_deref().unwrap_or_default();
                    !sources.contains(&channel.trim_end_matches('/').to_string())
                })
                .map(|record| record.url.as_str())
                .collect();
            if !foreign.is_empty() {
                fail(
                    &output.recipe.package.name,
                    PrecheckStage::ForeignPackage,
                    foreign.into_iter().collect::<Vec<_>>().join(", "),
                );
            }
            predicted.insert(output, platform)?;
        }
        if errors.is_empty() {
            continue;
        }
        let failed: Vec<PathBuf> = errors.keys().map(|name| recipes[name].clone()).collect();
        let rendered = rattler_build.run(&failed, &[])?;
        for output in &rendered.outputs {
            predicted.insert(output, platform)?;
        }
        for (name, error) in errors {
            fail(&name, PrecheckStage::BuildEnvironment, error);
        }
    }

    predicted.write(&predicted_channel)?;
    let outputs: Vec<(String, String)> = ["noarch", platform]
        .into_iter()
        .filter_map(|subdir| predicted.subdirs.get(subdir))
        .flat_map(serde_json::Map::values)
        .map(|record| {
            let text = |key: &str| record[key].as_str().unwrap_or_default();
            let name = text("name");
            let spec = format!("{name} =={} {}", text("version"), text("build"));
            (name.to_string(), spec)
        })
        .collect();
    let recipes_dir = options.work_dir.join(format!("runtime-recipes-{platform}"));
    for (recipe, message) in runtime_failures(&rattler_build, &recipes_dir, &runtime, &outputs)? {
        fail(&recipe, PrecheckStage::Runtime, message);
    }
    Ok(())
}

/// Solve one environment that holds each package of the runtime and each output. When it has no
/// solution, solve the environment of each output alone to name the outputs that cause it.
fn runtime_failures(
    rattler_build: &RattlerBuild<'_>,
    recipes_dir: &Path,
    runtime: &[RuntimePackage],
    outputs: &[(String, String)],
) -> Result<BTreeMap<String, String>> {
    let mut specs: Vec<String> = runtime
        .iter()
        .map(|package| format!("{} =={} {}", package.name, package.version, package.build))
        .collect();
    specs.extend(outputs.iter().map(|(_, spec)| spec.clone()));
    let all = write_runtime_recipe(recipes_dir, "all-outputs", &specs)?;
    let Some(error) = rattler_build.run(&[all], &["--with-solve"])?.error else {
        return Ok(BTreeMap::new());
    };

    let mut recipes = BTreeMap::new();
    for (name, spec) in outputs {
        let path = write_runtime_recipe(recipes_dir, name, std::slice::from_ref(spec))?;
        recipes.insert(format!("{RUNTIME_RECIPE_PREFIX}{name}"), path);
    }
    let (_, errors) = rattler_build.solve(&recipes)?;
    if errors.is_empty() {
        return Ok(BTreeMap::from([(
            "all outputs together".to_string(),
            error,
        )]));
    }
    Ok(errors
        .into_iter()
        .map(|(name, error)| {
            let output = name.strip_prefix(RUNTIME_RECIPE_PREFIX).unwrap_or(&name);
            (output.to_string(), error)
        })
        .collect())
}

/// A recipe whose host environment is `specs`, thus its solve is the solve of that environment.
fn write_runtime_recipe(recipes_dir: &Path, name: &str, specs: &[String]) -> Result<PathBuf> {
    let recipe = serde_json::json!({
        "package": { "name": format!("{RUNTIME_RECIPE_PREFIX}{name}"), "version": "0" },
        "build": { "noarch": "generic" },
        "requirements": { "host": specs },
    });
    let dir = recipes_dir.join(name);
    create_dir_all_with_mode(&dir, 0o755)?;
    let path = dir.join("recipe.yaml");
    fs::write(&path, recipe.to_string()).map_err(|source| CatalogError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(path)
}
