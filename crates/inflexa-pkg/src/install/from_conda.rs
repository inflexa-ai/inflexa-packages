//! The packages of a `--pypi` request that PyPI cannot give, and that come from conda.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use pep508_rs::{PackageName, VersionOrUrl};
use rattler_conda_types::{RepoDataRecord, Version};
use rattler_digest::Sha256Hash;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;
use uv_pypi_types::Metadata23;

use super::ProvenArchive;
use crate::archive::OpenArchive;
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::extract::sha256_hex;
use crate::fetch::{LockedArchive, fetch_archive, http_client};
use crate::project::{ProjectFile, RequestPlace};
use crate::sbom::pypi::{PypiProject, fetch_pypi_project};
use crate::solve::{InstalledEnv, python_minor};

/// The limit on the recipe and the metadata of one archive.
const MAX_FACTS_BYTES: usize = 16 * 1024 * 1024;

/// A package of conda in the place of the one that PyPI cannot give.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FromConda {
    /// The PyPI request.
    pub request: String,
    pub environment: String,
    pub platform: String,
    /// The conda package.
    pub name: String,
    /// The version of the Python package.
    pub version: String,
    /// The version of the conda package.
    pub conda_version: String,
    /// The channel of the conda package.
    pub channel: String,
    /// The newest version of PyPI.
    pub newest: String,
    /// The Python for which PyPI has no solution.
    pub python: String,
    /// The archive that `plan` proved to be of the same project.
    pub sha256: String,
}

impl fmt::Display for FromConda {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let of_conda = if self.version == self.conda_version {
            String::new()
        } else {
            format!(
                " (the conda version is {})",
                sanitize_single_line(&self.conda_version)
            )
        };
        write!(
            f,
            "`--pypi {}`: no permitted version solves with the wheels of PyPI on {}, thus `{}` has `{}` {}{of_conda} of {}; the newest version of PyPI is {}",
            self.request,
            self.platform,
            self.environment,
            self.name,
            sanitize_single_line(&self.version),
            self.channel,
            sanitize_single_line(&self.newest),
        )
    }
}

/// A package of `from-pypi` that a solution does not permit to stay in the place of its PyPI request.
pub(super) struct Misplaced {
    pub(super) place: RequestPlace,
    request: pep508_rs::Requirement,
    pub(super) why: String,
}

impl fmt::Display for Misplaced {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `project.toml` of a person can have any text here.
        write!(
            f,
            "`{}` of conda cannot stay in the place of `--pypi {}`: {}",
            sanitize_single_line(&self.place.name),
            sanitize_single_line(&self.request.to_string()),
            self.why
        )
    }
}

impl Misplaced {
    pub(super) fn new(place: RequestPlace, request: &pep508_rs::Requirement, why: String) -> Self {
        Self {
            place,
            request: request.clone(),
            why,
        }
    }
}

/// Each package of `from-pypi` that does not obey the limit of its PyPI request in `environments`. A move of
/// Python and a drop are no such rule: a person can request them, and the result names them.
pub(super) fn misplaced(project: &ProjectFile, environments: &[InstalledEnv]) -> Vec<Misplaced> {
    let of_project = project.requests_from_pypi().filter_map(|(place, request)| {
        let why = refusal(&place, request, environments)?;
        Some(Misplaced::new(place, request, why))
    });
    of_project.collect()
}

pub(super) fn archives_from_pypi(
    project: &ProjectFile,
    environments: &[InstalledEnv],
) -> BTreeSet<ProvenArchive> {
    let places = project.requests_from_pypi().map(|(place, _)| place);
    places
        .filter_map(|place| archive_of(&place, environments))
        .collect()
}

pub(super) fn archive_of(
    place: &RequestPlace,
    environments: &[InstalledEnv],
) -> Option<ProvenArchive> {
    let sha256 = record_of(environments, place)?.package_record.sha256?;
    Some(ProvenArchive {
        environment: place.environment.clone(),
        name: place.name.clone(),
        sha256: sha256_hex(&sha256),
        site_packages: site_packages(place, environments)?,
    })
}

fn refusal(
    place: &RequestPlace,
    request: &pep508_rs::Requirement,
    environments: &[InstalledEnv],
) -> Option<String> {
    let Some(record) = record_of(environments, place) else {
        return Some("no package of conda has its name".to_string());
    };
    let version = record.package_record.version.as_str();
    (!permits(request, &version)).then(|| {
        format!(
            "its version {} does not satisfy the request",
            sanitize_single_line(&version)
        )
    })
}

