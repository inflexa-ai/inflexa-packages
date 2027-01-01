use std::collections::BTreeMap;
use std::str::FromStr;

use pep508_rs::VersionOrUrl;
use rattler_conda_types::{MatchSpec, PackageName, RepoDataRecord};

use crate::config::is_forbidden_tools_r_package;
use crate::error::PkgError;
use crate::lockfile::extract_env_records;
use crate::project::{RequestPlace, Section, conda_limits, parse_conda_specs};
use crate::solve::gives_way::in_pep440;
use crate::solve::pypi::{depends_on_python, pypi_names, versioned_pypi_names};
use crate::solve::result::{Ecosystem, Requirement, RequirementSource, SolveConflict, section};
use crate::solve::{ProjectSolver, r_of};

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

fn without<T: Clone + PartialEq>(section: &[T], request: &T) -> Vec<T> {
    let others = section.iter().filter(|other| *other != request);
    others.cloned().collect()
}

pub(crate) fn conda_request_hint(gives: &str, request: &str, environment: &str) -> String {
    format!(
        "{gives}: request `{request}` in `{}`, not from PyPI",
        section(environment, Ecosystem::Conda)
    )
}

pub(crate) fn gives_package(record: &RepoDataRecord, pypi: &str) -> bool {
    pypi_names(record).iter().any(|name| name.as_ref() == pypi)
}

/// What a request for conda is an answer to.
#[derive(Clone, Copy)]
pub(super) enum HintFor {
    /// A conflict. The caller tries the same name itself when the request `is_for_conda`. A request for a
    /// package of the base can drop another one.
    Conflict { is_for_conda: bool },
    /// An old version. The hint names the version that conda gives, and the request drops no package.
    Older,
}

/// `solve` ran each hint: it names a request and a section, and comes only from a solve with that
/// request in that section. An install has more rules than a solve, and one of them can still stop it.
/// A trial that fails for any reason gives no hint, and the conflict stays. A trial explains no move, no
/// drop, and no conflict, because only its packages and its outcome count.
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
                    None => self.tools_hint(env_name, spec, conda, pypi).await,
                }
            }
            (Ecosystem::Pypi, [request]) => {
                let of = HintFor::Conflict {
                    is_for_conda: conflict.absent_with_python.is_some(),
                };
                let req = pypi_req(request)?;
                self.conda_section_hint(env_name, req, conda, pypi, of)
                    .await
            }
            (ecosystem, _) => {
                // A request that the project already has needs a removal too.
                let is_old = |request: &Requirement| {
                    self.installed.requests.contains(&RequestPlace {
                        environment: env_name.to_string(),
                        section: match ecosystem {
                            Ecosystem::Conda => Section::of_conda(env_name),
                            Ecosystem::Pypi => Section::Pypi,
                        },
                        name: request.name.clone(),
                    })
                };
                chain.sort_by_key(|request| (is_old(request), !request.exact_pin));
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

    async fn tools_hint(
        &self,
        env_name: &str,
        spec: &MatchSpec,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
    ) -> Option<String> {
        // `tools` refuses each solution that has it.
        if is_forbidden_tools_r_package(spec.name.as_exact()?.as_normalized()) {
            return None;
        }
        let requested = with_request(&self.manifest.tools_conda, &Requirement::conda(spec))?;
        let r = if env_name == "default" {
            let without_spec = without(conda, spec);
            let default = self.env(env_name, &without_spec, pypi, true, None).await;
            r_of(&default.ok()?)
        } else {
            self.r_of_tools.clone()?
        };
        let solved = self.tools(&r, &requested, true, None).await.ok()?;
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
        let solved = self
            .trial(env_name, &without(conda, spec), &with_wheel, false)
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
    pub(super) async fn conda_section_hint(
        &self,
        env_name: &str,
        req: &pep508_rs::Requirement,
        conda: &[MatchSpec],
        pypi: &[pep508_rs::Requirement],
        of: HintFor,
    ) -> Option<String> {
        let provider = self.targets.iter().find_map(|target| {
            let (base, _) =
                extract_env_records(self.base_lock, "default", target.data.subdir).ok()?;
            base.into_iter()
                .find(|record| gives_package(record, req.name.as_ref()))
        });
        let is_in_base = provider.is_some();
        let name = match provider {
            Some(record) => record.package_record.name,
            None => PackageName::from_str(req.name.as_ref()).ok()?,
        };
        // Conda has no extras.
        let is_same_name = name.as_normalized() == req.name.as_ref();
        if !req.extras.is_empty()
            || is_same_name && matches!(of, HintFor::Conflict { is_for_conda: true })
        {
            return None;
        }
        let of_pypi = Requirement::pypi(req);
        let request = Requirement {
            name: name.as_normalized().to_string(),
            specifier: conda_limits(&of_pypi.specifier),
            ..of_pypi
        };
        let with_spec = with_request(conda, &request)?;
        // The search for the packages to drop takes minutes, and a request that drops a part of the
        // catalog is no way out for a package that the base does not have.
        let can_drop = is_in_base && matches!(of, HintFor::Conflict { .. });
        let solved = self
            .trial(env_name, &with_spec, &without(pypi, req), can_drop)
            .await
            .ok()?;
        let gives = |record: &RepoDataRecord| match of {
            HintFor::Conflict { .. } => gives_package(record, req.name.as_ref()),
            // The version of the archive must be the one of the Python package.
            HintFor::Older => versioned_pypi_names(record)
                .iter()
                .any(|name| name.as_ref() == req.name.as_ref()),
        };
        let given = solved.values().map(|packages| {
            let mut records = packages.conda.iter();
            let record = records.find(|of| of.package_record.name == name && gives(of))?;
            Some(&record.package_record.version)
        });
        let given: Vec<_> = given.collect::<Option<_>>()?;
        let version = match of {
            HintFor::Conflict { .. } => String::new(),
            HintFor::Older => format!(" {}", given.into_iter().min()?),
        };
        // An equal name does not prove an equal project, thus the text does not say that it gives `req`.
        let gives = if is_in_base {
            format!(
                "the conda package `{}`{version} gives `{}`",
                name.as_source(),
                req.name
            )
        } else {
            format!("conda has a Python package `{}`{version}", name.as_source())
        };
        Some(conda_request_hint(&gives, &request.text(), env_name))
    }
}
