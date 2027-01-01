//! `inflexa-pkg install`: the steps that install packages into one project. Each step runs in a
//! container of its own, and only `activate` makes a generation.

mod activate;
mod build;
mod channels;
mod check;
pub(crate) mod cli;
mod data;
mod failure;
mod from_conda;
mod jobs;
mod layer;
mod licenses;
mod lock;
mod log;
mod plan;
mod removed;
mod sources;
mod table;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rattler_conda_types::{RepoDataRecord, Subdir, Version};
use rattler_digest::{Sha256, compute_bytes_digest, compute_file_digest};
use serde::{Deserialize, Serialize};

pub use activate::{ActivateSummary, activate};
pub use build::{BuildSummary, build};
pub use check::{CheckRequest, CheckSummary, EnvironmentCheck, LoadWarning, check};
pub use data::{GetsData, SizeOfData};
pub use failure::{BuildFailure, Cause, CauseKind, NotBuilt};
pub use from_conda::FromConda;
pub use layer::{EnvironmentLayer, LayerRequest, LayerSummary, layer};
pub use licenses::{LeftOut, NamedPackage, NeedsAttestation, UnclearPackage};
pub use lock::{LockRequest, LockSummary, lock};
pub use plan::{PlanRequest, PlanSummary, PlannedRequest, RequestFlag, Requests, plan};
use removed::Changes;
pub use removed::{ChangedPackage, LeftPackage, LockedPackage, RemovedRequest};

use crate::error::{PkgError, Result, read_file_bounded, write_atomic};
use crate::extract::sha256_hex;
use crate::licenses::Attestations;
use crate::lost_names::LostNames;
use crate::project::{RequestPlace, Section};
use crate::repair::Repair;
use crate::solve::{Ecosystem, MAX_SOLVES_FOR_HOLDERS, Older, SolveRequest};

const MAX_DOCUMENT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const PROJECT_FILE: &str = "project.toml";
const ATTESTATIONS_FILE: &str = "attestations.json";
pub(crate) const PROJECT_LOCK: &str = "project.lock";
const ENVS_DIR: &str = "envs";
const CUSTOM_PKGS_DIR: &str = "custom-pkgs";

/// A project, and the folder of one install that is not active.
#[derive(Debug, Clone)]
pub struct InstallDir {
    pub project: PathBuf,
    pub id: String,
}

impl InstallDir {
    pub fn new(project: &Path, id: &str) -> Result<Self> {
        let is_plain = !id.is_empty()
            && id.len() <= 64
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !is_plain {
            return Err(PkgError::Usage(format!(
                "`--id` {id:?} must have 1 to 64 ASCII letters, digits, or `-`"
            )));
        }
        Ok(Self {
            project: crate::error::canonical_dir(project, "`--project`")?,
            id: id.to_string(),
        })
    }

    fn root(&self) -> PathBuf {
        self.project.join(format!(".install-{}", self.id))
    }

    fn generation(&self) -> PathBuf {
        self.root().join("gen")
    }

    /// The lockfiles of the project after the removals of this install, and before its new requests.
    fn removals(&self) -> PathBuf {
        self.root().join("removals")
    }

    fn plan_file(&self) -> PathBuf {
        self.root().join("plan.json")
    }

    fn attestations(&self) -> PathBuf {
        self.generation().join(ATTESTATIONS_FILE)
    }

    fn build_in(&self) -> PathBuf {
        self.root().join("build/in")
    }

    fn build_out(&self) -> PathBuf {
        self.root().join("build/out")
    }
}

