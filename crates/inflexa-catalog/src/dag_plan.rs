use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rattler_conda_types::Version;
use rattler_lock::{CondaPackageData, LockFile};
use serde::{Deserialize, Serialize};
use tempfile::Builder as TempDirBuilder;
use walkdir::WalkDir;

use crate::dag_common::{
    VALID_SUBDIRS, build_http_client, is_valid_platform, is_valid_subdir, normalize_channel_url,
    parse_conda_archive_filename, parse_conda_version, parse_recipe_header, redact_channel_url,
};
use crate::lock::MAX_LOCK_BYTES;
use crate::r_lock::{RLock, conda_name, conda_version};
use crate::repodata::{
    LiveArchiveRecord, LiveChannelIndex, REPODATA_TIMEOUT_SECS, fetch_channel_index,
};
use crate::{CatalogError, Result, read_file_bounded};

pub(crate) const MAX_RECIPE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_PLAN_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct LoadedRecipe {
    pub name: String,
    pub version: String,
    pub version_key: Version,
    pub noarch: bool,
    /// `None` for a published package: the plan takes each number that the channel has.
    pub build_number: Option<u64>,
    pub deps: BTreeSet<String>,
    pub run_constraints: Vec<String>,
    /// `None` also for a published package.
    pub license: Option<String>,
    /// `None` for a published package, which comes from the lock of the R packages.
    pub dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedLockedArchive {
    pub subdir: String,
    pub filename: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTargets {
    #[serde(rename = "linux-64")]
    pub linux_64: Vec<String>,
    #[serde(rename = "linux-aarch64")]
    pub linux_aarch64: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTargetSpec {
    pub name: String,
    pub version: String,
    pub build_number: u64,
    pub subdir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTargetSpecs {
    #[serde(rename = "linux-64")]
    pub linux_64: Vec<PlannedTargetSpec>,
    #[serde(rename = "linux-aarch64")]
    pub linux_aarch64: Vec<PlannedTargetSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSkipped {
    pub noarch: Vec<String>,
    #[serde(rename = "linux-64")]
    pub linux_64: Vec<String>,
    #[serde(rename = "linux-aarch64")]
    pub linux_aarch64: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanCounts {
    pub noarch: usize,
    #[serde(rename = "linux-64")]
    pub linux_64: usize,
    #[serde(rename = "linux-aarch64")]
    pub linux_aarch64: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagPlan {
    pub channel: String,
    pub absent_noarch: Vec<String>,
    pub targets: PlanTargets,
    pub target_specs: PlanTargetSpecs,
    pub skipped: PlanSkipped,
    pub counts: PlanCounts,
    pub has_work: bool,
    pub lock_records_checked: usize,
    pub planned_locked_archives: Vec<PlannedLockedArchive>,
}

pub fn load_recipes(recipes_dir: &Path) -> Result<BTreeMap<String, LoadedRecipe>> {
    if !recipes_dir.is_dir() {
        return Err(CatalogError::Dag(format!(
            "recipes directory does not exist: {}",
            recipes_dir.display()
        )));
    }

    let mut recipe_files = Vec::new();
    for entry in WalkDir::new(recipes_dir).follow_links(false) {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!(
                "failed walking recipes directory {}: {err}",
                recipes_dir.display()
            ))
        })?;
        if entry.file_type().is_file() && entry.file_name() == "recipe.yaml" {
            recipe_files.push(entry.into_path());
        }
    }
    recipe_files.sort();

    let mut recipes: BTreeMap<String, LoadedRecipe> = BTreeMap::new();
    for recipe_file in recipe_files {
        let text = read_file_bounded(&recipe_file, MAX_RECIPE_BYTES)?;
        let doc: yaml_serde::Value = yaml_serde::from_str(&text).map_err(|err| {
            CatalogError::Dag(format!("invalid YAML in {}: {err}", recipe_file.display()))
        })?;
        let Some(doc_map) = doc.as_mapping() else {
            return Err(CatalogError::Dag(format!(
                "recipe {} is not a YAML mapping",
                recipe_file.display()
            )));
        };

        let source_label = recipe_file.display().to_string();
        let hdr = parse_recipe_header(doc_map, &source_label)?;
        let recipe_dir = recipe_file.parent().unwrap_or(recipes_dir).to_path_buf();
        if let Some(existing) = recipes.get(&hdr.name) {
            return Err(CatalogError::Dag(format!(
                "duplicate recipe for package {:?}: {} and {}",
                hdr.name,
                existing.dir.as_deref().unwrap_or(recipes_dir).display(),
                recipe_dir.display()
            )));
        }

        recipes.insert(
            hdr.name.clone(),
            LoadedRecipe {
                name: hdr.name,
                version: hdr.version,
                version_key: hdr.version_key,
                noarch: hdr.noarch,
                build_number: Some(hdr.build_number),
                deps: hdr.deps,
                run_constraints: hdr.run_constraints,
                license: hdr.license,
                dir: Some(recipe_dir),
            },
        );
    }

    Ok(recipes)
}

/// Add each package of `r_lock` that has no recipe. `generate --channel` writes none for a package that
/// the channel has, and the edges through that package must stay. The lock has the same dependencies as
/// the recipe.
fn add_published(
    recipes: &mut BTreeMap<String, LoadedRecipe>,
    r_lock: &RLock,
    live: &LiveChannelIndex,
) -> Result<()> {
    for row in &r_lock.packages {
        let name = conda_name(&row.name);
        let version = conda_version(&row.version);
        let version_key = parse_conda_version(&version)?;
        if let Some(recipe) = recipes.get(&name) {
            if recipe.version_key != version_key {
                return Err(CatalogError::Dag(format!(
                    "the recipe of {name} has the version {}, and the lock has {version}",
                    recipe.version
                )));
            }
            continue;
        }
        let noarch = live.has("noarch", &name, &version_key);
        let compiled = ["linux-64", "linux-aarch64"]
            .iter()
            .all(|subdir| live.has(subdir, &name, &version_key));
        if !noarch && !compiled {
            return Err(CatalogError::Dag(format!(
                "{name} {version} has no recipe, and the channel has it neither in noarch nor in each of linux-64 and linux-aarch64"
            )));
        }
        let deps = row
            .dependencies()
            .map(|dep| conda_name(&dep.name))
            .collect();
        recipes.insert(
            name.clone(),
            LoadedRecipe {
                name,
                version,
                version_key,
                noarch,
                build_number: None,
                deps,
                run_constraints: Vec::new(),
                license: None,
                dir: None,
            },
        );
    }
    Ok(())
}

/// The channel has the version of `recipe` with its build number.
fn is_published(live: &LiveChannelIndex, subdir: &str, recipe: &LoadedRecipe) -> Result<bool> {
    let Some(published) = live.build_number(subdir, &recipe.name, &recipe.version_key) else {
        return Ok(false);
    };
    match recipe.build_number {
        Some(number) if number < published => Err(CatalogError::Dag(format!(
            "the build number of {} {} goes down: the recipe has {number}, and {subdir} of the channel has {published}",
            recipe.name, recipe.version
        ))),
        number => Ok(number.is_none_or(|number| number == published)),
    }
}

/// Name of the file in each `recipes-<target>` directory that holds its [`BuildOrder`].
pub const BUILD_ORDER_FILE: &str = "build-order.json";

/// The build order of one target. `dag-plan` writes it from the graph of all packages, because
/// the recipes of one target do not show an edge that goes through a package of another target or of
/// the channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildOrder {
    pub waves: Vec<Vec<String>>,
    /// The recipes that each target needs before its build. A recipe that the target does not
    /// build (noarch on the other arch, or live in the channel) brings its own needs with it.
    pub needs: BTreeMap<String, BTreeSet<String>>,
}

impl BuildOrder {
    /// Each package of ours that an environment of this target can hold.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.waves
            .iter()
            .flatten()
            .chain(self.needs.values().flatten())
            .map(String::as_str)
    }
}

pub fn build_order(
    targets: &BTreeSet<String>,
    recipes: &BTreeMap<String, LoadedRecipe>,
) -> Result<BuildOrder> {
    let mut needs = BTreeMap::new();
    for name in targets {
        let recipe = recipes
            .get(name)
            .ok_or_else(|| CatalogError::Dag(format!("missing recipe metadata for {name:?}")))?;
        let mut needed = BTreeSet::new();
        let mut stack: Vec<&String> = recipe.deps.iter().collect();
        while let Some(dep) = stack.pop() {
            let Some(dep_recipe) = recipes.get(dep) else {
                if dep.starts_with("r-") && dep != "r-base" {
                    return Err(CatalogError::Dag(format!(
                        "{name} needs {dep}, which has no recipe and no row of the lock"
                    )));
                }
                continue;
            };
            if needed.insert(dep.clone()) && !targets.contains(dep) {
                stack.extend(&dep_recipe.deps);
            }
        }
        needs.insert(name.clone(), needed);
    }
    let waves = compute_topological_waves(&needs)?;
    Ok(BuildOrder { waves, needs })
}

/// Read the build order of `recipes_dir`, a `recipes-<target>` directory of `dag-plan`.
pub fn read_build_order(recipes_dir: &Path) -> Result<BuildOrder> {
    let path = recipes_dir.join(BUILD_ORDER_FILE);
    serde_json::from_str(&read_file_bounded(&path, MAX_PLAN_BYTES)?)
        .map_err(|err| CatalogError::Dag(format!("invalid {}: {err}", path.display())))
}

fn compute_topological_waves(
    deps_by_pkg: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<Vec<String>>> {
    let mut in_degree: BTreeMap<String, usize> =
        deps_by_pkg.keys().map(|n| (n.clone(), 0usize)).collect();
    let mut dependents: BTreeMap<String, Vec<String>> = deps_by_pkg
        .keys()
        .map(|n| (n.clone(), Vec::new()))
        .collect();

    for (name, deps) in deps_by_pkg {
        for dep in deps {
            if deps_by_pkg.contains_key(dep) {
                if let Some(list) = dependents.get_mut(dep) {
                    list.push(name.clone());
                }
                if let Some(deg) = in_degree.get_mut(name) {
                    *deg += 1;
                }
            }
        }
    }

    let mut ready: Vec<String> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(n, _)| n.clone())
        .collect();
    let mut waves = Vec::new();
    let mut visited = 0usize;

    while !ready.is_empty() {
        ready.sort();
        visited += ready.len();
        let mut next_ready = Vec::new();
        for node in &ready {
            if let Some(next_list) = dependents.get(node) {
                for nxt in next_list {
                    if let Some(deg) = in_degree.get_mut(nxt) {
                        *deg -= 1;
                        if *deg == 0 {
                            next_ready.push(nxt.clone());
                        }
                    }
                }
            }
        }
        waves.push(ready);
        ready = next_ready;
    }

    if visited != deps_by_pkg.len() {
        let cycle_nodes: Vec<String> = in_degree
            .into_iter()
            .filter(|(_, deg)| *deg > 0)
            .map(|(n, _)| n)
            .collect();
        return Err(CatalogError::Dag(format!(
            "dependency cycle detected among absent recipes: {}",
            cycle_nodes.join(", ")
        )));
    }
    Ok(waves)
}

enum LockCheckStatus {
    Present,
    Planned(PlannedLockedArchive),
}

fn verify_lockfile_channel_records(
    lock_path: &Path,
    channel_url: &str,
    live_files: &BTreeMap<String, BTreeMap<String, LiveArchiveRecord>>,
    recipes: &BTreeMap<String, LoadedRecipe>,
    absent_by_subdir: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(usize, Vec<PlannedLockedArchive>)> {
    let raw = read_file_bounded(lock_path, MAX_LOCK_BYTES)?;
    let lock = LockFile::from_str_with_base_directory(&raw, None).map_err(|err| {
        CatalogError::Dag(format!("invalid lockfile {}: {err}", lock_path.display()))
    })?;

    let prefix = format!("{}/", channel_url.trim_end_matches('/'));
    let file_prefixes: Vec<String> = if let Some(raw_dir) = channel_url.strip_prefix("file://") {
        let mut pfxs = vec![format!("{}/", raw_dir.trim_end_matches('/'))];
        if let Ok(canon) = fs::canonicalize(raw_dir) {
            let c_str = format!("{}/", canon.to_string_lossy().trim_end_matches('/'));
            if !pfxs.contains(&c_str) {
                pfxs.push(c_str);
            }
        }
        pfxs
    } else {
        Vec::new()
    };

    let mut seen_urls = BTreeSet::new();
    let mut checked_count = 0usize;
    let mut planned_locked = Vec::new();

    for (_env_name, env) in lock.environments() {
        for (_platform, packages) in env.conda_packages_by_platform() {
            for pkg in packages {
                let CondaPackageData::Binary(bin) = pkg else {
                    continue;
                };
                let url_str = bin.location.as_str().trim();
                let rel = if let Some(r) = url_str.strip_prefix(&prefix) {
                    r
                } else if !file_prefixes.is_empty() {
                    let candidate = url_str.strip_prefix("file://").unwrap_or(url_str);
                    let Some(r) = file_prefixes
                        .iter()
                        .find_map(|p| candidate.strip_prefix(p.as_str()))
                    else {
                        continue;
                    };
                    r
                } else {
                    continue;
                };
                if !seen_urls.insert(url_str.to_string()) {
                    continue;
                }

                let parts: Vec<&str> = rel.split('/').collect();
                if parts.len() != 2
                    || !VALID_SUBDIRS.contains(&parts[0])
                    || !(parts[1].ends_with(".conda") || parts[1].ends_with(".tar.bz2"))
                {
                    return Err(CatalogError::Dag(format!(
                        "invalid channel record path in lockfile: {rel:?}"
                    )));
                }
                let subdir = parts[0];
                let filename = parts[1];
                let locked_sha = bin.package_record.sha256.map(hex::encode).ok_or_else(|| {
                    CatalogError::Dag(format!(
                        "locked channel record {subdir}/{filename} is missing a valid sha256 digest"
                    ))
                })?;

                let status = if let Some(live) =
                    live_files.get(subdir).and_then(|m| m.get(filename))
                {
                    let live_sha = live.sha256.as_deref().unwrap_or("");
                    if live_sha != locked_sha {
                        return Err(CatalogError::Dag(format!(
                            "lockfile sha256 mismatch for {subdir}/{filename}: lock has {locked_sha}, live channel has {}",
                            if live_sha.is_empty() {
                                "<missing>"
                            } else {
                                live_sha
                            }
                        )));
                    }
                    LockCheckStatus::Present
                } else {
                    let parsed_fn = parse_conda_archive_filename(filename, true, "lockfile")?;
                    let name = parsed_fn.name;
                    let version = parsed_fn.version;
                    let ver_key = parsed_fn.version_key;
                    let recipe = recipes.get(&name).ok_or_else(|| {
                        CatalogError::Dag(format!(
                            "lockfile references missing channel package {subdir}/{filename} ({name}=={version}) with no matching recipe"
                        ))
                    })?;
                    if recipe.version_key != ver_key {
                        return Err(CatalogError::Dag(format!(
                            "lockfile references missing channel package {subdir}/{filename} ({name}=={version}) with no matching recipe"
                        )));
                    }
                    if subdir == "noarch" && !recipe.noarch {
                        return Err(CatalogError::Dag(format!(
                            "lockfile references {subdir}/{filename} as noarch, but recipe {name} is compiled"
                        )));
                    }
                    if subdir != "noarch" && recipe.noarch {
                        return Err(CatalogError::Dag(format!(
                            "lockfile references {subdir}/{filename} as compiled, but recipe {name} is noarch"
                        )));
                    }
                    let scheduled = absent_by_subdir
                        .get(subdir)
                        .is_some_and(|set| set.contains(&name));
                    if !scheduled {
                        return Err(CatalogError::Dag(format!(
                            "lockfile references absent channel archive {subdir}/{filename} ({name}=={version}), \
                             but live repodata already holds {name}=={version} under a different build or subdir \
                             so the planner would skip rebuilding it"
                        )));
                    }
                    let locked = bin.package_record.build_number;
                    if let Some(number) = recipe.build_number
                        && number != locked
                    {
                        return Err(CatalogError::Dag(format!(
                            "lockfile references missing channel package {subdir}/{filename} with the build number {locked}, and the recipe has {number}"
                        )));
                    }
                    LockCheckStatus::Planned(PlannedLockedArchive {
                        subdir: subdir.to_string(),
                        filename: filename.to_string(),
                        sha256: locked_sha,
                    })
                };

                checked_count += 1;
                if let LockCheckStatus::Planned(entry) = status {
                    planned_locked.push(entry);
                }
            }
        }
    }

    planned_locked.sort_by(|a, b| (&a.subdir, &a.filename).cmp(&(&b.subdir, &b.filename)));
    Ok((checked_count, planned_locked))
}

pub async fn compute_plan(
    recipes_dir: &Path,
    channel_url: &str,
    lock_path: Option<&Path>,
    r_lock_path: Option<&Path>,
) -> Result<(DagPlan, BTreeMap<String, LoadedRecipe>)> {
    let norm_channel = normalize_channel_url(channel_url)?;
    let mut recipes = load_recipes(recipes_dir)?;
    let client = build_http_client(REPODATA_TIMEOUT_SECS)?;
    let live = fetch_channel_index(&client, &norm_channel).await?;
    if let Some(path) = r_lock_path {
        add_published(&mut recipes, &RLock::read(path)?, &live)?;
    }

    let mut absent_noarch = BTreeSet::new();
    let mut absent_x64 = BTreeSet::new();
    let mut absent_arm64 = BTreeSet::new();
    let mut skipped_noarch = Vec::new();
    let mut skipped_x64 = Vec::new();
    let mut skipped_arm64 = Vec::new();

    for (name, rec) in &recipes {
        // Each subdir is examined for a higher number, also one that decides nothing here.
        let in_noarch = is_published(&live, "noarch", rec)?;
        let on_x64 = is_published(&live, "linux-64", rec)?;
        let on_arm64 = is_published(&live, "linux-aarch64", rec)?;

        if rec.noarch {
            if in_noarch {
                skipped_noarch.push(name.clone());
            } else {
                absent_noarch.insert(name.clone());
                absent_x64.insert(name.clone());
            }
        } else {
            let in_x64 = in_noarch || on_x64;
            let in_arm64 = in_noarch || on_arm64;
            if in_x64 {
                skipped_x64.push(name.clone());
            } else {
                absent_x64.insert(name.clone());
            }
            if in_arm64 {
                skipped_arm64.push(name.clone());
            } else {
                absent_arm64.insert(name.clone());
            }
        }
    }

    let (lock_records_checked, planned_locked_archives) = if let Some(lp) = lock_path {
        let mut absent_by_subdir: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        absent_by_subdir.insert("noarch".to_string(), absent_noarch.clone());
        let compiled_x64: BTreeSet<String> =
            absent_x64.difference(&absent_noarch).cloned().collect();
        absent_by_subdir.insert("linux-64".to_string(), compiled_x64);
        absent_by_subdir.insert("linux-aarch64".to_string(), absent_arm64.clone());
        verify_lockfile_channel_records(
            lp,
            &norm_channel,
            &live.files,
            &recipes,
            &absent_by_subdir,
        )?
    } else {
        (0, Vec::new())
    };

    let order_x64 = build_order(&absent_x64, &recipes)?.waves.concat();
    let order_arm64 = build_order(&absent_arm64, &recipes)?.waves.concat();
    let order_noarch: Vec<String> = order_x64
        .iter()
        .filter(|n| absent_noarch.contains(*n))
        .cloned()
        .collect();

    // Structural invariant (D1): no `noarch` recipe may ever appear in `linux-aarch64`.
    if order_arm64
        .iter()
        .any(|n| recipes.get(n).is_some_and(|r| r.noarch))
    {
        return Err(CatalogError::Dag(
            "internal invariant violated: noarch recipe placed in linux-aarch64".to_string(),
        ));
    }

    let has_work = !order_x64.is_empty() || !order_arm64.is_empty();

    // Only a published package has no number, and the plan does not build it.
    let number_of = |recipe: &LoadedRecipe| recipe.build_number.expect("a recipe has a number");
    let specs_x64: Vec<PlannedTargetSpec> = order_x64
        .iter()
        .map(|n| {
            let r = &recipes[n];
            PlannedTargetSpec {
                name: r.name.clone(),
                version: r.version.clone(),
                build_number: number_of(r),
                subdir: if r.noarch {
                    "noarch".to_string()
                } else {
                    "linux-64".to_string()
                },
            }
        })
        .collect();
    let specs_arm64: Vec<PlannedTargetSpec> = order_arm64
        .iter()
        .map(|n| {
            let r = &recipes[n];
            PlannedTargetSpec {
                name: r.name.clone(),
                version: r.version.clone(),
                build_number: number_of(r),
                subdir: "linux-aarch64".to_string(),
            }
        })
        .collect();

    let plan = DagPlan {
        channel: redact_channel_url(&norm_channel),
        counts: PlanCounts {
            noarch: order_noarch.len(),
            linux_64: order_x64.len(),
            linux_aarch64: order_arm64.len(),
        },
        absent_noarch: order_noarch,
        targets: PlanTargets {
            linux_64: order_x64,
            linux_aarch64: order_arm64,
        },
        target_specs: PlanTargetSpecs {
            linux_64: specs_x64,
            linux_aarch64: specs_arm64,
        },
        skipped: PlanSkipped {
            noarch: skipped_noarch,
            linux_64: skipped_x64,
            linux_aarch64: skipped_arm64,
        },
        has_work,
        lock_records_checked,
        planned_locked_archives,
    };

    Ok((plan, recipes))
}

fn copy_dir_tree_no_symlinks(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).map_err(|source| CatalogError::Io {
        path: dst.display().to_string(),
        source,
    })?;
    for entry in WalkDir::new(src).follow_links(false) {
        let entry = entry
            .map_err(|err| CatalogError::Dag(format!("failed walking {}: {err}", src.display())))?;
        let rel = entry
            .path()
            .strip_prefix(src)
            .map_err(|err| CatalogError::Dag(format!("strip_prefix failed: {err}")))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dst.join(rel);
        if entry.file_type().is_symlink() {
            return Err(CatalogError::Dag(format!(
                "symlink inside recipes directory is forbidden: {}",
                entry.path().display()
            )));
        } else if entry.file_type().is_dir() {
            fs::create_dir_all(&target).map_err(|source| CatalogError::Io {
                path: target.display().to_string(),
                source,
            })?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|source| CatalogError::Io {
                    path: parent.display().to_string(),
                    source,
                })?;
            }
            fs::copy(entry.path(), &target).map_err(|source| CatalogError::Io {
                path: target.display().to_string(),
                source,
            })?;
        }
    }
    Ok(())
}

