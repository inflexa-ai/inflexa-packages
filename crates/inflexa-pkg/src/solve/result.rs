use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use rattler_conda_types::version_spec::{EqualityOperator, LogicalOperator};
use rattler_conda_types::{MatchSpec, Subdir, Version, VersionSpec};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

use crate::error::{PkgError, redact_url_userinfo};
use crate::output::{ErrorReport, Report, serialize_redacted, variant_name};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum Ecosystem {
    Conda,
    Pypi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Solver {
    Resolvo,
    Pubgrub,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Suggestion {
    RelaxPin,
    ReplaceOrRemove,
    NamedEnvironment,
}

/// A suggestion for a base package that a solve moved. It is a type of its own, so that the
/// schema of `conflict.suggestion` does not list it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MoveSuggestion {
    PinBase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RequirementSource {
    #[serde(rename = "project")]
    Project,
    #[serde(rename = "base.lock")]
    BaseLock,
}

/// A direct requirement of the root of a solve, as the solver saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Requirement {
    pub name: String,
    pub specifier: String,
    pub source: RequirementSource,
    #[serde(skip)]
    pub(super) exact_pin: bool,
}

impl Requirement {
    pub(crate) fn conda(spec: &MatchSpec) -> Self {
        let name = spec.name.to_string();
        let exact_pin = spec.version.as_ref().is_some_and(pins_exact_version);
        Self {
            specifier: specifier_after_name(&spec.to_string(), &name),
            name,
            source: RequirementSource::Project,
            exact_pin,
        }
    }

    pub(crate) fn pypi(req: &pep508_rs::Requirement) -> Self {
        let name = req.name.to_string();
        let exact_pin = match &req.version_or_url {
            Some(pep508_rs::VersionOrUrl::VersionSpecifier(specifiers)) => {
                specifiers.iter().any(|specifier| {
                    matches!(
                        specifier.operator(),
                        pep440_rs::Operator::Equal | pep440_rs::Operator::ExactEqual
                    )
                })
            }
            Some(pep508_rs::VersionOrUrl::Url(_)) | None => false,
        };
        Self {
            specifier: specifier_after_name(&req.to_string(), &name),
            name,
            source: RequirementSource::Project,
            exact_pin,
        }
    }

    /// An unused catalog package, which the solve requires by name only.
    pub(crate) fn base_lock(name: &str) -> Self {
        Self {
            name: name.to_string(),
            specifier: "*".to_string(),
            source: RequirementSource::BaseLock,
            exact_pin: false,
        }
    }

    /// A catalog package pinned to its base version, as pass 1 of a solve requires it.
    pub(crate) fn base_pin(name: &str, version: &str) -> Self {
        Self {
            name: name.to_string(),
            specifier: format!("=={version}"),
            source: RequirementSource::BaseLock,
            exact_pin: true,
        }
    }

    pub(crate) fn text(&self) -> String {
        if self.specifier == "*" {
            self.name.clone()
        } else {
            format!("{} {}", self.name, self.specifier)
        }
    }
}

/// A conda pin is one clause `==<version>` of an AND group, or an OR group whose branches each
/// pin, as a PEP 440 pin is one clause `==` or `===` (decision 4).
fn pins_exact_version(spec: &VersionSpec) -> bool {
    match spec {
        VersionSpec::Exact(EqualityOperator::Equals, _) => true,
        VersionSpec::Group(LogicalOperator::And, specs) => specs.iter().any(pins_exact_version),
        VersionSpec::Group(LogicalOperator::Or, specs) => specs.iter().all(pins_exact_version),
        VersionSpec::None
        | VersionSpec::Any
        | VersionSpec::Range(..)
        | VersionSpec::StrictRange(..)
        | VersionSpec::Exact(..) => false,
    }
}

fn specifier_after_name(display: &str, name: &str) -> String {
    let rest = display.strip_prefix(name).unwrap_or(display).trim();
    if rest.is_empty() {
        "*".to_string()
    } else {
        rest.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ConflictRoot {
    pub environment: String,
    pub platform: String,
    pub ecosystem: Ecosystem,
    pub requested: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SolveConflict {
    pub root: ConflictRoot,
    solver: Solver,
    pub chain: Vec<Requirement>,
    #[serde(serialize_with = "serialize_redacted")]
    pub reason: String,
    #[schemars(required, schema_with = "nullable::<Suggestion>")]
    suggestion: Option<Suggestion>,
    #[schemars(required, schema_with = "nullable::<String>")]
    pub(crate) hint: Option<String>,
    /// The request gives a Python package, thus `tools` is not a way out.
    #[serde(skip)]
    pub(crate) is_library: bool,
    /// The PyPI name of the one conda request of a conflict that keeps the R packages of the base.
    #[serde(skip)]
    pub(crate) wheel: Option<pep508_rs::PackageName>,
    /// The Python for which PyPI has no solution for the one request of the chain, also when each
    /// package of the base that excludes it is gone.
    #[serde(skip)]
    pub(crate) absent_with_python: Option<String>,
    /// The packages that the failed solve names.
    #[serde(skip)]
    pub(crate) named: BTreeSet<String>,
}

// `schemars` drops `null` from a required `Option`, but a field of this schema is always present
// and can be null.
pub(crate) fn nullable<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    let schema = generator.subschema_for::<T>();
    json_schema!({ "anyOf": [schema, { "type": "null" }] })
}

/// The section of `project.toml` that holds the requests of an environment.
pub(crate) fn section(environment: &str, ecosystem: Ecosystem) -> String {
    let table = match ecosystem {
        Ecosystem::Conda => "dependencies",
        Ecosystem::Pypi => "pypi-dependencies",
    };
    if environment == "default" {
        format!("[{table}]")
    } else if environment.contains('.') {
        format!("[envs.\"{environment}\".{table}]")
    } else {
        format!("[envs.{environment}.{table}]")
    }
}

impl SolveConflict {
    pub fn new(root: ConflictRoot, chain: Vec<Requirement>, reason: String) -> Self {
        let solver = match root.ecosystem {
            Ecosystem::Conda => Solver::Resolvo,
            Ecosystem::Pypi => Solver::Pubgrub,
        };
        let of_project = || {
            let requirements = chain.iter();
            requirements.filter(|req| req.source == RequirementSource::Project)
        };
        let suggestion = if of_project().any(|req| req.exact_pin) {
            Some(Suggestion::RelaxPin)
        } else if of_project().count() == 1 {
            Some(Suggestion::ReplaceOrRemove)
        } else if chain.len() >= 2 {
            Some(Suggestion::NamedEnvironment)
        } else {
            None
        };
        Self {
            root,
            solver,
            chain,
            reason,
            suggestion,
            hint: None,
            is_library: false,
            wheel: None,
            absent_with_python: None,
            named: BTreeSet::new(),
        }
    }

    /// For a conflict that the newest version of the request has too.
    pub(crate) fn without_relax_pin(mut self) -> Self {
        self.suggestion = self.suggestion.map(|_| Suggestion::ReplaceOrRemove);
        self
    }

    pub(crate) fn with_hint(mut self, hint: Option<String>) -> Self {
        self.hint = hint.map(|hint| redact_url_userinfo(&hint).into_owned());
        self
    }
}

/// One unused catalog package that Tier 2 dropped from the root of a solve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Dropped {
    pub name: String,
    pub version: String,
    pub ecosystem: Ecosystem,
    pub environment: String,
    pub platform: String,
    #[serde(serialize_with = "serialize_redacted")]
    pub reason: String,
    pub needed_by: Vec<Requirement>,
}

impl Dropped {
    pub(crate) fn key(&self) -> (String, Ecosystem, String) {
        (self.environment.clone(), self.ecosystem, self.name.clone())
    }
}

/// One base package whose solved version differs from its base version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Moved {
    pub name: String,
    pub from: String,
    pub to: String,
    /// The source of `from`, where the package has the name `name`.
    pub ecosystem: Ecosystem,
    /// The source of `to`.
    pub to_ecosystem: Ecosystem,
    /// The name of the package in `to_ecosystem`.
    pub to_package: String,
    pub environment: String,
    pub platform: String,
    #[serde(serialize_with = "serialize_redacted")]
    pub reason: String,
    pub needed_by: Vec<Requirement>,
    #[serde(flatten)]
    pub advice: MoveAdvice,
    /// Set when `to` has a lower major version than `from`.
    #[schemars(required, schema_with = "nullable::<String>")]
    warning: Option<String>,
}

/// A package of a source, in one version.
pub(crate) struct PackageVersion {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub version: String,
}

impl Moved {
    pub(crate) fn new(
        from: PackageVersion,
        to: PackageVersion,
        environment: &str,
        platform: Subdir,
        reason: String,
        needed_by: Vec<Requirement>,
        advice: MoveAdvice,
    ) -> Self {
        let is_lower = major(&to.version)
            .zip(major(&from.version))
            .is_some_and(|(to, from)| to < from);
        let warning = is_lower.then(|| {
            format!(
                "`{}` goes to a lower major version in `{environment}` ({platform}): {} -> {}",
                from.name, from.version, to.version
            )
        });
        Self {
            name: from.name,
            from: from.version,
            to: to.version,
            ecosystem: from.ecosystem,
            to_ecosystem: to.ecosystem,
            to_package: to.name,
            environment: environment.to_string(),
            platform: platform.to_string(),
            reason,
            needed_by,
            advice,
            warning,
        }
    }

    pub(crate) fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }
}

