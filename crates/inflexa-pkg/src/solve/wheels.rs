use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::str::FromStr;
use std::time::Instant;

use rattler_conda_types::package::DistArchiveIdentifier;
use rattler_conda_types::{MatchSpec, PackageName, PackageRecord, RepoDataRecord, Subdir, Version};
use rattler_lock::PypiPackageData;
use url::Url;
use uv_normalize::PackageName as PypiName;
use uv_pep440::{Version as PypiVersion, VersionSpecifiers};

use crate::error::{PkgError, Result};
use crate::solve::gives_way::{Need, needs};
use crate::solve::pypi::{
    conda_names, locked_name_and_version, metadata_names, pypi_names, python_providers,
};
use crate::solve::result::{Ecosystem, KeptWheel, Older};
use crate::solve::{InstalledEnv, python_minor};

/// An environment before a solve: the base, and what earlier installs put into it.
#[derive(Clone, Copy)]
pub(super) struct Before<'a> {
    pub base_conda: &'a [RepoDataRecord],
    pub base_pypi: &'a [PypiPackageData],
    pub installed: Option<&'a InstalledEnv>,
}

/// A solution of conda and of PyPI.
#[derive(Clone, Copy)]
pub(super) struct Packages<'a> {
    pub conda: &'a [RepoDataRecord],
    pub pypi: &'a [PypiPackageData],
}

/// The wheels that conda packages of a first solution took the place of, as packages of conda for a
/// second solve. A conda package that needs one of them can use the wheel. Each one is a candidate that
/// the solver prefers, and a pin of its version is a limit and not a requirement.
pub(super) struct Wheels<'a> {
    first: &'a [RepoDataRecord],
    by_name: BTreeMap<PackageName, Wheel>,
}

struct Wheel {
    name: PypiName,
    version: PypiVersion,
    replaces_compiled: bool,
    record: RepoDataRecord,
}

impl Wheel {
    /// The bound that a user sets, or `None` when it needs the conda package itself. A compiled user can be
    /// linked to a compiled package, or to a library that the two share, and a wheel has its own libraries.
    /// `constrains` is no link: `pandas` limits each package that it can use.
    fn bound(&self, need: &Need<'_>) -> Option<VersionSpecifiers> {
        let is_linked = !need.is_limit && self.replaces_compiled && is_compiled(need.user);
        need.bound()
            .ok()
            .filter(|_| !is_linked)
            .map(|of| of.specifiers)
    }
}

/// A wheel that a conda package of the solution uses, and what that package permits.
#[derive(Debug, Clone)]
pub(super) struct UsedWheel {
    pub name: PypiName,
    pub permitted: Vec<VersionSpecifiers>,
}

/// The second solve: its wheels, and its limits.
#[derive(Clone, Copy)]
pub(super) struct WithWheels<'a> {
    pub wheels: &'a Wheels<'a>,
    pub max_solves: usize,
    pub until: Instant,
}

impl<'a> Before<'a> {
    /// The wheels, where the one of the project counts and not the one of the base.
    fn wheels(&self) -> Result<BTreeMap<PypiName, PypiVersion>> {
        let installed = self.installed.map_or(&[][..], |env| &env.pypi);
        let wheels = self.base_pypi.iter().chain(installed);
        let mut wheels: BTreeMap<_, _> =
            wheels.map(locked_name_and_version).collect::<Result<_>>()?;
        if let Some(installed) = self.installed {
            for name in python_providers(&installed.conda).keys() {
                wheels.remove(name);
            }
        }
        Ok(wheels)
    }

    fn python_minor(&self) -> Option<(u64, u64)> {
        let installed = self.installed.and_then(|env| python_minor(&env.conda));
        installed.or_else(|| python_minor(self.base_conda))
    }
}

