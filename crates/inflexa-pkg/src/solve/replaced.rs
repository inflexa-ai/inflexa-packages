use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::str::FromStr;

use rattler_conda_types::{
    MatchSpec, Matches, PackageName, ParseStrictness, RepoDataRecord, Subdir, Version,
};
use rattler_lock::PypiPackageData;
use uv_normalize::PackageName as PypiName;

use crate::error::PkgError;
use crate::solve::conda::{CondaSolveOutput, Holders};
use crate::solve::gives_way::{self, GivesWay};
use crate::solve::pypi::{python_providers, versioned_pypi_names};
use crate::solve::python_minor;
use crate::solve::result::{Dropped, Ecosystem, MoveAdvice, Moved, PackageVersion, Requirement};

/// A requirement on a package of the solution.
enum Need<'a> {
    Request(usize),
    Dependency(&'a RepoDataRecord, &'a str),
}

/// The requests that cause a package of the solution.
#[derive(Clone, Default)]
struct Cause {
    requests: BTreeSet<usize>,
    /// The dependencies from the requests to the package.
    way: Vec<String>,
}

/// What a conda solution changes for the Python packages of the base. The dependencies of the
/// solution and of the base give the causes, and `holders` has the answers of the solver.
pub(super) struct CondaChanges<'a> {
    environment: &'a str,
    subdir: Subdir,
    requested: &'a [MatchSpec],
    base_conda: &'a [RepoDataRecord],
    base_pypi: &'a [PypiPackageData],
    solution: &'a CondaSolveOutput,
    base_records: HashMap<&'a PackageName, &'a RepoDataRecord>,
    records: HashMap<&'a PackageName, &'a RepoDataRecord>,
    needs: HashMap<PackageName, Vec<Need<'a>>>,
    /// The version of each conda package of the solution in the base: of the package itself, else of
    /// the wheel that it replaces.
    base_versions: HashMap<&'a PackageName, Version>,
    /// The packages of `held_down`, with the answer of the solver.
    holders: BTreeMap<PackageName, std::result::Result<Holders, String>>,
    causes: RefCell<HashMap<PackageName, Cause>>,
}

impl<'a> CondaChanges<'a> {
    pub(super) fn new(
        environment: &'a str,
        subdir: Subdir,
        requested: &'a [MatchSpec],
        base_conda: &'a [RepoDataRecord],
        base_pypi: &'a [PypiPackageData],
        solution: &'a CondaSolveOutput,
    ) -> Self {
        let mut needs: HashMap<PackageName, Vec<Need<'a>>> = HashMap::new();
        for (index, spec) in requested.iter().enumerate() {
            if let Some(name) = spec.name.as_exact() {
                let of_package = needs.entry(name.clone()).or_default();
                of_package.push(Need::Request(index));
            }
        }
        for record in &solution.records {
            for text in &record.package_record.depends {
                let of_package = needs
                    .entry(PackageName::from_matchspec_str_unchecked(text))
                    .or_default();
                of_package.push(Need::Dependency(record, text));
            }
        }
        let base_records = by_name(base_conda);
        let records = by_name(&solution.records);
        let wheel_versions: HashMap<PypiName, Version> = base_pypi
            .iter()
            .filter_map(|wheel| {
                let version = Version::from_str(&wheel.version()?.to_string()).ok()?;
                Some((PypiName::from_str(wheel.name().as_ref()).ok()?, version))
            })
            .collect();
        let base_versions = solution
            .records
            .iter()
            .filter_map(|record| {
                let name = &record.package_record.name;
                let of_wheel = || {
                    let names = versioned_pypi_names(record);
                    names.iter().find_map(|name| wheel_versions.get(name))
                };
                let of_conda = base_records.get(name).map(|record| version(record));
                let of_base = of_conda.or_else(of_wheel)?;
                Some((name, of_base.clone()))
            })
            .collect();
        Self {
            environment,
            subdir,
            requested,
            base_conda,
            base_pypi,
            solution,
            base_records,
            records,
            needs,
            base_versions,
            holders: BTreeMap::new(),
            causes: RefCell::default(),
        }
    }

