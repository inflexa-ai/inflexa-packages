use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;

use rattler_conda_types::{Channel, PackageName, RepoDataRecord, Subdir, Version};
use rattler_lock::LockFile;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::build::{BuildInput, RECIPES_DIR, RecipeInput};
use super::channels::{
    Installed, is_own, planned_packages, read_environments, versions_of, write_build_channels,
};
use super::data;
use super::failure::{After, Knowledge, OfRecipe};
use super::from_conda::{
    FromConda, Misplaced, Proof, archive_of, archives_from_pypi, has_python, minor_of, misplaced,
    permits, record_of, same_project, site_packages,
};
use super::licenses::{
    Checked, LeftOut, LicenseCheck, NamedPackage, checked_dir, named, warnings_of,
};
use super::removed::Changes;
use super::sources::{self, Recipe, Requirements, Sources};
use super::{
    CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, MovedForBuild, Offered, PROJECT_FILE, PROJECT_LOCK,
    Plan, PlannedBuild, ProvenArchive, Root, Source, active_generation, create_dir,
    generation_name, solve_request, write_json,
};
use crate::config::{ChannelConfig, is_forbidden_tools_r_package};
use crate::error::{
    EXIT_NETWORK, EXIT_USAGE, PkgError, Result, sanitize_single_line, write_atomic,
};
use crate::extract::sha256_hex;
use crate::fetch::{LockedArchive, archives_to_fetch, base_digests};
use crate::licenses::{Attestations, RLicense, Stated, decide};
use crate::lockfile::{
    extract_env_records, read_lockfile, require_env_records, strip_url_credentials,
    without_credentials,
};
use crate::lost_names::LostNames;
use crate::output::{Report, variant_name};
use crate::project::{ProjectFile, RequestPlace, Section};
use crate::repair::{LibraryNames, Repair};
use crate::repodata::records_of;
use crate::retry::relay_waits;
use crate::solve::{
    Dropped, Ecosystem, HostSolveInput, HostSolver, InstalledEnv, MAX_SEARCHES_FOR_NEWER, Older,
    SolveConflict, SolveRequest, SolveSummary, conda_names, conda_request_hint, conda_root,
    depends_on_python, gives_package, nullable, solve_project, with_libraries,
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
    /// The request that the active generation has in the same place, also when it is equal to `value`. For a
    /// `--pypi` request, it can also be the earlier request for the package from PyPI or from conda.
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
    /// The new requests whose package is older than the newest one of its channel or of PyPI.
    pub older: Vec<Older>,
    /// The `--pypi` requests that PyPI cannot give, with their package of conda: the new ones, and each earlier
    /// one that needs a new archive.
    pub from_conda: Vec<FromConda>,
    /// The new packages whose license files or one of whose fields say that they are open, and another field
    /// does not. The check does not understand each word of a file.
    pub open_not_stated: Vec<NamedPackage>,
    /// The packages that a named environment does not get, because no request needs them and a license
    /// is not clear.
    pub left_out: Vec<LeftOut>,
}

