//! What `activate` tells about the requests that leave a project, and about the packages that leave or
//! change with an install.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use rattler_conda_types::{PackageName, Subdir};
use schemars::JsonSchema;
use serde::Serialize;

use super::channels::{is_own, read_environments};
use super::{CUSTOM_PKGS_DIR, InstallDir, PROJECT_FILE, Plan};
use crate::error::{PkgError, Result};
use crate::extract::sha256_hex;
use crate::fetch::pypi_file_name;
use crate::lockfile::pypi_sha256;
use crate::project::{ProjectFile, Section};
use crate::solve::{
    InstalledEnv, build_target_environment, nullable, pypi_names, python_providers,
};

/// A package of one environment in one generation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LockedPackage {
    pub section: Section,
    pub name: String,
    pub version: String,
    /// The file name.
    pub archive: String,
    /// Two commits of one version can have the same file name.
    #[schemars(required, schema_with = "nullable::<String>")]
    pub sha256: Option<String>,
}

/// A request that left.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RemovedRequest {
    pub environment: String,
    pub section: Section,
    pub name: String,
    /// What the new generation has for this name, also from the other source.
    #[schemars(required, schema_with = "nullable::<LockedPackage>")]
    pub package: Option<LockedPackage>,
    /// `package` is the one of the base.
    pub is_of_base: bool,
    /// The project built `package`.
    pub is_built: bool,
    /// The requests that need `package`, in the form `<section>:<name>` of `--remove`.
    pub needed_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LeftPackage {
    pub environment: String,
    #[serde(flatten)]
    pub package: LockedPackage,
}

/// A package with another version, archive, or source than in the last generation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ChangedPackage {
    pub environment: String,
    pub from: LockedPackage,
    pub to: LockedPackage,
}

fn source(section: Section) -> &'static str {
    match section {
        Section::Conda | Section::Tool => "conda",
        Section::Pypi => "PyPI",
    }
}

impl fmt::Display for RemovedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            environment, name, ..
        } = self;
        write!(f, "the request for `{name}` left, and `{environment}` has ")?;
        let Some(package) = &self.package else {
            return write!(f, "no {} package `{name}`", source(self.section));
        };
        let LockedPackage { name, version, .. } = package;
        write!(f, "`{name}` {version} of {}", source(package.section))?;
        if self.is_of_base {
            f.write_str(", the package of the base")?;
        } else if self.is_built {
            f.write_str(", the package that the project built")?;
        }
        if !self.needed_by.is_empty() {
            write!(f, ", for `{}`", self.needed_by.join("`, `"))
        } else if self.is_of_base {
            Ok(())
        } else {
            f.write_str(", for the other packages")
        }
    }
}

impl fmt::Display for ChangedPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { from, to, .. } = self;
        write!(f, "`{}` {}", from.name, from.version)?;
        if from.section != to.section {
            let (old, new) = (source(from.section), source(to.section));
            write!(f, " of {old} -> ")?;
            if from.name != to.name {
                write!(f, "`{}` ", to.name)?;
            }
            write!(f, "{} of {new}", to.version)
        } else if from.name != to.name {
            write!(f, " -> `{}` {}", to.name, to.version)
        } else if from.version != to.version {
            write!(f, " -> {}", to.version)
        } else if from.archive != to.archive {
            write!(f, " ({} -> {})", from.archive, to.archive)
        } else {
            f.write_str(" (another archive)")
        }
    }
}

/// A name in one name space: a conda package and a wheel can have the same name.
type Key = (Section, String);

struct Package {
    locked: LockedPackage,
    is_built: bool,
    /// Its own name, and the PyPI names of a conda package, because a wheel requires those.
    gives: Vec<Key>,
    requires: Vec<Key>,
}

impl Package {
    fn is_same(&self, other: &Self) -> bool {
        match (&self.locked.sha256, &other.locked.sha256) {
            (Some(a), Some(b)) => a == b,
            _ => self.locked.archive == other.locked.archive,
        }
    }
}

/// The packages of one environment.
#[derive(Default)]
struct Packages {
    all: Vec<Package>,
    by_key: HashMap<Key, usize>,
}