impl<'a> Wheels<'a> {
    /// The wheels that can stay in place of the conda packages of `first`. Each of these packages is judged
    /// alone. A package that leaves for its wheel needs nothing, thus each package that stays can need
    /// another one.
    pub(super) fn new(
        before: Before<'_>,
        first: &'a [RepoDataRecord],
        requested: &[MatchSpec],
    ) -> Result<Self> {
        let mut found = Self {
            first,
            by_name: BTreeMap::new(),
        };
        // A wheel can be for one Python only.
        let python = match (before.python_minor(), python_minor(first)) {
            (Some(before), Some(after)) if before == after => before,
            _ => return Ok(found),
        };
        let requested: HashSet<&PackageName> = requested
            .iter()
            .filter_map(|spec| spec.name.as_exact())
            .collect();
        let wheels = before.wheels()?;
        for record in first {
            let conda_name = &record.package_record.name;
            let mut names = metadata_names(record);
            if names.is_empty() {
                names = pypi_names(record);
            }
            // `conda_names` is how a later removal finds the wheel that serves the conda name.
            let [name] = &names[..] else { continue };
            let Some(version) = wheels.get(name) else {
                continue;
            };
            if requested.contains(conda_name)
                || !conda_names(name.as_ref()).contains(&conda_name.as_normalized().to_string())
            {
                continue;
            }
            let Ok(conda_version) = Version::from_str(&version.clone().without_local().to_string())
            else {
                continue;
            };
            let wheel = Wheel {
                name: name.clone(),
                version: version.clone(),
                replaces_compiled: is_compiled(record),
                record: wheel_record(conda_name, &conda_version, python)?,
            };
            found.by_name.insert(conda_name.clone(), wheel);
        }
        let needs = needs(first);
        let must_leave = |of: &BTreeMap<PackageName, Wheel>, name: &PackageName, wheel: &Wheel| {
            let needs = needs.get(name).into_iter().flatten();
            let mut needs = needs.filter(|need| !of.contains_key(&need.user.package_record.name));
            needs.any(|need| {
                let is_request = requested.contains(&need.user.package_record.name);
                wheel.bound(need).is_none_or(|bound| {
                    !bound.contains(&wheel.version)
                        && (is_request || is_too_new(&wheel.version, &bound))
                })
            })
        };
        loop {
            let refused = found.by_name.iter();
            let refused = refused.filter(|(name, wheel)| must_leave(&found.by_name, name, wheel));
            let refused: BTreeSet<PackageName> = refused.map(|(name, _)| name.clone()).collect();
            if refused.is_empty() {
                return Ok(found);
            }
            found.by_name.retain(|name, _| !refused.contains(name));
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    pub(super) fn contains(&self, name: &PackageName) -> bool {
        self.by_name.contains_key(name)
    }

    pub(super) fn records(&self) -> impl Iterator<Item = &RepoDataRecord> {
        self.by_name.values().map(|wheel| &wheel.record)
    }

    /// Takes the wheels out of a solution. `None` when one of them cannot serve there.
    pub(super) fn used_in(&self, solution: &mut Vec<RepoDataRecord>) -> Option<Vec<UsedWheel>> {
        let of_wheels: HashSet<&Url> = self.records().map(|record| &record.url).collect();
        let (wheels, conda): (Vec<_>, Vec<_>) = std::mem::take(solution)
            .into_iter()
            .partition(|record| of_wheels.contains(&record.url));
        *solution = conda;
        let of_conda = python_providers(solution);
        let needs = needs(solution);
        let used = wheels.iter().map(|record| {
            let conda_name = &record.package_record.name;
            let wheel = &self.by_name[conda_name];
            let users = needs.get(conda_name).into_iter().flatten();
            let permitted = users.map(|need| wheel.bound(need)).collect::<Option<_>>()?;
            let is_free = !of_conda.contains_key(&wheel.name);
            is_free.then(|| UsedWheel {
                name: wheel.name.clone(),
                permitted,
            })
        });
        used.collect()
    }

    /// The wheels whose version the package `name` of the first solution excludes. The way to `name` can have
    /// more than one package, and the requirements of PyPI count too. Thus, when it excludes none, the ones
    /// that any package excludes, else each wheel.
    fn holding(&self, name: &str) -> Vec<KeptWheel> {
        let needs = needs(self.first);
        let excluded_by = |is_user: &dyn Fn(&str) -> bool| {
            let excluded = self.by_name.iter().filter(|(name, wheel)| {
                let needs = needs.get(*name).into_iter().flatten();
                let mut needs =
                    needs.filter(|need| is_user(need.user.package_record.name.as_normalized()));
                needs.any(|need| {
                    let bound = need.bound();
                    bound.is_ok_and(|of| !of.specifiers.contains(&wheel.version))
                })
            });
            excluded.map(|(_, wheel)| wheel).collect::<Vec<_>>()
        };
        let mut holding = excluded_by(&|user| user == name);
        if holding.is_empty() {
            holding = excluded_by(&|_| true);
        }
        if holding.is_empty() {
            holding = self.by_name.values().collect();
        }
        // Two conda packages can give one Python package, as `dask` and `dask-core`.
        let holding = holding.into_iter().map(|of| (&of.name, &of.version));
        let holding: BTreeMap<_, _> = holding.collect();
        let holding = holding.into_iter().map(|(name, version)| KeptWheel {
            name: name.to_string(),
            version: version.to_string(),
        });
        holding.collect()
    }
}

fn is_compiled(record: &RepoDataRecord) -> bool {
    record.package_record.subdir != Subdir::NoArch.as_str()
}

/// Whether one of the specifiers that exclude `version` names no higher version. The package then knows
/// `version` or an older one that it cannot use, and an old release of it can permit `version` only because
/// nobody knew it.
fn is_too_new(version: &PypiVersion, specifiers: &VersionSpecifiers) -> bool {
    let mut excluding = specifiers.iter().filter(|of| !of.contains(version));
    excluding.any(|of| of.version() <= version)
}

fn wheel_record(
    name: &PackageName,
    version: &Version,
    python: (u64, u64),
) -> Result<RepoDataRecord> {
    let invalid = |err: &dyn std::fmt::Display| {
        PkgError::Solve(format!(
            "the wheel `{}` has no record: {err}",
            name.as_source()
        ))
    };
    let build = "wheel".parse().map_err(|err| invalid(&err))?;
    let mut package_record = PackageRecord::new(name.clone(), version.clone(), build);
    package_record.subdir = Subdir::NoArch.to_string();
    package_record.depends = vec![format!("python {}.{}.*", python.0, python.1)];
    let file = format!("{}-{version}-wheel.conda", name.as_normalized());
    Ok(RepoDataRecord {
        package_record,
        identifier: DistArchiveIdentifier::from_str(&file).map_err(|err| invalid(&err))?,
        url: Url::parse(&format!("wheel:///{file}")).map_err(|err| invalid(&err))?,
        channel: None,
    })
}

/// A version of conda or of PyPI. Two of different sources have no order.
#[derive(Debug, Clone, PartialEq, PartialOrd)]
enum AnyVersion {
    Conda(Version),
    Pypi(PypiVersion),
}

impl std::fmt::Display for AnyVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conda(version) => version.fmt(f),
            Self::Pypi(version) => version.fmt(f),
        }
    }
}

