use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::str::FromStr;

use rattler_conda_types::{Channel, RepoDataRecord, Subdir, Version};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::build::{BuildInput, RECIPES_DIR};
use super::channels::{Installed, planned_packages, versions_of, write_build_channels};
use super::sources::{self, Recipe, Requirements, Sources};
use super::{
    InstallDir, PROJECT_FILE, PROJECT_LOCK, Plan, PlannedBuild, Root, Source, active_generation,
    create_dir, generation_name, solve_into, write_json,
};
use crate::config::ChannelConfig;
use crate::error::{EXIT_NETWORK, EXIT_USAGE, PkgError, Result, write_atomic};
use crate::lockfile::{
    extract_env_records, read_lockfile, require_env_records, strip_url_credentials,
};
use crate::output::Report;
use crate::project::ProjectFile;

const RECIPE_GENERATOR: &str = "inflexa-r-recipes";

/// The requests of one run, as the command line gives them.
#[derive(Debug, Clone, Default)]
pub struct Requests {
    pub environment: Option<String>,
    pub conda: Vec<String>,
    pub pypi: Vec<String>,
    pub tools: Vec<String>,
    pub cran: Vec<String>,
    pub bioc: Vec<String>,
    pub github: Vec<String>,
    /// Take no R package of `cran` and `bioc` from a channel.
    pub build: bool,
}

impl Requests {
    fn has_r(&self) -> bool {
        !(self.cran.is_empty() && self.bioc.is_empty() && self.github.is_empty())
    }

