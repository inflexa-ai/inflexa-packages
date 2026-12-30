use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;

use rattler_conda_types::{Channel, RepoDataRecord, Subdir, Version};
use rattler_lock::LockFile;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::build::{BuildInput, RECIPES_DIR, RecipeInput};
use super::channels::{Installed, is_own, planned_packages, versions_of, write_build_channels};
use super::data;
use super::failure::{After, Knowledge, OfRecipe};
use super::licenses::{Checked, LeftOut, LicenseCheck, NamedPackage, named, warnings_of};
use super::sources::{self, Recipe, Requirements, Sources};
use super::{
    InstallDir, MovedForBuild, PROJECT_FILE, PROJECT_LOCK, Plan, PlannedBuild, Root, Source,
    active_generation, create_dir, generation_name, solve_request, write_json,
};
use crate::config::ChannelConfig;
use crate::error::{
    EXIT_NETWORK, EXIT_USAGE, PkgError, Result, sanitize_single_line, write_atomic,
};
use crate::licenses::{Attestations, RLicense, Stated, decide};
use crate::lockfile::{
    extract_env_records, read_lockfile, require_env_records, strip_url_credentials,
};
use crate::lost_names::LostNames;
use crate::output::{Report, variant_name};
use crate::project::{ProjectFile, RequestPlace, Section};
use crate::repair::{LibraryNames, Repair};
use crate::retry::relay_waits;
use crate::solve::{
    Ecosystem, HostSolveInput, HostSolver, MAX_SEARCHES_FOR_NEWER, Older, SolveConflict,
    SolveRequest, nullable, solve_project, with_libraries,
};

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
    /// The names of the requests that leave the project.
    pub remove: Vec<String>,
    /// Take no R package of `cran` and `bioc` from a channel.
    pub build: bool,
    pub repairs: Vec<Repair>,
}

impl Requests {
    fn has_r(&self) -> bool {
        !(self.cran.is_empty() && self.bioc.is_empty() && self.github.is_empty())
    }