impl Report for PlanSummary {
    fn format_report(&self) -> String {
        let mut out = String::new();
        for older in &self.older {
            out.push_str(&format!("{older}\n"));
        }
        out.push_str(&format!(
            "planned generation {} ({} packages to build)\n",
            self.generation,
            self.builds.len()
        ));
        for request in &self.requests {
            out.push_str(&format!("  {request}\n"));
        }
        for from_conda in &self.from_conda {
            out.push_str(&format!("  {from_conda}\n"));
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
    let proven = if active > 0 {
        let folder = dir.project.join(generation_name(active));
        archives_from_pypi(&project, &read_environments(&folder, request.platform)?)
    } else {
        BTreeSet::new()
    };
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
        from_conda: Vec::new(),
        offered: Vec::new(),
        archives: BTreeSet::new(),
        dropped: BTreeSet::new(),
        open_not_stated: Vec::new(),
        left_out: Vec::new(),
        changes: Changes::default(),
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
        let (place, replaced) = project.request_pypi(environment, requirement)?;
        if let Some(old) = replaced.and_then(|of| of_active.remove(&of)) {
            of_active.insert(place.clone(), old);
        }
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
    let Asked {
        places,
        list: asked,
    } = asked;
    let conda = places.iter().filter(|of| of.section == Section::Conda);
    let conda = conda.map(|place| place.name.clone()).collect();
    let refused = solve_removals(request, &base_lock, &removals, &places).await?;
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
        proven: &proven,
    };
    let for_conda = places.iter().filter(|of| of.section == Section::Pypi);
    let as_asked = Requested {
        for_conda: for_conda.cloned().collect(),
        again: BTreeSet::new(),
        before: removals,
        plan,
        project,
        conda,
        places,
    };
    let mut requests = as_asked.clone();
    let decided = inputs.decide_with_conda(&mut requests).await;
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
        Err(PkgError::Conflict(conflict)) if conflict.absent_with_python.is_some() => {
            return Err(PkgError::Conflict(conflict));
        }
        Err(PkgError::Conflict(conflict)) => {
            let hint = inputs.hint(&conflict, as_asked).await;
            let hint = hint.or_else(|| conflict.hint.clone());
            return Err(PkgError::Conflict(Box::new(conflict.with_hint(hint))));
        }
        decided => decided?,
    };
    let Requested {
        mut plan, project, ..
    } = requests;
    write_atomic(&dir.generation().join(PROJECT_FILE), &project.to_toml()?)?;
    let mut of_new: BTreeMap<RequestPlace, String> = project.requests().into_iter().collect();
    let planned_requests = asked.into_iter().map(|(flag, request, place)| {
        let mut replaces = of_active.remove(&place);
        let in_conda = (flag == RequestFlag::Pypi)
            .then(|| project.place_in_conda(&place))
            .flatten();
        let place = in_conda.unwrap_or(place);
        replaces = replaces.or_else(|| of_active.remove(&place));
        PlannedRequest {
            flag,
            request,
            // `project` has each place, and `Asked` has each place one time.
            value: of_new.remove(&place).expect("the request"),
            replaces,
            environment: place.environment,
            section: place.section,
            name: place.name,
        }
    });
    let planned_requests = planned_requests.collect();
    let Attempt {
        sources,
        for_solver,
        records,
        folder,
        for_hosts,
        older,
        ..
    } = attempt;
    plan.for_hosts = for_hosts;
    plan.older = older;
    // The newest version is the one of the channels of `default`, and a package of bioconda has no part in it.
    let of_default = channels.clone().map(|of| {
        let url = strip_url_credentials(of.base_url.url());
        url.as_str().trim_end_matches('/').to_string()
    });
    let of_default: BTreeSet<String> = of_default.collect();
    let from_conda = &plan.from_conda;
    plan.older.retain(|older| {
        !from_conda.iter().any(|of| {
            of.environment == older.environment
                && of.name == older.name
                && !of_default.contains(&of.channel)
        })
    });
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
        from_conda: plan.from_conda,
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
/// Each package of conda in the place of one of PyPI needs one more solve of the project.
const MAX_FROM_CONDA: usize = 10;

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
    removals: &(Plan, ProjectFile),
    requested: &BTreeSet<RequestPlace>,
) -> Result<Option<Refused>> {
    let (plan, project) = removals;
    if plan.removed.is_empty() {
        return Ok(None);
    }
    let folder = request.dir.removals();
    let solved = solve_before(request, base_lock, removals, &folder).await;
    let err = match solved {
        // A new release can refuse an old request before the solve.
        Err(err @ (PkgError::Conflict(_) | PkgError::Project(_))) => err,
        solved => return solved.map(|_| None),
    };
    let old = project.requests().into_iter().map(|(place, _)| place);
    // A `--pypi` request replaces the conda request that an install made for an earlier one.
    let is_replaced = |of: &RequestPlace| {
        let mut requested = requested.iter();
        requested.any(|new| new == of || project.place_in_conda(new).as_ref() == Some(of))
    };
    let replaced = old.filter(is_replaced);
    let mut names: Vec<String> = replaced.map(|of| of.to_string()).collect();
    let environment = request.requests.environment.as_deref();
    let solves_without = async |names: &[String]| {
        let (mut plan, mut project) = removals.clone();
        plan.removed.extend(project.remove(environment, names)?);
        solve_before(request, base_lock, &(plan, project), &folder).await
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

/// Solve the project without the new requests of this install. An earlier package of conda with no solution
/// asks again, as in the solve with them, because a wheel can need its new build. When nothing gives it, it
/// leaves: a new request can replace it.
async fn solve_before(
    request: &PlanRequest,
    base_lock: &LockFile,
    (plan, project): &(Plan, ProjectFile),
    folder: &Path,
) -> Result<SolveSummary> {
    let mut requests = Requested {
        plan: plan.clone(),
        project: project.clone(),
        conda: BTreeSet::new(),
        places: BTreeSet::new(),
        for_conda: BTreeSet::new(),
        again: BTreeSet::new(),
        before: (plan.clone(), project.clone()),
    };
    let mut taken = Vec::new();
    let dir = &request.dir;
    loop {
        let solved = with_conda(request, &mut requests, &mut taken, async |of| {
            let mut installed = Installed::of_active(dir, &of.plan, base_lock)?;
            installed.select(&of.plan, BTreeMap::new());
            let private = dir.root().join("private");
            let solve = solve_request(
                folder,
                &request.base_lock,
                of.project.manifest()?,
                request.config.clone(),
                &request.cache_dir,
                of.plan.platform,
                installed.for_solver(&private, of.plan.platform)?,
            );
            solve_project(SolveRequest {
                solves_for_holders: 0,
                for_conda: of.for_conda.clone(),
                ..solve
            })
            .await
        });
        let conflict = match solved.await {
            Err(PkgError::Conflict(conflict)) => conflict,
            solved => return solved,
        };
        let Some(place) = named_in(&taken, &conflict).map(|of| of.place.clone()) else {
            return Err(PkgError::Conflict(conflict));
        };
        taken.retain(|of| of.place != place);
        let environment = place.named_environment();
        let removed = requests.project.remove(environment, &[place.to_string()])?;
        requests.plan.removed.extend(removed);
    }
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
    /// The PyPI requests that can ask conda and did not: the new ones, and the ones of `again`.
    for_conda: BTreeSet<RequestPlace>,
    /// The PyPI requests of earlier installs that decide again.
    again: BTreeSet<RequestPlace>,
    /// The plan and the project after the removals, before the new requests.
    before: (Plan, ProjectFile),
}

/// What each solve of one install has in common.
struct Inputs<'a> {
    request: &'a PlanRequest,
    installed: &'a Installed,
    base_lock: &'a LockFile,
    /// The archives of `from-pypi` that the active generation has.
    proven: &'a BTreeSet<ProvenArchive>,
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
    dropped: Vec<Dropped>,
}

/// A `--pypi` request that asks conda now, and its conflict with PyPI.
#[derive(Clone)]
struct Taken {
    place: RequestPlace,
    conflict: Box<SolveConflict>,
    /// The Python for which PyPI cannot give the package.
    python: String,
    bioconda: Bioconda,
    /// An earlier install requested it.
    is_earlier: bool,
}

/// What bioconda says about a request that no channel of its environment can give.
#[derive(Clone)]
enum Bioconda {
    NotAsked,
    Offered,
    Absent,
}

/// Why a solution with packages of conda is no result.
enum Unproven {
    /// The conflict of a request of this install.
    New(PkgError),
    /// The packages of earlier installs that cannot stay.
    Earlier(Vec<Misplaced>),
}

/// The conda request of `conflict`, when an install made it for a PyPI request, and it has no solution
/// alone.
fn alone_from_pypi(project: &ProjectFile, conflict: &SolveConflict) -> Option<RequestPlace> {
    let [request] = &conflict.chain[..] else {
        return None;
    };
    let is_conda = conflict.root.ecosystem == Ecosystem::Conda;
    let mut places = project.requests_from_pypi().map(|(place, _)| place);
    places.find(|of| {
        is_conda && of.environment == conflict.root.environment && of.name == request.name
    })
}

/// Whether an archive of bioconda can take the place of a PyPI request: never one of an R package.
fn is_python_only(record: &RepoDataRecord) -> bool {
    let package = &record.package_record;
    let depends = package.depends.iter();
    let depends = depends.map(|spec| PackageName::from_matchspec_str_unchecked(spec.trim()));
    depends_on_python(record)
        && !std::iter::once(package.name.clone())
            .chain(depends)
            .any(|name| is_forbidden_tools_r_package(name.as_normalized()))
}

/// The conflict with PyPI, and why the package `name` of conda does not take the place.
fn stopped(mut conflict: Box<SolveConflict>, name: &str, why: &str) -> PkgError {
    conflict.reason = format!(
        "{}\nThe package `{name}` of conda does not take its place: {why}.",
        conflict.reason.trim_end()
    );
    PkgError::Conflict(conflict)
}

impl Taken {
    fn stopped(&self, why: &str) -> PkgError {
        stopped(self.conflict.clone(), &self.place.name, why)
    }

    fn needs_another_python(&self) -> String {
        format!(
            "it needs another Python than {}, which the environment has",
            self.python
        )
    }

    /// `stopped` by the conflict of the package of conda with other requests, or with none when conda
    /// cannot give the package at all.
    fn excludes(&self, conflict: &SolveConflict) -> PkgError {
        // It already has its reason.
        if conflict.absent_with_python.is_some() {
            return PkgError::Conflict(Box::new(conflict.clone()));
        }
        let others = conflict
            .chain
            .iter()
            .filter(|of| of.name != self.place.name);
        let others: Vec<String> = others.map(|of| format!("`{}`", of.text())).collect();
        if others.is_empty() {
            let RequestPlace {
                environment, name, ..
            } = &self.place;
            let channels = match self.bioconda {
                Bioconda::NotAsked | Bioconda::Absent => "conda",
                Bioconda::Offered => "conda and bioconda",
            };
            let of_bioconda = match self.bioconda {
                Bioconda::Absent => {
                    format!(", and bioconda has no `{name}` for Python that needs no R")
                }
                Bioconda::NotAsked | Bioconda::Offered => String::new(),
            };
            let reason: Vec<&str> = conflict.reason.split_whitespace().collect();
            return self.stopped(&format!(
                "no `{name}` of {channels} solves in `{environment}`{of_bioconda} ({})",
                reason.join(" ").trim_end_matches('.')
            ));
        }
        self.stopped(&format!("it excludes {}", others.join(", ")))
    }
}

/// The one of `taken` that came last in `environment`.
fn last_in<'t>(taken: &'t [Taken], environment: &str) -> Option<&'t Taken> {
    let mut last = taken.iter().rev();
    last.find(|of| of.place.environment == environment)
}

