use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

use rattler_conda_types::{MatchSpec, PackageName, ParseStrictness, RepoDataRecord};
use rattler_lock::PypiPackageData;
use uv_distribution_types::Requirement as UvRequirement;
use uv_normalize::{ExtraName, PackageName as PypiName};
use uv_pep440::{Version, VersionSpecifiers};
use uv_pep508::{MarkerEnvironment, MarkerTree, VersionOrUrl};
use uv_pypi_types::VerbatimParsedUrl;
use version_ranges::Ranges;

use crate::error::{PkgError, Result};
use crate::solve::pypi::{
    PypiSolveInput, depends_on_python, locked_name_and_version, pypi_names, python_providers,
};
use crate::solve::replaced::text_of;
use crate::solve::result::{Ecosystem, MoveAdvice, Moved, PackageVersion, Requirement};

type Requested = uv_pep508::Requirement<VerbatimParsedUrl>;

/// The conda packages whose version a PyPI request does not permit. A wheel replaces one of them only
/// when each other package of the environment can use the wheel.
pub(super) struct GivesWay<'a> {
    replaced: BTreeMap<PypiName, Replaced<'a>>,
    held: Vec<Held<'a>>,
}

struct Replaced<'a> {
    record: &'a RepoDataRecord,
    request: usize,
    wanted: VersionSpecifiers,
    bounds: Vec<Bound>,
}

impl Replaced<'_> {
    /// The bounds that permit no version of the request, else the ones that exclude some of them.
    fn limits(&self) -> Vec<&str> {
        let wanted = Ranges::<Version>::from(self.wanted.clone());
        let ranges = |bound: &Bound| Ranges::<Version>::from(bound.specifiers.clone());
        let texts = |is_limit: &dyn Fn(&Bound) -> bool| -> Vec<&str> {
            let bounds = self.bounds.iter().filter(|bound| is_limit(bound));
            bounds.map(|bound| &*bound.text).collect()
        };
        let excluding = texts(&|bound| ranges(bound).is_disjoint(&wanted));
        if excluding.is_empty() {
            texts(&|bound| !wanted.subset_of(&ranges(bound)))
        } else {
            excluding
        }
    }
}

/// A requirement of a package that stays.
pub(super) struct Bound {
    pub(super) specifiers: VersionSpecifiers,
    text: String,
}

struct Held<'a> {
    record: &'a RepoDataRecord,
    request: usize,
    cause: String,
}

/// A requirement of a conda package on a conda package.
pub(super) struct Need<'a> {
    pub(super) user: &'a RepoDataRecord,
    text: &'a str,
    /// It comes from `constrains`, which does not need the package.
    pub(super) is_limit: bool,
}

/// The requirements on each conda package.
pub(super) type Needs<'a> = HashMap<PackageName, Vec<Need<'a>>>;

impl Need<'_> {
    /// The bound that the user sets, else why it needs the conda package itself.
    pub(super) fn bound(&self) -> std::result::Result<Bound, String> {
        let verb = if self.is_limit {
            "permits only"
        } else {
            "requires"
        };
        let text = format!("{} {verb} `{}`", text_of(self.user), self.text);
        if !self.is_limit && !depends_on_python(self.user) {
            return Err(format!("{text} and is not a Python package"));
        }
        match specifiers_of(self.text) {
            Some(specifiers) => Ok(Bound { specifiers, text }),
            None => Err(text),
        }
    }
}

impl<'a> GivesWay<'a> {
    pub(super) fn new(
        input: &PypiSolveInput<'a>,
        requested: &[Requested],
        markers: &MarkerEnvironment,
    ) -> Result<Self> {
        let mut found = Self {
            replaced: BTreeMap::new(),
            held: Vec::new(),
        };
        let providers = python_providers(input.conda_records);
        for (request, req) in requested.iter().enumerate() {
            let Some((record, version)) = providers.get(&req.name) else {
                continue;
            };
            let Some(wanted) = excluding(req, version) else {
                continue;
            };
            if let Some(cause) = own_cause(record, &req.name, input) {
                found.held.push(Held {
                    record,
                    request,
                    cause,
                });
            } else {
                let of = Replaced {
                    record,
                    request,
                    wanted: wanted.clone(),
                    bounds: Vec::new(),
                };
                found.replaced.insert(req.name.clone(), of);
            }
        }
        if found.replaced.is_empty() {
            return Ok(found);
        }
        let needs = needs(input.conda_records);
        // A replaced package needs nothing. Thus each package that stays can hold another one.
        while found.hold_needed(&needs) {}
        let bounds: Vec<Vec<Bound>> = found
            .replaced
            .values()
            .map(|of| {
                let needs = found.needs_of(&needs, of.record);
                needs.filter_map(|need| need.bound().ok()).collect()
            })
            .collect();
        for (of, bounds) in found.replaced.values_mut().zip(bounds) {
            of.bounds = bounds;
        }
        found.add_wheel_bounds(input, requested, markers, &providers)?;
        for of in found.replaced.values_mut() {
            of.bounds.retain(|bound| !bound.specifiers.is_empty());
        }
        Ok(found)
    }