    fn check(&self) -> Result<()> {
        let lists = [&self.conda, &self.pypi, &self.tools, &self.remove];
        if lists.iter().all(|list| list.is_empty()) && !self.has_r() {
            return Err(PkgError::Usage(
                "no request: use `--conda`, `--pypi`, `--tool`, `--cran`, `--bioc`, `--github`, or `--remove`"
                    .to_string(),
            ));
        }
        if self.environment.is_some() && (!self.tools.is_empty() || self.has_r()) {
            return Err(PkgError::Usage(
                "`--env` goes with `--conda`, `--pypi`, and `--remove` only".to_string(),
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
    /// The result of the failed `build` of the round before.
    pub after: Option<PathBuf>,
    /// The file with the claims of a person about licenses that are not clear.
    pub attestations: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RequestFlag {
    Conda,
    Pypi,
    Tool,
    Cran,
    Bioc,
    Github,
}

/// A request of the command line, and its place in `project.toml` of the new generation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PlannedRequest {
    pub flag: RequestFlag,
    /// The text of the argument.
    pub request: String,
    pub environment: String,
    pub section: Section,
    pub name: String,
    /// The request that `project.toml` of the new generation has in this place. It does not have the
    /// commit of a GitHub package: two commits with one version give the same text.
    pub value: String,
    /// The request that the active generation has in the same place, also when it is equal to `value`.
    #[schemars(required, schema_with = "nullable::<String>")]
    pub replaces: Option<String>,
}

impl fmt::Display for PlannedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`--{} {}` is `{}` of `{}`",
            variant_name(&self.flag),
            sanitize_single_line(&self.request),
            sanitize_single_line(&self.value),
            self.environment
        )?;
        match &self.replaces {
            Some(old) => write!(f, ", in place of `{}`", sanitize_single_line(old)),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PlanSummary {
    /// The number of the generation that this install makes.
    pub generation: u64,
    pub requests: Vec<PlannedRequest>,
    pub builds: Vec<PlannedBuild>,
    /// The repairs that the recipes of `builds` have.
    pub repairs: Vec<Repair>,
    /// The names that a package imports and that the newest version of a dependency does not export. The
    /// install builds at least one of the two.
    pub lost_names: Vec<LostNames>,
    /// The new requests whose package is older than the newest one of its channel.
    pub older: Vec<Older>,
    /// The new packages whose license files or one of whose fields say that they are open, and another field
    /// does not. The check does not understand each word of a file.
    pub open_not_stated: Vec<NamedPackage>,
    /// The packages that a named environment does not get, because no request needs them and a license
    /// is not clear.
    pub left_out: Vec<LeftOut>,
}

impl Report for PlanSummary {
    fn format_report(&self) -> String {
        let mut out = format!(
            "planned generation {} ({} packages to build)\n",
            self.generation,
            self.builds.len()
        );
        for request in &self.requests {
            out.push_str(&format!("  {request}\n"));
        }
        for older in &self.older {
            out.push_str(&format!("  {older}\n"));
        }
        for build in &self.builds {
            out.push_str(&format!("  build {} {}\n", build.name, build.version));
        }
        for repair in &self.repairs {
            let repair = sanitize_single_line(&repair.to_string());
            out.push_str(&format!("  repair {repair}\n"));
        }
        for lost in &self.lost_names {
            out.push_str(&format!("  {lost}\n"));
        }
        out.push_str(&named(&self.open_not_stated));
        out.push_str(&warnings_of(&self.left_out));
        out
    }
}

pub async fn plan(request: PlanRequest) -> Result<PlanSummary> {
    request.requests.check()?;
    let after = request.after.as_deref().map(After::read).transpose()?;
    let after = after.unwrap_or_default();
    let given = request.attestations.as_deref().map(Attestations::read);
    let given = given.transpose()?.unwrap_or_default();
    let root = request.dir.root();
    fs::create_dir(&root).map_err(|source| PkgError::Io {
        path: root.display().to_string(),
        source,
    })?;
    let result = plan_in(&request, &after, given).await;
    if result.is_err() {
        // The error of the plan is the one to report. A rest of the folder is not read again.
        fs::remove_dir_all(&root).ok();
    }
    result.map_err(|err| after.explain(err))
}

async fn plan_in(request: &PlanRequest, after: &After, given: Attestations) -> Result<PlanSummary> {
    let dir = &request.dir;
    let active = active_generation(&dir.project)?;
    let r2_channel = request.config.default.r2_channel.as_ref();
    let requests = &request.requests;
    let environment = requests.environment.as_deref();
    let mut project = if active > 0 {
        ProjectFile::read(&dir.project.join(generation_name(active)).join(PROJECT_FILE))?
    } else {
        ProjectFile::default()
    };
    let mut of_active: BTreeMap<RequestPlace, String> = project.requests().into_iter().collect();
    let mut plan = Plan {
        generation: active + 1,
        platform: request.platform,
        r2_channel: r2_channel.map(|of| strip_url_credentials(of.base_url.url()).to_string()),
        builds: Vec::new(),
        for_hosts: BTreeSet::new(),
        moved: BTreeMap::new(),
        repairs: Vec::new(),
        lost_names: Vec::new(),
        roots: Vec::new(),
        removed: project.remove(environment, &requests.remove)?,
        older: Vec::new(),
        open_not_stated: Vec::new(),
        left_out: Vec::new(),
    };
    let mut knowledge = Knowledge {
        failures: after.failures.clone(),
        stored: project.repairs().clone(),
        ..Knowledge::default()
    };
    project.add_repairs(requests.repairs.iter().chain(&after.repairs).cloned());
    // `generate` finds each other repair again, thus the project and the next round do not name it.
    knowledge.repairs = project.repairs().iter().cloned().collect();
    let removals = (plan.clone(), project.clone());
    let mut asked = Asked::default();
    for spec in &requests.conda {
        let place = project.request_conda(environment, spec)?;
        if environment.is_none() {
            plan.roots.push(Root {
                name: place.name.clone(),
                source: Source::Conda,
            });
        }
        asked.add(RequestFlag::Conda, spec, place)?;
    }
    for requirement in &requests.pypi {
        let place = project.request_pypi(environment, requirement)?;
        asked.add(RequestFlag::Pypi, requirement, place)?;
    }
    for spec in &requests.tools {
        asked.add(RequestFlag::Tool, spec, project.request_tool(spec)?)?;
    }
    let base_lock = read_lockfile(&request.base_lock)?;
    let (base, _) = extract_env_records(&base_lock, "default", plan.platform)?;
    let of_base: BTreeMap<String, Version> = versions_of(&base).collect();

    create_dir(&dir.build_in())?;
    create_dir(&dir.build_out())?;
    let recipes = if requests.has_r() {
        generate_recipes(
            request,
            &of_base,
            &mut plan,
            &mut project,
            &mut asked,
            &mut knowledge,
        )
        .await?
    } else {
        Vec::new()
    };
    // Another install can give the package to the project between two rounds, thus a recipe with no
    // build is sufficient here.
    let taken = recipes.iter().flat_map(|of| &of.repairs);
    refuse_without_effect("--after", &after.repairs, taken)?;
    write_atomic(&dir.generation().join(PROJECT_FILE), &project.to_toml()?)?;
    let Asked {
        places,
        list: asked,
    } = asked;
    let conda = places.iter().filter(|of| of.section == Section::Conda);
    let conda = conda.map(|place| place.name.clone()).collect();
    let mut of_new: BTreeMap<RequestPlace, String> = project.requests().into_iter().collect();
    let planned_requests = asked
        .into_iter()
        .map(|(flag, request, place)| PlannedRequest {
            flag,
            request,
            // `project` has each place, and `Asked` has each place one time.
            value: of_new.remove(&place).expect("the request"),
            replaces: of_active.remove(&place),
            environment: place.environment,
            section: place.section,
            name: place.name,
        })
        .collect();
    let refused = solve_removals(request, &base_lock, removals, &places).await?;
    let installed = Installed::read(dir, &plan, &base_lock)?;

    let default = &request.config.default;
    let channels = default.r2_channel.iter().chain(&default.conda_channels);
    let in_channels = if requests.build {
        BTreeSet::new()
    } else {
        let not_pinned: Vec<&Recipe> = recipes
            .iter()
            .filter(|recipe| !matches!(recipe.root, Some(Source::Github)))
            // A channel has the package without its data.
            .filter(|recipe| !recipe.repairs.iter().any(Repair::is_data))
            .collect();
        let channels: Vec<Channel> = channels.clone().cloned().collect();
        let cache_dir = request.cache_dir.join("solve");
        sources::in_channels(&not_pinned, &channels, plan.platform, &base, &cache_dir).await?
    };
    let r_versions = installed.r_versions(&base);
    let inputs = Inputs {
        request,
        installed: &installed,
        base_lock: &base_lock,
        of_base: &of_base,
        recipes: &recipes,
        in_channels: &in_channels,
        r_versions: &r_versions,
        stored: &knowledge.stored,
    };
    let requests = Requested {
        plan: plan.clone(),
        project,
        conda,
        places,
    };
    let decided = inputs.decide(&requests).await;
    if let Some(Refused { err, hint }) = refused {
        // A hint is never false, thus the whole install must solve with it.
        return Err(if decided.is_err() {
            err
        } else if let PkgError::Conflict(conflict) = err {
            PkgError::Conflict(Box::new(conflict.with_hint(Some(hint))))
        } else if let PkgError::Project(detail) = err {
            PkgError::Project(format!("{detail}; {hint}"))
        } else {
            err
        });
    }
    let (attempt, hosts) = match decided {
        Err(PkgError::Conflict(conflict)) => {
            let hint = inputs.hint(&conflict, requests).await;
            let hint = hint.or_else(|| conflict.hint.clone());
            return Err(PkgError::Conflict(Box::new(conflict.with_hint(hint))));
        }
        decided => decided?,
    };
    let Attempt {
        sources,
        for_solver,
        records,
        folder,
        for_hosts,
        older,
    } = attempt;
    plan.for_hosts = for_hosts;
    plan.older = older;
    let planned = dir.root().join("planned");
    fs::rename(&folder, &planned).map_err(|source| PkgError::Io {
        path: folder.display().to_string(),
        source,
    })?;
    plan.builds = sources::build_order(&sources.builds, &hosts)?;
    let of_builds: BTreeMap<&str, &Recipe> =
        sources.builds.iter().map(|of| (of.name(), *of)).collect();
    let checked = check_licenses(dir, &plan, &base_lock, &planned, &of_builds, given).await?;
    plan.open_not_stated = checked.open_not_stated;
    plan.left_out = checked.left_out;
    let is_of_channel = |record: &&RepoDataRecord| {
        let name = record.package_record.name.as_normalized();
        !sources.builds.iter().any(|of| of.name() == name)
    };
    let of_lock: BTreeMap<String, Version> = versions_of(&records).collect();
    let mut of_recipes = Vec::new();
    for PlannedBuild { name, .. } in &plan.builds {
        let host = &hosts[name];
        let moved = versions_of(host).filter_map(|(name, of_build)| {
            let of_lock = of_lock.get(&name).filter(|of| **of != of_build)?.clone();
            Some(MovedForBuild {
                name,
                of_lock,
                of_build,
            })
        });
        plan.moved.insert(name.clone(), moved.collect());
        let host: Vec<&RepoDataRecord> = host.iter().filter(is_of_channel).collect();
        let folder = format!("hosts/{name}");
        let channels =
            write_build_channels(&dir.build_in(), &folder, &host, &for_solver, plan.platform)?;
        let recipe = of_builds[name.as_str()];
        plan.repairs.extend(recipe.repairs.iter().cloned());
        of_recipes.push(RecipeInput {
            name: name.clone(),
            facts: recipe.facts.clone(),
            channels,
        });
    }

    let is_built = |name: &str| plan.builds.iter().any(|build| build.name == name);
    plan.lost_names.retain_mut(|lost| {
        if lost.older.is_some() {
            // The project or a channel can have another version that the bound permits.
            lost.older = of_lock.get(&lost.dependency).map(ToString::to_string);
        }
        is_built(&lost.package) || is_built(&lost.dependency)
    });
    for recipe in recipes.iter().filter(|recipe| !is_built(recipe.name())) {
        let folder = dir.build_in().join(RECIPES_DIR).join(recipe.name());
        fs::remove_dir_all(&folder).map_err(|source| PkgError::Io {
            path: folder.display().to_string(),
            source,
        })?;
    }
    if !plan.builds.is_empty() {
        // For the packages that are not in the plan: the ones of the `build` section, and the ones
        // that a package adds to a build (`run_exports`).
        let locked: Vec<&RepoDataRecord> = records.iter().filter(is_of_channel).collect();
        let mut channels_of_build = write_build_channels(
            &dir.build_in(),
            "locked",
            &locked,
            &for_solver,
            plan.platform,
        )?;
        for channel in channels {
            channels_of_build.push(strip_url_credentials(channel.base_url.url()).to_string());
        }
        knowledge.repairs.retain(|of| plan.repairs.contains(of));
        knowledge.project = of_lock
            .into_keys()
            .filter(|name| name.starts_with("r-"))
            .collect();
        BuildInput {
            platform: plan.platform,
            recipes: of_recipes,
            channels: channels_of_build,
            knowledge,
        }
        .write(&dir.build_in())?;
    }
    write_json(&dir.plan_file(), &plan)?;
    Ok(PlanSummary {
        generation: plan.generation,
        requests: planned_requests,
        builds: plan.builds,
        repairs: plan.repairs,
        lost_names: plan.lost_names,
        older: plan.older,
        open_not_stated: plan.open_not_stated,
        left_out: plan.left_out,
    })
}

/// Stop at each license that is not clear, and write the claims that the new generation keeps.
async fn check_licenses(
    dir: &InstallDir,
    plan: &Plan,
    base: &LockFile,
    locks: &Path,
    builds: &BTreeMap<&str, &Recipe>,
    given: Attestations,
) -> Result<Checked> {
    let mut attestations = plan.active_attestations(dir)?;
    attestations.extend(given);
    let of_builds = builds.values().flat_map(|recipe| {
        let package = NamedPackage {
            ecosystem: Ecosystem::Conda,
            name: recipe.build.name.clone(),
            version: recipe.build.version.clone(),
        };
        let license = &recipe.license;
        let stated = Stated::of_field(&package.name, Some(&license.stated));
        let of_package = decide((&package).into(), &stated, Some(license.files.clone()));
        let of_data = data::questions(&recipe.build, &recipe.repairs);
        let decisions = std::iter::once(of_package).chain(of_data);
        decisions.map(move |decision| (package.clone(), decision))
    });
    let checked = LicenseCheck {
        dir,
        plan,
        base,
        locks,
        attestations: &attestations,
    }
    .run(of_builds.collect())
    .await?;
    // Also a claim that `plan` does not need: `lock` can ask for a package that only a built archive names.
    if !attestations.is_empty() {
        attestations.write(&dir.attestations())?;
    }
    Ok(checked)
}

/// A repair that a person or an agent selects must not leave in silence.
fn refuse_without_effect<'a>(
    flag: &str,
    repairs: &[Repair],
    taken: impl IntoIterator<Item = &'a Repair>,
) -> Result<()> {
    let taken: BTreeSet<&Repair> = taken.into_iter().collect();
    let (data, lost): (Vec<&Repair>, Vec<&Repair>) = repairs
        .iter()
        .filter(|repair| !taken.contains(repair))
        .partition(|repair| repair.is_data());
    if let Some(Repair { package, .. }) = data.first() {
        return Err(PkgError::Usage(format!(
            "`--data`: this install does not build `{package}` for the project, thus the project cannot get its data. Request the package from its source in the same install, with `--cran`, `--bioc`, or `--github`, and not with `--conda`. An install never builds a package that the base has: give the code to an R package of this install that needs it"
        )));
    }
    if lost.is_empty() {
        return Ok(());
    }
    let lost: Vec<String> = lost.iter().map(|repair| format!("`{repair}`")).collect();
    Err(PkgError::Usage(format!(
        "`{flag}`: no recipe of this install can take {}. A repair is for a package that this install builds (`--build` when a channel has the package), and its library, its R package, or its published recipe must exist",
        lost.join(", ")
    )))
}

/// Each solve of a conflict takes seconds on the catalog, and a command line has no limit for its
/// requests.
const MAX_SOLVES_FOR_HINT: usize = 10;

/// The removals do not solve alone, and they do when the requests that `hint` names leave too.
struct Refused {
    err: PkgError,
    hint: String,
}

/// Solve the project after all removals of this install, before its new requests. Thus an install
/// with the two gives the same as an install with the removals and then one with the new requests.
async fn solve_removals(
    request: &PlanRequest,
    base_lock: &LockFile,
    (plan, project): (Plan, ProjectFile),
    requested: &BTreeSet<RequestPlace>,
) -> Result<Option<Refused>> {
    if plan.removed.is_empty() {
        return Ok(None);
    }
    let err = match solve_what_stays(request, base_lock, &plan, &project).await {
        // A new release can refuse an old request before the solve.
        Err(err @ (PkgError::Conflict(_) | PkgError::Project(_))) => err,
        solved => return solved.map(|()| None),
    };
    let old = project.requests().into_iter().map(|(place, _)| place);
    let replaced = old.filter(|of| requested.contains(of));
    let mut names: Vec<String> = replaced.map(|of| of.to_string()).collect();
    let environment = request.requests.environment.as_deref();
    let solves_without = async |names: &[String]| {
        let (mut plan, mut project) = (plan.clone(), project.clone());
        plan.removed.extend(project.remove(environment, names)?);
        solve_what_stays(request, base_lock, &plan, &project).await
    };
    if names.is_empty() || solves_without(&names).await.is_err() {
        return Err(err);
    }
    // The names at the end that must be there. A name can be necessary only because of another one, thus
    // each name comes again after one that leaves.
    let mut necessary = 0;
    for _ in 0..MAX_SOLVES_FOR_HINT {
        // The removals do not solve alone, thus one name is minimal.
        if names.len() == 1 || necessary == names.len() {
            break;
        }
        let name = names.remove(0);
        if solves_without(&names).await.is_ok() {
            necessary = 0;
        } else {
            names.push(name);
            necessary += 1;
        }
    }
    names.sort();
    let arguments: Vec<String> = names.iter().map(|of| format!("--remove {of}")).collect();
    Ok(Some(Refused {
        err,
        hint: format!(
            "an install solves its removals first, and the project still has the old request that this install replaces: add `{}` to the install",
            arguments.join(" ")
        ),
    }))
}

async fn solve_what_stays(
    request: &PlanRequest,
    base_lock: &LockFile,
    plan: &Plan,
    project: &ProjectFile,
) -> Result<()> {
    let dir = &request.dir;
    let mut installed = Installed::of_active(dir, plan, base_lock)?;
    installed.select(plan, BTreeMap::new());
    let solve = solve_request(
        &dir.removals(),
        &request.base_lock,
        project.manifest()?,
        request.config.clone(),
        &request.cache_dir,
        plan.platform,
        installed.for_solver(&dir.root().join("private"), plan.platform)?,
    );
    solve_project(SolveRequest {
        solves_for_holders: 0,
        ..solve
    })
    .await
    .map(drop)
}

/// What an install asks for.
#[derive(Clone)]
struct Requested {
    /// Without its builds.
    plan: Plan,
    project: ProjectFile,
    /// The names of the requests for `default`.
    conda: BTreeSet<String>,
    /// The requests whose older version the solve reports.
    places: BTreeSet<RequestPlace>,
}

/// What each solve of one install has in common.
struct Inputs<'a> {
    request: &'a PlanRequest,
    installed: &'a Installed,
    base_lock: &'a LockFile,
    of_base: &'a BTreeMap<String, Version>,
    recipes: &'a [Recipe],
    /// The names of the recipes that a channel makes unnecessary.
    in_channels: &'a BTreeSet<String>,
    r_versions: &'a BTreeMap<String, Version>,
    /// The repairs of the active generation.
    stored: &'a BTreeSet<Repair>,
}

type Hosts = BTreeMap<String, Vec<RepoDataRecord>>;

/// One solve of the project, with each R package from its place in `sources`.
struct Attempt<'a> {
    sources: Sources<'a>,
    for_solver: Installed,
    records: Vec<RepoDataRecord>,
    folder: PathBuf,
    /// The names of the builds that the solution of a `host` added.
    for_hosts: BTreeSet<String>,
    older: Vec<Older>,
}

/// One solve of each `host`.
enum Turn<'a> {
    Solved(Hosts),
    /// A `host` needs the build of this recipe to have the libraries of the project.
    Adds(&'a Recipe),
    /// A `host` has no solution, or the builds have no order.
    Fails(PkgError),
    /// The build that the turn before added cannot have the libraries of the project.
    CannotHelp,
}

impl<'a> Inputs<'a> {
    /// The project never has a package that only a `host` needs, thus one solve of the project is
    /// sufficient. A turn adds one recipe, thus a failure after it is the fault of this recipe. The
    /// recipe leaves the offer, and the loop ends.
    async fn decide(&self, requests: &Requested) -> Result<(Attempt<'a>, Hosts)> {
        let mut attempt = self.select(requests, true).await?;
        let mut offered = self.offered(&attempt);
        let mut added: Vec<&Recipe> = Vec::new();
        loop {
            match self.turn(requests, &attempt, &offered, &added).await? {
                Turn::Solved(hosts) => {
                    attempt.for_hosts = added.iter().map(|of| of.name().to_string()).collect();
                    attempt.sources.builds.extend(added);
                    self.refuse_lost(&attempt, requests.plan.generation)?;
                    return Ok((attempt, hosts));
                }
                Turn::Adds(recipe) => added.push(recipe),
                Turn::Fails(err) if added.is_empty() => return Err(err),
                Turn::Fails(_) | Turn::CannotHelp => {
                    let last = added.pop().map(Recipe::name);
                    offered.retain(|recipe| Some(recipe.name()) != last);
                    added.clear();
                }
            }
        }
    }

