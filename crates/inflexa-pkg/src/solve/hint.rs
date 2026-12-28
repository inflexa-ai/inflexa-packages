use std::collections::BTreeMap;
use std::str::FromStr;

use pep508_rs::VersionOrUrl;
use rattler_conda_types::{MatchSpec, PackageName, RepoDataRecord, VersionWithSource};

use crate::config::is_forbidden_tools_r_package;
use crate::error::PkgError;
use crate::lockfile::extract_env_records;
use crate::project::parse_conda_specs;
use crate::solve::ProjectSolver;
use crate::solve::gives_way::in_pep440;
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
        match conflict.defective.as_slice() {
            [] => {}
            [(name, version)] => {
                return self
                    .version_hint(env_name, name, version, conda, pypi)
                    .await;
            }
            // One request changes one package.
            [_, _, ..] => return None,
        }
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
                    None => {
                        let hint = self.tools_hint(spec).await?;
                        self.solves_without(conflict, env_name, request, conda, pypi)
                            .await
                            .then_some(hint)
                    }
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
                    if trial.is_ok()
                        && self
                            .solves_without(conflict, env_name, request, conda, pypi)
                            .await
                    {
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

    /// Whether the environment solves without `request`, which a hint moves to another place. Only a
    /// defective build can stop it then.
    async fn solves_without(
        &self,
        conflict: &SolveConflict,
        env_name: &str,
        request: &Requirement,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> bool {
        if !conflict.has_defect_beside {
            return true;
        }
        let is_conda = conflict.root.ecosystem == Ecosystem::Conda;
        let conda = conda.iter();
        let conda = conda.filter(|spec| !is_conda || Requirement::conda(spec) != *request);
        let pypi = pypi.iter();
        let pypi = pypi.filter(|req| is_conda || Requirement::pypi(req) != *request);
        let (conda, pypi): (Vec<_>, Vec<_>) = (conda.cloned().collect(), pypi.cloned().collect());
        self.env(env_name, &conda, &pypi, true, None).await.is_ok()
    }

    /// The hint for a defective build whose correction cannot install: a request for another version of
    /// the package.
    async fn version_hint(
        &self,
        env_name: &str,
        name: &PackageName,
        version: &VersionWithSource,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> Option<String> {
        // Each environment starts from the base, one install changes one environment, and only the
        // environments before this one solved.
        let last = self.manifest.envs.keys().next_back();
        if last.map_or("default", String::as_str) != env_name {
            return None;
        }
        let other_names = conda
            .iter()
            .filter(|spec| spec.name.as_exact() != Some(name));
        let other_names: Vec<MatchSpec> = other_names.cloned().collect();
        let request = |specifier: String| Requirement {
            name: name.as_source().to_string(),
            specifier,
            source: RequirementSource::Project,
            exact_pin: false,
        };
        let requested = with_request(&other_names, &request(format!("!={version}")))?;
        let solved = self
            .env(env_name, &requested, pypi, false, None)
            .await
            .ok()?;
        let mut versions = solved.values().map(|packages| {
            let mut records = packages.conda.iter().map(|record| &record.package_record);
            let found = records.find(|package| package.name == *name);
            found.map(|package| &package.version)
        });
        let found = versions.next()??;
        // One request must solve on each platform.
        versions.all(|other| other == Some(found)).then(|| {
            format!(
                "another version of the defective package solves: request `{}` in `{}`",
                request(format!("=={found}")).text(),
                section(env_name, Ecosystem::Conda)
            )
        })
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
            Some(VersionOrUrl::VersionSpecifier(in_pep440(&specifier)?))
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