/// The epoch and the first number of a version.
fn major(version: &str) -> Option<(u64, u64)> {
    let version = Version::from_str(version).ok()?;
    let first = version.segments().next()?;
    let number = first.components().next()?.as_number()?;
    Some((version.epoch(), number))
}

impl fmt::Display for Moved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "moved {} base package `{}` in `{}` ({}): {} -> {}",
            variant_name(&self.ecosystem),
            self.name,
            self.environment,
            self.platform,
            self.from,
            self.to,
        )?;
        if (self.ecosystem, &self.name) != (self.to_ecosystem, &self.to_package) {
            let source = variant_name(&self.to_ecosystem);
            write!(f, " of {source} `{}`", self.to_package)?;
        }
        if self.needed_by.is_empty() {
            f.write_str(", the base version does not solve alone")?;
        } else {
            let needed_by: Vec<String> = self.needed_by.iter().map(Requirement::text).collect();
            write!(f, ", needed by {}", needed_by.join(", "))?;
        }
        if let Some(pin) = &self.advice.pin {
            write!(
                f,
                "; pin `{}` keeps `{}` at {}",
                pin.text(),
                self.name,
                self.from
            )?;
        }
        Ok(())
    }
}

/// The suggestion of a move and its pin. `MoveAdvice::new` is the only constructor, thus
/// `suggestion` is `pin-base` exactly when `pin` is not null.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct MoveAdvice {
    #[schemars(required, schema_with = "nullable::<MoveSuggestion>")]
    suggestion: Option<MoveSuggestion>,
    /// The one project requirement of `needed_by`, with the newest version that the search found and
    /// that keeps the base version of the package. A newer version can exist: for a
    /// PyPI package, the search skips each post-release and each local version (`+label`) of a
    /// version that it found.
    #[schemars(required, schema_with = "nullable::<Requirement>")]
    pin: Option<Requirement>,
}