/// The one of `taken` that the chain of `conflict` names.
fn named_in<'t>(taken: &'t [Taken], conflict: &SolveConflict) -> Option<&'t Taken> {
    taken.iter().find(|of| {
        of.place.environment == conflict.root.environment
            && conflict.chain.iter().any(|req| req.name == of.place.name)
    })
}

impl Requested {
    fn leave_out(&mut self, place: &RequestPlace) -> Result<()> {
        self.project
            .remove(place.named_environment(), &[place.to_string()])?;
        self.places.remove(place);
        if place.environment == "default" {
            self.conda.remove(&place.name);
            self.plan.roots.retain(|root| root.name != place.name);
        }
        Ok(())
    }

    /// Ask conda for the package of `conflict`, when it is a request of this install that PyPI cannot give.
    /// Else the error is the conflict to report.
    fn take_from_conda(&mut self, conflict: Box<SolveConflict>) -> Result<Taken> {
        let (Some(python), [request]) = (&conflict.absent_with_python, &conflict.chain[..]) else {
            return Err(PkgError::Conflict(conflict));
        };
        let python = python.clone();
        let asked = RequestPlace::pypi(&conflict.root.environment, request.name.clone());
        let place = match self.request_from_conda(&asked, &asked.name) {
            Ok(place) => place,
            Err(why) => return Err(stopped(conflict, &asked.name, &why)),
        };
        Ok(Taken {
            place,
            conflict,
            python,
            bioconda: Bioconda::NotAsked,
            is_earlier: self.again.contains(&asked),
        })
    }

