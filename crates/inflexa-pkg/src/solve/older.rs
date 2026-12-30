use std::collections::BTreeMap;
use std::str::FromStr;

use rattler_conda_types::{PackageName, ParseStrictness, VersionSpec, VersionWithSource};

use crate::project::{RequestPlace, Section};
use crate::solve::ProjectSolver;
use crate::solve::result::{Older, Requirement};

impl Older {
    pub(super) fn place(&self) -> RequestPlace {
        RequestPlace {
            environment: self.environment.clone(),
            section: Section::of_conda(&self.environment),
            name: self.name.clone(),
        }
    }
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

impl ProjectSolver<'_> {
    /// Gives the entries of the first `limit` requests their request for a newer version. A project has
    /// one request for all platforms, thus one search is for all entries of it.
    pub(super) async fn search_newer(&self, older: &mut [Older], limit: usize) {
        let mut found: BTreeMap<RequestPlace, Option<Requirement>> = BTreeMap::new();
        for of in older.iter() {
            let place = of.place();
            if found.len() < limit && !found.contains_key(&place) {
                let entries = older.iter().filter(|of| of.place() == place);
                let request = self.request_for_newer(&entries.collect::<Vec<_>>()).await;
                found.insert(place, request);
            }
        }
        for of in older {
            of.request = found.get(&of.place()).cloned().flatten();
        }
    }

    /// The request that gives a newer version than each one of `entries`, which are one request on its
    /// platforms. A solve of the environment proved it.
    async fn request_for_newer(&self, entries: &[&Older]) -> Option<Requirement> {
        let from = entries.iter().map(|of| &of.version);
        let from = from.max_by_key(|of| parsed(of))?;
        let to = entries.iter().map(|of| &of.newest);
        let to = to.max_by_key(|of| parsed(of))?;
        let (_, version) = self.newer(entries, &format!(">{from},<={to}")).await?;
        // Without the limit, a pre-release after the newest version can come.
        for spec in [format!(">={version}"), format!(">={version},<={to}")] {
            if let Some((request, _)) = self.newer(entries, &spec).await {
                return Some(request);
            }
        }
        None
    }

    /// The request of `entries` with the versions `spec`, and the lowest version that its solve gives.
    /// None when one of `entries` gets no newer version.
    async fn newer(&self, entries: &[&Older], spec: &str) -> Option<(Requirement, String)> {
        let first = entries.first()?;
        let environment = first.environment.as_str();
        let (conda, pypi) = match environment {
            "default" => (
                &self.manifest.default_conda,
                &self.manifest.default_pypi[..],
            ),
            "tools" => (&self.manifest.tools_conda, &[][..]),
            name => {
                let env = self.manifest.envs.get(name)?;
                (&env.conda, &env.pypi[..])
            }
        };
        let is_of = |name: &PackageName| name.as_normalized() == first.name;
        let version = VersionSpec::from_str(spec, ParseStrictness::Strict).ok()?;
        let mut requested = conda.clone();
        let request = requested
            .iter_mut()
            .find(|spec| spec.name.as_exact().is_some_and(is_of))?;
        request.version = Some(version);
        let request = Requirement::conda(request);
        let solved = match environment {
            "tools" => {
                let r = self.r_of_tools.as_ref()?;
                self.tools(r, &requested, false, None).await.ok()?
            }
            _ => self.trial(environment, &requested, pypi, false).await?,
        };
        let mut lowest: Option<&VersionWithSource> = None;
        for of in entries {
            let platform = self.targets.iter().find(|target| {
                let subdir = target.data.subdir.to_string();
                subdir == of.platform
            })?;
            let packages = solved.get(platform.data.name.as_str())?;
            let mut records = packages.conda.iter().map(|record| &record.package_record);
            let version = &records.find(|package| is_of(&package.name))?.version;
            if !is_newer(version, &parsed(&of.version)?) {
                return None;
            }
            lowest = Some(lowest.map_or(version, |lowest| lowest.min(version)));
        }
        Some((request, lowest?.to_string()))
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
