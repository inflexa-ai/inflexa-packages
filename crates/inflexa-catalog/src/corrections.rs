//! `corrections.toml`: the build number of each package that is public with a defect in its version.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rattler_conda_types::Version;
use regex::Regex;
use serde::Deserialize;
use walkdir::WalkDir;

use crate::dag_common::parse_conda_version;
use crate::dag_plan::load_recipes;
use crate::r_lock::{LockedSource, PublishedPin, RLock, conda_name, conda_version};
use crate::{CatalogError, Result, read_bytes_bounded, read_file_bounded};

const MAX_CORRECTIONS_BYTES: usize = 1024 * 1024;
const MAX_RECIPE_FILE_BYTES: usize = 1024 * 1024;
/// `<name>.patch` corrects the source of the R package `<name>`, in lowercase.
const R_PATCHES: &str = "crates/inflexa-r-recipes/src/sysreqs";
/// A client can show the reason of a defective build in one line of its report.
const MAX_REASON_CHARS: usize = 500;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Correction {
    /// The conda name.
    package: String,
    version: String,
    build: u64,
    reason: String,
    /// The packages that compile code of this one and build again. A row of such a package can be
    /// from an earlier correction, thus a person names it here.
    dependents: Option<Vec<String>>,
    /// Each older build of this version gets a mark in the channel.
    #[serde(default)]
    defective: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    correction: Vec<Correction>,
}

#[derive(Debug)]
pub struct Corrections(BTreeMap<String, (Version, Correction)>);

impl Corrections {
    pub fn read(path: &Path) -> Result<Self> {
        let text = read_file_bounded(path, MAX_CORRECTIONS_BYTES)?;
        let file: File =
            toml::from_str(&text).map_err(|err| CatalogError::Toml(err.to_string()))?;
        // Also a character that changes the direction of the text, and a separator of lines.
        let not_one_line = Regex::new(r"[\p{C}\p{Zl}\p{Zp}]").expect("a valid pattern");
        let mut rows = BTreeMap::new();
        for row in file.correction {
            let name = row.package.clone();
            if row.build == 0 {
                return Err(refuse(&name, "the first correction has the build number 1"));
            }
            if row.reason.trim().is_empty() {
                return Err(refuse(&name, "the reason is empty"));
            }
            if row.reason.chars().count() > MAX_REASON_CHARS || not_one_line.is_match(&row.reason) {
                let why =
                    format!("the reason must be one line of at most {MAX_REASON_CHARS} characters");
                return Err(refuse(&name, &why));
            }
            let version = parse_conda_version(&row.version).map_err(|_| {
                let why = format!("{:?} is not a conda version", row.version);
                refuse(&name, &why)
            })?;
            if rows.insert(name.clone(), (version, row)).is_some() {
                return Err(refuse(&name, "it has two rows"));
            }
        }
        Ok(Self(rows))
    }

    pub fn build_number(&self, conda_name: &str, version: &Version) -> u64 {
        self.0
            .get(conda_name)
            .filter(|(corrected, _)| corrected == version)
            .map_or(0, |(_, row)| row.build)
    }

    /// The package, the version, the build number, and the reason of each row whose older builds
    /// are defective.
    pub fn defective(&self) -> impl Iterator<Item = (&str, &Version, u64, &str)> {
        let rows = self.0.iter().filter(|(_, (_, row))| row.defective);
        rows.map(|(name, (version, row))| (name.as_str(), version, row.build, row.reason.as_str()))
    }

    /// Compare each row with the packages of the checkout `repository`, and the number of each
    /// recipe of `python-recipes/` with its row. Each patch of the generator is for a package of
    /// the lock.
    pub fn check(&self, repository: &Path) -> Result<()> {
        let r_lock = RLock::read(&repository.join("r-lock.json"))?;
        let mut versions = BTreeMap::new();
        let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for row in &r_lock.packages {
            let name = conda_name(&row.name);
            for dependency in &row.linking_to {
                let of = dependents.entry(conda_name(&dependency.name)).or_default();
                of.insert(name.clone());
            }
            versions.insert(name, parse_conda_version(&conda_version(&row.version))?);
        }
        for name in read_r_patches(repository)?.keys() {
            if !versions.contains_key(name) {
                return Err(CatalogError::Dag(format!(
                    "{R_PATCHES}: there is a patch for {name}, and r-lock.json does not have this package"
                )));
            }
        }
        for (name, recipe) in load_recipes(&repository.join("python-recipes"))? {
            let number = self.build_number(&name, &recipe.version_key);
            let in_recipe = recipe.build_number.unwrap_or_default();
            if in_recipe != number {
                return Err(refuse(
                    &name,
                    &format!(
                        "its recipe has the build number {in_recipe}, and corrections.toml gives {number}"
                    ),
                ));
            }
            versions.insert(name, recipe.version_key);
        }
        for (name, (version, row)) in &self.0 {
            let Some(current) = versions.get(name) else {
                return Err(refuse(name, "the catalog does not have this package"));
            };
            if current != version {
                return Err(refuse(
                    name,
                    &format!(
                        "the row is for {}, and the catalog has {current}. Delete the row, and the name in `dependents` of each other row",
                        row.version
                    ),
                ));
            }
            let compile_it = dependents.remove(name).unwrap_or_default();
            let Some(build_again) = &row.dependents else {
                if compile_it.is_empty() {
                    continue;
                }
                let names: Vec<&str> = compile_it.iter().map(String::as_str).collect();
                return Err(refuse(
                    name,
                    &format!(
                        "these packages compile its code (LinkingTo): {}. Name in `dependents` the ones that build again, or give an empty list, and tell in `reason` why the others stay",
                        names.join(", ")
                    ),
                ));
            };
            for dependent in build_again {
                let problem = if !compile_it.contains(dependent) {
                    "does not compile its code (LinkingTo)"
                } else if !self.0.contains_key(dependent) {
                    "builds again, and has no row"
                } else {
                    continue;
                };
                return Err(refuse(name, &format!("{dependent} {problem}")));
            }
        }
        Ok(())
    }