impl Packages {
    /// A requirement of an extra does not count, because the lock does not say which extras are
    /// active.
    fn new(environment: &InstalledEnv, generation: u64) -> Result<Self> {
        let section = Section::of_conda(&environment.environment);
        let conda = environment.conda.iter().map(|record| {
            let package = &record.package_record;
            let name = package.name.as_normalized().to_string();
            let pypi_names = pypi_names(record).into_iter();
            let requires = package.depends.iter().map(|spec| {
                let name = PackageName::from_matchspec_str_unchecked(spec);
                (section, name.as_normalized().to_string())
            });
            Package {
                gives: std::iter::once((section, name.clone()))
                    .chain(pypi_names.map(|name| (Section::Pypi, name.to_string())))
                    .collect(),
                requires: requires.collect(),
                is_built: is_own(&record.url, generation, &environment.environment),
                locked: LockedPackage {
                    section,
                    name,
                    version: package.version.to_string(),
                    archive: record.identifier.to_file_name(),
                    sha256: package.sha256.as_ref().map(sha256_hex),
                },
            }
        });
        let mut all: Vec<Package> = conda.collect();
        if !environment.pypi.is_empty() {
            let markers = markers(environment)?;
            all.extend(environment.pypi.iter().map(|package| {
                let name = package.name().to_string();
                let version = package.version().map(ToString::to_string);
                let requires = package.as_wheel().into_iter();
                let requires = requires
                    .flat_map(|wheel| &wheel.requires_dist)
                    .filter(|of| {
                        of.marker
                            .evaluate_optional_environment(markers.as_ref(), &[])
                    });
                Package {
                    gives: vec![(Section::Pypi, name.clone())],
                    requires: requires
                        .map(|of| (Section::Pypi, of.name.to_string()))
                        .collect(),
                    is_built: false,
                    locked: LockedPackage {
                        section: Section::Pypi,
                        name,
                        version: version.unwrap_or_default(),
                        archive: pypi_file_name(package).unwrap_or_default(),
                        sha256: pypi_sha256(package).as_ref().map(sha256_hex),
                    },
                }
            }));
        }
        let own = all.iter().enumerate();
        let mut by_key: HashMap<Key, usize> = own
            .map(|(index, package)| (package.gives[0].clone(), index))
            .collect();
        for (name, (record, _)) in python_providers(&environment.conda) {
            let conda = (
                section,
                record.package_record.name.as_normalized().to_string(),
            );
            let index = by_key[&conda];
            // A wheel is the package of its name, also beside a conda package that gives it.
            by_key
                .entry((Section::Pypi, name.to_string()))
                .or_insert(index);
        }
        Ok(Self { all, by_key })
    }

    fn get(&self, key: &Key) -> Option<&Package> {
        self.by_key.get(key).map(|index| &self.all[*index])
    }

    /// The names of `package`, without the ones that another package of the environment gives.
    fn given_by<'a>(&self, package: &'a Package) -> impl Iterator<Item = &'a Key> {
        let keys = package.gives.iter();
        keys.filter(|key| self.get(key).is_some_and(|of| std::ptr::eq(of, package)))
    }

    /// The package that has the place of `package`, which is in `old`. Two conda packages can give one
    /// PyPI name (`matplotlib` and `matplotlib-base`), thus one that `old` has too is no successor.
    fn successor(&self, old: &Self, package: &Package) -> Option<&Package> {
        let own = |of: &Package| of.gives[0].clone();
        let found = old.given_by(package).find_map(|key| self.get(key))?;
        let was_there = |key: &Key| old.get(key).is_some_and(|of| own(of) == *key);
        (own(found) == own(package) || !was_there(&own(found))).then_some(found)
    }

    /// The names of `package` and of each package that needs it, directly or through other ones.
    fn needing<'a>(&'a self, package: &'a Package) -> HashSet<&'a Key> {
        let mut needing: HashMap<&Key, Vec<&Package>> = HashMap::new();
        for package in &self.all {
            for need in &package.requires {
                needing.entry(need).or_default().push(package);
            }
        }
        let mut found = HashSet::new();
        let mut next = vec![package];
        while let Some(package) = next.pop() {
            for key in self.given_by(package) {
                if found.insert(key) {
                    next.extend(needing.get(key).into_iter().flatten());
                }
            }
        }
        found
    }
}

