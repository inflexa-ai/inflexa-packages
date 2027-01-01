use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::str::FromStr;

use rattler_conda_types::package::DistArchiveIdentifier;
use rattler_conda_types::{MatchSpec, PackageName, PackageRecord, RepoDataRecord, Version};
use rattler_lock::PypiPackageData;
use rattler_repodata_gateway::RepoData;
use url::Url;
use uv_normalize::PackageName as PypiName;
use uv_pep440::VersionSpecifiers;

use crate::error::{PkgError, Result};
use crate::solve::gives_way::needs;
use crate::solve::pypi::{
    conda_names, depends_on_python, locked_name_and_version, python_providers,
};
use crate::solve::{InstalledEnv, python_minor};

/// The wheels that are in the environment before a solve, as packages of conda. A conda package that
/// needs one of them uses the wheel, when it permits its version. Else the conda package of the name
/// takes the place of the wheel.
#[derive(Default)]
pub(super) struct Wheels {
    by_name: BTreeMap<PackageName, Wheel>,
}

struct Wheel {
    name: PypiName,
    version: Version,
    /// None when a package needs the conda package itself. The version stays the preferred one.
    record: Option<RepoDataRecord>,
}

/// A wheel that a conda package of the solution uses, and what that package permits.
#[derive(Debug, Clone)]
pub(super) struct UsedWheel {
    pub name: PypiName,
    pub permitted: Vec<VersionSpecifiers>,
}

impl Wheels {
    /// A wheel of the project comes before the one of the base. A package that conda gives, or that a conda
    /// request names, has no wheel here.
    pub(super) fn new(
        base_conda: &[RepoDataRecord],
        base_pypi: &[PypiPackageData],
        previous: Option<&InstalledEnv>,
        requested: &[MatchSpec],
    ) -> Result<Self> {
        let requested: HashSet<&PackageName> = requested
            .iter()
            .filter_map(|spec| spec.name.as_exact())
            .collect();
        let mut of_conda = python_providers(base_conda);
        let mut conda_packages: HashSet<&PackageName> = names_of(base_conda).collect();
        let mut sources = Vec::new();
        if let Some(previous) = previous.filter(|env| !env.conda.is_empty()) {
            of_conda.extend(python_providers(&previous.conda));
            conda_packages.extend(names_of(&previous.conda));
            sources.push((&previous.conda[..], &previous.pypi[..]));
        }
        sources.push((base_conda, base_pypi));
        let mut by_name = BTreeMap::new();
        for (conda, wheels) in sources {
            // A wheel can be for one Python only.
            let Some((major, minor)) = python_minor(conda) else {
                continue;
            };
            for wheel in wheels {
                let (name, version) = locked_name_and_version(wheel)?;
                if of_conda.contains_key(&name) {
                    continue;
                }
                let Ok(version) = Version::from_str(&version.without_local().to_string()) else {
                    continue;
                };
                for conda_name in conda_names(name.as_ref()) {
                    let Ok(conda_name) = PackageName::from_str(&conda_name) else {
                        continue;
                    };
                    if requested.contains(&conda_name)
                        || conda_packages.contains(&conda_name)
                        || by_name.contains_key(&conda_name)
                    {
                        continue;
                    }
                    let record = record(&conda_name, &version, (major, minor))?;
                    let wheel = Wheel {
                        name: name.clone(),
                        version: version.clone(),
                        record: Some(record),
                    };
                    by_name.insert(conda_name, wheel);
                }
            }
        }
        Ok(Self { by_name })
    }

    pub(super) fn contains(&self, name: &PackageName) -> bool {
        self.by_name.contains_key(name)
    }

    pub(super) fn versions(&self) -> impl Iterator<Item = (&PackageName, &Version)> {
        let wheels = self.by_name.iter();
        wheels.map(|(name, wheel)| (name, &wheel.version))
    }

    /// The names whose packages in the channels are no Python packages, for example the C library
    /// `igraph`. Such a package is not the one of the wheel.
    pub(super) fn of_libraries(&self, repodata: &[RepoData]) -> HashSet<PackageName> {
        let mut is_python: HashMap<&PackageName, bool> = HashMap::new();
        for record in repodata.iter().flat_map(RepoData::iter) {
            let name = &record.package_record.name;
            if self.contains(name) {
                *is_python.entry(name).or_default() |= depends_on_python(record);
            }
        }
        let libraries = is_python.into_iter().filter(|(_, is_python)| !is_python);
        libraries.map(|(name, _)| name.clone()).collect()
    }

    pub(super) fn records(&self) -> impl Iterator<Item = &RepoDataRecord> {
        let wheels = self.by_name.values();
        wheels.filter_map(|wheel| wheel.record.as_ref())
    }

    /// Takes the wheels out of a solution. The error has each wheel that cannot serve there: a package needs
    /// the conda package itself, or another conda package gives the same Python package.
    pub(super) fn used_in(
        &self,
        solution: &mut Vec<RepoDataRecord>,
    ) -> std::result::Result<Vec<UsedWheel>, BTreeSet<PackageName>> {
        let of_wheels: HashSet<&Url> = self.records().map(|record| &record.url).collect();
        let (wheels, conda): (Vec<_>, Vec<_>) = std::mem::take(solution)
            .into_iter()
            .partition(|record| of_wheels.contains(&record.url));
        *solution = conda;
        let of_conda = python_providers(solution);
        let needs = needs(solution);
        let mut used = Vec::new();
        let mut refused = BTreeSet::new();
        for wheel in wheels {
            let conda_name = wheel.package_record.name;
            let bounds = needs.get(&conda_name).into_iter().flatten();
            let bounds = bounds
                .map(|need| need.bound())
                .collect::<std::result::Result<Vec<_>, _>>();
            let name = &self.by_name[&conda_name].name;
            match bounds {
                Ok(bounds) if !of_conda.contains_key(name) => used.push(UsedWheel {
                    name: name.clone(),
                    permitted: bounds.into_iter().map(|of| of.specifiers).collect(),
                }),
                Ok(_) | Err(_) => {
                    refused.insert(conda_name);
                }
            }
        }
        if refused.is_empty() {
            Ok(used)
        } else {
            Err(refused)
        }
    }

    pub(super) fn refuse(&mut self, names: &BTreeSet<PackageName>) {
        for name in names {
            if let Some(wheel) = self.by_name.get_mut(name) {
                wheel.record = None;
            }
        }
    }
}

fn names_of(records: &[RepoDataRecord]) -> impl Iterator<Item = &PackageName> {
    records.iter().map(|record| &record.package_record.name)
}

fn record(name: &PackageName, version: &Version, python: (u64, u64)) -> Result<RepoDataRecord> {
    let invalid = |err: &dyn std::fmt::Display| {
        PkgError::Solve(format!(
            "the wheel `{}` has no record: {err}",
            name.as_source()
        ))
    };
    let build = "wheel".parse().map_err(|err| invalid(&err))?;
    let mut package_record = PackageRecord::new(name.clone(), version.clone(), build);
    package_record.subdir = "noarch".to_string();
    package_record.depends = vec![format!("python {}.{}.*", python.0, python.1)];
    let file = format!("{}-{version}-wheel.conda", name.as_normalized());
    Ok(RepoDataRecord {
        package_record,
        identifier: DistArchiveIdentifier::from_str(&file).map_err(|err| invalid(&err))?,
        url: Url::parse(&format!("wheel:///{file}")).map_err(|err| invalid(&err))?,
        channel: None,
    })
}
