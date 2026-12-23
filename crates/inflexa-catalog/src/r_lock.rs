//! `r-lock.json`: one row for each R package that the catalog builds.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use rattler_conda_types::{ParseStrictness, Version, VersionSpec};
use serde::{Deserialize, Serialize};

use crate::r_sources::{
    GitSource, GithubSource, RSources, is_valid_r_name, is_valid_sha256, validate_r_sources,
};
use crate::{CatalogError, Result, read_file_bounded};

/// The first lock has 747 rows and less than 400 KiB (2026-12-23).
const MAX_LOCK_BYTES: usize = 16 * 1024 * 1024;

const PUBLISHED_HOST: &str = "https://conda.anaconda.org";
pub const CONDA_FORGE: &str = "conda-forge";
pub const BIOCONDA: &str = "bioconda";
pub const PUBLISHED_SUBDIRS: [&str; 2] = ["linux-64", "noarch"];

/// The base packages that ship with `r-base`, in lowercase. A dependency on
/// one of them needs no recipe.
pub const R_BASE_PACKAGES: &[&str] = &[
    "base",
    "compiler",
    "datasets",
    "graphics",
    "grdevices",
    "grid",
    "methods",
    "parallel",
    "splines",
    "stats",
    "stats4",
    "tcltk",
    "tools",
    "utils",
];

/// Whether an R package name (in any case) is a base package of `r-base`.
pub fn is_base_package(name: &str) -> bool {
    R_BASE_PACKAGES.contains(&name.to_ascii_lowercase().as_str())
}

/// The conda form of an R version, which separates components with `.` or `-`.
pub fn conda_version(r_version: &str) -> String {
    r_version.replace('-', "_")
}

/// One entry of a dependency field, rendered as the suffix of a conda spec.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct Dependency {
    pub name: String,
    pub constraint: Option<String>,
}

impl Dependency {
    pub fn conda_spec(&self) -> String {
        let mut spec = format!("r-{}", self.name.to_ascii_lowercase());
        if let Some(constraint) = &self.constraint {
            spec.push(' ');
            spec.push_str(constraint);
        }
        spec
    }

    /// Whether `version` (in the conda form) satisfies the constraint, as the
    /// solver of the recipe reads the two.
    pub fn is_satisfied_by(&self, version: &str) -> std::result::Result<bool, String> {
        let Some(constraint) = &self.constraint else {
            return Ok(true);
        };
        let spec = VersionSpec::from_str(constraint, ParseStrictness::Strict)
            .map_err(|err| format!("{constraint:?} is not a version constraint: {err}"))?;
        let version = Version::from_str(version)
            .map_err(|err| format!("{version:?} is not a version: {err}"))?;
        Ok(spec.matches(&version))
    }
}

impl From<String> for Dependency {
    fn from(text: String) -> Self {
        match text.split_once(' ') {
            Some((name, constraint)) => Self {
                name: name.to_string(),
                constraint: Some(constraint.to_string()),
            },
            None => Self {
                name: text,
                constraint: None,
            },
        }
    }
}

impl From<Dependency> for String {
    fn from(dependency: Dependency) -> Self {
        dependency.to_string()
    }
}

impl fmt::Display for Dependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        match &self.constraint {
            Some(constraint) => write!(f, " {constraint}"),
            None => Ok(()),
        }
    }
}

/// One archive of conda-forge or bioconda.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedPin {
    pub url: String,
    pub sha256: String,
}

impl PublishedPin {
    pub fn new(channel: &str, subdir: &str, file: &str, sha256: String) -> Self {
        Self {
            url: format!("{PUBLISHED_HOST}/{channel}/{subdir}/{file}"),
            sha256,
        }
    }

