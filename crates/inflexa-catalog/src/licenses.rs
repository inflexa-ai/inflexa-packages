//! `base-licenses.toml`: what clears a license that is not an open license of SPDX.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use inflexa_pkg::licenses::is_open;
use inflexa_pkg::sbom::StatedLicenses;
use inflexa_pkg::solve::Ecosystem;
use regex::Regex;
use serde::Deserialize;
use spdx::{Expression, LicenseItem};

use crate::dag_plan::load_recipes;
use crate::r_lock::{RLock, conda_name, conda_version};
use crate::{CatalogError, Result, read_file_bounded};

const MAX_LICENSES_BYTES: usize = 1024 * 1024;

/// The exceptions of SPDX that a person read, and that only add permissions. Another one can add a limit:
/// `freertos-exception-2.0` does.
const OPEN_EXCEPTIONS: [&str; 3] = ["GCC-exception-2.0", "GCC-exception-3.1", "LLVM-exception"];

/// A file of a commit, or of a tag that is a version. The text of a branch can change after the review.
static FIXED_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^https://(github\.com/[^/]+/[^/]+|gitlab\.[^/]+/[^/]+/[^/]+/-)/blob/(([a-z]+-|v)?[0-9][0-9.-]*|[0-9a-f]{40})/[^?#]+$",
    )
    .expect("the tests compile this constant")
});

/// The one identity of a package here: a wheel and a conda package can have the same name and version.
type Key<'a> = (Ecosystem, &'a str, &'a str);

/// The review of one version of a package with one stated license.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewed {
    ecosystem: Ecosystem,
    name: String,
    version: String,
    /// As the check prints it. Empty when the package states none.
    license: String,
    /// The archives whose license text a person read. Empty until `pixi.lock` has the package.
    #[serde(default)]
    sha256: BTreeSet<String>,
    link: String,
    reason: String,
}

impl Reviewed {
    fn key(&self) -> Key<'_> {
        (self.ecosystem, &self.name, &self.version)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseLicenses {
    /// The names of open licenses that are not ids of SPDX.
    open_names: BTreeSet<String>,
    #[serde(default)]
    reviewed: Vec<Reviewed>,
}

/// The licenses that the recipes in `dir` state.
pub fn stated_in_recipes(dir: &Path) -> Result<Vec<StatedLicenses>> {
    let recipes = load_recipes(dir)?.into_values();
    Ok(recipes
        .map(|of| StatedLicenses::of_conda(of.name, of.version, of.license, None))
        .collect())
}

impl BaseLicenses {
    pub fn read(path: &Path) -> Result<Self> {
        let text = read_file_bounded(path, MAX_LICENSES_BYTES)?;
        let file: Self =
            toml::from_str(&text).map_err(|err| CatalogError::Toml(err.to_string()))?;
        for row in &file.reviewed {
            if !FIXED_LINK.is_match(&row.link) || row.reason.trim().is_empty() {
                return Err(CatalogError::Validation(vec![format!(
                    "the row of `{}` in {path:?} needs a reason, and a link to a file on GitHub or GitLab, of a commit or of a tag such as `v1.0`",
                    row.name
                )]));
            }
        }
        Ok(file)
    }