/// What `plan` decided, for the later steps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    /// The number of the generation that this install makes.
    pub(crate) generation: u64,
    pub(crate) platform: Subdir,
    /// The URL of the Inflexa channel, without a credential.
    pub(crate) r2_channel: Option<String>,
    pub(crate) builds: Vec<PlannedBuild>,
    /// The names of `builds` that the solution of a `host` added. `plan` and `lock` solve the
    /// project without them.
    pub(crate) for_hosts: BTreeSet<String>,
    /// The packages that a build gets in another version than the lock of the plan has, by the name of
    /// the recipe: no solution of its `host` has the version of the lock.
    pub(crate) moved: BTreeMap<String, Vec<MovedForBuild>>,
    /// The repairs that the recipes of `builds` have.
    pub(crate) repairs: Vec<Repair>,
    /// The one of the result of `plan`. No step decides with it.
    pub(crate) lost_names: Vec<LostNames>,
    pub(crate) roots: Vec<Root>,
    /// The requests of the active generation that leave.
    pub(crate) removed: BTreeSet<RequestPlace>,
    /// The new requests whose package is older than the newest one of its channel or of PyPI. No
    /// step decides with it.
    pub(crate) older: Vec<Older>,
    /// The requests that PyPI cannot give.
    pub(crate) from_conda: Vec<FromConda>,
    /// The archives of these packages that no channel of the environment has. Each solve gets them.
    pub(crate) offered: Vec<Offered>,
    pub(crate) archives: BTreeSet<ProvenArchive>,
    /// The environment, the source, and the name of each package of the base that the requests drop.
    pub(crate) dropped: BTreeSet<(String, Ecosystem, String)>,
    /// The packages that the result of `activate` names. `lock` solves again and corrects it.
    pub(crate) open_not_stated: Vec<NamedPackage>,
    /// As `open_not_stated`.
    pub(crate) left_out: Vec<LeftOut>,
    /// `lock` calculates them with the base of its solve.
    pub(crate) changes: Changes,
}

/// An archive of bioconda for one request of an environment.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Offered {
    pub(crate) environment: String,
    pub(crate) record: RepoDataRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MovedForBuild {
    pub(crate) name: String,
    pub(crate) of_lock: Version,
    pub(crate) of_build: Version,
}

/// The archive of a package of `from-pypi`, which a proof permits.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProvenArchive {
    pub(crate) environment: String,
    pub(crate) name: String,
    pub(crate) sha256: String,
    /// The folder in the archive whose metadata is the proof. Another Python can have another one.
    pub(crate) site_packages: PathBuf,
}

/// A request of this install for a package of `default`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Root {
    pub(crate) name: String,
    pub(crate) source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    Conda,
    Cran,
    Bioc,
    Github,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Conda => "a conda channel",
            Self::Cran => "CRAN",
            Self::Bioc => "Bioconductor",
            Self::Github => "GitHub",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlannedBuild {
    pub name: String,
    pub version: String,
    pub noarch: bool,
    /// The address of the source that the build gets.
    pub source: String,
}

impl Plan {
    fn active(&self, dir: &InstallDir) -> Option<PathBuf> {
        let active = self.generation - 1;
        (active > 0).then(|| dir.project.join(generation_name(active)))
    }

    /// The plan with the builds that the project can get.
    fn of_project(&self) -> Self {
        let mut plan = self.clone();
        plan.builds
            .retain(|build| !self.for_hosts.contains(&build.name));
        plan
    }

    fn read(dir: &InstallDir) -> Result<Self> {
        read_json(&dir.plan_file())
    }

    /// The claims of the active generation.
    fn active_attestations(&self, dir: &InstallDir) -> Result<Attestations> {
        let active = self
            .active(dir)
            .map(|active| active.join(ATTESTATIONS_FILE));
        read_attestations(active.as_deref())
    }

    fn removes(&self, environment: &str, section: Section, name: &str) -> bool {
        self.removed
            .iter()
            .any(|of| of.environment == environment && of.section == section && of.name == name)
    }

    fn leaves_out(&self, environment: &str, section: Section, name: &str) -> bool {
        let mut left_out = self.left_out.iter();
        left_out.any(|of| of.is(environment, section.ecosystem(), name))
    }
}

/// The claims in `path`, or none when a generation has no such file.
fn read_attestations(path: Option<&Path>) -> Result<Attestations> {
    match path.filter(|path| path.exists()) {
        Some(path) => Attestations::read(path),
        None => Ok(Attestations::default()),
    }
}

fn generation_name(number: u64) -> String {
    format!("gen-{number}")
}