    fn check(&self) -> Result<()> {
        if self.conda.is_empty() && self.pypi.is_empty() && self.tools.is_empty() && !self.has_r() {
            return Err(PkgError::Usage(
                "no request: use `--conda`, `--pypi`, `--tool`, `--cran`, `--bioc`, or `--github`"
                    .to_string(),
            ));
        }
        if self.environment.is_some() && (!self.tools.is_empty() || self.has_r()) {
            return Err(PkgError::Usage(
                "`--env` goes with `--conda` and `--pypi` only".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct PlanRequest {
    pub dir: InstallDir,
    pub base_lock: PathBuf,
    pub r_lock: PathBuf,
    pub cache_dir: PathBuf,
    pub config: ChannelConfig,
    pub platform: Subdir,
    pub requests: Requests,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PlanSummary {
    /// The number of the generation that this install makes.
    pub generation: u64,
    pub builds: Vec<PlannedBuild>,
}

impl Report for PlanSummary {
    fn format_report(&self) -> String {
        let mut out = format!(
            "planned generation {} ({} packages to build)\n",
            self.generation,
            self.builds.len()
        );
        for build in &self.builds {
            out.push_str(&format!("  build {} {}\n", build.name, build.version));
        }
        out
    }
}

pub async fn plan(request: PlanRequest) -> Result<PlanSummary> {
    request.requests.check()?;
    let root = request.dir.root();
    fs::create_dir(&root).map_err(|source| PkgError::Io {
        path: root.display().to_string(),
        source,
    })?;
    let result = plan_in(&request).await;
    if result.is_err() {
        // The error of the plan is the one to report. A rest of the folder is not read again.
        fs::remove_dir_all(&root).ok();
    }
    result
}

async fn plan_in(request: &PlanRequest) -> Result<PlanSummary> {
    let dir = &request.dir;
    let active = active_generation(&dir.project)?;
    let mut plan = Plan {
        generation: active + 1,
        platform: request.platform,
        builds: Vec::new(),
        roots: Vec::new(),
    };
    let mut project = if active > 0 {
        ProjectFile::read(&dir.project.join(generation_name(active)).join(PROJECT_FILE))?
    } else {
        ProjectFile::default()
    };
    let requests = &request.requests;
    let environment = requests.environment.as_deref();
    let mut conda = BTreeSet::new();
    for spec in &requests.conda {
        let name = project.request_conda(environment, spec)?;
        add_once(&mut conda, name.clone())?;
        if environment.is_none() {
            plan.roots.push(Root {
                name,
                source: Source::Conda,
            });
        }
    }
    let mut pypi = BTreeSet::new();
    for requirement in &requests.pypi {
        add_once(&mut pypi, project.request_pypi(environment, requirement)?)?;
    }
    let mut tools = BTreeSet::new();
    for spec in &requests.tools {
        add_once(&mut tools, project.request_tool(spec)?)?;
    }
    let installed = Installed::read(dir, &plan)?;
    let base = read_lockfile(&request.base_lock)?;
    let (base, _) = extract_env_records(&base, "default", plan.platform)?;
    let of_base: BTreeMap<String, Version> = versions_of(&base).collect();

    create_dir(&dir.build_in())?;
    create_dir(&dir.build_out())?;
    let recipes = if requests.has_r() {
        generate_recipes(request, &of_base, &mut plan, &mut project, &mut conda).await?
    } else {
        Vec::new()
    };
    write_atomic(&dir.generation().join(PROJECT_FILE), &project.to_toml()?)?;

    let default = &request.config.default;
    let channels = default.r2_channel.iter().chain(&default.conda_channels);
    let in_channels = if requests.build {
        BTreeSet::new()
    } else {
        let not_pinned: Vec<&Recipe> = recipes
            .iter()
            .filter(|recipe| !matches!(recipe.root, Some(Source::Github)))
            .collect();
        let channels: Vec<Channel> = channels.clone().cloned().collect();
        let cache_dir = request.cache_dir.join("solve");
        sources::in_channels(&not_pinned, &channels, plan.platform, &base, &cache_dir).await?
    };
    let r_versions = installed.r_versions(&base);
    // The R packages that the solve moves. When no request needs a package of the project any more,
    // the package is absent, or it goes back to the version of the base.
    let moves = |attempt: &Attempt<'_>| -> BTreeSet<String> {
        let versions: BTreeMap<String, Version> = versions_of(&attempt.records).collect();
        let is_moved = |(name, old): &(&String, &Version)| {
            let of_base = of_base.get(*name);
            match versions.get(*name) {
                Some(new) => new != *old && Some(new) != of_base,
                None => of_base.is_some(),
            }
        };
        let moved = r_versions.iter().filter(is_moved);
        moved.map(|(name, _)| name.clone()).collect()
    };
    // The moves that no request and no requirement of a used recipe explains.
    let unexplained = |attempt: &Attempt<'_>| {
        let mut names = moves(attempt);
        names.retain(|name| !conda.contains(name) && !attempt.sources.has(name));
        names
    };
    // A package of a channel can have a looser requirement than its release on CRAN.
    let is_complete = |attempt: &Attempt<'_>| attempt.sources.are_satisfied(&attempt.records);
    let sources = sources::sources(&recipes, &in_channels, &conda, &r_versions);
    let first = if sources.of_channels.is_empty() {
        None
    } else {
        sources::refuse_unmapped(&sources.builds)?;
        let folder = dir.root().join("planned-channels");
        Some(attempt(request, &plan, &project, &installed, sources, folder).await)
    };
    let Attempt {
        sources,
        for_solver,
        records,
        folder,
    } = match first {
        Some(Err(err)) if !matches!(err, PkgError::Conflict(_)) => return Err(err),
        Some(Ok(first)) if is_complete(&first) && unexplained(&first).is_empty() => first,
        first => {
            let sources = sources::sources(&recipes, &BTreeSet::new(), &conda, &r_versions);
            let refused = sources::refuse_unmapped(&sources.builds);
            let (first, refused) = match (first, refused) {
                // No build can correct the conflict with the packages of the channel.
                (Some(Err(conflict)), Err(_)) => return Err(conflict),
                (None, Err(refused)) => return Err(refused),
                (Some(Ok(first)), Err(refused)) if !is_complete(&first) => return Err(refused),
                (Some(Ok(first)), refused) => (Some(first), refused),
                (None | Some(Err(_)), Ok(())) => (None, Ok(())),
            };
            let folder = dir.root().join("planned-builds");
            let second = attempt(request, &plan, &project, &installed, sources, folder).await;
            match (first, second) {
                // Another request moves these packages, and not the package of a channel.
                (Some(first), Ok(second))
                    if is_complete(&first) && unexplained(&first).is_subset(&moves(&second)) =>
                {
                    first
                }
                (_, second) => {
                    refused?;
                    second?
                }
            }
        }
    };
    let planned = dir.root().join("planned");
    fs::rename(&folder, &planned).map_err(|source| PkgError::Io {
        path: folder.display().to_string(),
        source,
    })?;
    // `host` of a recipe is not in the solve. Thus the lock can have a version that `host` does not
    // permit, and a channel with this version hides the other ones. And a package that the project
    // built can be absent in the lock, although `host` needs it.
    let names: BTreeSet<String> = versions_of(&records).map(|(name, _)| name).collect();
    let is_absent =
        |record: &&RepoDataRecord| !names.contains(record.package_record.name.as_normalized());
    let own = for_solver.private.values().map(|package| &package.record);
    let is_permitted = |record: &&RepoDataRecord| {
        let package = &record.package_record;
        let (name, version) = (package.name.as_normalized(), package.version.version());
        !sources.builds.iter().any(|of| of.name() == name) && sources.permits(name, version)
    };
    let available = records.iter().chain(own.filter(is_absent));
    let available: Vec<&RepoDataRecord> = available.filter(is_permitted).collect();
    plan.builds = sources::build_order(&sources, &available)?;

    let is_built = |name: &str| plan.builds.iter().any(|build| build.name == name);
    for recipe in recipes.iter().filter(|recipe| !is_built(recipe.name())) {
        let folder = dir.build_in().join(RECIPES_DIR).join(recipe.name());
        fs::remove_dir_all(&folder).map_err(|source| PkgError::Io {
            path: folder.display().to_string(),
            source,
        })?;
    }
    if !plan.builds.is_empty() {
        let mut channels_of_build =
            write_build_channels(&dir.build_in(), &available, &for_solver, plan.platform)?;
        for channel in channels {
            channels_of_build.push(strip_url_credentials(channel.base_url.url()).to_string());
        }
        BuildInput {
            platform: plan.platform,
            recipes: plan.builds.iter().map(|build| build.name.clone()).collect(),
            channels: channels_of_build,
        }
        .write(&dir.build_in())?;
    }
    write_json(&dir.plan_file(), &plan)?;
    Ok(PlanSummary {
        generation: plan.generation,
        builds: plan.builds,
    })
}

/// One solve of the project, with each R package from its place in `sources`.
struct Attempt<'a> {
    sources: Sources<'a>,
    for_solver: Installed,
    records: Vec<RepoDataRecord>,
    folder: PathBuf,
}

async fn attempt<'a>(
    request: &PlanRequest,
    plan: &Plan,
    project: &ProjectFile,
    installed: &Installed,
    sources: Sources<'a>,
    folder: PathBuf,
) -> Result<Attempt<'a>> {
    let dir = &request.dir;
    let builds = sources.builds.iter();
    let plan = Plan {
        builds: builds.map(|recipe| recipe.build.clone()).collect(),
        ..plan.clone()
    };
    let planned = planned_packages(dir, &plan, &sources.builds)?;
    let mut for_solver = installed.clone();
    for_solver.select(&plan, planned);
    solve_into(
        &folder,
        &request.base_lock,
        project.manifest()?,
        request.config.clone(),
        &request.cache_dir,
        plan.platform,
        for_solver.for_solver(&dir.root().join("private"), plan.platform)?,
    )
    .await?;
    let lock = read_lockfile(&folder.join(PROJECT_LOCK))?;
    let records = require_env_records(&lock, "default", plan.platform)?.conda;
    Ok(Attempt {
        sources,
        for_solver,
        records,
        folder,
    })
}

fn add_once(names: &mut BTreeSet<String>, name: String) -> Result<()> {
    if names.contains(&name) {
        return Err(PkgError::Usage(format!(
            "two requests for `{name}`: give one request for each package"
        )));
    }
    names.insert(name);
    Ok(())
}

/// The part of the report of `inflexa-r-recipes generate --json` that a plan needs.
#[derive(Deserialize)]
struct GenerateReport {
    packages: Vec<GeneratedPackage>,
    report: Vec<String>,
}

#[derive(Deserialize)]
struct GeneratedPackage {
    name: String,
    version: String,
    kind: Kind,
    root: Option<Source>,
    #[serde(flatten)]
    recipe: Option<RecipeFacts>,
}

#[derive(Deserialize)]
struct RecipeFacts {
    requirements: Requirements,
    unmapped: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Noarch,
    Arch,
    Locked,
    Skipped,
}

/// Write the recipes of the closure, and add each root to the project.
async fn generate_recipes(
    request: &PlanRequest,
    of_base: &BTreeMap<String, Version>,
    plan: &mut Plan,
    project: &mut ProjectFile,
    conda: &mut BTreeSet<String>,
) -> Result<Vec<Recipe>> {
    let mut recipes = Vec::new();
    for package in run_generator(request, of_base).await? {
        if let Some(source) = package.root {
            add_once(conda, package.name.clone())?;
            let spec = match source {
                // The recipe pins a commit, thus no other version is the request.
                Source::Github => format!("=={}", package.version),
                Source::Conda | Source::Cran | Source::Bioc => format!(">={}", package.version),
            };
            plan.roots.push(Root {
                name: package.name.clone(),
                source,
            });
            project.request_r(&package.name, &spec);
        }
        let noarch = match package.kind {
            Kind::Noarch => true,
            Kind::Arch => false,
            Kind::Locked | Kind::Skipped => continue,
        };
        let facts = package.recipe.ok_or_else(|| {
            PkgError::Install(format!(
                "the report of `{RECIPE_GENERATOR}` has no requirements of `{}`",
                package.name
            ))
        })?;
        let build = PlannedBuild {
            name: package.name,
            version: package.version,
            noarch,
        };
        recipes.push(Recipe::new(
            build,
            package.root,
            facts.requirements,
            facts.unmapped,
        )?);
    }
    Ok(recipes)
}

async fn run_generator(
    request: &PlanRequest,
    of_base: &BTreeMap<String, Version>,
) -> Result<Vec<GeneratedPackage>> {
    let mut args: Vec<OsString> = vec!["generate".into(), "--json".into(), "--lock".into()];
    args.push(request.r_lock.clone().into());
    args.push("--out".into());
    args.push(request.dir.build_in().join(RECIPES_DIR).into());
    let requests = &request.requests;
    for (flag, names) in [
        ("--cran", &requests.cran),
        ("--bioc", &requests.bioc),
        ("--github", &requests.github),
    ] {
        for name in names {
            // One argument, thus a name that starts with `-` cannot be a flag.
            args.push(format!("{flag}={name}").into());
        }
    }
    let output = Command::new(RECIPE_GENERATOR)
        .args(&args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|source| PkgError::Io {
            path: RECIPE_GENERATOR.to_string(),
            source,
        })?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(match output.status.code().map(u8::try_from) {
            Some(Ok(EXIT_USAGE)) => PkgError::Usage(detail),
            Some(Ok(EXIT_NETWORK)) => PkgError::Network {
                target: RECIPE_GENERATOR.to_string(),
                detail,
            },
            _ => PkgError::Install(format!("`{RECIPE_GENERATOR}` failed: {detail}")),
        });
    }
    let report: GenerateReport = serde_json::from_slice(&output.stdout).map_err(|err| {
        PkgError::Install(format!(
            "the report of `{RECIPE_GENERATOR}` is invalid: {err}"
        ))
    })?;
    refuse_other_base(&report.packages, of_base)?;
    for line in &report.report {
        eprintln!("{}", crate::error::sanitize_single_line(line));
    }
    Ok(report.packages)
}

/// `generate` keeps the versions of `r-lock.json`, and the build gets the versions of the base.
/// They differ when the two images are from different commits.
fn refuse_other_base(
    packages: &[GeneratedPackage],
    of_base: &BTreeMap<String, Version>,
) -> Result<()> {
    let different: Vec<String> = packages
        .iter()
        .filter(|package| matches!(package.kind, Kind::Locked))
        .filter_map(|package| {
            let version = of_base.get(&package.name)?;
            let is_same = Version::from_str(&package.version).is_ok_and(|of| of == *version);
            (!is_same).then(|| {
                format!(
                    "`{}` is {} in the lock of the R packages and {version} in the base",
                    package.name, package.version
                )
            })
        })
        .collect();
    if different.is_empty() {
        return Ok(());
    }
    Err(PkgError::Lock(format!(
        "{}: use the images and the base of one release",
        different.join(", ")
    )))
}