pub fn write_plan_outputs(
    out_dir: &Path,
    plan: &DagPlan,
    recipes: &BTreeMap<String, LoadedRecipe>,
) -> Result<()> {
    fs::create_dir_all(out_dir).map_err(|source| CatalogError::Io {
        path: out_dir.display().to_string(),
        source,
    })?;
    let staging = TempDirBuilder::new()
        .prefix(".plan-staging-")
        .tempdir_in(out_dir)
        .map_err(|source| CatalogError::Io {
            path: out_dir.display().to_string(),
            source,
        })?;

    for (target, list) in [
        ("linux-64", &plan.targets.linux_64),
        ("linux-aarch64", &plan.targets.linux_aarch64),
    ] {
        let target_dir = staging.path().join(format!("recipes-{target}"));
        fs::create_dir_all(&target_dir).map_err(|source| CatalogError::Io {
            path: target_dir.display().to_string(),
            source,
        })?;
        for name in list {
            let dir = recipes.get(name).and_then(|rec| rec.dir.as_ref());
            let dir = dir.ok_or_else(|| {
                CatalogError::Dag(format!("missing recipe {name:?} during staging"))
            })?;
            copy_dir_tree_no_symlinks(dir, &target_dir.join(name))?;
        }
        let order = build_order(&list.iter().cloned().collect(), recipes)?;
        let json = serde_json::to_string_pretty(&order).map_err(|err| {
            CatalogError::Dag(format!("failed serializing {BUILD_ORDER_FILE}: {err}"))
        })?;
        let order_file = target_dir.join(BUILD_ORDER_FILE);
        fs::write(&order_file, format!("{json}\n")).map_err(|source| CatalogError::Io {
            path: order_file.display().to_string(),
            source,
        })?;
    }

    let plan_file = staging.path().join("plan.json");
    let json = serde_json::to_string_pretty(plan)
        .map_err(|err| CatalogError::Dag(format!("failed serializing plan.json: {err}")))?;
    fs::write(&plan_file, format!("{json}\n")).map_err(|source| CatalogError::Io {
        path: plan_file.display().to_string(),
        source,
    })?;

    for target in ["linux-64", "linux-aarch64"] {
        let final_dir = out_dir.join(format!("recipes-{target}"));
        if final_dir.exists() {
            fs::remove_dir_all(&final_dir).map_err(|source| CatalogError::Io {
                path: final_dir.display().to_string(),
                source,
            })?;
        }
        fs::rename(staging.path().join(format!("recipes-{target}")), &final_dir).map_err(
            |source| CatalogError::Io {
                path: final_dir.display().to_string(),
                source,
            },
        )?;
    }

    let final_plan = out_dir.join("plan.json");
    fs::rename(&plan_file, &final_plan).map_err(|source| CatalogError::Io {
        path: final_plan.display().to_string(),
        source,
    })?;
    Ok(())
}

