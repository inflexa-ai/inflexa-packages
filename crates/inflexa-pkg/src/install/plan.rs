use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use rattler_conda_types::Subdir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use super::build::{BuildInput, RECIPES_DIR};
use super::channels::{Installed, write_build_channels};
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
    let mut installed = Installed::read(dir, &plan)?;

    create_dir(&dir.build_in())?;
    create_dir(&dir.build_out())?;
    // The packages that a build must make first are absent in this one.
    let mut without_builds = project.clone();
    // The build takes these packages from the lock of the first solve.
    let mut kept = BTreeMap::new();
    if requests.has_r() {
        for package in generate_recipes(request).await? {
            let mut is_built = matches!(package.kind, Kind::Noarch | Kind::Arch);
            if is_built
                && package.root.is_none()
                && (conda.contains(&package.name) || installed.has(&package.name, &package.version))
            {
                // A request of this install gives it, or the project has this version, perhaps from
                // another source than the closure.
                is_built = false;
                let recipe = dir.build_in().join(RECIPES_DIR).join(&package.name);
                fs::remove_dir_all(&recipe).map_err(|source| PkgError::Io {
                    path: recipe.display().to_string(),
                    source,
                })?;
                if !conda.contains(&package.name) {
                    kept.insert(package.name.clone(), package.version.clone());
                }
            }
            if let Some(source) = package.root {
                add_once(&mut conda, package.name.clone())?;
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
                if !is_built {
                    without_builds.request_r(&package.name, &spec);
                }
            }
            if is_built {
                without_builds.remove_conda(&package.name);
                plan.builds.push(PlannedBuild {
                    noarch: matches!(package.kind, Kind::Noarch),
                    name: package.name,
                    version: package.version,
                });
            }
        }
    }
    installed.select(dir, &plan, None)?;
    write_atomic(&dir.generation().join(PROJECT_FILE), &project.to_toml()?)?;

    let planned = dir.root().join("planned");
    let for_solver = installed.for_solver(&dir.root().join("private"), plan.platform)?;
    loop {
        let mut first = without_builds.clone();
        for (name, version) in &kept {
            first.request_r(name, &format!("=={version}"));
        }
        let solved = solve_into(
            &planned,
            &request.base_lock,
            first.manifest()?,
            request.config.clone(),
            &request.cache_dir,
            plan.platform,
            for_solver.clone(),
        )
        .await;
        match solved {
            // The user did not ask for a kept version, thus it gives way to each request.
            Err(PkgError::Conflict(conflict)) => {
                let mut chain = conflict.chain.iter();
                if !chain.any(|link| kept.remove(&link.name).is_some()) {
                    return Err(PkgError::Conflict(conflict));
                }
            }
            solved => {
                solved?;
                break;
            }
        }
    }

    if !plan.builds.is_empty() {
        let lock = read_lockfile(&planned.join(PROJECT_LOCK))?;
        let records = require_env_records(&lock, "default", plan.platform)?.conda;
        let mut channels =
            write_build_channels(&dir.build_in(), &records, &installed, plan.platform)?;
        let default = &request.config.default;
        for channel in default.r2_channel.iter().chain(&default.conda_channels) {
            channels.push(strip_url_credentials(channel.base_url.url()).to_string());
        }
        BuildInput {
            platform: plan.platform,
            channels,
        }
        .write(&dir.build_in())?;
    }
    write_json(&dir.plan_file(), &plan)?;
    Ok(PlanSummary {
        generation: plan.generation,
        builds: plan.builds,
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
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Noarch,
    Arch,
    Locked,
    Skipped,
}

async fn generate_recipes(request: &PlanRequest) -> Result<Vec<GeneratedPackage>> {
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
    refuse_other_base(&report.packages, &request.base_lock, request.platform)?;
    for line in &report.report {
        eprintln!("{}", crate::error::sanitize_single_line(line));
    }
    Ok(report.packages)
}

/// `generate` keeps the versions of `r-lock.json`, and the build gets the versions of the base.
/// They differ when the two images are from different commits.
fn refuse_other_base(
    packages: &[GeneratedPackage],
    base_lock: &Path,
    platform: Subdir,
) -> Result<()> {
    let (records, _) = extract_env_records(&read_lockfile(base_lock)?, "default", platform)?;
    let base: BTreeMap<&str, String> = records
        .iter()
        .map(|record| {
            let package = &record.package_record;
            (package.name.as_normalized(), package.version.to_string())
        })
        .collect();
    let different: Vec<String> = packages
        .iter()
        .filter(|package| matches!(package.kind, Kind::Locked))
        .filter_map(|package| {
            let version = base.get(package.name.as_str())?;
            (*version != package.version).then(|| {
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