    /// The channel and the file name of a valid pin.
    pub fn parts(&self) -> Option<(&str, &str)> {
        let path = self.url.strip_prefix(PUBLISHED_HOST)?.strip_prefix('/')?;
        let mut parts = path.split('/');
        let (channel, subdir, file) = (parts.next()?, parts.next()?, parts.next()?);
        let valid = parts.next().is_none()
            && [CONDA_FORGE, BIOCONDA].contains(&channel)
            && PUBLISHED_SUBDIRS.contains(&subdir)
            && file.ends_with(".conda")
            && file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+!".contains(&b))
            && is_valid_sha256(&self.sha256);
        valid.then_some((channel, file))
    }
}

/// The `repodata.json.zst` of a subdir of a published channel.
pub fn published_index_url(channel: &str, subdir: &str) -> String {
    format!("{PUBLISHED_HOST}/{channel}/{subdir}/repodata.json.zst")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchivePin {
    pub sha256: String,
}

/// Where the source of a package comes from. It holds no URL: the name, the
/// version, and the variant give the URL, thus a row cannot name another host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LockedSource {
    #[serde(rename = "cran")]
    Cran(ArchivePin),
    #[serde(rename = "bioc")]
    Bioc(ArchivePin),
    #[serde(rename = "data/annotation")]
    BiocAnnotation(ArchivePin),
    #[serde(rename = "data/experiment")]
    BiocExperiment(ArchivePin),
    #[serde(rename = "github")]
    Github(GithubSource),
    #[serde(rename = "git")]
    Git(GitSource),
}

impl LockedSource {
    pub fn sha256(&self) -> Option<&str> {
        match self {
            Self::Cran(pin)
            | Self::Bioc(pin)
            | Self::BiocAnnotation(pin)
            | Self::BiocExperiment(pin) => Some(&pin.sha256),
            Self::Github(_) | Self::Git(_) => None,
        }
    }