    fn request_from_conda(
        &mut self,
        asked: &RequestPlace,
        name: &str,
    ) -> std::result::Result<RequestPlace, String> {
        let place = self.project.request_from_conda(asked, name)?;
        self.for_conda.remove(asked);
        self.places.remove(asked);
        self.places.insert(place.clone());
        if place.environment == "default" {
            self.conda.insert(place.name.clone());
            self.plan.roots.push(Root {
                name: place.name.clone(),
                source: Source::Conda,
            });
        }
        Ok(place)
    }

    /// Put the PyPI request back for which an install made the conda request at `place`.
    fn ask_pypi_again(&mut self, place: &RequestPlace) -> Result<RequestPlace> {
        let mut requests = self.project.requests_from_pypi();
        let request =
            requests.find_map(|(of, request)| (of == *place).then(|| request.to_string()));
        drop(requests);
        // The caller has the place from the requests of this project.
        let request = request.expect("the request");
        self.leave_out(place)?;
        let environment = place.named_environment();
        let (asked, _) = self.project.request_pypi(environment, &request)?;
        self.for_conda.insert(asked.clone());
        Ok(asked)
    }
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

/// `solve`, with the package of conda for each new `--pypi` request that PyPI cannot give, and for each
/// earlier one whose package of conda has no solution any more.
async fn with_conda<T>(
    request: &PlanRequest,
    requests: &mut Requested,
    taken: &mut Vec<Taken>,
    solve: impl AsyncFn(&Requested) -> Result<T>,
) -> Result<T> {
    loop {
        let conflict = match solve(requests).await {
            Err(PkgError::Conflict(conflict)) => conflict,
            solved => return solved,
        };
        let Some(place) = alone_from_pypi(&requests.project, &conflict) else {
            // The solve before had each request of a person too.
            let last = last_in(taken, &conflict.root.environment);
            if let (Some(python), Some(last)) = (&conflict.absent_with_python, last)
                && minor_of(python) != minor_of(&last.python)
            {
                return Err(last.stopped(&last.needs_another_python()));
            }
            taken.push(requests.take_from_conda(conflict)?);
            let last = taken.last().filter(|of| !of.is_earlier);
            let new = taken.iter().filter(|of| !of.is_earlier);
            if let Some(last) = last
                && new.count() > MAX_FROM_CONDA
            {
                let why = format!("one install takes at most {MAX_FROM_CONDA} packages from conda");
                return Err(last.stopped(&why));
            }
            continue;
        };
        let Some(index) = taken.iter().position(|of| of.place == place) else {
            let asked = requests.ask_pypi_again(&place)?;
            requests.again.insert(asked);
            continue;
        };
        let is_new = matches!(taken[index].bioconda, Bioconda::NotAsked);
        if is_new {
            let of = ask_bioconda(request, requests, taken.remove(index)).await?;
            taken.insert(index, of);
        }
        if !is_new || !matches!(taken[index].bioconda, Bioconda::Offered) {
            return Err(PkgError::Conflict(conflict));
        }
    }
}

/// Offer the archives of bioconda for `of`, when it has some.
async fn ask_bioconda(
    request: &PlanRequest,
    requests: &mut Requested,
    mut of: Taken,
) -> Result<Taken> {
    let Some(bioconda) = request.config.tools.bioconda() else {
        return Ok(of);
    };
    let subdirs = [request.platform, Subdir::NoArch];
    let cache_dir = request.cache_dir.join("solve");
    let names = conda_names(&of.conflict.chain[0].name);
    let wanted = names.iter().cloned().collect();
    let found = records_of(
        std::slice::from_ref(bioconda),
        &subdirs,
        &wanted,
        &cache_dir,
    );
    let mut found: Vec<RepoDataRecord> = found.await?.into_iter().flatten().collect();
    found.retain(is_python_only);
    let has_name =
        |record: &RepoDataRecord, name: &str| record.package_record.name.as_normalized() == name;
    let name = names
        .iter()
        .find(|name| found.iter().any(|record| has_name(record, name)));
    let Some(name) = name else {
        of.bioconda = Bioconda::Absent;
        return Ok(of);
    };
    if *name != of.place.name {
        let asked = requests.ask_pypi_again(&of.place)?;
        of.place = requests
            .request_from_conda(&asked, name)
            .map_err(|why| stopped(of.conflict.clone(), name, &why))?;
    }
    found.retain(|record| has_name(record, name));
    let offered = found.into_iter().map(|record| Offered {
        environment: of.place.environment.clone(),
        record: without_credentials(record),
    });
    requests.plan.offered.extend(offered);
    of.bioconda = Bioconda::Offered;
    Ok(of)
}

impl<'a> Inputs<'a> {
    /// `decide` with the packages of conda. The conflict of a request that conda cannot give either is the
    /// one with PyPI.
    async fn decide_with_conda(&self, requests: &mut Requested) -> Result<(Attempt<'a>, Hosts)> {
        let mut taken = Vec::new();
        let decided = with_conda(self.request, requests, &mut taken, async |of| {
            self.decide(of).await
        })
        .await;
        let (attempt, hosts) = match decided {
            Err(PkgError::Conflict(conflict)) => {
                // PyPI has no solution without the packages of the environment either, thus no one of `taken`
                // is the cause.
                let err = if conflict.absent_with_python.is_some() {
                    PkgError::Conflict(conflict)
                } else {
                    self.cause(conflict, &taken, requests).await
                };
                return Err(self.with_hint(err, &taken, requests, &[]));
            }
            decided => decided?,
        };
        let environments = read_environments(&attempt.folder, self.request.platform)?;
        match self.proven(&taken, requests, &attempt).await? {
            Ok(proven) => {
                let plan = &mut requests.plan;
                plan.from_conda = proven;
                plan.archives = archives_from_pypi(&requests.project, &environments);
                plan.dropped = attempt.dropped.iter().map(Dropped::key).collect();
                plan.offered.retain(|of| {
                    let mut environments = environments.iter();
                    let env = environments.find(|env| env.environment == of.environment);
                    env.is_some_and(|env| {
                        env.conda.iter().any(|record| record.url == of.record.url)
                    })
                });
            }
            Err(Unproven::New(err)) => {
                return Err(self.with_hint(err, &taken, requests, &environments));
            }
            Err(Unproven::Earlier(misplaced)) => {
                let conflict = self.outdated(&misplaced[0], requests)?;
                let hint = self.removal_hint(&misplaced, &taken, requests).await;
                return Err(PkgError::Conflict(Box::new(conflict.with_hint(hint))));
            }
        }
        Ok((attempt, hosts))
    }