    /// The packages in a lower version than the wheel that they replace, with the version of the
    /// wheel, when no dependency excludes it and the cause does not have each request. Then another
    /// request can hold the version down, and only the solver knows it.
    pub(super) fn held_down(&self) -> Vec<(PackageName, Version)> {
        let held_down = self.solution.records.iter().filter_map(|record| {
            let name = &record.package_record.name;
            let base = self.base_versions.get(name)?;
            let is_held_down = version(record) < base
                && !self.base_records.contains_key(name)
                && !self.deciding(name).1
                && self.cause(name).requests.len() < self.requested.len();
            is_held_down.then(|| (name.clone(), base.clone()))
        });
        held_down.collect()
    }

    pub(super) fn with_holders(
        mut self,
        held_down: Vec<(PackageName, Version)>,
        mut answers: BTreeMap<PackageName, Option<Holders>>,
        error: Option<PkgError>,
    ) -> Self {
        let error = error.map(|error| format!(" ({error})")).unwrap_or_default();
        let holders = held_down.into_iter().map(|(name, _)| {
            let answer = match answers.remove(&name) {
                Some(holders) => holders.ok_or_else(String::new),
                None => Err(error.clone()),
            };
            (name, answer)
        });
        self.holders = holders.collect();
        self.causes = RefCell::default();
        self
    }

    /// The conda requests that take part in a conflict of PyPI: the causes of each change of a
    /// conda package that gives a package of `named`. When there is none and `has_request` is false,
    /// only the change of Python is left, because the packages of the base solve together.
    pub(super) fn requests_for(
        &self,
        named: &BTreeSet<PypiName>,
        gives_way: &GivesWay<'_>,
        has_request: bool,
    ) -> Vec<Requirement> {
        let base = python_providers(self.base_conda);
        let solved = python_providers(&self.solution.records);
        let mut requests = BTreeSet::new();
        for name in named {
            if let Some((record, _)) = solved.get(name)
                && !gives_way.replaces(name)
            {
                let package = &record.package_record.name;
                if self.base_versions.get(package) != Some(version(record)) {
                    requests.extend(self.cause(package).requests);
                }
            }
            if let Some(drop) = base.get(name).and_then(|(record, _)| self.drop_of(record)) {
                requests.extend(self.indexes(&drop.needed_by));
            }
        }
        let is_new_python = python_minor(self.base_conda) != python_minor(&self.solution.records);
        if requests.is_empty() && !has_request && is_new_python {
            requests = self.cause(&PackageName::new_unchecked("python")).requests;
        }
        self.requirements(&requests)
    }

    /// One move for each Python package of the base that another package gives in the solution, with
    /// another version. `wheels` are the ones of the solution.
    pub(super) fn moves(&self, wheels: &[PypiPackageData]) -> Vec<Moved> {
        let base = python_packages(self.base_conda, self.base_pypi);
        let solved = python_packages(&self.solution.records, wheels);
        let mut moves = Vec::new();
        for (name, from) in base {
            let Some(to) = solved.get(&name) else {
                continue;
            };
            let (from_version, to_version) = (from.package(&name), to.package(&name));
            if is_equal(&from_version.version, &to_version.version) {
                continue;
            }
            let (needed_by, reason) = match (from, *to) {
                (Given::Wheel(_), Given::Wheel(_)) => continue,
                (Given::Conda(from), _) if self.still_gives(from, &name) => continue,
                (Given::Conda(_), Given::Conda(to)) if self.is_moved(to) => continue,
                (Given::Conda(from), to) => match (self.drop_of(from), to) {
                    (Some(drop), _) => (drop.needed_by.clone(), drop.reason.clone()),
                    (None, Given::Conda(to)) => self.of_replacement(to),
                    (None, Given::Wheel(_)) => self.of_replacement(from),
                },
                (Given::Wheel(_), Given::Conda(to)) => self.of_replacement(to),
            };
            moves.push(Moved::new(
                from_version,
                to_version,
                self.environment,
                self.subdir,
                reason,
                needed_by,
                MoveAdvice::new(None),
            ));
        }
        moves
    }

    fn drop_of(&self, record: &RepoDataRecord) -> Option<&Dropped> {
        let name = record.package_record.name.as_normalized();
        self.solution.dropped.iter().find(|drop| drop.name == name)
    }

    /// Whether the package of `record` has a move of its own, which names its new version.
    fn is_moved(&self, record: &RepoDataRecord) -> bool {
        let name = record.package_record.name.as_normalized();
        self.solution.moved.iter().any(|moved| moved.name == name)
    }

    fn still_gives(&self, record: &RepoDataRecord, name: &PypiName) -> bool {
        self.records
            .get(&record.package_record.name)
            .is_some_and(|solved| {
                self.is_moved(solved) || versioned_pypi_names(solved).contains(name)
            })
    }