pub fn read_plan(path: &Path) -> Result<DagPlan> {
    serde_json::from_str(&read_file_bounded(path, MAX_PLAN_BYTES)?)
        .map_err(|err| CatalogError::Dag(format!("invalid plan JSON {}: {err}", path.display())))
}

/// Validate `--recipes-dir` against `plan.json` (`CF02`) and return expected target count.
pub fn check_plan_dir(
    plan_path: &Path,
    target_platform: &str,
    recipes_dir: &Path,
) -> Result<usize> {
    if !is_valid_platform(target_platform) {
        return Err(CatalogError::Dag(format!(
            "unsupported --target-platform: {target_platform:?}"
        )));
    }
    let raw = read_file_bounded(plan_path, MAX_PLAN_BYTES)?;
    let doc: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        CatalogError::Dag(format!("invalid plan JSON {}: {err}", plan_path.display()))
    })?;
    let Some(targets_val) = doc.get("targets").and_then(|t| t.get(target_platform)) else {
        return Err(CatalogError::Dag(format!(
            "plan.json is missing targets.{target_platform}"
        )));
    };
    let Some(arr) = targets_val.as_array() else {
        return Err(CatalogError::Dag(format!(
            "plan.json targets.{target_platform} must be a list"
        )));
    };
    let mut expected = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(CatalogError::Dag(format!(
                "plan.json targets.{target_platform} must contain only strings"
            )));
        };
        expected.push(s.to_string());
    }
    expected.sort();

    if expected.is_empty() {
        if let Some(ts_root) = doc.get("target_specs") {
            let Some(ts_obj) = ts_root.as_object() else {
                return Err(CatalogError::Dag(
                    "plan.json target_specs must be a JSON object".to_string(),
                ));
            };
            if let Some(ts_val) = ts_obj.get(target_platform) {
                let Some(ts_arr) = ts_val.as_array() else {
                    return Err(CatalogError::Dag(format!(
                        "plan.json target_specs.{target_platform} must be a list"
                    )));
                };
                if !ts_arr.is_empty() {
                    return Err(CatalogError::Dag(format!(
                        "plan.json targets.{target_platform} is empty but target_specs.{target_platform} is non-empty"
                    )));
                }
            }
        }
        match fs::symlink_metadata(recipes_dir) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(source) => {
                return Err(CatalogError::Io {
                    path: recipes_dir.display().to_string(),
                    source,
                });
            }
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CatalogError::Dag(format!(
                        "symlink recipes directory is forbidden: {}",
                        recipes_dir.display()
                    )));
                }
                if !meta.file_type().is_dir() {
                    return Err(CatalogError::Dag(format!(
                        "--recipes-dir is not a directory: {}",
                        recipes_dir.display()
                    )));
                }
            }
        }
        let mut found = Vec::new();
        for entry in WalkDir::new(recipes_dir).follow_links(false) {
            let entry = entry.map_err(|err| {
                CatalogError::Dag(format!("failed walking {}: {err}", recipes_dir.display()))
            })?;
            if entry.file_type().is_symlink() {
                return Err(CatalogError::Dag(format!(
                    "symlink inside recipes directory is forbidden: {}",
                    entry.path().display()
                )));
            }
            if entry.file_type().is_file() && entry.file_name() == "recipe.yaml" {
                let rel = entry
                    .path()
                    .strip_prefix(recipes_dir)
                    .unwrap_or(entry.path())
                    .to_string_lossy()
                    .replace('\\', "/");
                found.push(rel);
            }
        }
        found.sort();
        if !found.is_empty() {
            return Err(CatalogError::Dag(format!(
                "plan.json lists zero targets for {target_platform}, but found recipes: {found:?}"
            )));
        }
        return Ok(0);
    }

    // CF45: Bind planned recipe identities `(name, version, subdir)` — never directory names alone.
    let Some(specs_val) = doc.get("target_specs").and_then(|t| t.get(target_platform)) else {
        return Err(CatalogError::Dag(format!(
            "plan.json is missing required target_specs.{target_platform} (CF45)"
        )));
    };
    let specs: Vec<PlannedTargetSpec> =
        serde_json::from_value(specs_val.clone()).map_err(|err| {
            CatalogError::Dag(format!(
                "invalid plan.json target_specs.{target_platform}: {err}"
            ))
        })?;
    let mut spec_by_name: BTreeMap<String, PlannedTargetSpec> = BTreeMap::new();
    for spec in specs {
        if !is_valid_subdir(&spec.subdir)
            || (spec.subdir != target_platform
                && !(spec.subdir == "noarch" && target_platform == "linux-64"))
        {
            return Err(CatalogError::Dag(format!(
                "plan.json target_specs.{target_platform} has invalid subdir {:?} for {:?}",
                spec.subdir, spec.name
            )));
        }
        let _ = parse_conda_version(&spec.version)?;
        if spec_by_name.insert(spec.name.clone(), spec).is_some() {
            return Err(CatalogError::Dag(format!(
                "plan.json target_specs.{target_platform} has duplicate target"
            )));
        }
    }
    let spec_names: Vec<String> = spec_by_name.keys().cloned().collect();
    if spec_names != expected {
        return Err(CatalogError::Dag(format!(
            "plan.json target_specs.{target_platform} names do not match targets.{target_platform} (CF45)"
        )));
    }

    match fs::symlink_metadata(recipes_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CatalogError::Dag(format!(
                "--recipes-dir does not exist for non-empty plan ({} target(s)): {}",
                expected.len(),
                recipes_dir.display()
            )));
        }
        Err(source) => {
            return Err(CatalogError::Io {
                path: recipes_dir.display().to_string(),
                source,
            });
        }
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CatalogError::Dag(format!(
                    "symlink recipes directory is forbidden: {}",
                    recipes_dir.display()
                )));
            }
            if !meta.file_type().is_dir() {
                return Err(CatalogError::Dag(format!(
                    "--recipes-dir is not a directory for non-empty plan ({} target(s)): {}",
                    expected.len(),
                    recipes_dir.display()
                )));
            }
        }
    }

    let mut found_dirs = Vec::new();
    for entry in WalkDir::new(recipes_dir).follow_links(false) {
        let entry = entry.map_err(|err| {
            CatalogError::Dag(format!("failed walking {}: {err}", recipes_dir.display()))
        })?;
        if entry.file_type().is_symlink() {
            return Err(CatalogError::Dag(format!(
                "symlink inside recipes directory is forbidden: {}",
                entry.path().display()
            )));
        }
        if entry.file_type().is_file() && entry.file_name() == "recipe.yaml" {
            let parent = entry.path().parent().unwrap_or(recipes_dir);
            let rel = parent
                .strip_prefix(recipes_dir)
                .unwrap_or(parent)
                .to_string_lossy()
                .replace('\\', "/");
            found_dirs.push(rel);
        }
    }
    found_dirs.sort();

    if found_dirs != expected {
        let exp_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
        let got_set: BTreeSet<&str> = found_dirs.iter().map(String::as_str).collect();
        let missing: Vec<&str> = exp_set.difference(&got_set).copied().collect();
        let extra: Vec<&str> = got_set.difference(&exp_set).copied().collect();
        return Err(CatalogError::Dag(format!(
            "recipes in {} do not match plan.json targets.{target_platform} (missing={missing:?}, extra={extra:?})",
            recipes_dir.display()
        )));
    }

    let loaded = load_recipes(recipes_dir)?;
    let loaded_names: Vec<String> = loaded.keys().cloned().collect();
    if loaded_names != expected {
        return Err(CatalogError::Dag(format!(
            "recipe package names in {} do not match plan.json targets.{target_platform} (CF45)",
            recipes_dir.display()
        )));
    }
    for (name, spec) in &spec_by_name {
        let rec = loaded.get(name).ok_or_else(|| {
            CatalogError::Dag(format!(
                "missing planned recipe {name:?} in {}",
                recipes_dir.display()
            ))
        })?;
        let expected_dir = recipes_dir.join(name);
        if rec.dir.as_ref() != Some(&expected_dir) {
            return Err(CatalogError::Dag(format!(
                "recipe {name:?} directory {} does not match expected {} (CF45)",
                rec.dir.as_deref().unwrap_or(recipes_dir).display(),
                expected_dir.display()
            )));
        }
        let exp_ver = parse_conda_version(&spec.version)?;
        if rec.version_key != exp_ver {
            return Err(CatalogError::Dag(format!(
                "recipe {name:?} version {:?} does not match planned {:?} (CF45)",
                rec.version, spec.version
            )));
        }
        let build_number = rec.build_number.unwrap_or_default();
        if build_number != spec.build_number {
            return Err(CatalogError::Dag(format!(
                "recipe {name:?} build number {build_number} does not match planned {} (CF45)",
                spec.build_number
            )));
        }
        let got_subdir = if rec.noarch {
            "noarch"
        } else {
            target_platform
        };
        if got_subdir != spec.subdir {
            return Err(CatalogError::Dag(format!(
                "recipe {name:?} subdir {got_subdir:?} does not match planned {:?} (CF45)",
                spec.subdir
            )));
        }
    }

    Ok(expected.len())
}
