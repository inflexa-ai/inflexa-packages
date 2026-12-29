use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use rattler_conda_types::{MatchSpec, NamelessMatchSpec, PackageName, ParseStrictness, Subdir};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::{is_forbidden_tools_r_package, parse_supported_platform};
use crate::error::{PkgError, Result, read_file_bounded, sanitize_single_line};
use crate::output::variant_name;
use crate::repair::Repair;

pub const MAX_PROJECT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ProjectManifest {
    pub platforms: Option<Vec<Subdir>>,
    pub default_conda: Vec<MatchSpec>,
    pub default_pypi: Vec<pep508_rs::Requirement>,
    pub tools_conda: Vec<MatchSpec>,
    pub envs: BTreeMap<String, NamedEnvManifest>,
}

#[derive(Debug, Clone, Default)]
pub struct NamedEnvManifest {
    pub conda: Vec<MatchSpec>,
    pub pypi: Vec<pep508_rs::Requirement>,
}

impl ProjectManifest {
    pub fn from_file(path: &Path) -> Result<Self> {
        let content = read_file_bounded(path, MAX_PROJECT_BYTES)?;
        Self::from_toml_str(&content)
    }

    pub fn from_toml_str(content: &str) -> Result<Self> {
        Self::from_raw(&parse_raw(content)?)
    }

    /// The requests of one environment, for conda and for PyPI.
    pub(crate) fn requests_of(
        &self,
        environment: &str,
    ) -> (&[MatchSpec], &[pep508_rs::Requirement]) {
        match environment {
            "default" => (&self.default_conda, &self.default_pypi),
            "tools" => (&self.tools_conda, &[]),
            name => {
                let of = self.envs.get(name);
                of.map_or((&[], &[]), |of| (&of.conda, &of.pypi))
            }
        }
    }

    fn from_raw(raw: &RawProjectManifest) -> Result<Self> {
        let platforms = match &raw.platforms {
            None => None,
            Some(list) => {
                if list.is_empty() {
                    return Err(PkgError::Project(
                        "`platforms` must not be empty when specified".to_string(),
                    ));
                }
                let mut parsed = Vec::with_capacity(list.len());
                for item in list {
                    let platform = parse_supported_platform(item)
                        .map_err(|err| PkgError::Project(format!("invalid platform {err}")))?;
                    if !parsed.contains(&platform) {
                        parsed.push(platform);
                    }
                }
                Some(parsed)
            }
        };

        let default_conda = parse_conda_specs(&raw.dependencies, "dependencies", false)?;
        let default_pypi = parse_pypi_specs(&raw.pypi_dependencies, "pypi-dependencies")?;
        let tools_conda = parse_conda_specs(&raw.tools.dependencies, "tools.dependencies", true)?;

        let mut envs = BTreeMap::new();
        let mut seen_lower = BTreeSet::new();
        for (name, env) in &raw.envs {
            validate_env_name(name)?;
            let lower = name.to_ascii_lowercase();
            if !seen_lower.insert(lower) {
                return Err(PkgError::Project(format!(
                    "named environment {name:?} collides case-insensitively with another environment"
                )));
            }
            let conda = parse_conda_specs(
                &env.dependencies,
                &format!("envs.{name}.dependencies"),
                false,
            )?;
            let pypi = parse_pypi_specs(
                &env.pypi_dependencies,
                &format!("envs.{name}.pypi-dependencies"),
            )?;
            envs.insert(name.clone(), NamedEnvManifest { conda, pypi });
        }

        Ok(Self {
            platforms,
            default_conda,
            default_pypi,
            tools_conda,
            envs,
        })
    }
}

fn parse_raw(content: &str) -> Result<RawProjectManifest> {
    toml::from_str(content).map_err(|err| PkgError::Project(err.to_string()))
}

/// A section of `project.toml` below one environment, by the word of the command line.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    Conda,
    Pypi,
    Tool,
}

impl Section {
    /// The section of the conda packages of an environment.
    pub(crate) fn of_conda(environment: &str) -> Self {
        if environment == "tools" {
            Self::Tool
        } else {
            Self::Conda
        }
    }
}