    fn of_replacement(&self, record: &RepoDataRecord) -> (Vec<Requirement>, String) {
        let cause = self.cause(&record.package_record.name);
        let first = format!(
            "conda gives {} in place of the package of the base",
            text_of(record)
        );
        let lines: Vec<String> = std::iter::once(first).chain(cause.way).collect();
        (self.requirements(&cause.requests), lines.join("\n"))
    }

    fn requirements(&self, requests: &BTreeSet<usize>) -> Vec<Requirement> {
        requests
            .iter()
            .map(|&index| Requirement::conda(&self.requested[index]))
            .collect()
    }

    /// The requests that the solver gives as the cause of the move of the base package `name`.
    fn of_move(&self, name: &PackageName) -> Option<(&Moved, BTreeSet<usize>)> {
        let mut moved = self.solution.moved.iter();
        let moved = moved.find(|moved| moved.name == name.as_normalized())?;
        let requests = self.indexes(&moved.needed_by);
        (!requests.is_empty()).then_some((moved, requests))
    }

    fn indexes(&self, needed_by: &[Requirement]) -> BTreeSet<usize> {
        let is_in =
            |&index: &usize| needed_by.contains(&Requirement::conda(&self.requested[index]));
        (0..self.requested.len()).filter(is_in).collect()
    }

    /// For a package of the base with the same version and another build: the requirements of the
    /// build of the base that exclude a package of the solution. Its users do not cause that build.
    /// Empty when the build of the base does not tell why it is not in the solution.
    fn excluded_by_base(&self, name: &PackageName) -> Option<Vec<(&'a PackageName, &'a str)>> {
        let base = &self.base_records.get(name)?.package_record;
        let solved = &self.records.get(name)?.package_record;
        if base.version != solved.version || base.build == solved.build {
            return None;
        }
        let requirements = base.depends.iter().chain(&base.constrains);
        let excluded = requirements.filter_map(|text| {
            let name = PackageName::from_matchspec_str_unchecked(text);
            let (name, record) = self.records.get_key_value(&name)?;
            let spec = MatchSpec::from_str(text, ParseStrictness::Lenient).ok()?;
            (!spec.matches(&record.package_record)).then_some((*name, text.as_str()))
        });
        Some(excluded.collect())
    }