    /// Holds each package that a package of the environment needs from conda. `false` when there is
    /// none.
    fn hold_needed(&mut self, needs: &Needs<'a>) -> bool {
        let causes = self.replaced.iter().filter_map(|(name, of)| {
            let mut needs = self.needs_of(needs, of.record);
            Some((name.clone(), needs.find_map(|need| need.bound().err())?))
        });
        let causes: Vec<_> = causes.collect();
        let is_held = !causes.is_empty();
        for (name, cause) in causes {
            if let Some(of) = self.replaced.remove(&name) {
                self.held.push(Held {
                    record: of.record,
                    request: of.request,
                    cause,
                });
            }
        }
        is_held
    }

    fn needs_of<'b>(
        &'b self,
        needs: &'b Needs<'a>,
        record: &RepoDataRecord,
    ) -> impl Iterator<Item = &'b Need<'a>> {
        let needs = needs.get(&record.package_record.name);
        let needs = needs.into_iter().flatten();
        needs.filter(|need| !self.is_replaced(need.user))
    }

    fn is_replaced(&self, record: &RepoDataRecord) -> bool {
        let name = &record.package_record.name;
        let mut replaced = self.replaced.values();
        replaced.any(|of| of.record.package_record.name == *name)
    }

    fn add_wheel_bounds(
        &mut self,
        input: &PypiSolveInput<'_>,
        requested: &[Requested],
        markers: &MarkerEnvironment,
        providers: &BTreeMap<PypiName, (&RepoDataRecord, Version)>,
    ) -> Result<()> {
        let mut wheels = Vec::new();
        for wheel in input.base_packages {
            let (name, version) = locked_name_and_version(wheel)?;
            let leaves = |req: &Requested| req.name == name && excluding(req, &version).is_some();
            let is_of_conda = providers.contains_key(&name) && !self.replaces(&name);
            if is_of_conda || requested.iter().any(leaves) {
                continue;
            }
            let requires = wheel.as_wheel().map_or(&[][..], |of| &of.requires_dist);
            let requires = requires.iter().map(|req| {
                let parsed = Requested::from_str(&req.to_string()).map_err(|err| {
                    PkgError::Lock(format!(
                        "invalid `requires_dist` entry {req:?} for {name}=={version}: {err}"
                    ))
                })?;
                Ok((req, parsed))
            });
            let requires = requires.collect::<Result<Vec<_>>>()?;
            wheels.push((name, version, requires));
        }
        let of_wheels = wheels.iter().map(|(name, _, requires)| {
            let requires = requires.iter().map(|(_, parsed)| parsed);
            (name, requires.collect())
        });
        let extras = active_extras(&of_wheels.collect::<Vec<_>>(), requested, markers);
        for (name, version, requires) in &wheels {
            for (req, parsed) in requires {
                let Some(replaced) = self.replaced.get_mut(&parsed.name) else {
                    continue;
                };
                if let Some(VersionOrUrl::VersionSpecifier(specifiers)) = &parsed.version_or_url
                    && parsed.evaluate_markers(markers, extras_of(&extras, name))
                {
                    let text = Requirement::pypi(req).text();
                    replaced.bounds.push(Bound {
                        specifiers: specifiers.clone(),
                        text: format!("`{name}` {version} requires `{text}`"),
                    });
                }
            }
        }
        Ok(())
    }

    /// The Python packages that no conda package gives any more.
    pub(super) fn names(&self) -> impl Iterator<Item = &PypiName> {
        self.replaced.keys()
    }

    /// Whether a wheel gives the Python package `name` in place of a package of conda.
    pub(super) fn replaces(&self, name: &PypiName) -> bool {
        self.replaced.contains_key(name)
    }

    pub(super) fn conda_names(&self) -> Vec<PackageName> {
        let replaced = self.replaced.values();
        replaced
            .map(|of| of.record.package_record.name.clone())
            .collect()
    }

    pub(super) fn constraints(&self) -> impl Iterator<Item = UvRequirement> {
        self.replaced.iter().flat_map(|(name, of)| {
            of.bounds.iter().map(|bound| {
                UvRequirement::from(Requested {
                    name: name.clone(),
                    extras: Box::new([]),
                    version_or_url: Some(VersionOrUrl::VersionSpecifier(bound.specifiers.clone())),
                    marker: MarkerTree::TRUE,
                    origin: None,
                })
            })
        })
    }

    /// Adds to a conflict what the environment permits for the packages of its requests.
    pub(super) fn explain(&self, err: PkgError, input: &PypiSolveInput<'_>) -> PkgError {
        let PkgError::Conflict(mut conflict) = err else {
            return err;
        };
        let has_request = |index: usize| {
            let request = Requirement::pypi(&input.requested[index]);
            conflict.chain.contains(&request)
        };
        let held = self.held.iter().filter(|of| has_request(of.request));
        let held = held.map(|of| {
            format!(
                "\nThe environment has the conda package {}, and no wheel can replace it: {}.",
                text_of(of.record),
                of.cause
            )
        });
        let replaced = self.replaced.iter();
        let bounded = replaced.filter(|(_, of)| has_request(of.request));
        let bounded = bounded.filter_map(|(name, of)| {
            let bounds = of.limits();
            (!bounds.is_empty()).then(|| {
                format!(
                    "\nThe wheel `{name}` can replace the conda package {} only in a version that these packages of the environment permit: {}.",
                    text_of(of.record),
                    bounds.join("; ")
                )
            })
        });
        let lines: String = held.chain(bounded).collect();
        conflict.reason.push_str(&lines);
        PkgError::Conflict(conflict)
    }

    /// One move for each replaced package of the base.
    pub(super) fn moves(
        &self,
        input: &PypiSolveInput<'_>,
        wheels: &[PypiPackageData],
    ) -> Vec<Moved> {
        let mut moves = Vec::new();
        for (name, of) in &self.replaced {
            let conda = &of.record.package_record.name;
            let mut base = input.base_conda.iter();
            let from = base.find(|record| record.package_record.name == *conda);
            let mut wheels = wheels.iter();
            let to = wheels.find(|wheel| wheel.name().as_ref() == name.as_ref());
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            let request = Requirement::pypi(&input.requested[of.request]);
            let to = PackageVersion {
                ecosystem: Ecosystem::Pypi,
                name: name.to_string(),
                version: to.version_string(),
            };
            let reason = format!(
                "the wheel `{name}` {} replaces the conda package {}, because the project requests `{}` from PyPI",
                to.version,
                text_of(from),
                request.text()
            );
            let from = PackageVersion {
                ecosystem: Ecosystem::Conda,
                name: conda.as_normalized().to_string(),
                version: from.package_record.version.to_string(),
            };
            moves.push(Moved::new(
                from,
                to,
                input.environment,
                input.subdir,
                reason,
                vec![request],
                MoveAdvice::new(None),
            ));
        }
        moves
    }
}

