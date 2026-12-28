use std::collections::BTreeMap;
use std::str::FromStr;

use pep440_rs::VersionSpecifiers;
use pep508_rs::VersionOrUrl;
use rattler_conda_types::{MatchSpec, PackageName, RepoDataRecord};

use crate::config::is_forbidden_tools_r_package;
use crate::error::PkgError;
use crate::lockfile::extract_env_records;
use crate::project::parse_conda_specs;
use crate::solve::ProjectSolver;
use crate::solve::pypi::{depends_on_python, pypi_names};
use crate::solve::result::{Ecosystem, Requirement, RequirementSource, SolveConflict, section};

/// Each trial is a complete solve, and the count of requests in a chain has no limit.
const MAX_ENVIRONMENT_TRIALS: usize = 4;

/// The requests of `section` with one more request, as the parser of `project.toml` gives them. A
/// trial must have the same input as the real run, because the order of the requests selects the
/// versions.
fn with_request(section: &[MatchSpec], request: &Requirement) -> Option<Vec<MatchSpec>> {
    let mut entries = BTreeMap::from([(request.name.clone(), request.specifier.clone())]);
    for spec in section {
        let name = spec.name.as_exact()?;
        if name.as_normalized() == request.name {
            return None;
        }
        entries.insert(
            name.as_source().to_string(),
            Requirement::conda(spec).specifier,
        );
    }
    let requests = parse_conda_specs(&entries, "dependencies", false).ok()?;
    section
        .iter()
        .all(|spec| requests.contains(spec))
        .then_some(requests)
}

/// Names the package of `conda` that holds the version of the one PyPI request of a conflict. `conda`
/// has the packages that this PyPI solve got.
pub(super) fn with_holder(
    err: PkgError,
    pypi: &[pep508_rs::Requirement],
    conda: &[RepoDataRecord],
) -> PkgError {
    let PkgError::Conflict(mut conflict) = err else {
        return err;
    };
    if let [request] = conflict.chain.as_slice()
        && let Some(req) = pypi.iter().find(|req| Requirement::pypi(req) == *request)
        && let Some(VersionOrUrl::VersionSpecifier(wanted)) = &req.version_or_url
        && let Some(record) = conda.iter().find(|record| gives_package(record, req))
        && let version = record.package_record.version.to_string()
        && version.parse().is_ok_and(|held| !wanted.contains(&held))
    {
        conflict.reason.push_str(&format!(
            "\nThe environment has the conda package `{}` {version}, and no wheel replaces a conda package.",
            record.package_record.name.as_source()
        ));
    }
    PkgError::Conflict(conflict)
}

fn gives_package(record: &RepoDataRecord, req: &pep508_rs::Requirement) -> bool {
    pypi_names(record)
        .iter()
        .any(|name| name.as_ref() == req.name.as_ref())
}

