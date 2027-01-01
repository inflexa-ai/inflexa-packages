use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use rattler_conda_types::{
    MatchSpec, PackageName, ParseStrictness, VersionSpec, VersionWithSource,
};

use crate::error::{PkgError, Result};
use crate::project::{RequestPlace, Section};
use crate::solve::ProjectSolver;
use crate::solve::hint::HintFor;
use crate::solve::result::{Dropped, Ecosystem, Older, Requirement};

impl Older {
    pub(super) fn place(&self) -> RequestPlace {
        RequestPlace {
            environment: self.environment.clone(),
            section: match self.ecosystem {
                Ecosystem::Conda => Section::of_conda(&self.environment),
                Ecosystem::Pypi => Section::Pypi,
            },
            name: self.name.clone(),
        }
    }

    fn compare(&self, one: &str, other: &str) -> Ordering {
        match self.ecosystem {
            Ecosystem::Conda => parsed(one).cmp(&parsed(other)),
            Ecosystem::Pypi => {
                let parsed = |version| pep440_rs::Version::from_str(version).ok();
                parsed(one).cmp(&parsed(other))
            }
        }
    }

    fn has_newer(&self, version: &str) -> bool {
        self.compare(version, &self.version).is_gt()
            && (is_prerelease(&self.version) || !is_prerelease(version))
    }
}

/// PEP 440 permits no local part in a limit.
fn without_local(version: &str) -> &str {
    version
        .split_once('+')
        .map_or(version, |(public, _)| public)
}

/// Whether `version` is a pre-release. PEP 440 also reads `2.7.11b` as one, but one letter after the
/// last number is a part of a release, for example of STAR.
fn is_prerelease(version: &str) -> bool {
    let mut end = version.chars().rev();
    let has_letter = end.next().is_some_and(|of| of.is_ascii_alphabetic())
        && end.next().is_some_and(|of| of.is_ascii_digit());
    let version = pep440_rs::Version::from_str(version);
    !has_letter && version.is_ok_and(|of| of.any_prerelease())
}

/// Whether a request without a version would take `new` before `old`. Nobody asks for a pre-release,
/// thus it counts only when `old` is one. `1.0` and `1.0.0` are the same version.
pub(super) fn is_newer(new: &VersionWithSource, old: &VersionWithSource) -> bool {
    new.version() > old.version()
        && (is_prerelease(&old.to_string()) || !is_prerelease(&new.to_string()))
}

fn parsed(version: &str) -> Option<VersionWithSource> {
    VersionWithSource::from_str(version).ok()
}

type Requests = (Vec<MatchSpec>, Vec<pep508_rs::Requirement>);

/// What a search for a newer version found.
enum Newer {
    Request(Requirement),
    /// No request, and the hint.
    None(Option<String>),
    /// The search did not end.
    Unknown,
}