    /// Only `decide` asks this, because a hint must not name an install that stops here.
    fn refuse_lost(&self, attempt: &Attempt<'_>, generation: u64) -> Result<()> {
        data::refuse_lost(self.stored, &attempt.records, generation)?;
        let of_lock: BTreeMap<String, Version> = versions_of(&attempt.records).collect();
        let taken = attempt.sources.builds.iter().flat_map(|recipe| {
            // A package that only a build needs can be absent from the project, or have another
            // version there. Then the project does not get the archive with the data.
            let version = of_lock.get(recipe.name());
            let gets_data = version.is_some_and(|of| recipe.has_version(of));
            let repairs = recipe.repairs.iter();
            repairs.filter(move |of| gets_data || !of.is_data())
        });
        // The caller can give a code again whose data the project keeps.
        let kept = self.stored.iter();
        let kept = kept.filter(|of| of.is_data() && of_lock.contains_key(&of.package));
        refuse_without_effect(
            "--repair",
            &self.request.requests.repairs,
            taken.chain(kept),
        )
    }

    /// The recipes that a `host` can add to the builds. The build of a package that the lock has can
    /// move it in the project.
    fn offered(&self, attempt: &Attempt<'_>) -> Vec<&'a Recipe> {
        let names = |of: &RepoDataRecord| of.package_record.name.as_normalized().to_string();
        let of_builds = attempt
            .sources
            .builds
            .iter()
            .map(|of| of.name().to_string());
        let used: BTreeSet<String> = attempt.records.iter().map(names).chain(of_builds).collect();
        let recipes = self.recipes.iter();
        recipes
            .filter(|of| !used.contains(of.name()) && sources::refuse_unmapped(&[of]).is_ok())
            .collect()
    }

    /// The packages of the channels when they are sufficient, else a build for each recipe.
    async fn select(&self, requests: &Requested, keeps: bool) -> Result<Attempt<'a>> {
        let Self {
            recipes,
            in_channels,
            r_versions,
            of_base,
            ..
        } = *self;
        let conda = &requests.conda;
        // The R packages that the solve moves. When no request needs a package of the project any
        // more, the package is absent, or it goes back to the version of the base.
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
        let is_complete = |attempt: &Attempt<'_>| {
            let locked = versions_of(&attempt.records).collect();
            attempt.sources.are_satisfied(&locked)
        };
        let sources = sources::sources(recipes, in_channels, conda, r_versions);
        let first = if sources.of_channels.is_empty() {
            None
        } else {
            sources::refuse_unmapped(&sources.builds)?;
            let attempt = self.attempt(requests, sources, "planned-channels", keeps);
            Some(attempt.await)
        };
        let first = match first {
            Some(Err(err)) if !matches!(err, PkgError::Conflict(_)) => return Err(err),
            Some(Ok(first)) if is_complete(&first) && unexplained(&first).is_empty() => {
                return Ok(first);
            }
            first => first,
        };
        let sources = sources::sources(recipes, &BTreeSet::new(), conda, r_versions);
        let refused = sources::refuse_unmapped(&sources.builds);
        let (first, refused) = match (first, refused) {
            // No build can correct the conflict with the packages of the channel.
            (Some(Err(conflict)), Err(_)) => return Err(conflict),
            (None, Err(refused)) => return Err(refused),
            (Some(Ok(first)), Err(refused)) if !is_complete(&first) => return Err(refused),
            (Some(Ok(first)), refused) => (Some(first), refused),
            (None | Some(Err(_)), Ok(())) => (None, Ok(())),
        };
        let second = self
            .attempt(requests, sources, "planned-builds", keeps)
            .await;
        match (first, second) {
            // Another request moves these packages, and not the package of a channel.
            (Some(first), Ok(second))
                if is_complete(&first) && unexplained(&first).is_subset(&moves(&second)) =>
            {
                Ok(first)
            }
            (_, second) => {
                refused?;
                second
            }
        }
    }