/// A hint is never false, because `solve` ran it: each hint names a request and a section, and
/// comes only from a solve with that request in that section. A trial that fails for any reason
/// gives no hint, and the conflict stays. A trial explains no move, no drop, and no conflict, because
/// only its packages and its outcome count.
impl ProjectSolver<'_> {
    /// Adds the hint to a conflict of the environment `env_name`, which is not `tools`.
    pub(super) async fn with_hint(
        &self,
        err: PkgError,
        env_name: &str,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> PkgError {
        let PkgError::Conflict(conflict) = err else {
            return err;
        };
        let hint = self.hint(&conflict, env_name, conda, pypi).await;
        PkgError::Conflict(Box::new(conflict.with_hint(hint)))
    }

    async fn hint(
        &self,
        conflict: &SolveConflict,
        env_name: &str,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> Option<String> {
        let mut chain: Vec<&Requirement> = conflict
            .chain
            .iter()
            .filter(|request| request.source == RequirementSource::Project)
            .collect();
        let conda_spec = |request: &Requirement| {
            conda
                .iter()
                .find(|spec| Requirement::conda(spec) == *request)
        };
        let pypi_req =
            |request: &Requirement| pypi.iter().find(|req| Requirement::pypi(req) == *request);
        match (conflict.root.ecosystem, chain.as_slice()) {
            (_, []) => None,
            (Ecosystem::Conda, [_]) if conflict.is_library => None,
            (Ecosystem::Conda, [request]) => {
                let spec = conda_spec(request)?;
                match &conflict.wheel {
                    Some(wheel) => {
                        self.pypi_section_hint(env_name, wheel, spec, conda, pypi)
                            .await
                    }
                    None => self.tools_hint(spec).await,
                }
            }
            (Ecosystem::Pypi, [request]) => {
                self.conda_section_hint(env_name, pypi_req(request)?, conda, pypi)
                    .await
            }
            (ecosystem, _) => {
                chain.sort_by_key(|request| !request.exact_pin);
                for request in chain.into_iter().take(MAX_ENVIRONMENT_TRIALS) {
                    let trial = match ecosystem {
                        Ecosystem::Conda => {
                            let spec = conda_spec(request)?.clone();
                            self.env("<name>", &[spec], &[], true, None).await
                        }
                        Ecosystem::Pypi => {
                            let req = pypi_req(request)?.clone();
                            self.env("<name>", &[], &[req], true, None).await
                        }
                    };
                    if trial.is_ok() {
                        return Some(format!(
                            "`{}` solves alone: request it in an environment of its own, `{}`",
                            request.text(),
                            section("<name>", ecosystem)
                        ));
                    }
                }
                None
            }
        }
    }

    async fn tools_hint(&self, spec: &MatchSpec) -> Option<String> {
        // `tools` refuses each solution that has it.
        if is_forbidden_tools_r_package(spec.name.as_exact()?.as_normalized()) {
            return None;
        }
        let requested = with_request(&self.manifest.tools_conda, &Requirement::conda(spec))?;
        let solved = self.tools(&requested, None).await.ok()?;
        // Python of `/opt/env` does not see a library of `/opt/tools`.
        let is_library = solved
            .values()
            .flat_map(|packages| &packages.conda)
            .any(|record| {
                spec.name.as_exact() == Some(&record.package_record.name)
                    && depends_on_python(record)
            });
        (!is_library).then(|| {
            format!(
                "`{}` solves in `tools`: request it in `[tools.dependencies]`",
                Requirement::conda(spec).text()
            )
        })
    }

    /// The hint for a conda request that needs the drop of R packages, when the wheel `name` does not
    /// need it.
    async fn pypi_section_hint(
        &self,
        env_name: &str,
        name: &pep508_rs::PackageName,
        spec: &MatchSpec,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> Option<String> {
        if pypi.iter().any(|req| req.name == *name) {
            return None;
        }
        let specifier = Requirement::conda(spec).specifier;
        let version_or_url = if specifier == "*" {
            None
        } else {
            // Conda writes `1.2.*` with no operator.
            let version = VersionSpecifiers::from_str(&specifier)
                .or_else(|_| VersionSpecifiers::from_str(&format!("=={specifier}")));
            Some(VersionOrUrl::VersionSpecifier(version.ok()?))
        };
        let request = pep508_rs::Requirement {
            name: name.clone(),
            extras: Vec::new(),
            version_or_url,
            marker: pep508_rs::MarkerTree::TRUE,
            origin: None,
        };
        let mut with_wheel = pypi.to_vec();
        // The order of the keys of `project.toml` can be another one. It can only select other versions, and
        // not decide if a solution that drops no package exists.
        let place = with_wheel.partition_point(|req| req.name < request.name);
        with_wheel.insert(place, request.clone());
        let without_spec: Vec<_> = conda
            .iter()
            .filter(|other| *other != spec)
            .cloned()
            .collect();
        let solved = self
            .env(env_name, &without_spec, &with_wheel, false, None)
            .await
            .ok()?;
        let is_given = solved
            .values()
            .all(|packages| packages.pypi.iter().any(|package| package.name() == name));
        is_given.then(|| {
            format!(
                "PyPI has a package `{name}`: request `{}` in `{}`, not from conda",
                Requirement::pypi(&request).text(),
                section(env_name, Ecosystem::Pypi)
            )
        })
    }

    /// The hint for a PyPI request that conda can satisfy: with the package of the base that gives
    /// it, else with the conda package of the same name.
    async fn conda_section_hint(
        &self,
        env_name: &str,
        req: &pep508_rs::Requirement,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> Option<String> {
        let provider = self.targets.iter().find_map(|target| {
            let (base, _) =
                extract_env_records(self.base_lock, "default", target.data.subdir).ok()?;
            base.into_iter().find(|record| gives_package(record, req))
        });
        let is_in_base = provider.is_some();
        let name = match provider {
            Some(record) => record.package_record.name,
            None => PackageName::from_str(req.name.as_ref()).ok()?,
        };
        // Conda has no extras.
        if !req.extras.is_empty() {
            return None;
        }
        let request = Requirement {
            name: name.as_normalized().to_string(),
            ..Requirement::pypi(req)
        };
        let with_spec = with_request(conda, &request)?;
        let without_req: Vec<_> = pypi.iter().filter(|other| *other != req).cloned().collect();
        // The search for the packages to drop takes minutes, and a request that drops a part of the
        // catalog is no way out for a package that the base does not have.
        let solved = self
            .env(env_name, &with_spec, &without_req, is_in_base, None)
            .await
            .ok()?;
        let is_given = solved.values().all(|packages| {
            packages
                .conda
                .iter()
                .any(|record| record.package_record.name == name && gives_package(record, req))
        });
        // An equal name does not prove an equal project, thus the text does not say that it gives `req`.
        let gives = if is_in_base {
            format!(
                "the conda package `{}` gives `{}`",
                name.as_source(),
                req.name
            )
        } else {
            format!("conda has a Python package `{}`", name.as_source())
        };
        is_given.then(|| {
            format!(
                "{gives}: request `{}` in `{}`, not from PyPI",
                request.text(),
                section(env_name, Ecosystem::Conda)
            )
        })
    }
}