    /// The proof of each package of `taken`. An earlier package of conda must keep the limit of its PyPI
    /// request, and it needs a proof only for another archive than the one that the project has.
    async fn proven(
        &self,
        taken: &[Taken],
        requests: &Requested,
        attempt: &Attempt<'_>,
    ) -> Result<std::result::Result<Vec<FromConda>, Unproven>> {
        let environments = &read_environments(&attempt.folder, self.request.platform)?;
        let mut misplaced = misplaced(&requests.project, environments);
        for of in taken {
            if let Some(misplaced) = misplaced.iter().find(|new| new.place == of.place) {
                return Ok(Err(Unproven::New(of.stopped(&misplaced.why))));
            }
        }
        if !misplaced.is_empty() {
            return Ok(Err(Unproven::Earlier(misplaced)));
        }
        for env in environments {
            let Some(last) = last_in(taken, &env.environment) else {
                continue;
            };
            if !has_python(env, &last.python) {
                return Ok(Err(Unproven::New(
                    last.stopped(&last.needs_another_python()),
                )));
            }
            // An earlier package can drop a package of the base, as in each later install.
            let new = taken.iter();
            let new = new.filter(|of| of.place.environment == env.environment && !of.is_earlier);
            let new: Vec<&Taken> = new.collect();
            let Some(last) = new.last() else {
                continue;
            };
            if let Some(name) = self.new_drop(&last.place, requests, attempt).await? {
                let names = new.iter().map(|of| format!("`{}`", of.place.name));
                let names: Vec<String> = names.collect();
                return Ok(Err(Unproven::New(last.stopped(&format!(
                    "the install takes {} from conda and drops a package of the base, `{name}`; if another request needs this, install that request first",
                    names.join(", ")
                )))));
            }
        }
        let mut proven = Vec::new();
        for of in taken {
            let mut from_pypi = requests.project.requests_from_pypi();
            let request =
                from_pypi.find_map(|(place, request)| (place == of.place).then_some(request));
            // `request_from_conda` made the entry with the place.
            let request = request.expect("the PyPI request");
            let proof = self.prove(&of.place, request, requests, attempt, environments);
            let (archive, Proof { project, version }) = match proof.await? {
                Ok(proof) => proof,
                Err(why) => return Ok(Err(Unproven::New(of.stopped(&why)))),
            };
            let channel = strip_url_credentials(&archive.url).join("..");
            let channel = channel.map_err(|err| PkgError::Install(err.to_string()))?;
            proven.push(FromConda {
                request: of.conflict.chain[0].text(),
                environment: of.place.environment.clone(),
                platform: self.request.platform.to_string(),
                name: of.place.name.clone(),
                version,
                conda_version: archive.version,
                channel: channel.as_str().trim_end_matches('/').to_string(),
                newest: project.info.version,
                python: of.python.clone(),
                sha256: sha256_hex(&archive.sha256),
            });
        }
        for (place, request) in requests.project.requests_from_pypi() {
            let name = request.name.as_ref();
            let is_new = taken.iter().any(|of| of.place == place);
            if is_new || self.is_proven(&place, name, environments) {
                continue;
            }
            let proof = self.prove(&place, request, requests, attempt, environments);
            if let Err(why) = proof.await? {
                misplaced.push(Misplaced::new(place, request, why));
            }
        }
        Ok(if misplaced.is_empty() {
            Ok(proven)
        } else {
            Err(Unproven::Earlier(misplaced))
        })
    }