impl MoveAdvice {
    pub(crate) fn new(pin: Option<Requirement>) -> Self {
        Self {
            suggestion: pin.as_ref().map(|_| MoveSuggestion::PinBase),
            pin,
        }
    }
}

/// A request without a version whose package is older than the newest one of its channel, or of its
/// index for a request in `ecosystem` `pypi`. With `because`, a package that nobody requested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Older {
    pub name: String,
    pub version: String,
    /// The newest version of the channel or of the index, also when it has no wheel.
    pub newest: String,
    /// The one of the request.
    pub ecosystem: Ecosystem,
    pub environment: String,
    pub platform: String,
    /// A request that gives a newer version and drops no package of the base. It is proved alone, thus
    /// two of them can exclude each other. Null when `solve` found none, when 10 requests before this
    /// one had a search, or when the install has an R package.
    #[schemars(required, schema_with = "nullable::<Requirement>")]
    pub request: Option<Requirement>,
    /// A search for `request` ran. Without a `request`, it found no newer version that fits, which is no
    /// proof that there is none.
    pub searched: bool,
    /// When the search in PyPI found none: a request for conda that gives a newer one.
    #[schemars(required, schema_with = "nullable::<String>")]
    pub hint: Option<String>,
    /// Null for a request. Else no request names the package, and `newest` is its version in the solution
    /// that replaces these wheels of the environment.
    #[schemars(required, schema_with = "nullable::<Vec<KeptWheel>>")]
    pub because: Option<Vec<KeptWheel>>,
}

/// A Python package of PyPI that the environment had before the solve, and that stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeptWheel {
    pub name: String,
    pub version: String,
}