/// Whether `request` permits `version`. conda and PEP 440 do not agree on each version.
pub(super) fn permits(request: &pep508_rs::Requirement, version: &str) -> bool {
    match &request.version_or_url {
        None => true,
        Some(VersionOrUrl::VersionSpecifier(limit)) => {
            pep440_rs::Version::from_str(version).is_ok_and(|of| limit.contains(&of))
        }
        Some(VersionOrUrl::Url(_)) => false,
    }
}

pub(super) fn record_of<'e>(
    environments: &'e [InstalledEnv],
    place: &RequestPlace,
) -> Option<&'e RepoDataRecord> {
    let mut environments = environments.iter();
    let environment = environments.find(|env| env.environment == place.environment)?;
    let mut records = environment.conda.iter();
    records.find(|record| record.package_record.name.as_normalized() == place.name)
}

/// Whether `environment` has the minor version of `python`.
pub(super) fn has_python(environment: &InstalledEnv, python: &str) -> bool {
    python_minor(&environment.conda) == minor_of(python)
}

pub(super) fn minor_of(python: &str) -> Option<(u64, u64)> {
    Version::from_str(python).ok()?.as_major_minor()
}

/// The folder in the archive of the package at `place` that becomes the `site-packages` of its environment.
pub(super) fn site_packages(
    place: &RequestPlace,
    environments: &[InstalledEnv],
) -> Option<PathBuf> {
    if record_of(environments, place)?
        .package_record
        .noarch
        .is_python()
    {
        return Some(PathBuf::from("site-packages"));
    }
    let mut environments = environments.iter();
    let environment = environments.find(|env| env.environment == place.environment)?;
    let (major, minor) = python_minor(&environment.conda)?;
    Some(PathBuf::from(format!(
        "lib/python{major}.{minor}/site-packages"
    )))
}

/// The project of the index that an archive of conda proves to be its own one.
pub(super) struct Proof {
    pub(super) project: PypiProject,
    /// The version of the Python package. The one of conda can be the tag of a repository or have a suffix of
    /// conda, thus only this one says if the request permits the package.
    pub(super) version: String,
}

/// The project of the index `index` that `archive` proves to be its own one, or why nothing proves it. An
/// equal name is no proof. A fork with another name can still have the address of the original, thus the
/// address is a proof only for a conda package with the name of the project.
pub(super) async fn same_project(
    archive: &LockedArchive,
    name: &str,
    site_packages: PathBuf,
    index: &Url,
    local_dirs: &[PathBuf],
    dir: &Path,
) -> Result<std::result::Result<Proof, String>> {
    let client = http_client()?;
    let project = match fetch_pypi_project(&client, index, name).await? {
        Ok(project) if is_name(&project.info.name, name) => project,
        Ok(_) => {
            return Ok(Err(format!(
                "the package index gives the facts of another project for `{name}`, thus nothing proves that the two are one project"
            )));
        }
        Err(why) => {
            return Ok(Err(format!(
                "the package index gives no facts about the project `{name}` ({why}), thus nothing proves that the two are one project"
            )));
        }
    };
    fetch_archive(&client, archive, local_dirs, dir).await?;
    let path = dir.join(&archive.file_name);
    let sha256 = archive.sha256;
    let version = &archive.version;
    let has_own_name = is_name(&archive.name, name);
    // The digest and the unpack of a large archive would stop the other tasks.
    let facts =
        tokio::task::spawn_blocking(move || ArchiveFacts::read(&path, &sha256, &site_packages));
    let facts = facts
        .await
        .map_err(|err| PkgError::Install(err.to_string()))??;
    Ok(match facts {
        Ok(facts) => match facts.prove(name, version, &project, has_own_name) {
            Ok(version) => Ok(Proof { project, version }),
            Err(why) => Err(why.to_string()),
        },
        Err(err) => Err(format!("its archive is of no use as a proof: {err}")),
    })
}

/// Whether `text` is the normalized name `name` of a Python package.
fn is_name(text: &str, name: &str) -> bool {
    PackageName::from_str(text).is_ok_and(|of| of.as_ref() == name)
}

