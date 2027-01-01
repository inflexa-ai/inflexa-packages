//! What `activate` tells about the requests that leave a project, and about the packages that leave or
//! change with an install.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use pep508_rs::{ExtraName, MarkerEnvironment, MarkerTree, Requirement};
use rattler_conda_types::{PackageName, Subdir};
use rattler_lock::LockFile;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::channels::{is_own, read_environments, start_in_base};
use super::{CUSTOM_PKGS_DIR, InstallDir, PROJECT_FILE, Plan};
use crate::error::{PkgError, Result};
use crate::extract::sha256_hex;
use crate::fetch::pypi_file_name;
use crate::lockfile::pypi_sha256;
use crate::output::variant_name;
use crate::project::{ProjectManifest, Section};
use crate::solve::{
    InstalledEnv, build_target_environment, conda_names, nullable, pypi_names, python_providers,
};

/// A package of one environment in one generation.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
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
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LeftPackage {
    pub environment: String,
    #[serde(flatten)]
    pub package: LockedPackage,
}

/// A package with another version, archive, or source than in the last generation, or than in the base
/// for a new environment.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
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

/// The record of a lock can have a name with a capital letter, and a requirement has none.
fn conda_key(section: Section, name: &PackageName) -> Key {
    (section, name.as_normalized().to_ascii_lowercase())
}

struct Need {
    key: Key,
    extras: Vec<ExtraName>,
    /// It also tells which extra of the package has this need.
    marker: MarkerTree,
}

impl Need {
    fn new(key: Key) -> Self {
        Self {
            key,
            extras: Vec::new(),
            marker: MarkerTree::TRUE,
        }
    }

    fn of_pypi(requirement: &Requirement) -> Self {
        Self {
            key: (Section::Pypi, requirement.name.to_string()),
            extras: requirement.extras.clone(),
            marker: requirement.marker.clone(),
        }
    }
}

pub(super) struct Package {
    pub(super) locked: LockedPackage,
    is_built: bool,
    /// Its own name, and the PyPI names of a conda package, because a wheel requires those.
    gives: Vec<Key>,
    requires: Vec<Need>,
}

impl Package {
    fn is_same(&self, other: &Self) -> bool {
        match (&self.locked.sha256, &other.locked.sha256) {
            (Some(a), Some(b)) => a == b,
            _ => self.locked.archive == other.locked.archive,
        }
    }
}

/// A package by its index, or one of its extras, which needs the package and what the extra adds.
type Node = (usize, Option<ExtraName>);

/// The packages of one environment.
#[derive(Default)]
pub(super) struct Packages {
    pub(super) all: Vec<Package>,
    by_key: HashMap<Key, usize>,
    /// The wheels by the names of the conda packages that they can serve for. A wheel is not the package of
    /// such a name, thus only the requirements of a conda package use them.
    wheels: HashMap<Key, usize>,
    requests: Vec<Need>,
    /// What needs a node directly.
    users: HashMap<Node, Vec<Node>>,
}