fn markers(environment: &InstalledEnv) -> Result<Option<pep508_rs::MarkerEnvironment>> {
    let mut packages = environment
        .conda
        .iter()
        .map(|record| &record.package_record);
    let Some(python) = packages.find(|package| package.name.as_normalized() == "python") else {
        return Ok(None);
    };
    let version = python.version.to_string();
    let (markers, ..) = build_target_environment(environment.platform, &version, &[])?;
    // The lock has the types of `pep508_rs`, and the solver has the fork of uv. PEP 508 names the
    // fields of the two.
    serde_json::to_value(markers)
        .and_then(serde_json::from_value)
        .map_err(|err| PkgError::Install(format!("cannot read the markers of PEP 508: {err}")))
}

/// The packages of each environment of a generation.
fn read(folder: &Path, platform: Subdir, generation: u64) -> Result<BTreeMap<String, Packages>> {
    read_environments(folder, platform)?
        .iter()
        .map(|of| Ok((of.environment.clone(), Packages::new(of, generation)?)))
        .collect()
}

#[derive(Default)]
pub(super) struct Changes {
    pub(super) removed: Vec<RemovedRequest>,
    pub(super) left: Vec<LeftPackage>,
    pub(super) changed: Vec<ChangedPackage>,
}

/// Compare the new generation, which is not active yet, with the active one.
pub(super) fn changes(dir: &InstallDir, plan: &Plan) -> Result<Changes> {
    let Some(active) = plan.active(dir) else {
        return Ok(Changes::default());
    };
    let generation = dir.generation();
    let old = read(&active, plan.platform, plan.generation - 1)?;
    let new = read(&generation, plan.platform, plan.generation)?;
    let requests = ProjectFile::read(&generation.join(PROJECT_FILE))?.requests();
    // The solve omits `tools` when the base has no tools and no request is there.
    let none = Packages::default();

    let mut changes = Changes::default();
    for place in &plan.removed {
        let environment = &place.environment;
        let new = new.get(environment).unwrap_or(&none);
        let key = (place.section, place.name.clone());
        let successor = || {
            let old = old.get(environment)?;
            new.successor(old, old.get(&key)?)
        };
        let package = match place.section {
            Section::Conda | Section::Tool => new.get(&key).or_else(successor),
            // Its conda name has no part in the request, and `get` finds each provider.
            Section::Pypi => new.get(&key),
        };
        let archives = generation.join(CUSTOM_PKGS_DIR).join(environment);
        let needing = package.map(|package| new.needing(package));
        let needed_by: BTreeSet<String> = requests
            .iter()
            .map(|(request, _)| request)
            .filter(|request| request.environment == *environment)
            .filter(|request| {
                let key = (request.section, request.name.clone());
                needing.as_ref().is_some_and(|of| of.contains(&key))
            })
            .map(ToString::to_string)
            .collect();
        changes.removed.push(RemovedRequest {
            environment: environment.clone(),
            section: place.section,
            name: place.name.clone(),
            is_of_base: package.is_some_and(|of| !archives.join(&of.locked.archive).exists()),
            is_built: package.is_some_and(|of| of.is_built),
            package: package.map(|of| of.locked.clone()),
            needed_by: needed_by.into_iter().collect(),
        });
    }
    for (environment, old) in &old {
        let new = new.get(environment).unwrap_or(&none);
        for package in &old.all {
            let LockedPackage { section, name, .. } = &package.locked;
            match new.successor(old, package) {
                Some(successor) if package.is_same(successor) => {}
                Some(successor) => changes.changed.push(ChangedPackage {
                    environment: environment.clone(),
                    from: package.locked.clone(),
                    to: successor.locked.clone(),
                }),
                None if plan.removes(environment, *section, name) => {}
                None => changes.left.push(LeftPackage {
                    environment: environment.clone(),
                    package: package.locked.clone(),
                }),
            }
        }
    }
    Ok(changes)
}