fn is_same_version(one: &str, other: &str) -> bool {
    let parsed = |text| pep440_rs::Version::from_str(text).ok();
    parsed(one).is_some_and(|of| parsed(other) == Some(of))
}

/// What a conda archive says about the Python package that it has.
struct ArchiveFacts {
    metadata: Vec<Metadata23>,
    recipe: String,
}

impl ArchiveFacts {
    /// The facts, or why the content of the archive gives none.
    fn read(
        path: &Path,
        sha256: &Sha256Hash,
        site_packages: &Path,
    ) -> Result<std::result::Result<Self, String>> {
        let mut open = OpenArchive::open(path).map_err(|source| PkgError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if open.sha256 != *sha256 {
            return Err(PkgError::Install(format!(
                "`{}` changed after its download",
                path.display()
            )));
        }
        let files = open.conda_files(
            |of| is_recipe(of) || is_metadata(of, site_packages),
            MAX_FACTS_BYTES,
        );
        let files = match files {
            Ok(files) => files,
            // The error can have a path of the archive.
            Err(err) => return Ok(Err(sanitize_single_line(&err))),
        };
        let (recipes, metadata): (Vec<_>, Vec<_>) =
            files.into_iter().partition(|(path, _)| is_recipe(path));
        let recipes = recipes
            .iter()
            .map(|(_, text)| String::from_utf8_lossy(text).into_owned());
        let metadata = metadata.iter();
        Ok(Ok(Self {
            metadata: metadata
                .filter_map(|(_, text)| Metadata23::parse(text).ok())
                .collect(),
            recipe: recipes.collect::<Vec<_>>().join("\n"),
        }))
    }

    /// The version of the Python package `name`, when the archive is the one of `project`, else why nothing proves
    /// it. `of_conda` is the version of the conda package.
    fn prove(
        &self,
        name: &str,
        of_conda: &str,
        project: &PypiProject,
        has_own_name: bool,
    ) -> std::result::Result<String, &'static str> {
        const UNPROVEN: &str = "nothing proves that the two are one project";
        let version_of = |found: &[&str]| match found {
            _ if found.iter().any(|of| is_same_version(of, of_conda)) => Ok(of_conda.to_string()),
            [] => Ok(of_conda.to_string()),
            [one, others @ ..] if others.iter().all(|of| is_same_version(of, one)) => {
                Ok(one.to_string())
            }
            _ => Err("its archive names more than one version of the Python package"),
        };
        let is_named = |of: &&Metadata23| is_name(&of.name, name);
        let own: Vec<&Metadata23> = self.metadata.iter().filter(is_named).collect();
        if own.is_empty() {
            return Err(UNPROVEN);
        }
        let words = self.recipe.split(|ch: char| !ch.is_ascii_alphanumeric());
        let digests: HashSet<&str> = words.filter(|word| word.len() == 64).collect();
        let releases = project.releases.iter().filter(|(_, files)| {
            let mut files = files.iter();
            files.any(|file| digests.contains(file.digests.sha256.as_str()))
        });
        let releases: Vec<&str> = releases.map(|(of, _)| of.as_str()).collect();
        if !releases.is_empty() {
            return version_of(&releases);
        }
        if !has_own_name {
            return Err(UNPROVEN);
        }
        let of_archive = own.iter().flat_map(|of| {
            // Each one is `<label>, <URL>`.
            let urls = of.project_urls.to_vec_str().into_iter();
            let urls = urls.filter_map(|of| {
                let (label, url) = of.rsplit_once(", ")?;
                is_of_project(label).then(|| url.to_string())
            });
            of.home_page.iter().cloned().chain(urls)
        });
        let info = &project.info;
        let urls = info.project_urls.iter().flatten();
        let urls = urls.filter(|(label, _)| is_of_project(label));
        let of_pypi = info
            .home_page
            .iter()
            .chain(urls.filter_map(|(_, url)| url.as_ref()));
        let of_pypi: BTreeSet<String> = of_pypi.filter_map(|url| address(url, name)).collect();
        let mut of_archive = of_archive.filter_map(|url| address(&url, name));
        if !of_archive.any(|of| of_pypi.contains(&of)) {
            return Err(UNPROVEN);
        }
        // Many projects have a placeholder in the metadata of a build from a repository, for example `0.0.0`.
        // Only a release with the version of conda shows that the version of the metadata is one.
        let is_release = |of: &str| project.releases.keys().any(|key| is_same_version(key, of));
        let is_conda_release = is_release(of_conda);
        let versions = own.iter().map(|of| of.version.as_str());
        let versions: Vec<&str> = versions
            .filter(|of| !is_conda_release || is_release(of))
            .collect();
        version_of(&versions)
    }
}