type Extras = HashMap<PypiName, Vec<ExtraName>>;

fn extras_of<'e>(extras: &'e Extras, name: &PypiName) -> &'e [ExtraName] {
    extras.get(name).map_or(&[], Vec::as_slice)
}

/// The extras that the requests ask for, and the wheels with their requirements, also through the
/// requirements of another extra.
fn active_extras(
    wheels: &[(&PypiName, Vec<&Requested>)],
    requested: &[Requested],
    markers: &MarkerEnvironment,
) -> Extras {
    let mut extras = Extras::new();
    loop {
        let requires = wheels.iter().flat_map(|(name, requires)| {
            let active = extras_of(&extras, name);
            let requires = requires.iter().copied();
            requires.filter(move |req| req.evaluate_markers(markers, active))
        });
        let found: Vec<&Requested> = requested.iter().chain(requires).collect();
        let mut is_new = false;
        for req in found {
            for extra in &req.extras {
                let of_package = extras.entry(req.name.clone()).or_default();
                if !of_package.contains(extra) {
                    of_package.push(extra.clone());
                    is_new = true;
                }
            }
        }
        if !is_new {
            return extras;
        }
    }
}

/// The specifiers of a request that does not permit `version`.
fn excluding<'r>(req: &'r Requested, version: &Version) -> Option<&'r VersionSpecifiers> {
    match &req.version_or_url {
        Some(VersionOrUrl::VersionSpecifier(specifiers)) if !specifiers.contains(version) => {
            Some(specifiers)
        }
        Some(VersionOrUrl::VersionSpecifier(_) | VersionOrUrl::Url(_)) | None => None,
    }
}