    fn is_bioconductor(&self) -> bool {
        match self {
            Self::Bioc(_) | Self::BiocAnnotation(_) | Self::BiocExperiment(_) => true,
            Self::Cran(_) | Self::Github(_) | Self::Git(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedPackage {
    pub name: String,
    /// The version as R writes it, for the file name of the source archive.
    pub version: String,
    pub source: LockedSource,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends: Vec<Dependency>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<Dependency>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linking_to: Vec<Dependency>,
    /// The published recipe that gives the build facts. The explicit
    /// `deserialize_with` makes the field required: an absent one is not `null`.
    #[serde(deserialize_with = "Option::deserialize")]
    pub published: Option<PublishedPin>,
}

impl LockedPackage {
    pub fn key(&self) -> String {
        self.name.to_ascii_lowercase()
    }

    fn dependencies(&self) -> impl Iterator<Item = &Dependency> {
        self.depends
            .iter()
            .chain(&self.imports)
            .chain(&self.linking_to)
            .filter(|dependency| !is_base_package(&dependency.name))
    }

    fn problems(&self) -> Vec<String> {
        let name = &self.name;
        let mut problems = Vec::new();
        if !is_valid_r_name(name) {
            problems.push(format!("{name:?} is not a valid R package name"));
        }
        let version_ok = self
            .version
            .split(['.', '-'])
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
        if !version_ok {
            problems.push(format!("{name}: {:?} is not an R version", self.version));
        }
        if let Some(sha256) = self.source.sha256()
            && !is_valid_sha256(sha256)
        {
            problems.push(format!(
                "{name}: the sha256 {sha256:?} is not 64 lowercase hexadecimal digits"
            ));
        }
        for dependency in self.dependencies() {
            if !is_valid_r_name(&dependency.name) {
                problems.push(format!(
                    "{name} needs {:?}, which is not a valid R package name",
                    dependency.name
                ));
            }
            if let Err(detail) = dependency.is_satisfied_by("0") {
                problems.push(format!("{name} needs {dependency}: {detail}"));
            }
        }
        if self
            .published
            .as_ref()
            .is_some_and(|pin| pin.parts().is_none())
        {
            problems.push(format!(
                "{name}: `published` is not a .conda archive of {CONDA_FORGE} or {BIOCONDA} at {PUBLISHED_HOST} with a sha256"
            ));
        }
        problems
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RLock {
    pub bioconductor: String,
    pub packages: Vec<LockedPackage>,
}

/// One line for each row, in name order, so that git merges the changes of
/// different packages.
impl fmt::Display for RLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let json = |value: serde_json::Result<String>| value.map_err(|_| fmt::Error);
        let mut rows: Vec<&LockedPackage> = self.packages.iter().collect();
        rows.sort_by_key(|row| row.key());
        write!(
            f,
            "{{\n  \"bioconductor\": {},\n  \"packages\": [",
            json(serde_json::to_string(&self.bioconductor))?
        )?;
        for (i, row) in rows.into_iter().enumerate() {
            let comma = if i == 0 { "" } else { "," };
            write!(f, "{comma}\n    {}", json(serde_json::to_string(row))?)?;
        }
        f.write_str("\n  ]\n}\n")
    }
}

impl RLock {
    /// Read a lock whose rows are valid, each on its own.
    pub fn read(path: &Path) -> Result<Self> {
        let text = read_file_bounded(path, MAX_LOCK_BYTES)?;
        let lock: Self = serde_json::from_str(&text)
            .map_err(|err| CatalogError::Lock(format!("{}: {err}", path.display())))?;
        let mut problems: Vec<String> = lock
            .packages
            .iter()
            .flat_map(LockedPackage::problems)
            .collect();
        let mut seen = BTreeSet::new();
        for row in &lock.packages {
            if !seen.insert(row.key()) {
                problems.push(format!("{} has two rows", row.name));
            }
        }
        if problems.is_empty() {
            validate_r_sources(&lock.as_sources())?;
            return Ok(lock);
        }
        Err(CatalogError::Validation(
            problems
                .into_iter()
                .map(|problem| format!("{}: {problem}", path.display()))
                .collect(),
        ))
    }

    /// The release and the git entries of the lock obey the rules of `r-sources.toml`.
    fn as_sources(&self) -> RSources {
        let mut sources = RSources {
            bioconductor: self.bioconductor.clone(),
            cran: Vec::new(),
            bioc: Vec::new(),
            github: Vec::new(),
            git: Vec::new(),
        };
        for row in &self.packages {
            match &row.source {
                LockedSource::Github(entry) => sources.github.push(entry.clone()),
                LockedSource::Git(entry) => sources.git.push(entry.clone()),
                LockedSource::Cran(_)
                | LockedSource::Bioc(_)
                | LockedSource::BiocAnnotation(_)
                | LockedSource::BiocExperiment(_) => {}
            }
        }
        sources
    }

    /// Whether `sources` still asks for `row` as it is.
    pub fn agrees(&self, row: &LockedPackage, sources: &RSources) -> bool {
        self.disagreement(row, &Sections::of(sources)).is_none()
    }

    fn disagreement(&self, row: &LockedPackage, sections: &Sections<'_>) -> Option<String> {
        let name = &row.name;
        let section = sections.names.get(&row.key()).copied();
        match &row.source {
            LockedSource::Cran(_) => (section.is_some_and(|section| section != "cran"))
                .then(|| format!("{name} has a row from cran and is in another section")),
            source if source.is_bioconductor() => {
                if self.bioconductor != sections.sources.bioconductor {
                    return Some(format!(
                        "{name} has a row from Bioconductor {}, not {}",
                        self.bioconductor, sections.sources.bioconductor
                    ));
                }
                (section.is_some_and(|section| section != "bioc"))
                    .then(|| format!("{name} has a row from bioc and is in another section"))
            }
            LockedSource::Github(entry) => {
                (section.is_some() || !sections.sources.github.contains(entry)).then(|| {
                    format!(
                        "{name} has a row from {}@{}, which is no [[github]] entry",
                        entry.repo, entry.commit
                    )
                })
            }
            LockedSource::Git(entry) => (!sections.sources.git.contains(entry)
                || !entry.name.eq_ignore_ascii_case(name))
            .then(|| {
                format!(
                    "{name} has a row from {}@{}, which is no [[git]] entry",
                    entry.url, entry.commit
                )
            }),
            LockedSource::Bioc(_)
            | LockedSource::BiocAnnotation(_)
            | LockedSource::BiocExperiment(_) => None,
        }
    }

    /// The lock is the closure of `sources`: the one decision that the two
    /// files agree.
    pub fn check(&self, sources: &RSources) -> Result<()> {
        let sections = Sections::of(sources);
        let mut problems = Vec::new();
        if self.bioconductor != sources.bioconductor {
            problems.push(format!(
                "the lock is for Bioconductor {}, and r-sources.toml names {}",
                self.bioconductor, sources.bioconductor
            ));
        }
        let rows: BTreeMap<String, &LockedPackage> =
            self.packages.iter().map(|row| (row.key(), row)).collect();

        let mut queue: Vec<String> = Vec::new();
        for name in sources.cran.iter().chain(&sources.bioc) {
            if rows.contains_key(&name.to_ascii_lowercase()) {
                queue.push(name.to_ascii_lowercase());
            } else {
                problems.push(format!("{name} has no row"));
            }
        }
        let git_rows = self.as_sources();
        for entry in &sources.github {
            if !git_rows.github.contains(entry) {
                problems.push(format!(
                    "the [[github]] entry {}@{} has no row",
                    entry.repo, entry.commit
                ));
            }
        }
        for entry in &sources.git {
            if !git_rows.git.contains(entry) {
                problems.push(format!("the [[git]] entry {} has no row", entry.name));
            }
        }
        for (key, row) in &rows {
            if let Some(problem) = self.disagreement(row, &sections) {
                problems.push(problem);
            }
            if row.source.sha256().is_none() {
                queue.push(key.clone());
            }
            for dependency in row.dependencies() {
                let Some(needed) = rows.get(&dependency.name.to_ascii_lowercase()) else {
                    problems.push(format!(
                        "{} has no row, and {} needs it",
                        dependency.name, row.name
                    ));
                    continue;
                };
                if dependency.is_satisfied_by(&conda_version(&needed.version)) != Ok(true) {
                    problems.push(format!(
                        "{} needs {dependency}, and the row of {} has {}",
                        row.name, needed.name, needed.version
                    ));
                }
            }
        }

        let mut reached = BTreeSet::new();
        while let Some(key) = queue.pop() {
            if let Some(row) = rows.get(&key)
                && reached.insert(key)
            {
                queue.extend(row.dependencies().map(|d| d.name.to_ascii_lowercase()));
            }
        }
        for (key, row) in &rows {
            if !reached.contains(key) {
                problems.push(format!("nothing needs the row of {}", row.name));
            }
        }

        if problems.is_empty() {
            return Ok(());
        }
        let mut lines: Vec<String> = problems
            .into_iter()
            .map(|problem| format!("r-lock.json: {problem}"))
            .collect();
        lines.push("to correct the lock, run `inflexa-r-recipes lock`".to_string());
        Err(CatalogError::Validation(lines))
    }
}

struct Sections<'a> {
    sources: &'a RSources,
    /// The section of each name that `r-sources.toml` gives, by lowercase name.
    names: BTreeMap<String, &'static str>,
}

impl<'a> Sections<'a> {
    fn of(sources: &'a RSources) -> Self {
        let cran = sources.cran.iter().map(|name| (name, "cran"));
        let bioc = sources.bioc.iter().map(|name| (name, "bioc"));
        let git = sources.git.iter().map(|entry| (&entry.name, "git"));
        Self {
            sources,
            names: cran
                .chain(bioc)
                .chain(git)
                .map(|(name, section)| (name.to_ascii_lowercase(), section))
                .collect(),
        }
    }
}

/// Where Bioconductor keeps an archive that left its first URL. Only the
/// software repository has this folder.
pub fn bioconductor_archive_url(url: &str) -> Option<String> {
    let (repository, file) = url.split_once("/bioc/src/contrib/")?;
    let (name, _) = file.split_once('_')?;
    (!file.contains('/')).then(|| format!("{repository}/bioc/src/contrib/Archive/{name}/{file}"))
}