/// The place of a request in `project.toml`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPlace {
    pub(crate) environment: String,
    pub(crate) section: Section,
    pub(crate) name: String,
}

/// The words that `--remove` takes.
impl fmt::Display for RequestPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", variant_name(&self.section), self.name)
    }
}

impl RequestPlace {
    fn new(environment: &str, section: Section, name: String) -> Self {
        Self {
            environment: environment.to_string(),
            section,
            name,
        }
    }

    fn named_environment(&self) -> Option<&str> {
        // `validate_env_name` permits no named environment with one of these names.
        Some(self.environment.as_str()).filter(|name| !["default", "tools"].contains(name))
    }
}

/// The text of a `project.toml` that an install changes.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProjectFile(RawProjectManifest);

impl ProjectFile {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        parse_raw(&read_file_bounded(path, MAX_PROJECT_BYTES)?).map(Self)
    }

    pub(crate) fn manifest(&self) -> Result<ProjectManifest> {
        ProjectManifest::from_raw(&self.0)
    }

    pub(crate) fn to_toml(&self) -> Result<String> {
        toml::to_string(&self.0).map_err(|err| PkgError::Project(err.to_string()))
    }

    /// The result of each request is its place, with the normalized name of its package.
    pub(crate) fn request_conda(
        &mut self,
        environment: Option<&str>,
        spec: &str,
    ) -> Result<RequestPlace> {
        let (name, version) = split_conda_request("--conda", spec)?;
        let section = match environment {
            Some(name) => &mut self.environment(name).dependencies,
            None => &mut self.0.dependencies,
        };
        section.insert(name.clone(), version);
        let environment = environment.unwrap_or("default");
        Ok(RequestPlace::new(environment, Section::Conda, name))
    }

    pub(crate) fn request_tool(&mut self, spec: &str) -> Result<RequestPlace> {
        let (name, version) = split_conda_request("--tool", spec)?;
        self.0.tools.dependencies.insert(name.clone(), version);
        Ok(RequestPlace::new("tools", Section::Tool, name))
    }

    pub(crate) fn request_r(&mut self, conda_name: &str, version: &str) -> RequestPlace {
        self.0
            .dependencies
            .insert(conda_name.to_string(), version.to_string());
        RequestPlace::new("default", Section::Conda, conda_name.to_string())
    }

    pub(crate) fn request_pypi(
        &mut self,
        environment: Option<&str>,
        spec: &str,
    ) -> Result<RequestPlace> {
        let refused = |detail: &str| PkgError::Usage(format!("`--pypi` {spec:?}: {detail}"));
        let requirement = pep508_rs::Requirement::<url::Url>::from_str(spec)
            .map_err(|err| refused(&err.to_string()))?;
        if !requirement.marker.is_true() {
            return Err(refused("a marker is not possible"));
        }
        let version = match &requirement.version_or_url {
            None => "*".to_string(),
            Some(pep508_rs::VersionOrUrl::VersionSpecifier(version)) => version.to_string(),
            Some(pep508_rs::VersionOrUrl::Url(_)) => return Err(refused("a URL is not possible")),
        };
        let extras: Vec<String> = requirement.extras.iter().map(ToString::to_string).collect();
        let value = if extras.is_empty() {
            RawPypiSpec::Version(version)
        } else {
            RawPypiSpec::Detailed(RawDetailedPypiSpec {
                version: Some(version),
                extras,
            })
        };
        let section = match environment {
            Some(name) => &mut self.environment(name).pypi_dependencies,
            None => &mut self.0.pypi_dependencies,
        };
        let name = requirement.name.to_string();
        section.insert(name.clone(), value);
        let environment = environment.unwrap_or("default");
        Ok(RequestPlace::new(environment, Section::Pypi, name))
    }

    pub(crate) fn repairs(&self) -> &BTreeSet<Repair> {
        &self.0.repairs
    }

    pub(crate) fn add_repairs(&mut self, repairs: impl IntoIterator<Item = Repair>) {
        self.0.repairs.extend(repairs);
    }

    /// Keep only the repairs of the packages that `is_here` knows. Returns whether one left.
    pub(crate) fn retain_repairs(&mut self, is_here: impl Fn(&str) -> bool) -> bool {
        let before = self.0.repairs.len();
        self.0.repairs.retain(|repair| is_here(&repair.package));
        self.0.repairs.len() < before
    }

    /// Each request, with its value as text.
    pub(crate) fn requests(&self) -> Vec<(RequestPlace, String)> {
        let project = &self.0;
        let named = project.envs.iter();
        let named =
            named.map(|(name, env)| (name.as_str(), &env.dependencies, &env.pypi_dependencies));
        let default = ("default", &project.dependencies, &project.pypi_dependencies);
        let mut requests = Vec::new();
        let mut add = |environment: &str, section, name: &str, value| {
            let place = RequestPlace::new(environment, section, name.to_string());
            requests.push((place, value));
        };
        for (name, version) in &project.tools.dependencies {
            add(
                "tools",
                Section::Tool,
                name,
                with_version(name, " ", version),
            );
        }
        for (environment, conda, pypi) in std::iter::once(default).chain(named) {
            for (name, version) in conda {
                add(
                    environment,
                    Section::Conda,
                    name,
                    with_version(name, " ", version),
                );
            }
            for (name, spec) in pypi {
                let (version, extras) = match spec {
                    RawPypiSpec::Version(version) => (version.as_str(), &[][..]),
                    RawPypiSpec::Detailed(of) => {
                        (of.version.as_deref().unwrap_or("*"), &of.extras[..])
                    }
                };
                let name_and_extras = if extras.is_empty() {
                    name.clone()
                } else {
                    format!("{name}[{}]", extras.join(","))
                };
                add(
                    environment,
                    Section::Pypi,
                    name,
                    with_version(&name_and_extras, "", version),
                );
            }
        }
        requests
    }

    /// Take the requests of `names` out of the project: the ones of the named environment, or the ones
    /// of `/opt/env` and `/opt/tools`.
    pub(crate) fn remove(
        &mut self,
        environment: Option<&str>,
        names: &[String],
    ) -> Result<BTreeSet<RequestPlace>> {
        let requests = self.requests();
        let places = names.iter().map(|name| find(&requests, environment, name));
        let places = places.collect::<Result<BTreeSet<_>>>()?;
        for place in &places {
            let RequestPlace {
                environment,
                section,
                name,
            } = place;
            let project = &mut self.0;
            let (conda, pypi) = match place.named_environment() {
                Some(_) => {
                    // `requests` found the place in this project.
                    let env = project.envs.get_mut(environment).expect("the environment");
                    (&mut env.dependencies, &mut env.pypi_dependencies)
                }
                None => (&mut project.dependencies, &mut project.pypi_dependencies),
            };
            match section {
                Section::Conda => drop(conda.remove(name)),
                Section::Pypi => drop(pypi.remove(name)),
                Section::Tool => drop(project.tools.dependencies.remove(name)),
            }
        }
        Ok(places)
    }

    fn environment(&mut self, name: &str) -> &mut RawNamedEnv {
        self.0.envs.entry(name.to_string()).or_default()
    }
}