/// Why no wheel `name` can replace `record`, whatever needs it.
fn own_cause(
    record: &RepoDataRecord,
    name: &PypiName,
    input: &PypiSolveInput<'_>,
) -> Option<String> {
    let conda = &record.package_record.name;
    let mut requests = input.conda_requests.iter();
    if requests.any(|spec| spec.name.as_exact() == Some(conda)) {
        return Some(format!("`{}` is also a conda request", conda.as_source()));
    }
    if !depends_on_python(record) {
        return Some("it is not a Python package".to_string());
    }
    if let Some(other) = pypi_names(record).iter().find(|other| *other != name) {
        return Some(format!("it also gives the Python package `{other}`"));
    }
    let gives_it = |other: &&RepoDataRecord| {
        other.package_record.name != *conda && pypi_names(other).contains(name)
    };
    let other = input.conda_records.iter().find(gives_it)?;
    Some(format!(
        "the conda package {} also gives `{name}`",
        text_of(other)
    ))
}

/// Whether the requirement `text` of `user` needs the conda package itself, and no wheel serves it.
pub(super) fn needs_conda_itself(user: &RepoDataRecord, text: &str) -> bool {
    let need = Need {
        user,
        text,
        is_limit: false,
    };
    need.bound().is_err()
}

pub(super) fn needs(records: &[RepoDataRecord]) -> Needs<'_> {
    let mut needs = Needs::new();
    for user in records {
        let package = &user.package_record;
        let depends = package.depends.iter().map(|text| (text, false));
        let limits = package.constrains.iter().map(|text| (text, true));
        for (text, is_limit) in depends.chain(limits) {
            let name = PackageName::from_matchspec_str_unchecked(text);
            if name != package.name {
                let of_package = needs.entry(name).or_default();
                of_package.push(Need {
                    user,
                    text,
                    is_limit,
                });
            }
        }
    }
    needs
}

/// The version of a requirement on a conda package. `None` for a requirement on more than the
/// version, for example on a build, because its text is then no specifier of PEP 440.
fn specifiers_of(text: &str) -> Option<VersionSpecifiers> {
    let spec = MatchSpec::from_str(text, ParseStrictness::Lenient).ok()?;
    match Requirement::conda(&spec).specifier.as_str() {
        "*" => Some(VersionSpecifiers::empty()),
        specifier => in_pep440(specifier),
    }
}

/// The specifier of a conda request as one of PEP 440.
pub(super) fn in_pep440<S: FromStr>(specifier: &str) -> Option<S> {
    // Conda writes `1.2.*` with no operator.
    S::from_str(specifier)
        .or_else(|_| S::from_str(&format!("=={specifier}")))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_version_is_a_bound() {
        let bound = |text| specifiers_of(text).map(|of| of.to_string());
        for (text, wanted) in [
            ("lib", Some("")),
            ("lib *", Some("")),
            ("lib >=1.2,<2.0a0", Some(">=1.2, <2.0a0")),
            ("lib 1.2.*", Some("==1.2.*")),
            ("lib ==1.2", Some("==1.2")),
            ("lib 1.2 cpu_0", None),
            ("lib * cpu_*", None),
            ("lib[build_number='>=1']", None),
            ("conda-forge::lib >=1.2", None),
            ("lib 1.2|1.3", None),
        ] {
            assert_eq!(bound(text).as_deref(), wanted, "{text}");
        }
    }
}