impl Packages {
    fn new(environment: &InstalledEnv, generation: u64, project: &ProjectManifest) -> Result<Self> {
        let section = Section::of_conda(&environment.environment);
        let conda = environment.conda.iter().map(|record| {
            let package = &record.package_record;
            let name = package.name.as_normalized().to_string();
            let pypi_names = pypi_names(record).into_iter();
            let requires = package.depends.iter().map(|spec| {
                let name = PackageName::from_matchspec_str_unchecked(spec);
                Need::new(conda_key(section, &name))
            });
            Package {
                gives: std::iter::once(conda_key(section, &package.name))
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
        let mut of_python = None;
        if !environment.pypi.is_empty() {
            of_python = markers(environment)?;
            all.extend(environment.pypi.iter().map(|package| {
                let name = package.name().to_string();
                let version = package.version().map(ToString::to_string);
                // No wheel names its Python.
                let python = Need::new((section, "python".to_string()));
                let requires = package.requires_dist().iter().map(Need::of_pypi);
                Package {
                    gives: vec![(Section::Pypi, name.clone())],
                    requires: requires.chain([python]).collect(),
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
            let conda = conda_key(section, &record.package_record.name);
            let index = by_key[&conda];
            // A wheel is the package of its name, also beside a conda package that gives it.
            by_key
                .entry((Section::Pypi, name.to_string()))
                .or_insert(index);
        }
        let mut wheels = HashMap::new();
        for (index, package) in all.iter().enumerate() {
            if package.locked.section == Section::Pypi {
                for name in conda_names(&package.locked.name) {
                    wheels.insert((section, name), index);
                }
            }
        }
        let (conda, pypi) = project.requests_of(&environment.environment);
        let conda = conda.iter().filter_map(|spec| spec.name.as_exact());
        let conda = conda.map(|name| Need::new(conda_key(section, name)));
        let mut packages = Self {
            all,
            by_key,
            wheels,
            requests: conda.chain(pypi.iter().map(Need::of_pypi)).collect(),
            users: HashMap::new(),
        };
        packages.add_users(of_python.as_ref());
        Ok(packages)
    }

    /// The nodes that `need` names.
    fn nodes(&self, need: &Need) -> impl Iterator<Item = Node> {
        let index = self.by_key.get(&need.key);
        let index = index.or_else(|| self.wheels.get(&need.key)).copied();
        let extras = need.extras.iter().cloned().map(Some);
        let nodes = std::iter::once(None).chain(extras);
        nodes.filter_map(move |extra| Some((index?, extra)))
    }

    fn add_users(&mut self, markers: Option<&MarkerEnvironment>) {
        let mut next: Vec<Node> = (0..self.all.len()).map(|index| (index, None)).collect();
        next.extend(self.requests.iter().flat_map(|of| self.nodes(of)));
        let mut seen = HashSet::new();
        while let Some(node) = next.pop() {
            if !seen.insert(node.clone()) {
                continue;
            }
            let (index, extra) = &node;
            let needs = self.all[*index].requires.iter().filter(|need| {
                let marker = &need.marker;
                marker.evaluate_optional_environment(markers, extra.as_slice())
            });
            let mut needs: Vec<Node> = needs.flat_map(|need| self.nodes(need)).collect();
            needs.extend(extra.is_some().then_some((*index, None)));
            for need in needs {
                self.users
                    .entry(need.clone())
                    .or_default()
                    .push(node.clone());
                next.push(need);
            }
        }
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

    /// The requests that need `package`, and each package that needs it, with itself.
    pub(super) fn needing(&self, package: &Package) -> (Vec<&Key>, Vec<&Package>) {
        let mut found = HashSet::new();
        let mut next = vec![(self.by_key[&package.gives[0]], None)];
        while let Some(node) = next.pop() {
            if !found.contains(&node) {
                next.extend(self.users.get(&node).into_iter().flatten().cloned());
                found.insert(node);
            }
        }
        let requests = self.requests.iter();
        let requests = requests.filter(|of| self.nodes(of).any(|node| found.contains(&node)));
        let packages = found.iter().filter(|(_, extra)| extra.is_none());
        let packages = packages.map(|(index, _)| &self.all[*index]);
        (requests.map(|of| &of.key).collect(), packages.collect())
    }
}

fn markers(environment: &InstalledEnv) -> Result<Option<MarkerEnvironment>> {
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
pub(super) fn read(
    folder: &Path,
    platform: Subdir,
    generation: u64,
    project: &ProjectManifest,
) -> Result<BTreeMap<String, Packages>> {
    read_environments(folder, platform)?
        .iter()
        .map(|of| {
            Ok((
                of.environment.clone(),
                Packages::new(of, generation, project)?,
            ))
        })
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Changes {
    pub(super) removed: Vec<RemovedRequest>,
    pub(super) left: Vec<LeftPackage>,
    pub(super) changed: Vec<ChangedPackage>,
}

/// Compare the new generation, which is not active yet, with the active one. An environment that the
/// active generation does not have starts from the one of the base.
pub(super) fn changes(dir: &InstallDir, plan: &Plan, base: &LockFile) -> Result<Changes> {
    let generation = dir.generation();
    let project = ProjectManifest::from_file(&generation.join(PROJECT_FILE))?;
    let no_requests = ProjectManifest::default();
    let mut old = match plan.active(dir) {
        Some(active) => read(&active, plan.platform, plan.generation - 1, &no_requests)?,
        None => BTreeMap::new(),
    };
    let new = read(&generation, plan.platform, plan.generation, &project)?;
    let started = new.keys().filter(|name| !old.contains_key(*name));
    let started: BTreeSet<&String> = started.collect();
    for name in &started {
        let base = start_in_base(base, name, plan.platform)?;
        let base = Packages::new(&base, plan.generation, &no_requests)?;
        old.insert(name.to_string(), base);
    }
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
        let needed_by = package.map(|package| new.needing(package).0);
        let needed_by: BTreeSet<String> = needed_by
            .into_iter()
            .flatten()
            .map(|(section, name)| format!("{}:{name}", variant_name(section)))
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
                // `left_out` of the result names it.
                None if started.contains(environment)
                    && plan.leaves_out(environment, *section, name) => {}
                None => changes.left.push(LeftPackage {
                    environment: environment.clone(),
                    package: package.locked.clone(),
                }),
            }
        }
    }
    Ok(changes)
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use std::str::FromStr;

    use rattler_conda_types::package::DistArchiveIdentifier;
    use rattler_conda_types::{PackageRecord, RepoDataRecord, Version};
    use url::Url;

    use super::*;

    #[test]
    fn a_package_whose_name_has_a_capital_letter_has_its_users() {
        let record = |name: &str, depends: &[&str]| {
            let version = Version::from_str("1.0").expect("version");
            let build = "0".parse().expect("build");
            // As the reader of a lock makes it.
            let of_lock = PackageName::new_unchecked(name);
            let mut package_record = PackageRecord::new(of_lock, version, build);
            package_record.depends = depends.iter().map(ToString::to_string).collect();
            let file = format!("{name}-1.0-0.conda");
            RepoDataRecord {
                package_record,
                identifier: DistArchiveIdentifier::from_str(&file).expect("file name"),
                url: Url::parse(&format!("https://example.org/noarch/{file}")).expect("URL"),
                channel: None,
            }
        };
        let environment = InstalledEnv {
            environment: "x".to_string(),
            platform: Subdir::Linux64,
            conda: vec![record("Quiet", &[]), record("user", &["quiet >=1"])],
            pypi: Vec::new(),
            released: Vec::new(),
        };
        let project = "[envs.x.dependencies]\nuser = \"*\"\n";
        let project = ProjectManifest::from_toml_str(project).expect("project");
        let packages = Packages::new(&environment, 1, &project).expect("packages");
        let (requests, users) = packages.needing(&packages.all[0]);
        assert_eq!(requests, [&(Section::Conda, "user".to_string())]);
        assert_eq!(users.len(), 2);
    }
}