    /// Without `keeps`, a channel can replace each package that the project built.
    async fn attempt(
        &self,
        requests: &Requested,
        sources: Sources<'a>,
        folder: &str,
        keeps: bool,
    ) -> Result<Attempt<'a>> {
        let request = self.request;
        let dir = &request.dir;
        let builds = sources.builds.iter();
        let plan = Plan {
            builds: builds.map(|recipe| recipe.build.clone()).collect(),
            ..requests.plan.clone()
        };
        let planned = planned_packages(dir, &plan, &sources.builds)?;
        let mut for_solver = self.installed.clone();
        for_solver.select(&plan, planned);
        if !keeps {
            for_solver.are_replaceable = true;
        }
        let folder = dir.root().join(folder);
        let solve = solve_request(
            &folder,
            &request.base_lock,
            requests.project.manifest()?,
            request.config.clone(),
            &request.cache_dir,
            plan.platform,
            for_solver.for_solver(&dir.root().join("private"), plan.platform)?,
        );
        let solved = solve_project(SolveRequest {
            solves_for_holders: 0,
            reports_older_of: Some(requests.places.clone()),
            // With an R package, the install also needs its recipe and the solves of its build.
            searches_for_newer: if request.requests.has_r() {
                0
            } else {
                MAX_SEARCHES_FOR_NEWER
            },
            ..solve
        })
        .await?;
        let lock = read_lockfile(&folder.join(PROJECT_LOCK))?;
        let records = require_env_records(&lock, "default", plan.platform)?.conda;
        Ok(Attempt {
            sources,
            for_solver,
            records,
            folder,
            for_hosts: BTreeSet::new(),
            older: solved.older,
        })
    }

    /// The requests for packages of a channel that solve a conflict with packages that the project
    /// built. A hint is never false, because `plan` ran the install with these requests.
    async fn hint(&self, conflict: &SolveConflict, mut requests: Requested) -> Option<String> {
        // With `--env`, a `--conda` goes into the named environment.
        let is_named = self.request.requests.environment.is_some();
        if is_named || conflict.root.environment != "default" {
            return None;
        }
        // A hint reads only the packages.
        requests.places.clear();
        let free = self.select(&requests, false).await.ok()?;
        let generation = requests.plan.generation;
        let is_own = |record: &&RepoDataRecord| is_own(&record.url, generation, "default");
        let is_replaced = |old: &&RepoDataRecord| {
            let name = &old.package_record.name;
            let new = free
                .records
                .iter()
                .find(|of| of.package_record.name == *name);
            new.is_some_and(|new| !is_own(&new))
        };
        let names: Vec<String> = self
            .installed
            .default_records()
            .filter(is_own)
            .filter(is_replaced)
            .map(|record| record.package_record.name.as_normalized().to_string())
            .filter(|name| !requests.conda.contains(name))
            .collect();
        if names.is_empty() {
            return None;
        }
        for name in &names {
            requests.project.request_conda(None, name).ok()?;
            requests.conda.insert(name.clone());
            requests.plan.roots.push(Root {
                name: name.clone(),
                source: Source::Conda,
            });
        }
        self.decide(&requests).await.ok()?;
        let arguments: Vec<String> = names.iter().map(|of| format!("--conda {of}")).collect();
        Some(format!(
            "the project built {}, and only a request replaces a package that the project built: add `{}` to the install",
            names
                .iter()
                .map(|of| format!("`{of}`"))
                .collect::<Vec<_>>()
                .join(", "),
            arguments.join(" ")
        ))
    }

    /// Solve the `host` of each build of `attempt` and of `added`. `offered` has the recipes of
    /// `added` too.
    async fn turn(
        &self,
        requests: &Requested,
        attempt: &Attempt<'_>,
        offered: &[&'a Recipe],
        added: &[&'a Recipe],
    ) -> Result<Turn<'a>> {
        let Attempt {
            sources,
            for_solver,
            records: records_of_lock,
            ..
        } = attempt;
        let request = self.request;
        let mut hosts = Hosts::new();
        if sources.builds.is_empty() {
            return Ok(Turn::Solved(hosts));
        }
        // The last recipe can fail, thus its `host` comes first.
        let builds = added.iter().rev().chain(&sources.builds);
        let builds: Vec<&Recipe> = builds.copied().collect();
        let is_added = |name: &str| added.iter().any(|of| of.name() == name);
        let build_of = |record: &&RepoDataRecord| {
            let name = record.package_record.name.as_normalized();
            builds.iter().find(|of| of.name() == name)
        };
        let own = for_solver.private.values().map(|package| &package.record);
        let (own, of_builds) = own.partition::<Vec<_>, _>(|record| build_of(record).is_none());
        let is_planned = |record: &&RepoDataRecord| {
            build_of(record).is_some_and(|of| {
                of.has_version(record.package_record.version.version()) && !is_added(of.name())
            })
        };
        let (of_added, more): (Vec<&Recipe>, Vec<&Recipe>) =
            offered.iter().partition(|of| is_added(of.name()));
        let planned = |recipes: &[&Recipe]| -> Result<Vec<RepoDataRecord>> {
            let mut records = Vec::new();
            for recipe in recipes {
                let packages = planned_packages(&request.dir, &requests.plan, &[recipe])?;
                let packages = packages.into_values().map(|package| package.record);
                records
                    .extend(packages.map(|of| with_libraries(of, &recipe.host, records_of_lock)));
            }
            Ok(records)
        };
        let (of_added, more) = (planned(&of_added)?, planned(&more)?);
        let of_builds = of_builds.into_iter().filter(is_planned);
        let cache_dir = request.cache_dir.join("solve");
        let solver = HostSolver::new(HostSolveInput {
            base_lock: self.base_lock,
            subdir: request.platform,
            channels: &request.config.default,
            cache_dir: &cache_dir,
            lock: records_of_lock.iter().collect(),
            own,
            builds: of_builds.chain(&of_added).collect(),
            recipes: more.iter().collect(),
        })
        .await?;
        let mut adds = None;
        for recipe in &builds {
            let host = match solver.solve(&recipe.host).await? {
                Ok(host) => host,
                Err(reason) => {
                    let reason: Vec<String> = reason.lines().map(sanitize_single_line).collect();
                    return Ok(Turn::Fails(PkgError::Install(format!(
                        "the project cannot build `{}` {}: no packages satisfy its `host`: {}",
                        recipe.build.name,
                        recipe.build.version,
                        reason.join("\n")
                    ))));
                }
            };
            // `rattler-build` gives the package that this install builds to each build after it.
            for record in &host.records {
                let of_host = &record.package_record.version;
                let build = build_of(&record).filter(|of| !of.has_version(of_host.version()));
                if let Some(Recipe { build, .. }) = build {
                    return Ok(Turn::Fails(PkgError::Install(format!(
                        "the project keeps `{}` {of_host}, which the build of `{}` {} permits, but this install builds {} for another package",
                        build.name, recipe.build.name, recipe.build.version, build.version
                    ))));
                }
            }
            if is_added(recipe.name()) && !host.has_libraries_of_lock {
                return Ok(Turn::CannotHelp);
            }
            let is_needed = |of: &&&Recipe| {
                let mut names = host.of_recipes.iter();
                names.any(|name| name.as_normalized() == of.name())
            };
            adds = adds.or_else(|| offered.iter().find(is_needed).copied());
            hosts.insert(recipe.build.name.clone(), host.records);
        }
        if let Err(err) = sources::build_order(&builds, &hosts) {
            return Ok(Turn::Fails(err));
        }
        Ok(adds.map_or(Turn::Solved(hosts), Turn::Adds))
    }
}