    /// The requirements on `name` that decide its version, and whether they exclude the version of
    /// the base: the ones that exclude it, else the ones that need the conda package itself in place of
    /// a wheel of the base, else each one.
    fn deciding(&self, name: &PackageName) -> (Vec<&Need<'a>>, bool) {
        let needs = self.needs.get(name).map_or(&[][..], Vec::as_slice);
        let excludes = |need: &&Need<'a>| {
            let Some(base) = self.base_versions.get(name) else {
                return false;
            };
            let excluded = |spec: &MatchSpec| {
                let version = spec.version.as_ref();
                version.is_some_and(|version| !version.matches(base))
            };
            match need {
                Need::Request(index) => excluded(&self.requested[*index]),
                Need::Dependency(_, text) => MatchSpec::from_str(text, ParseStrictness::Lenient)
                    .is_ok_and(|spec| excluded(&spec)),
            }
        };
        let excluding: Vec<_> = needs.iter().filter(excludes).collect();
        if !excluding.is_empty() {
            return (excluding, true);
        }
        let is_wheel = !self.base_records.contains_key(name);
        let needs_conda = |need: &&Need<'a>| match need {
            Need::Request(_) => true,
            Need::Dependency(user, text) => {
                let need = gives_way::Need {
                    user,
                    text,
                    is_limit: false,
                };
                need.bound().is_err()
            }
        };
        let of_conda: Vec<_> = needs.iter().filter(needs_conda).collect();
        if is_wheel && !of_conda.is_empty() {
            return (of_conda, false);
        }
        (needs.iter().collect(), false)
    }

    /// Goes from `package`, a package of the solution, back to the requests.
    fn cause(&self, package: &PackageName) -> Cause {
        if let Some(cause) = self.causes.borrow().get(package) {
            return cause.clone();
        }
        let mut cause = Cause::default();
        // Each visited package, with the requirement on the package that led to it.
        let mut towards: HashMap<&PackageName, Option<(&PackageName, String)>> =
            HashMap::from([(package, None)]);
        let mut next = VecDeque::from([package]);
        while let Some(name) = next.pop_front() {
            if let Some(holders) = self.holders.get(name) {
                match holders {
                    Ok(holders) => {
                        cause.requests.extend(&holders.requests);
                        cause.way.push(holders.derivation.trim_end().to_string());
                    }
                    Err(error) => cause.way.push(format!(
                        "the requests bring `{}`, and a different request or a package of the base can hold its version down{error}",
                        name.as_source()
                    )),
                }
            }
            let mut lines = Vec::new();
            let excluded = self.excluded_by_base(name);
            if let Some((moved, requests)) = self.of_move(name) {
                cause.requests.extend(requests);
                lines.push(format!(
                    "`{}` moved from {} to {}",
                    moved.name, moved.from, moved.to
                ));
            } else if let Some(excluded) = &excluded
                && excluded.is_empty()
            {
                cause.requests.extend(0..self.requested.len());
                lines.push(format!(
                    "`{}` has another build than in the base, and any request can cause it",
                    name.as_source()
                ));
            } else if let Some(excluded) = excluded {
                for (other, text) in excluded {
                    if !towards.contains_key(other) {
                        let line = format!(
                            "`{}` has another build, because the one of the base requires `{text}`",
                            name.as_source()
                        );
                        towards.insert(other, Some((name, line)));
                        next.push_back(other);
                    }
                }
                continue;
            } else {
                let mut is_requested = false;
                for need in self.deciding(name).0 {
                    match need {
                        Need::Request(index) => {
                            is_requested = true;
                            cause.requests.insert(*index);
                        }
                        Need::Dependency(record, text) => {
                            let user = &record.package_record.name;
                            if !towards.contains_key(user) {
                                let line = format!("{} requires `{text}`", text_of(record));
                                towards.insert(user, Some((name, line)));
                                next.push_back(user);
                            }
                        }
                    }
                }
                if !is_requested {
                    continue;
                }
            }
            let mut at = name;
            while let Some(Some((to, line))) = towards.get(at) {
                lines.push(line.clone());
                at = to;
            }
            for line in lines {
                if !cause.way.contains(&line) {
                    cause.way.push(line);
                }
            }
        }
        if cause.requests.is_empty() {
            // Without the requests, the base stays as it is.
            cause.requests.extend(0..self.requested.len());
        }
        self.causes
            .borrow_mut()
            .insert(package.clone(), cause.clone());
        cause
    }
}

/// What gives a Python package.
#[derive(Clone, Copy)]
enum Given<'a> {
    Conda(&'a RepoDataRecord),
    Wheel(&'a PypiPackageData),
}

impl Given<'_> {
    fn package(&self, name: &PypiName) -> PackageVersion {
        match self {
            Self::Conda(record) => PackageVersion {
                ecosystem: Ecosystem::Conda,
                name: record.package_record.name.as_normalized().to_string(),
                version: record.package_record.version.to_string(),
            },
            Self::Wheel(wheel) => PackageVersion {
                ecosystem: Ecosystem::Pypi,
                name: name.to_string(),
                version: wheel.version_string(),
            },
        }
    }
}

/// The Python packages of an environment whose versions are known. The conda packages can have one
/// that a wheel of the environment replaces.
fn python_packages<'a>(
    conda: &'a [RepoDataRecord],
    wheels: &'a [PypiPackageData],
) -> BTreeMap<PypiName, Given<'a>> {
    let mut packages = BTreeMap::new();
    for (name, (record, _)) in python_providers(conda) {
        if versioned_pypi_names(record).contains(&name) {
            packages.insert(name, Given::Conda(record));
        }
    }
    for wheel in wheels {
        if let Ok(name) = PypiName::from_str(wheel.name().as_ref()) {
            packages.insert(name, Given::Wheel(wheel));
        }
    }
    packages
}

fn by_name(records: &[RepoDataRecord]) -> HashMap<&PackageName, &RepoDataRecord> {
    let named = records
        .iter()
        .map(|record| (&record.package_record.name, record));
    named.collect()
}

fn version(record: &RepoDataRecord) -> &Version {
    record.package_record.version.version()
}

pub(super) fn text_of(record: &RepoDataRecord) -> String {
    let package = &record.package_record;
    format!("`{}` {}", package.name.as_source(), package.version)
}

fn is_equal(a: &str, b: &str) -> bool {
    match (
        pep440_rs::Version::from_str(a),
        pep440_rs::Version::from_str(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}
