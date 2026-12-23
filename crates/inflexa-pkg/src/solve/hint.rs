use std::collections::BTreeMap;

use rattler_conda_types::MatchSpec;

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

/// A hint is never false, because `solve` ran it: each hint names a request and a section, and
/// comes only from a solve with that request in that section. A trial that fails for any reason
/// gives no hint, and the conflict stays.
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
            (Ecosystem::Conda, [request]) => self.tools_hint(conda_spec(request)?).await,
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
                            self.env("<name>", &[spec], &[], &mut Vec::new(), &mut Vec::new())
                                .await
                        }
                        Ecosystem::Pypi => {
                            let req = pypi_req(request)?.clone();
                            self.env("<name>", &[], &[req], &mut Vec::new(), &mut Vec::new())
                                .await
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
        let requested = with_request(&self.manifest.tools_conda, &Requirement::conda(spec))?;
        let solved = self
            .tools(&requested, &mut Vec::new(), &mut Vec::new())
            .await
            .ok()?;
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

    /// The hint for a PyPI request whose package the base has from conda.
    async fn conda_section_hint(
        &self,
        env_name: &str,
        req: &pep508_rs::Requirement,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> Option<String> {
        let gives_package = |record: &rattler_conda_types::RepoDataRecord| {
            pypi_names(record)
                .iter()
                .any(|name| name.as_ref() == req.name.as_ref())
        };
        let provider = self.targets.iter().find_map(|target| {
            let (base, _) =
                extract_env_records(self.base_lock, "default", target.data.subdir).ok()?;
            base.into_iter().find(gives_package)
        })?;
        let name = &provider.package_record.name;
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
        let solved = self
            .env(
                env_name,
                &with_spec,
                &without_req,
                &mut Vec::new(),
                &mut Vec::new(),
            )
            .await
            .ok()?;
        let is_given = solved.values().all(|packages| {
            packages
                .conda
                .iter()
                .any(|record| record.package_record.name == *name && gives_package(record))
        });
        is_given.then(|| {
            format!(
                "the conda package `{}` gives `{}`: request `{}` in `{}`, not from PyPI",
                name.as_source(),
                req.name,
                request.text(),
                section(env_name, Ecosystem::Conda)
            )
        })
    }
}