/// The new requests of one install.
#[derive(Default)]
struct Asked {
    places: BTreeSet<RequestPlace>,
    /// Each one with its flag and its text.
    list: Vec<(RequestFlag, String, RequestPlace)>,
}

impl Asked {
    fn add(&mut self, flag: RequestFlag, text: &str, place: RequestPlace) -> Result<()> {
        if !self.places.insert(place.clone()) {
            return Err(PkgError::Usage(format!(
                "two requests for `{}`: give one request for each package",
                place.name
            )));
        }
        self.list.push((flag, text.to_string(), place));
        Ok(())
    }
}

/// The part of the report of `inflexa-r-recipes generate --json` that a plan needs.
#[derive(Deserialize)]
struct GenerateReport {
    packages: Vec<GeneratedPackage>,
    libraries: Vec<LibraryNames>,
    known: BTreeSet<String>,
    /// Why a rule of `unmapped` has no package.
    reasons: BTreeMap<String, String>,
    lost_names: Vec<LostNames>,
    report: Vec<String>,
}

#[derive(Deserialize)]
struct GeneratedPackage {
    name: String,
    version: String,
    kind: Kind,
    root: Option<Source>,
    /// The argument of the flag that `root` names.
    request: Option<String>,
    #[serde(flatten)]
    recipe: Option<RecipeFacts>,
}