    /// A stop of the fallback with the hint of `hint_of`. Each other conflict keeps the one of the solver.
    /// `environments` is the solution that is no result, and empty when there is none.
    fn with_hint(
        &self,
        err: PkgError,
        taken: &[Taken],
        requests: &Requested,
        environments: &[InstalledEnv],
    ) -> PkgError {
        let PkgError::Conflict(mut conflict) = err else {
            return err;
        };
        if conflict.absent_with_python.is_some() {
            conflict.hint = self.hint_of(&conflict, taken, requests, environments);
        }
        PkgError::Conflict(conflict)
    }

    /// The hint of the solver, else the conda request of a person for the package that the base has under
    /// this name. That request permits each drop and each move. The solver knows no rule of `from-pypi`, thus
    /// there is no hint when the install with it keeps another request for the package, or can stop because
    /// of another package of conda. `--conda` takes no package of bioconda.
    fn hint_of(
        &self,
        conflict: &SolveConflict,
        taken: &[Taken],
        requests: &Requested,
        environments: &[InstalledEnv],
    ) -> Option<String> {
        let name = &conflict.chain[0].name;
        let environment = &conflict.root.environment;
        let is_it = |of: &RequestPlace, pypi: &str| of.environment == *environment && pypi == *name;
        let (_, before) = &requests.before;
        let mut from_pypi = requests.project.requests_from_pypi();
        let mut before_from_pypi = before.requests_from_pypi();
        if taken
            .iter()
            .any(|of| !is_it(&of.place, &of.conflict.chain[0].name))
            || before.requests().iter().any(|(of, _)| is_it(of, &of.name))
            || before_from_pypi.any(|(of, request)| is_it(&of, request.name.as_ref()))
            || !environments.is_empty()
                && from_pypi.any(|(of, request)| {
                    let pypi = request.name.as_ref();
                    !is_it(&of, pypi) && !self.is_proven(&of, pypi, environments)
                })
        {
            return None;
        }
        if conflict.hint.is_some() {
            return conflict.hint.clone();
        }
        let [of] = taken else {
            return None;
        };
        if matches!(of.bioconda, Bioconda::Offered) {
            return None;
        }
        let (base, _) =
            extract_env_records(self.base_lock, "default", self.request.platform).ok()?;
        let is_given = |record: &RepoDataRecord| {
            record.package_record.name.as_normalized() == of.place.name
                && gives_package(record, name)
        };
        if !(base.iter().any(is_given) && record_of(environments, &of.place).is_some_and(is_given))
        {
            return None;
        }
        let mut requests = requests.project.requests().into_iter();
        let (_, request) = requests.find(|(place, _)| *place == of.place)?;
        Some(conda_request_hint(
            &format!("the conda package `{}` gives `{name}`", of.place.name),
            &request,
            environment,
        ))
    }