fn with_version(name: &str, separator: &str, version: &str) -> String {
    match version.trim() {
        "" | "*" => name.to_string(),
        version => format!("{name}{separator}{version}"),
    }
}

/// The request as the command line of an install has it.
fn command_line((place, value): &(RequestPlace, String)) -> String {
    let environment = place.named_environment();
    let environment = environment.map_or(String::new(), |name| format!("--env {name} "));
    let quote = if *value == place.name { "" } else { "'" };
    let flag = variant_name(&place.section);
    sanitize_single_line(&format!("{environment}--{flag} {quote}{value}{quote}"))
}

fn list<'a>(requests: impl IntoIterator<Item = &'a (RequestPlace, String)>) -> String {
    let requests: Vec<String> = requests.into_iter().map(command_line).collect();
    requests.join(", ")
}

fn way_out(requests: &[(RequestPlace, String)]) -> String {
    if requests.is_empty() {
        return "The project has no request, thus there is nothing to remove".to_string();
    }
    format!(
        "The requests of the project are: {}. Give only the name of one of them, and give `--env` only when its request has it. An R package has the name `r-<name>`. A package that no request names leaves with the last request that needs it",
        list(requests)
    )
}

/// The one request that `--remove <text>` names.
fn find(
    requests: &[(RequestPlace, String)],
    environment: Option<&str>,
    text: &str,
) -> Result<RequestPlace> {
    let refused = |detail: String| Err(PkgError::Usage(format!("`--remove` {text:?}: {detail}")));
    let (section, name) = match text.split_once(':') {
        None => (None, text),
        Some(("conda", name)) => (Some(Section::Conda), name),
        Some(("pypi", name)) => (Some(Section::Pypi), name),
        Some(("tool", name)) => (Some(Section::Tool), name),
        Some(_) => {
            return refused(format!(
                "the word before the name is `conda:`, `pypi:`, or `tool:`. {}",
                way_out(requests)
            ));
        }
    };
    let conda = PackageName::try_from(name).ok();
    let conda = conda.as_ref().map(PackageName::as_normalized);
    let pypi = pep508_rs::PackageName::from_str(name).ok();
    if name.is_empty() || (conda.is_none() && pypi.is_none()) {
        return refused(format!(
            "this is not the name of a package. {}",
            way_out(requests)
        ));
    }
    let found: Vec<&(RequestPlace, String)> = requests
        .iter()
        .filter(|(place, _)| {
            let is_name = match place.section {
                Section::Conda | Section::Tool => conda == Some(place.name.as_str()),
                Section::Pypi => pypi
                    .as_ref()
                    .is_some_and(|name| name.as_ref() == place.name),
            };
            is_name
                && place.named_environment() == environment
                && section.is_none_or(|section| section == place.section)
        })
        .collect();
    match found[..] {
        [(place, _)] => Ok(place.clone()),
        [] => refused(format!(
            "{} has no such request. {}",
            environment.map_or("`default` or `tools`".to_string(), |name| format!(
                "the environment {name:?}"
            )),
            way_out(requests)
        )),
        _ => {
            let words = found.iter().map(|(place, _)| format!("`--remove {place}`"));
            refused(format!(
                "the project has more than one request with this name: {}. Give the one that leaves: {}",
                list(found.iter().copied()),
                words.collect::<Vec<_>>().join(" or ")
            ))
        }
    }
}