/// The generation with the highest number, or 0.
pub fn active_generation(project: &Path) -> Result<u64> {
    let io_error = |source| PkgError::Io {
        path: project.display().to_string(),
        source,
    };
    let mut highest = 0;
    for entry in fs::read_dir(project).map_err(io_error)? {
        let name = entry.map_err(io_error)?.file_name();
        let number = name
            .to_str()
            .and_then(|name| name.strip_prefix("gen-"))
            .and_then(|number| number.parse::<u64>().ok())
            // `gen-01` and `gen-+1` parse too, but no install makes them.
            .filter(|number| name.to_str() == Some(generation_name(*number).as_str()));
        highest = highest.max(number.unwrap_or(0));
    }
    Ok(highest)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = read_file_bounded(path, MAX_DOCUMENT_BYTES)?;
    // A container that runs code of strangers writes some of these documents, and the text of the
    // error quotes a document.
    serde_json::from_str(&text).map_err(|err| {
        PkgError::Install(format!(
            "invalid `{}` at line {}, column {}",
            path.display(),
            err.line(),
            err.column()
        ))
    })
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| PkgError::Install(format!("cannot write `{}`: {err}", path.display())))?;
    write_atomic(path, &text)
}

fn create_dir(path: &Path) -> Result<()> {
    crate::error::create_dir_all_with_mode(path, 0o755)
}

/// The solve of the project of an install, with the lockfiles below `out`.
fn solve_request(
    out: &Path,
    base_lock: &Path,
    manifest: crate::project::ProjectManifest,
    config: crate::config::ChannelConfig,
    cache_dir: &Path,
    platform: Subdir,
    installed: crate::solve::InstalledProject,
) -> SolveRequest {
    SolveRequest {
        base_lock_path: base_lock.to_path_buf(),
        output_lock_path: out.join(PROJECT_LOCK),
        envs_dir: out.join(ENVS_DIR),
        config,
        manifest,
        platforms: Some(vec![platform]),
        cache_dir: Some(cache_dir.join("solve")),
        installed,
        solves_for_holders: MAX_SOLVES_FOR_HOLDERS,
        reports_older_of: Some(BTreeSet::new()),
        searches_for_newer: 0,
        for_conda: BTreeSet::new(),
    }
}

/// The files and the folders of a generation.
struct Content {
    /// Relative to the generation, in order.
    files: Vec<PathBuf>,
    folders: Vec<PathBuf>,
}

/// Anything in the generation that is not a file or a folder is an error.
fn content_of(generation: &Path) -> Result<Content> {
    let mut content = Content {
        files: Vec::new(),
        folders: Vec::new(),
    };
    for entry in walkdir::WalkDir::new(generation).sort_by_file_name() {
        let entry = entry.map_err(|err| PkgError::Io {
            path: err.path().unwrap_or(generation).display().to_string(),
            source: err.into(),
        })?;
        let kind = entry.file_type();
        if kind.is_dir() {
            content.folders.push(entry.into_path());
        } else if kind.is_file() {
            // Each entry of the walk is below its root.
            let relative = entry
                .path()
                .strip_prefix(generation)
                .unwrap_or(entry.path());
            content.files.push(relative.to_path_buf());
        } else {
            return Err(PkgError::Install(format!(
                "`{}` is not a regular file",
                entry.path().display()
            )));
        }
    }
    content.files.sort();
    Ok(content)
}

/// The sha256 over the path and the sha256 of each file.
fn digest_of(generation: &Path, files: &[PathBuf]) -> Result<String> {
    let mut list = String::new();
    for file in files {
        let path = generation.join(file);
        let digest = compute_file_digest::<Sha256>(&path).map_err(|source| PkgError::Io {
            path: path.display().to_string(),
            source,
        })?;
        list.push_str(&format!("{} {}\n", sha256_hex(&digest), file.display()));
    }
    Ok(sha256_hex(&compute_bytes_digest::<Sha256>(&list)))
}

fn content_digest(generation: &Path) -> Result<String> {
    digest_of(generation, &content_of(generation)?.files)
}