    /// Whether the project already has the archive of the package at `place`, or the base gives it as the Python
    /// package `name`. A library of the base can have its name.
    fn is_proven(&self, place: &RequestPlace, name: &str, environments: &[InstalledEnv]) -> bool {
        let is_of_base = |sha256| {
            base_digests(self.base_lock, &place.environment, self.request.platform)
                .is_ok_and(|of_base| of_base.contains(&sha256))
        };
        archive_of(place, environments).is_some_and(|of| self.proven.contains(&of))
            || record_of(environments, place).is_some_and(|record| {
                gives_package(record, name) && record.package_record.sha256.is_some_and(is_of_base)
            })
    }

    /// A package of the base that `attempt` drops from the environment of `place`, and that the project has
    /// before its new requests.
    async fn new_drop(
        &self,
        place: &RequestPlace,
        requests: &Requested,
        attempt: &Attempt<'_>,
    ) -> Result<Option<String>> {
        let drops = |dropped: &[Dropped]| -> BTreeSet<_> {
            let dropped = dropped.iter().map(Dropped::key);
            dropped.filter(|of| of.0 == place.environment).collect()
        };
        let dropped = drops(&attempt.dropped);
        if dropped.is_empty() {
            return Ok(None);
        }
        let folder = self.request.dir.root().join("before");
        let before = solve_before(self.request, self.base_lock, &requests.before, &folder);
        let before = match before.await {
            Ok(before) => drops(&before.dropped),
            // A new base can refuse an old request that this install replaces.
            Err(PkgError::Conflict(_) | PkgError::Project(_)) => BTreeSet::new(),
            Err(err) => return Err(err),
        };
        let mut new = dropped.difference(&before);
        Ok(new.next().map(|(_, _, name)| name.clone()))
    }

    /// The conflict of a package that an earlier install took from conda.
    fn outdated(&self, of: &Misplaced, requests: &Requested) -> Result<SolveConflict> {
        let environment = &of.place.environment;
        let manifest = requests.project.manifest()?;
        let (conda, _) = manifest.requests_of(environment);
        let root = conda_root(environment, self.request.platform, conda);
        let chain = root
            .requested
            .iter()
            .filter(|req| req.name == of.place.name);
        let chain = chain.cloned().collect();
        Ok(SolveConflict::new(root, chain, format!("{of}.")))
    }

    /// The removal of the packages of earlier installs that cannot stay, when the install solves with it.
    async fn removal_hint(
        &self,
        misplaced: &[Misplaced],
        taken: &[Taken],
        requests: &Requested,
    ) -> Option<String> {
        let request = self.request;
        let environment = misplaced.first()?.place.named_environment();
        let places = misplaced.iter().map(|of| &of.place);
        // One install removes packages from one environment, and the ones of the other stop it.
        if places
            .clone()
            .any(|of| of.named_environment() != environment)
        {
            return None;
        }
        let names: Vec<String> = places.clone().map(ToString::to_string).collect();
        let mut without = requests.clone();
        for place in places {
            without.leave_out(place).ok()?;
        }
        let (plan, project) = &mut without.before;
        plan.removed
            .extend(project.remove(environment, &names).ok()?);
        let mut taken = taken.to_vec();
        let decided = with_conda(self.request, &mut without, &mut taken, async |of| {
            self.decide(of).await
        })
        .await;
        let (attempt, _) = decided.ok()?;
        self.proven(&taken, &without, &attempt).await.ok()?.ok()?;
        let arguments: Vec<String> = names.iter().map(|of| format!("--remove {of}")).collect();
        if environment == request.requests.environment.as_deref() {
            let removals = &without.before;
            let refused = solve_removals(request, self.base_lock, removals, &requests.places);
            if refused.await.ok()?.is_some() {
                return None;
            }
            return Some(format!("add `{}` to the install", arguments.join(" ")));
        }
        let environment = environment.map_or_else(String::new, |name| format!("--env {name} "));
        Some(format!(
            "first run an install with `{environment}{}`",
            arguments.join(" ")
        ))
    }