/// `<name>` or `<name><version>`, such as `numpy >=2.5`. The parser of `project.toml` examines the
/// version.
fn split_conda_request(flag: &str, spec: &str) -> Result<(String, String)> {
    let spec = spec.trim();
    let end = spec
        .find(|ch: char| ch.is_whitespace() || "<>=!~".contains(ch))
        .unwrap_or(spec.len());
    let (name, version) = spec.split_at(end);
    let name = PackageName::try_from(name)
        .map_err(|err| PkgError::Usage(format!("`{flag}` {spec:?}: {err}")))?;
    let version = version.trim();
    let version = if version.is_empty() { "*" } else { version };
    Ok((name.as_normalized().to_string(), version.to_string()))
}

fn validate_env_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 64 {
        return Err(PkgError::Project(format!(
            "named environment {name:?} must be between 1 and 64 characters"
        )));
    }
    if name.eq_ignore_ascii_case("default") || name.eq_ignore_ascii_case("tools") {
        return Err(PkgError::Project(format!(
            "named environment {name:?} is reserved; choose a different name"
        )));
    }
    if name.contains("..") {
        return Err(PkgError::Project(format!(
            "named environment {name:?} must not contain `..`"
        )));
    }
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|ch| ch.is_ascii_alphanumeric());
    let rest_ok = chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !first_ok || !rest_ok {
        return Err(PkgError::Project(format!(
            "named environment {name:?} must start with an ASCII letter or digit and contain only ASCII letters, digits, `.`, `_`, or `-`"
        )));
    }
    Ok(())
}