/// The versions of an environment.
struct Versions {
    packages: BTreeMap<(Ecosystem, String), AnyVersion>,
    /// Each Python package, of conda or of PyPI.
    python: BTreeMap<PypiName, PypiVersion>,
    /// The Python package that each package gives.
    gives: BTreeMap<(Ecosystem, String), PypiName>,
}

impl Versions {
    fn of(Packages { conda, pypi }: Packages<'_>) -> Result<Self> {
        let pypi = pypi.iter().map(locked_name_and_version);
        let pypi: Vec<_> = pypi.collect::<Result<_>>()?;
        let of_conda = conda.iter().map(|record| {
            let package = &record.package_record;
            let name = package.name.as_normalized().to_string();
            let version = AnyVersion::Conda(package.version.version().clone());
            ((Ecosystem::Conda, name), version)
        });
        let of_pypi = pypi.iter().map(|(name, version)| {
            let version = AnyVersion::Pypi(version.clone());
            ((Ecosystem::Pypi, name.to_string()), version)
        });
        let packages = of_conda.chain(of_pypi).collect();
        let providers = python_providers(conda);
        let of_conda = providers.iter().map(|(name, (record, _))| {
            let conda_name = record.package_record.name.as_normalized().to_string();
            ((Ecosystem::Conda, conda_name), name.clone())
        });
        let of_pypi = pypi
            .iter()
            .map(|(name, _)| ((Ecosystem::Pypi, name.to_string()), name.clone()));
        let gives = of_conda.chain(of_pypi).collect();
        let python = providers.into_iter();
        let python = python.map(|(name, (_, version))| (name, version));
        Ok(Self {
            packages,
            python: python.chain(pypi).collect(),
            gives,
        })
    }
}