impl fmt::Display for Older {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(because) = &self.because {
            let wheels: Vec<String> = because
                .iter()
                .map(|of| format!("`{}` {}", of.name, of.version))
                .collect();
            return write!(
                f,
                "`{}` in `{}` ({}) has the version {} and not {}, because the environment keeps {}.",
                self.name,
                self.environment,
                self.platform,
                self.version,
                self.newest,
                wheels.join(", ")
            );
        }
        let source = match self.ecosystem {
            Ecosystem::Conda => "the channel",
            Ecosystem::Pypi => "PyPI",
        };
        write!(
            f,
            "`{}` in `{}` ({}) has the version {}, and {source} has {}.",
            self.name, self.environment, self.platform, self.version, self.newest
        )?;
        match &self.request {
            Some(request) => write!(f, " Request `{}` for a newer one.", request.text()),
            None if self.searched => {
                f.write_str(" The solve found no newer version that fits.")?;
                self.hint
                    .iter()
                    .try_for_each(|hint| write!(f, " Hint: {hint}."))
            }
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct SolveSummary {
    pub lock: String,
    pub platforms: Vec<String>,
    pub envs: BTreeMap<String, String>,
    pub dropped: Vec<Dropped>,
    pub moved: Vec<Moved>,
    pub older: Vec<Older>,
}

impl Report for SolveSummary {
    fn format_report(&self) -> String {
        let mut out = String::new();
        for older in &self.older {
            out.push_str(&format!("{older}\n"));
        }
        for group in self.dropped.chunk_by(|a, b| {
            a.environment == b.environment && a.platform == b.platform && a.ecosystem == b.ecosystem
        }) {
            let first = &group[0];
            let names: Vec<&str> = group.iter().map(|dropped| dropped.name.as_str()).collect();
            out.push_str(&format!(
                "tier 2: dropped unused {} catalog package(s) from `{}` ({}): {}\n",
                variant_name(&first.ecosystem),
                first.environment,
                first.platform,
                names.join(", ")
            ));
        }
        for moved in &self.moved {
            out.push_str(&format!("{moved}\n"));
        }
        out.push_str(&format!("solved lockfile: {}\n", self.lock));
        for (name, path) in &self.envs {
            out.push_str(&format!("solved named env `{name}`: {path}\n"));
        }
        out
    }

    fn warnings(&self) -> Vec<&str> {
        self.moved.iter().filter_map(Moved::warning).collect()
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "outcome", rename_all = "kebab-case")]
pub enum SolveResult {
    Solved(SolveSummary),
    Conflict {
        conflict: SolveConflict,
        #[serde(skip_serializing_if = "Option::is_none")]
        stale_lock: Option<String>,
    },
    Error {
        error: ErrorReport,
    },
}

impl SolveResult {
    /// `stale_lock` is the `--output` path when a file exists there: a conflict writes nothing.
    pub fn from_run(run: Result<SolveSummary, PkgError>, stale_lock: Option<String>) -> Self {
        match run {
            Ok(summary) => Self::Solved(summary),
            Err(PkgError::Conflict(conflict)) => Self::Conflict {
                conflict: *conflict,
                stale_lock,
            },
            Err(err) => Self::Error {
                error: ErrorReport::from(&err),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use rattler_conda_types::{MatchSpec, ParseStrictness};

    use super::*;

    fn conda(raw: &str) -> Requirement {
        Requirement::conda(&MatchSpec::from_str(raw, ParseStrictness::Lenient).expect("spec"))
    }

    fn pypi(raw: &str) -> Requirement {
        Requirement::pypi(&pep508_rs::Requirement::from_str(raw).expect("requirement"))
    }

    fn package(version: &str) -> PackageVersion {
        PackageVersion {
            ecosystem: Ecosystem::Pypi,
            name: "anndata".to_string(),
            version: version.to_string(),
        }
    }

    fn root() -> ConflictRoot {
        ConflictRoot {
            environment: "default".to_string(),
            platform: "linux-64".to_string(),
            ecosystem: Ecosystem::Pypi,
            requested: Vec::new(),
        }
    }

    #[test]
    fn requirement_splits_name_and_specifier() {
        let numpy = pypi("numpy>=2.3");
        assert_eq!(
            (numpy.name.as_str(), numpy.specifier.as_str()),
            ("numpy", ">=2.3")
        );
        let any = pypi("polars");
        assert_eq!(any.specifier, "*");
        let core = conda("core >=2.0");
        assert_eq!(
            (core.name.as_str(), core.specifier.as_str()),
            ("core", ">=2.0")
        );
        assert_eq!(conda("core").specifier, "*");
        let base = Requirement::base_lock("legacy-pkg");
        assert_eq!(
            (base.specifier.as_str(), base.source),
            ("*", RequirementSource::BaseLock)
        );
    }

    #[test]
    fn exact_pins_are_detected() {
        assert!(pypi("numpy==2.1.0").exact_pin);
        assert!(pypi("numpy===2.1.0").exact_pin);
        assert!(!pypi("numpy==2.1.*").exact_pin);
        assert!(!pypi("numpy>=2.1,<3").exact_pin);
        assert!(conda("numpy ==2.1.0").exact_pin);
        assert!(conda("numpy >=2.0,==2.1.0").exact_pin);
        assert!(!conda("numpy ==2.1.0|>=3").exact_pin);
        assert!(conda("numpy ==2.1.0|==2.2.0").exact_pin);
        assert!(!conda("numpy 2.1.*").exact_pin);
        assert!(!conda("numpy >=2.1").exact_pin);
        assert!(!Requirement::base_lock("numpy").exact_pin);
        assert!(Requirement::base_pin("numpy", "2.1.0").exact_pin);
    }

    #[test]
    fn a_move_gives_its_pin_and_one_text_line() {
        let moved = |pin| {
            Moved::new(
                package("0.13.2"),
                package("0.12.2"),
                "default",
                Subdir::Linux64,
                String::new(),
                vec![pypi("mdvtools==1.4.0")],
                MoveAdvice::new(pin),
            )
        };
        let with_pin = serde_json::to_value(moved(Some(pypi("mdvtools==1.2.4")))).expect("json");
        assert_eq!(with_pin["suggestion"], "pin-base");
        assert_eq!(with_pin["pin"]["specifier"], "==1.2.4");
        let without = serde_json::to_value(moved(None)).expect("json");
        assert!(
            without["suggestion"].is_null() && without["pin"].is_null(),
            "{without}"
        );

        let alone = Moved {
            needed_by: Vec::new(),
            ..moved(None)
        };
        let summary = SolveSummary {
            lock: "project.lock".to_string(),
            moved: vec![moved(Some(pypi("mdvtools==1.2.4"))), alone],
            ..SolveSummary::default()
        };
        assert_eq!(
            summary.format_report(),
            "moved pypi base package `anndata` in `default` (linux-64): 0.13.2 -> 0.12.2, needed by mdvtools ==1.4.0; pin `mdvtools ==1.2.4` keeps `anndata` at 0.13.2\n\
             moved pypi base package `anndata` in `default` (linux-64): 0.13.2 -> 0.12.2, the base version does not solve alone\n\
             solved lockfile: project.lock\n"
        );
    }

    #[test]
    fn a_lower_major_version_has_a_warning() {
        for (from, to, warns) in [
            ("2026.9.0", "2022.11.0", true),
            ("2.0", "1.9", true),
            ("1!1.0", "2.0", true),
            ("1.0", "1!0.9", false),
            ("1.43.117", "1.27.59", false),
            ("0.13.2", "0.12.2", false),
            ("2.15.0+cpu", "2.15.0", false),
            ("1.0", "2.0", false),
        ] {
            let moved = Moved::new(
                package(from),
                package(to),
                "default",
                Subdir::Linux64,
                String::new(),
                Vec::new(),
                MoveAdvice::new(None),
            );
            assert_eq!(moved.warning().is_some(), warns, "{from} -> {to}");
        }
    }

    #[test]
    fn suggestion_follows_the_chain() {
        let pin = SolveConflict::new(
            root(),
            vec![pypi("numpy==2.1.0"), pypi("polars")],
            String::new(),
        );
        assert_eq!(pin.suggestion, Some(Suggestion::RelaxPin));
        let ranges = SolveConflict::new(
            root(),
            vec![pypi("legacy-pkg>=1"), pypi("numpy>=2.3")],
            String::new(),
        );
        assert_eq!(ranges.suggestion, Some(Suggestion::NamedEnvironment));
        let against_base = SolveConflict::new(
            root(),
            vec![pypi("numpy>=2.3"), Requirement::base_lock("legacy-pkg")],
            String::new(),
        );
        assert_eq!(against_base.suggestion, Some(Suggestion::ReplaceOrRemove));
        let pinned_against_base = SolveConflict::new(
            root(),
            vec![pypi("numpy==2.3.0"), Requirement::base_lock("legacy-pkg")],
            String::new(),
        );
        assert_eq!(pinned_against_base.suggestion, Some(Suggestion::RelaxPin));
        let single = SolveConflict::new(root(), vec![pypi("numpy>=99")], String::new());
        assert_eq!(single.suggestion, Some(Suggestion::ReplaceOrRemove));
        let empty = SolveConflict::new(root(), Vec::new(), String::new());
        assert_eq!(empty.suggestion, None);
        assert_eq!(empty.solver, Solver::Pubgrub);
    }
}