    /// Stop when a package has no clearance, or when a row or a name clears nothing. `r_lock` has the
    /// packages that the channel gets before `pixi.lock` can name them. The result names the ones that
    /// this run cannot check.
    pub fn check(&self, packages: &[StatedLicenses], r_lock: &RLock) -> Result<Vec<String>> {
        let mut used_names = BTreeSet::new();
        let mut used_rows = BTreeSet::new();
        let mut used_archives = BTreeSet::new();
        let mut uncleared: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        for package in packages {
            let is_open = !package.licenses.is_empty()
                && package
                    .licenses
                    .iter()
                    .all(|license| self.is_open(license, &mut used_names));
            if is_open {
                continue;
            }
            let license = package.licenses.join("; ");
            let key: Key<'_> = (package.ecosystem, &package.name, &package.version);
            let mut rows = self.reviewed.iter();
            let row = rows.position(|row| row.key() == key && row.license == license);
            let archive = package.sha256.as_deref();
            if let Some(at) = row {
                used_rows.insert(at);
                let is_reviewed = archive.is_none_or(|of| self.reviewed[at].sha256.contains(of));
                if is_reviewed {
                    used_archives.extend(archive.map(|of| (at, of)));
                    continue;
                }
            }
            let ecosystem = match package.ecosystem {
                Ecosystem::Conda => "conda",
                Ecosystem::Pypi => "pypi",
            };
            let states = match license.as_str() {
                "" => "states no license".to_string(),
                license => format!("states {license:?}, which is not a known open license"),
            };
            let missing = match (row, archive) {
                (None, None) => {
                    "it has no row for this version and license. A recipe has no archive yet: write the row \
                     without `sha256`, and add the digests in the change that brings the package into `pixi.lock`"
                }
                (None, Some(_)) => {
                    "it has no row for this version and license. `sha256` of its archives:"
                }
                (Some(_), _) => {
                    "its row does not have these archives. Read the license text in each one before you add \
                     it to `sha256`:"
                }
            };
            uncleared
                .entry(format!(
                    "{ecosystem} {} {} {states}, and {missing}",
                    package.name, package.version
                ))
                .or_default()
                .extend(archive);
        }
        let mut problems: BTreeSet<String> = uncleared
            .into_iter()
            .map(|(problem, archives)| {
                archives
                    .iter()
                    .fold(problem, |line, of| format!("{line} {of:?}"))
            })
            .collect();

        let checked: HashSet<Key<'_>> = packages
            .iter()
            .map(|of| (of.ecosystem, of.name.as_str(), of.version.as_str()))
            .collect();
        let of_channel: BTreeSet<(String, String)> = r_lock
            .packages
            .iter()
            .map(|row| (conda_name(&row.name), conda_version(&row.version)))
            .collect();
        let waiting: Vec<Key<'_>> = of_channel
            .iter()
            .map(|(name, version)| (Ecosystem::Conda, name.as_str(), version.as_str()))
            .filter(|key| !checked.contains(key))
            .collect();
        for (at, row) in self.reviewed.iter().enumerate() {
            if !used_rows.contains(&at) && !waiting.contains(&row.key()) {
                problems.insert(format!(
                    "the row of {} {} clears no package",
                    row.name, row.version
                ));
                continue;
            }
            for archive in &row.sha256 {
                if !used_archives.contains(&(at, archive.as_str())) {
                    problems.insert(format!(
                        "the row of {} {} has the archive {archive:?}, and `pixi.lock` does not",
                        row.name, row.version
                    ));
                }
            }
        }
        for name in &self.open_names {
            if !used_names.contains(name.as_str()) {
                problems.insert(format!("no package states the open name {name:?}"));
            }
        }
        if !problems.is_empty() {
            return Err(CatalogError::Validation(problems.into_iter().collect()));
        }
        let reviewed: HashSet<Key<'_>> = self.reviewed.iter().map(Reviewed::key).collect();
        Ok(waiting
            .into_iter()
            .filter(|key| !reviewed.contains(key))
            .map(|(_, name, version)| format!("{name} {version}"))
            .collect())
    }

    fn is_open<'a>(&'a self, license: &str, used: &mut BTreeSet<&'a str>) -> bool {
        let mut is_open_name = |name: &str| {
            let known = self.open_names.get(name);
            used.extend(known.map(String::as_str));
            known.is_some()
        };
        let Ok(expression) = Expression::parse(license) else {
            return is_open_name(license);
        };
        expression.evaluate(|part| {
            let is_open_license = match &part.license {
                LicenseItem::Spdx { id, .. } => is_open(id.name),
                other @ LicenseItem::Other(_) => is_open_name(&other.to_string()),
            };
            is_open_license
                && part.addition.as_ref().is_none_or(|addition| {
                    addition
                        .id()
                        .is_some_and(|id| OPEN_EXCEPTIONS.contains(&id.name))
                })
        })
    }
}
