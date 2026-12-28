//! `corrections.toml`: the build number of each package that is public with a defect in its version.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rattler_conda_types::Version;
use regex::Regex;
use serde::Deserialize;

use crate::dag_common::parse_conda_version;
use crate::dag_plan::load_recipes;
use crate::r_lock::{RLock, conda_name, conda_version};
use crate::{CatalogError, Result, read_file_bounded};

const MAX_CORRECTIONS_BYTES: usize = 1024 * 1024;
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

    /// Compare each row with the packages of the catalog, and the number of each recipe in
    /// `recipes_dir` with its row.
    pub fn check(&self, r_lock: &RLock, recipes_dir: &Path) -> Result<()> {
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
        for (name, recipe) in load_recipes(recipes_dir)? {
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
}

fn refuse(name: &str, why: &str) -> CatalogError {
    CatalogError::Dag(format!("corrections.toml: {name}: {why}"))
}