    /// Refuse each package of the checkout `repository` that has other inputs than in the checkout
    /// `base`, with the same version and no higher build number.
    pub fn check_changes(&self, repository: &Path, base: &Path) -> Result<()> {
        let old_rows = Self::read(&base.join("corrections.toml"))?;
        let mut old = read_inputs(base)?;
        let mut problems = Vec::new();
        for (name, (version, inputs)) in read_inputs(repository)? {
            let Some((old_version, old_inputs)) = old.remove(&name) else {
                continue;
            };
            if version != old_version || inputs == old_inputs {
                continue;
            }
            let number = self.build_number(&name, &version);
            let old_number = old_rows.build_number(&name, &version);
            if number > old_number {
                continue;
            }
            let mut problem = format!(
                "{name}: its recipe changed, and the version is {version} as before. The build number must be higher than {old_number}, and it is {number} (\"Correct a public package\" in README.md)"
            );
            if let (Inputs::R { source: new, .. }, Inputs::R { source: old, .. }) =
                (&inputs, &old_inputs)
                && new != old
            {
                problem.push_str(
                    ". Its source changed too. If the package is public, it needs a new version, because promote.sh takes one source for one name and version",
                );
            }
            problems.push(problem);
        }
        if problems.is_empty() {
            return Ok(());
        }
        Err(CatalogError::Validation(problems))
    }
}

/// What a checkout of this repository gives to the build of one package.
#[derive(PartialEq)]
enum Inputs {
    R {
        source: LockedSource,
        published: Option<PublishedPin>,
        patch: Option<Vec<u8>>,
    },
    Python(BTreeMap<PathBuf, Vec<u8>>),
}

fn read_inputs(repository: &Path) -> Result<BTreeMap<String, (Version, Inputs)>> {
    let mut patches = read_r_patches(repository)?;
    let mut packages = BTreeMap::new();
    for row in RLock::read(&repository.join("r-lock.json"))?.packages {
        let name = conda_name(&row.name);
        let version = parse_conda_version(&conda_version(&row.version))?;
        let mut source = row.source;
        if let LockedSource::Github(entry) = &mut source {
            // Only `lock` reads the tag. The recipe has the commit.
            entry.tag = None;
        }
        let inputs = Inputs::R {
            source,
            published: row.published,
            patch: patches.remove(&name),
        };
        packages.insert(name, (version, inputs));
    }
    for (name, recipe) in load_recipes(&repository.join("python-recipes"))? {
        let dir = recipe.dir.expect("a recipe of a folder has a folder");
        let inputs = Inputs::Python(read_folder(&dir)?);
        packages.insert(name, (recipe.version_key, inputs));
    }
    Ok(packages)
}

/// The patches of the generator, by conda name.
fn read_r_patches(repository: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let dir = repository.join(R_PATCHES);
    let io_err = |source| CatalogError::Io {
        path: dir.display().to_string(),
        source,
    };
    let mut patches = BTreeMap::new();
    for entry in fs::read_dir(&dir).map_err(io_err)? {
        let path = entry.map_err(io_err)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "patch")
        {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let text = read_bytes_bounded(&path, MAX_RECIPE_FILE_BYTES)?;
            patches.insert(conda_name(&stem), text);
        }
    }
    Ok(patches)
}

/// Each file of `dir`, with its path in `dir`.
fn read_folder(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(dir) {
        let entry = entry.map_err(|err| CatalogError::Dag(format!("{}: {err}", dir.display())))?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path();
        if !entry.file_type().is_file() {
            return Err(CatalogError::Dag(format!(
                "{} is not a plain file",
                path.display()
            )));
        }
        let name = path.strip_prefix(dir).expect("a walk stays in its folder");
        let text = read_bytes_bounded(path, MAX_RECIPE_FILE_BYTES)?;
        files.insert(name.to_path_buf(), text);
    }
    Ok(files)
}

fn refuse(name: &str, why: &str) -> CatalogError {
    CatalogError::Dag(format!("corrections.toml: {name}: {why}"))
}