#[derive(Deserialize)]
struct RecipeFacts {
    requirements: Requirements,
    unmapped: Vec<String>,
    repairs: Vec<Repair>,
    from_published: Vec<String>,
    libraries: BTreeSet<String>,
    license: RLicense,
    source: String,
    /// Serde takes an absent key of an `Option` as `None`, and here `None` says that no size is known.
    #[serde(deserialize_with = "Option::deserialize")]
    unpacked: Option<u64>,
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
    asked: &mut Asked,
    knowledge: &mut Knowledge,
) -> Result<Vec<Recipe>> {
    let mut recipes = Vec::new();
    let mut places = HashMap::new();
    let wrong_report = |detail: String| {
        PkgError::Install(format!(
            "the report of `{RECIPE_GENERATOR}` has {detail}: use the two programs of one release"
        ))
    };
    let GenerateReport {
        packages,
        libraries,
        known,
        reasons,
        lost_names,
        ..
    } = run_generator(request, of_base, project.repairs()).await?;
    plan.lost_names = lost_names;
    knowledge.libraries = libraries;
    knowledge.known = known;
    for package in packages {
        if let Some(source) = package.root {
            let spec = match source {
                // The recipe pins a commit, thus no other version is the request.
                Source::Github => format!("=={}", package.version),
                Source::Conda | Source::Cran | Source::Bioc => format!(">={}", package.version),
            };
            plan.roots.push(Root {
                name: package.name.clone(),
                source,
            });
            let place = project.request_r(&package.name, &spec);
            let text = package
                .request
                .ok_or_else(|| wrong_report(format!("no request for `{}`", package.name)))?;
            if let Some(first) = places.insert((source, text), place) {
                return Err(wrong_report(format!(
                    "`{}` and `{}` for one request",
                    first.name, package.name
                )));
            }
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
        let unmapped = facts
            .unmapped
            .into_iter()
            .map(|rule| match reasons.get(&rule) {
                Some(reason) => format!("{rule} ({reason})"),
                None => rule,
            })
            .collect();
        let of_recipe = OfRecipe {
            version: package.version.clone(),
            noarch,
            libraries: facts.libraries,
            from_published: facts.from_published,
            packages: facts.requirements.r_packages(),
            unpacked: facts.unpacked,
        };
        let build = PlannedBuild {
            name: package.name,
            version: package.version,
            noarch,
            source: facts.source,
        };
        recipes.push(Recipe::new(
            build,
            package.root,
            facts.requirements,
            unmapped,
            facts.repairs,
            of_recipe,
            facts.license,
        )?);
    }
    let requests = &request.requests;
    for (flag, source, texts) in [
        (RequestFlag::Cran, Source::Cran, &requests.cran),
        (RequestFlag::Bioc, Source::Bioc, &requests.bioc),
        (RequestFlag::Github, Source::Github, &requests.github),
    ] {
        for text in texts {
            let place = places.remove(&(source, text.clone())).ok_or_else(|| {
                wrong_report(format!("no package for `--{} {text}`", variant_name(&flag)))
            })?;
            asked.add(flag, text, place)?;
        }
    }
    if let Some(place) = places.values().min() {
        return Err(wrong_report(format!("`{}` for no request", place.name)));
    }
    Ok(recipes)
}

async fn run_generator(
    request: &PlanRequest,
    of_base: &BTreeMap<String, Version>,
    repairs: &BTreeSet<Repair>,
) -> Result<GenerateReport> {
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
    args.extend(repairs.iter().map(|of| format!("--repair={of}").into()));
    let io_error = |source| PkgError::Io {
        path: RECIPE_GENERATOR.to_string(),
        source,
    };
    let mut generator = Command::new(RECIPE_GENERATOR)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(io_error)?;
    let stderr = generator.stderr.take().expect("stderr is piped");
    let (output, detail) =
        tokio::try_join!(generator.wait_with_output(), relay_waits(stderr)).map_err(io_error)?;
    if !output.status.success() {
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
        eprintln!("{}", sanitize_single_line(line));
    }
    Ok(report)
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