fn is_recipe(path: &Path) -> bool {
    let names = ["meta.yaml", "recipe.yaml", "rendered_recipe.yaml"];
    names
        .iter()
        .any(|name| path == Path::new("info/recipe").join(name))
}

/// The metadata of a package directly in `site_packages`. A package can have a copy of another one in its own
/// folder.
fn is_metadata(path: &Path, site_packages: &Path) -> bool {
    let Ok(below) = path.strip_prefix(site_packages) else {
        return false;
    };
    let names: Option<Vec<&str>> = below.iter().map(|name| name.to_str()).collect();
    match names.as_deref() {
        Some([file]) => file.ends_with(".egg-info"),
        Some([folder, "METADATA"]) => folder.ends_with(".dist-info"),
        Some([folder, "PKG-INFO"]) => folder.ends_with(".egg-info"),
        _ => false,
    }
}

/// The address of the project `name`: on a code host its repository, else a host with its name. Any
/// other address can be the one of many projects.
fn address(url: &str, name: &str) -> Option<String> {
    const CODE_HOSTS: [&str; 4] = ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org"];
    // The template that the Python tutorial tells each author to copy.
    const TEMPLATE: &str = "github.com/pypa/sampleproject";
    // The first part of the address of a page that is no repository. No owner of GitHub can have one of these
    // names.
    const NO_OWNERS: [&str; 7] = [
        "apps", "explore", "groups", "orgs", "sponsors", "topics", "users",
    ];
    let url = Url::parse(url.trim()).ok()?;
    let host = url.host_str()?.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    if !CODE_HOSTS.contains(&host) {
        let (labels, _) = host.rsplit_once('.')?;
        return labels
            .split('.')
            .any(|label| label == name)
            .then(|| host.to_string());
    }
    let path = url.path().to_lowercase();
    let names = path.split('/').filter(|name| !name.is_empty());
    // A repository of GitLab can be in a group of a group, and `-` ends its path.
    let most = if host == "gitlab.com" { usize::MAX } else { 2 };
    let names: Vec<&str> = names.take_while(|name| *name != "-").take(most).collect();
    let (last, owner) = names
        .split_last()
        .filter(|(_, owner)| owner.first().is_some_and(|of| !NO_OWNERS.contains(of)))?;
    let repository = last.strip_suffix(".git").unwrap_or(last);
    let address = format!("{host}/{}/{repository}", owner.join("/"));
    (address != TEMPLATE).then_some(address)
}

/// Whether a URL with this label is the home page or the repository, by the well-known labels of the
/// packaging specification. Many projects can have one address for money, a license, or a chat.
fn is_of_project(label: &str) -> bool {
    let letters = label.chars().filter(char::is_ascii_alphanumeric);
    let label = letters.collect::<String>().to_lowercase();
    ["homepage", "source", "repository", "sourcecode", "github"].contains(&label.as_str())
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::archive::tests::{conda, tar_header, tar_with};

    #[test]
    fn a_path_of_the_archive_makes_no_line_of_the_reason() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("demo-1.0-0.conda");
        let tar = tar_with(|tar| {
            let header = tar_header(tar::EntryType::GNUSparse, "hole\nA false line", 0);
            tar.append(&header, std::io::empty()).expect("append");
        });
        conda(&path, &tar);
        let sha256 = OpenArchive::open(&path).expect("open").sha256;
        let facts = ArchiveFacts::read(&path, &sha256, Path::new("")).expect("read");
        let why = facts.err().expect("no facts");
        assert!(
            why.contains("a sparse entry") && !why.contains('\n'),
            "{why:?}"
        );
    }

    #[test]
    fn a_proof_reads_only_the_archive_of_the_lock() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("demo-1.0-0.conda");
        std::fs::write(&path, "another archive").expect("write file");
        let err = ArchiveFacts::read(&path, &Sha256Hash::default(), Path::new(""))
            .err()
            .expect("another digest");
        assert!(
            err.to_string().contains("changed after its download"),
            "{err}"
        );
    }
}