pub(crate) fn parse_conda_specs(
    map: &BTreeMap<String, String>,
    section: &str,
    forbid_r_packages: bool,
) -> Result<Vec<MatchSpec>> {
    let mut specs = Vec::with_capacity(map.len());
    for (name, spec) in map {
        let pkg_name = PackageName::try_from(name.as_str()).map_err(|err| {
            PkgError::Project(format!(
                "invalid conda package name {name:?} in `[{section}]`: {err}"
            ))
        })?;
        if forbid_r_packages && is_forbidden_tools_r_package(pkg_name.as_normalized()) {
            return Err(PkgError::Project(format!(
                "R package {name:?} is forbidden in `[{section}]`; install R packages in `[dependencies]` only"
            )));
        }
        let trimmed = spec.trim();
        let match_spec = if trimmed.is_empty() || trimmed == "*" {
            MatchSpec::from(pkg_name)
        } else {
            let nameless =
                NamelessMatchSpec::from_str(trimmed, ParseStrictness::Strict).map_err(|err| {
                    PkgError::Project(format!(
                        "invalid conda spec {name:?} = {spec:?} in `[{section}]`: {err}"
                    ))
                })?;
            if nameless.channel.is_some()
                || nameless.url.is_some()
                || nameless.subdir.is_some()
                || nameless.namespace.is_some()
            {
                return Err(PkgError::Project(format!(
                    "conda spec {name:?} in `[{section}]` must not override channels, subdir, namespace, or direct URLs"
                )));
            }
            MatchSpec::from_nameless(nameless, pkg_name.into())
        };
        specs.push(match_spec);
    }
    Ok(specs)
}

fn parse_pypi_specs(
    map: &BTreeMap<String, RawPypiSpec>,
    section: &str,
) -> Result<Vec<pep508_rs::Requirement>> {
    let mut reqs = Vec::with_capacity(map.len());
    for (name, spec) in map {
        let pkg_name = pep508_rs::PackageName::from_str(name).map_err(|err| {
            PkgError::Project(format!(
                "invalid PyPI package name {name:?} in `[{section}]`: {err}"
            ))
        })?;

        let (version, raw_extras) = match spec {
            RawPypiSpec::Version(v) => (Some(v.as_str()), Vec::new()),
            RawPypiSpec::Detailed(detail) => (detail.version.as_deref(), detail.extras.clone()),
        };

        let mut parsed_extras = Vec::with_capacity(raw_extras.len());
        for extra in &raw_extras {
            let parsed = pep508_rs::ExtraName::from_str(extra).map_err(|err| {
                PkgError::Project(format!(
                    "invalid PyPI extra {extra:?} for {name:?} in `[{section}]`: {err}"
                ))
            })?;
            parsed_extras.push(parsed);
        }

        let version_or_url = match version.map(str::trim) {
            None | Some("") | Some("*") => None,
            Some(ver) => {
                let specifiers = pep440_rs::VersionSpecifiers::from_str(ver).map_err(|err| {
                    PkgError::Project(format!(
                        "invalid PyPI version specifier {name:?} = {ver:?} in `[{section}]`: {err}"
                    ))
                })?;
                Some(pep508_rs::VersionOrUrl::VersionSpecifier(specifiers))
            }
        };

        reqs.push(pep508_rs::Requirement {
            name: pkg_name,
            extras: parsed_extras,
            version_or_url,
            marker: pep508_rs::MarkerTree::TRUE,
            origin: None,
        });
    }
    Ok(reqs)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProjectManifest {
    #[serde(default)]
    platforms: Option<Vec<String>>,
    /// Only an install uses them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    repairs: BTreeSet<Repair>,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "pypi-dependencies")]
    pypi_dependencies: BTreeMap<String, RawPypiSpec>,
    #[serde(default)]
    tools: RawToolsSection,
    #[serde(default)]
    envs: BTreeMap<String, RawNamedEnv>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawToolsSection {
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNamedEnv {
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
    #[serde(default, rename = "pypi-dependencies")]
    pypi_dependencies: BTreeMap<String, RawPypiSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum RawPypiSpec {
    Version(String),
    Detailed(RawDetailedPypiSpec),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDetailedPypiSpec {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    extras: Vec<String>,
}