impl ProjectSolver<'_> {
    /// Gives the entries of the first `limit` requests their request for a newer version, or the fact that
    /// the search found none. A project has one request for all platforms, thus one search is for all entries
    /// of it. Each search in an environment with one of `dropped` would fail, because it drops no package.
    pub(super) async fn search_newer(
        &self,
        older: &mut [Older],
        limit: usize,
        dropped: &[Dropped],
    ) {
        let drops: BTreeSet<&str> = dropped.iter().map(|of| of.environment.as_str()).collect();
        let mut found: BTreeMap<RequestPlace, Newer> = BTreeMap::new();
        for of in older.iter() {
            let place = of.place();
            if of.because.is_none()
                && found.len() < limit
                && !drops.contains(of.environment.as_str())
                && !found.contains_key(&place)
            {
                let entries = older.iter().filter(|of| of.place() == place);
                let newer = self.request_for_newer(&entries.collect::<Vec<_>>()).await;
                found.insert(place, newer);
            }
        }
        for of in older.iter_mut().filter(|of| of.because.is_none()) {
            match found.get(&of.place()) {
                Some(Newer::Request(request)) => {
                    of.searched = true;
                    of.request = Some(request.clone());
                }
                Some(Newer::None(hint)) => {
                    of.searched = true;
                    of.hint.clone_from(hint);
                }
                Some(Newer::Unknown) | None => {}
            }
        }
    }

    /// The request that gives a newer version than each one of `entries`, which are one request on its
    /// platforms. A solve of the environment proved it.
    async fn request_for_newer(&self, entries: &[&Older]) -> Newer {
        let Some(first) = entries.first() else {
            return Newer::Unknown;
        };
        let from = entries.iter().map(|of| of.version.as_str());
        let from = from.max_by(|a, b| first.compare(a, b));
        let to = entries.iter().map(|of| of.newest.as_str());
        let to = to.max_by(|a, b| first.compare(a, b));
        let (Some(from), Some(to)) = (from, to) else {
            return Newer::Unknown;
        };
        let (above, to) = match first.ecosystem {
            Ecosystem::Conda => (format!(">{from}"), to),
            // `>1.0` of PEP 440 excludes `1.0.post1`.
            Ecosystem::Pypi => {
                let from = without_local(from);
                (format!(">={from},!={from}"), without_local(to))
            }
        };
        let version = match self.newer(entries, &format!("{above},<={to}")).await {
            Ok(Some((_, version))) => version,
            Ok(None) | Err(PkgError::Conflict(_)) => {
                let hint = match first.ecosystem {
                    Ecosystem::Conda => None,
                    Ecosystem::Pypi => self.newer_of_conda(first, from).await,
                };
                return Newer::None(hint);
            }
            // The search is no part of the solution, thus its error does not stop the solve.
            Err(_) => return Newer::Unknown,
        };
        let version = match first.ecosystem {
            Ecosystem::Conda => version.as_str(),
            Ecosystem::Pypi => without_local(&version),
        };
        // Without the limit, a pre-release after the newest version can come.
        for spec in [format!(">={version}"), format!(">={version},<={to}")] {
            if let Ok(Some((request, _))) = self.newer(entries, &spec).await {
                return Newer::Request(request);
            }
        }
        Newer::Unknown
    }

    /// The requests of conda and of PyPI of one environment.
    fn requests_of(&self, environment: &str) -> Option<Requests> {
        let manifest = self.manifest;
        Some(match environment {
            "default" => (
                manifest.default_conda.clone(),
                manifest.default_pypi.clone(),
            ),
            "tools" => (manifest.tools_conda.clone(), Vec::new()),
            name => {
                let env = manifest.envs.get(name)?;
                (env.conda.clone(), env.pypi.clone())
            }
        })
    }

    /// The hint for a conda package that is newer than `from` and drops no package of the base.
    async fn newer_of_conda(&self, of: &Older, from: &str) -> Option<String> {
        let (conda, mut pypi) = self.requests_of(&of.environment)?;
        let newer = pep440_rs::VersionSpecifiers::from_str(&format!(">{}", without_local(from)));
        let mut requests = pypi.iter_mut();
        let request = requests.find(|req| req.name.as_ref() == of.name)?;
        request.version_or_url = Some(pep508_rs::VersionOrUrl::VersionSpecifier(newer.ok()?));
        let request = request.clone();
        self.conda_section_hint(&of.environment, &request, &conda, &pypi, HintFor::Older)
            .await
    }

    /// The request of `entries` with the versions `spec`, and the lowest version that its solve gives.
    /// None when one of `entries` gets no newer version.
    async fn newer(&self, entries: &[&Older], spec: &str) -> Result<Option<(Requirement, String)>> {
        let Some(first) = entries.first() else {
            return Ok(None);
        };
        let environment = first.environment.as_str();
        let Some((mut conda, mut pypi)) = self.requests_of(environment) else {
            return Ok(None);
        };
        let is_of = |name: &PackageName| name.as_normalized() == first.name;
        let request = match first.ecosystem {
            Ecosystem::Conda => {
                let mut requests = conda.iter_mut();
                let request = requests.find(|spec| spec.name.as_exact().is_some_and(is_of));
                let version = VersionSpec::from_str(spec, ParseStrictness::Strict);
                let (Some(request), Ok(version)) = (request, version) else {
                    return Ok(None);
                };
                request.version = Some(version);
                Requirement::conda(request)
            }
            Ecosystem::Pypi => {
                let mut requests = pypi.iter_mut();
                let request = requests.find(|req| req.name.as_ref() == first.name);
                let version = pep440_rs::VersionSpecifiers::from_str(spec);
                let (Some(request), Ok(version)) = (request, version) else {
                    return Ok(None);
                };
                request.version_or_url = Some(pep508_rs::VersionOrUrl::VersionSpecifier(version));
                Requirement::pypi(request)
            }
        };
        let solved = match environment {
            "tools" => {
                let Some(r) = self.r_of_tools.as_ref() else {
                    return Ok(None);
                };
                self.tools(r, &conda, false, None).await?
            }
            _ => self.trial(environment, &conda, &pypi, false).await?,
        };
        let mut lowest: Option<String> = None;
        for of in entries {
            let mut targets = self.targets.iter();
            let target = targets.find(|target| target.data.subdir.to_string() == of.platform);
            let packages = target.and_then(|target| solved.get(target.data.name.as_str()));
            let version = packages.and_then(|packages| match first.ecosystem {
                Ecosystem::Conda => {
                    let mut records = packages.conda.iter().map(|record| &record.package_record);
                    let package = records.find(|package| is_of(&package.name))?;
                    Some(package.version.to_string())
                }
                Ecosystem::Pypi => {
                    let mut wheels = packages.pypi.iter();
                    let wheel = wheels.find(|wheel| wheel.name().as_ref() == first.name)?;
                    Some(wheel.version_string())
                }
            });
            let Some(version) = version.filter(|version| of.has_newer(version)) else {
                return Ok(None);
            };
            if lowest
                .as_deref()
                .is_none_or(|lowest| first.compare(&version, lowest).is_lt())
            {
                lowest = Some(version);
            }
        }
        Ok(lowest.map(|lowest| (request, lowest)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_at_the_end_is_no_prerelease() {
        for version in [
            "2.6.0rc1",
            "1.0b2",
            "3.0.0.dev4",
            "1.0a1",
            "2.0beta",
            "1.1.3rc",
            "12.0_beta",
            "3.16.0.dev",
        ] {
            assert!(is_prerelease(version), "{version}");
        }
        for version in ["2.6.0", "2.7.11b", "9e", "1.1.1w", "2023.03.0", "1.0.post1"] {
            assert!(!is_prerelease(version), "{version}");
        }
    }
}