    /// The conflict to report for `conflict`, which came after `taken`. A package of conda can exclude
    /// another request, and the chain then names only that one. Thus, when the install solves without
    /// `taken`, its packages leave one after the other: the last one before the install solves is the cause.
    async fn cause(
        &self,
        mut conflict: Box<SolveConflict>,
        taken: &[Taken],
        requests: &Requested,
    ) -> PkgError {
        if let Some(of) = named_in(taken, &conflict) {
            return of.excludes(&conflict);
        }
        let Some((last, before)) = taken.split_last() else {
            return PkgError::Conflict(conflict);
        };
        let mut more = Vec::new();
        match self.decide_without(taken, requests, &mut more).await {
            Ok(_) => {}
            Err(PkgError::Conflict(conflict)) => {
                return match named_in(&more, &conflict) {
                    Some(of) => of.excludes(&conflict),
                    None => PkgError::Conflict(conflict),
                };
            }
            Err(err) => return err,
        }
        for (count, of) in (1..).zip(before) {
            let left = &taken[..count];
            conflict = match self.decide_without(left, requests, &mut Vec::new()).await {
                Ok(_) => return of.excludes(&conflict),
                Err(PkgError::Conflict(conflict)) => conflict,
                Err(err) => return err,
            };
        }
        last.excludes(&conflict)
    }

    async fn decide_without(
        &self,
        left: &[Taken],
        requests: &Requested,
        more: &mut Vec<Taken>,
    ) -> Result<(Attempt<'a>, Hosts)> {
        let mut others = requests.clone();
        for of in left {
            others.leave_out(&of.place)?;
        }
        with_conda(self.request, &mut others, more, async |of| {
            self.decide(of).await
        })
        .await
    }

    /// The archive of the conda package at `place` and the proof that it can take the place of `of_pypi`, or why
    /// it cannot.
    async fn prove(
        &self,
        place: &RequestPlace,
        of_pypi: &pep508_rs::Requirement,
        requests: &Requested,
        attempt: &Attempt<'_>,
        environments: &[InstalledEnv],
    ) -> Result<std::result::Result<(LockedArchive, Proof), String>> {
        let environment = &place.environment;
        let request = self.request;
        let lock = if environment == "default" {
            attempt.folder.join(PROJECT_LOCK)
        } else {
            let folder = attempt.folder.join(ENVS_DIR);
            folder.join(format!("{environment}.lock"))
        };
        let lock = read_lockfile(&lock)?;
        let archives = archives_to_fetch(&lock, self.base_lock, environment, request.platform)?;
        let is_package =
            |of: &LockedArchive| of.ecosystem == Ecosystem::Conda && of.name == place.name;
        let Some(archive) = archives.into_iter().find(is_package) else {
            return Ok(Err(
                "the base has a package with this name, and nothing proves that it is this project"
                    .to_string(),
            ));
        };
        let [index] = &request.config.default.pypi_indexes[..] else {
            return Ok(Err(
                "the configuration has no index or more than one, thus nothing proves that the two are one project".to_string(),
            ));
        };
        let dir = checked_dir(&request.dir, environment);
        create_dir(&dir)?;
        let active = requests.plan.active(&request.dir);
        let places = active.iter().flat_map(|active| {
            let archives = active.join(CUSTOM_PKGS_DIR);
            [archives.join(environment), archives.join("default")]
        });
        let places: Vec<PathBuf> = places.collect();
        let Some(folder) = site_packages(place, environments) else {
            return Ok(Err("the environment has no Python".to_string()));
        };
        let name = of_pypi.name.as_ref();
        let proof = same_project(&archive, name, folder, index, &places, &dir).await?;
        Ok(proof.and_then(|proof| {
            if permits(of_pypi, &proof.version) {
                return Ok((archive, proof));
            }
            Err(format!(
                "its version {} has the version {} of the Python package, which does not satisfy the request",
                sanitize_single_line(&archive.version),
                sanitize_single_line(&proof.version)
            ))
        }))
    }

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
            for_conda: requests.for_conda.clone(),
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
            dropped: solved.dropped,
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
        let mut taken = Vec::new();
        let free = with_conda(self.request, &mut requests, &mut taken, async |of| {
            self.select(of, false).await
        })
        .await
        .ok()?;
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
        let decided = with_conda(self.request, &mut requests, &mut taken, async |of| {
            self.decide(of).await
        })
        .await;
        let (attempt, _) = decided.ok()?;
        self.proven(&taken, &requests, &attempt).await.ok()?.ok()?;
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