/// Whether each package of `before` that `first` has is in `second`: in the same version when `first` keeps
/// it, else not below its version in the two.
fn keeps<K: Ord, V: PartialOrd>(
    before: &BTreeMap<K, V>,
    first: &BTreeMap<K, V>,
    second: &BTreeMap<K, V>,
) -> bool {
    before.iter().all(|(key, before)| {
        let Some(first) = first.get(key) else {
            return true;
        };
        let second = second.get(key);
        second.is_some_and(|of| of == before || first != before && (of >= before || of >= first))
    })
}

/// The first and the second solution of one environment.
pub(super) struct Comparison<'a> {
    /// The base, and then what the project has in place of it.
    before: Vec<Versions>,
    requested: BTreeSet<(Ecosystem, String)>,
    first: Versions,
    second: Versions,
    wheels: &'a Wheels<'a>,
}

impl<'a> Comparison<'a> {
    pub(super) fn new(
        before: Before<'_>,
        (conda, pypi): (&[MatchSpec], &[pep508_rs::Requirement]),
        first: Packages<'_>,
        second: Packages<'_>,
        wheels: &'a Wheels<'a>,
    ) -> Result<Self> {
        let conda = conda.iter().filter_map(|spec| spec.name.as_exact());
        let conda = conda.map(|name| (Ecosystem::Conda, name.as_normalized().to_string()));
        let pypi = pypi.iter().map(|of| (Ecosystem::Pypi, of.name.to_string()));
        let base = Packages {
            conda: before.base_conda,
            pypi: before.base_pypi,
        };
        let installed = before.installed.map(|env| Packages {
            conda: &env.conda,
            pypi: &env.pypi,
        });
        let before = std::iter::once(base).chain(installed).map(Versions::of);
        Ok(Self {
            before: before.collect::<Result<_>>()?,
            requested: conda.chain(pypi).collect(),
            first: Versions::of(first)?,
            second: Versions::of(second)?,
            wheels,
        })
    }

    /// Whether the second solution can be the result: it keeps the environment, and no request gets a lower
    /// version.
    pub(super) fn is_not_worse(&self) -> bool {
        let Self { first, second, .. } = self;
        let keeps = self.before.iter().all(|before| {
            keeps(&before.packages, &first.packages, &second.packages)
                && keeps(&before.python, &first.python, &second.python)
        });
        keeps && self.requested.iter().all(|key| self.is_not_lower(key))
    }

    /// A conda package can give the Python package of a PyPI request. Without a conda package, a PyPI
    /// request keeps the version of the environment, thus this version is not lower.
    fn is_not_lower(&self, key: &(Ecosystem, String)) -> bool {
        match key.0 {
            Ecosystem::Conda => self.first.packages.get(key) <= self.second.packages.get(key),
            Ecosystem::Pypi => PypiName::from_str(&key.1).is_ok_and(|name| {
                let second = self.second.python.get(&name);
                let mut before = self.before.iter().rev();
                let before = before.find_map(|of| of.python.get(&name));
                self.first.python.get(&name) <= second || before.is_some() && before == second
            }),
        }
    }

    /// The packages without a request that are older than in the first solution, and that do not keep the
    /// version of the environment.
    pub(super) fn older(&self, environment: &str, subdir: Subdir) -> Vec<Older> {
        let python = |of: &Versions, key| {
            let name = self.second.gives.get(key)?;
            of.python.get(name).cloned().map(AnyVersion::Pypi)
        };
        let stays = |key, version: &AnyVersion| {
            let mut before = self.before.iter().rev();
            before
                .find_map(|of| match of.packages.get(key) {
                    Some(before) => Some(before == version),
                    None => python(of, key).map(|of| Some(of) == python(&self.second, key)),
                })
                .unwrap_or(false)
        };
        let moved = self.second.packages.iter();
        let moved =
            moved.filter(|(key, version)| !self.requested.contains(*key) && !stays(*key, version));
        let older = moved.filter_map(|(key, version)| {
            let (version, newest) = match self.first.packages.get(key) {
                Some(newest) => (version.clone(), newest.clone()),
                None => (python(&self.second, key)?, python(&self.first, key)?),
            };
            (version < newest).then(|| Older {
                name: key.1.clone(),
                version: version.to_string(),
                newest: newest.to_string(),
                ecosystem: key.0,
                environment: environment.to_string(),
                platform: subdir.to_string(),
                request: None,
                searched: false,
                hint: None,
                because: Some(self.wheels.holding(&key.1)),
            })
        });
        older.collect()
    }
}

#[cfg(test)]
mod tests {
    use rattler_conda_types::ParseStrictness;

    use super::*;

    fn records(packages: &[(&str, &str)]) -> Vec<RepoDataRecord> {
        let packages = packages.iter().map(|(name, version)| {
            let version = Version::from_str(version).expect("version");
            wheel_record(&PackageName::new_unchecked(*name), &version, (3, 12)).expect("record")
        });
        packages.collect()
    }

    fn of_conda(conda: &[RepoDataRecord]) -> Packages<'_> {
        Packages { conda, pypi: &[] }
    }

    #[test]
    fn the_second_solution_keeps_what_the_first_one_keeps() {
        let libraries = |packages: &[(&str, &str)]| {
            let mut records = records(packages);
            for record in &mut records {
                record.package_record.depends.clear();
            }
            records
        };
        let base = libraries(&[("core", "1.0"), ("lib", "1.0")]);
        let before = Before {
            base_conda: &base,
            base_pypi: &[],
            installed: None,
        };
        let demo = [MatchSpec::from_str("demo", ParseStrictness::Lenient).expect("spec")];
        let first = [
            ("core", "1.0"),
            ("lib", "2.0"),
            ("demo", "1.5"),
            ("new", "2.0"),
        ];
        let first = libraries(&first);
        let wheels = Wheels {
            first: &first,
            by_name: BTreeMap::new(),
        };
        for (second, is_not_worse) in [
            ([("core", "1.0"), ("lib", "2.0"), ("demo", "1.5")], true),
            ([("core", "1.0"), ("lib", "3.0"), ("demo", "1.6")], true),
            ([("core", "2.0"), ("lib", "2.0"), ("demo", "1.5")], false),
            ([("other", "1.0"), ("lib", "2.0"), ("demo", "1.5")], false),
            ([("core", "1.0"), ("lib", "2.0"), ("demo", "1.4")], false),
            ([("core", "1.0"), ("lib", "2.0"), ("other", "1.0")], false),
        ] {
            let packages = libraries(&second);
            let comparison = Comparison::new(
                before,
                (&demo, &[]),
                of_conda(&first),
                of_conda(&packages),
                &wheels,
            );
            let comparison = comparison.expect("comparison");
            assert_eq!(comparison.is_not_worse(), is_not_worse, "{second:?}");
        }
    }

    fn wheels_of(packages: &[(&str, &str)]) -> Vec<PypiPackageData> {
        let files = packages.iter().map(|(name, version)| {
            format!("https://example.com/{name}-{version}-py3-none-any.whl")
        });
        let files: Vec<String> = files.collect();
        let list: String = files
            .iter()
            .map(|of| format!("      - pypi: {of}\n"))
            .collect();
        let rows = files.iter().zip(packages).map(|(file, (name, version))| {
            let sha256 = "0".repeat(64);
            format!("- pypi: {file}\n  name: {name}\n  version: '{version}'\n  sha256: {sha256}\n")
        });
        let rows: String = rows.collect();
        let lock = format!(
            "version: 6\nenvironments:\n  default:\n    channels: []\n    packages:\n      linux-64:\n{list}packages:\n{rows}"
        );
        let lock = rattler_lock::LockFile::from_str_with_base_directory(&lock, None).expect("lock");
        let env = crate::lockfile::extract_env_records(&lock, "default", Subdir::Linux64);
        env.expect("environment").1
    }

    /// The base has `lib` 1.0, and an earlier install moved it to 2.0. The first solution brings it back.
    #[test]
    fn the_version_of_the_project_does_not_hide_the_one_of_the_base() {
        let base = records(&[("lib", "1.0")]);
        let installed = InstalledEnv {
            environment: "default".to_string(),
            platform: Subdir::Linux64,
            conda: records(&[("lib", "2.0")]),
            pypi: Vec::new(),
            released: Vec::new(),
        };
        let before = Before {
            base_conda: &base,
            base_pypi: &[],
            installed: Some(&installed),
        };
        let wheels = Wheels {
            first: &[],
            by_name: BTreeMap::new(),
        };
        for (first, second, is_not_worse) in [
            ("1.0", "1.0", true),
            ("1.0", "3.0", false),
            ("2.0", "3.0", false),
            ("3.0", "2.5", true),
            ("3.0", "1.5", false),
        ] {
            let of_first = records(&[("lib", first)]);
            let of_second = records(&[("lib", second)]);
            let comparison = Comparison::new(
                before,
                (&[], &[]),
                of_conda(&of_first),
                of_conda(&of_second),
                &wheels,
            );
            let comparison = comparison.expect("comparison");
            assert_eq!(comparison.is_not_worse(), is_not_worse, "{first} {second}");
        }
    }

    #[test]
    fn a_package_that_gets_older_in_another_source_is_named() {
        let base = wheels_of(&[("docs", "1.0"), ("kept", "1.0")]);
        let before = Before {
            base_conda: &[],
            base_pypi: &base,
            installed: None,
        };
        let first = [("docs", "3.0"), ("kept", "3.0")];
        let second = [("docs", "2.0"), ("kept", "1.0")];
        let conda = [first, second].map(|packages| records(&packages));
        let pypi = [first, second].map(|packages| wheels_of(&packages));
        let wheels = Wheels {
            first: &[],
            by_name: BTreeMap::new(),
        };
        let of_pypi = |pypi| Packages { conda: &[], pypi };
        for (first, second) in [
            (of_conda(&conda[0]), of_pypi(&pypi[1])),
            (of_pypi(&pypi[0]), of_conda(&conda[1])),
        ] {
            let comparison = Comparison::new(before, (&[], &[]), first, second, &wheels);
            let older = comparison
                .expect("comparison")
                .older("default", Subdir::Linux64);
            let older: Vec<_> = older
                .iter()
                .map(|of| (&*of.name, &*of.version, &*of.newest))
                .collect();
            assert_eq!(older, [("docs", "2.0", "3.0")]);
        }
    }

    #[test]
    fn a_wheel_with_two_conda_packages_is_named_once() {
        let mut first = records(&[("user", "1.0"), ("dask", "3.0"), ("dask-core", "3.0")]);
        first[0].package_record.depends = ["python", "dask >=3", "dask-core >=3"]
            .map(String::from)
            .to_vec();
        let wheel = |name: &str| {
            let wheel = Wheel {
                name: PypiName::from_str("dask").expect("name"),
                replaces_compiled: false,
                version: PypiVersion::from_str("2.0").expect("version"),
                record: records(&[(name, "2.0")]).remove(0),
            };
            (PackageName::new_unchecked(name), wheel)
        };
        let wheels = Wheels {
            first: &first,
            by_name: ["dask", "dask-core"].map(wheel).into(),
        };
        let because = [KeptWheel {
            name: "dask".to_string(),
            version: "2.0".to_string(),
        }];
        assert_eq!(wheels.holding("user"), because);
        assert_eq!(wheels.holding("other"), because);
        let no_user = Wheels {
            first: &[],
            ..wheels
        };
        assert_eq!(no_user.holding("user"), because);
    }

    /// The project has `kept` 1.0 and `moved` 1.0 of an earlier install.
    #[test]
    fn a_package_of_the_project_that_gets_older_is_named() {
        let installed = InstalledEnv {
            environment: "default".to_string(),
            platform: Subdir::Linux64,
            conda: records(&[("kept", "1.0"), ("moved", "1.0")]),
            pypi: Vec::new(),
            released: Vec::new(),
        };
        let before = Before {
            base_conda: &[],
            base_pypi: &[],
            installed: Some(&installed),
        };
        let first = records(&[("kept", "2.0"), ("moved", "2.0"), ("new", "2.0")]);
        let second = records(&[("kept", "1.0"), ("moved", "0.9"), ("new", "1.0")]);
        let wheels = Wheels {
            first: &first,
            by_name: BTreeMap::new(),
        };
        let comparison = Comparison::new(
            before,
            (&[], &[]),
            of_conda(&first),
            of_conda(&second),
            &wheels,
        );
        let older = comparison
            .expect("comparison")
            .older("default", Subdir::Linux64);
        let older: Vec<_> = older.iter().map(|of| (&*of.name, &*of.version)).collect();
        assert_eq!(older, [("moved", "0.9"), ("new", "1.0")]);
    }
}
