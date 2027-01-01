//! The stop of an install at each license that is not clear.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use futures_util::{StreamExt, TryStreamExt, stream};
use rattler_lock::LockFile;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::channels::{is_own, read_environments, read_locks};
use super::removed::{Package as Locked, read};
use super::{InstallDir, PROJECT_FILE, Plan, create_dir};
use crate::archive::OpenArchive;
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::extract::sha256_hex;
use crate::fetch::{
    DOWNLOAD_CONCURRENCY_LIMIT, LockedArchive, archives_to_fetch, base_digests, fetch_archive,
    http_client,
};
use crate::licenses::{Attestations, Decision, Package, Stated, Unclear, decide};
use crate::lockfile::pypi_sha256;
use crate::output::variant_name;
use crate::project::ProjectManifest;
use crate::sbom::pypi::fetch_wheel_metadata;
use crate::solve::{Ecosystem, nullable};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub struct NamedPackage {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub version: String,
}

impl fmt::Display for NamedPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ecosystem = variant_name(&self.ecosystem);
        let [name, version] = [&self.name, &self.version].map(|of| sanitize_single_line(of));
        write!(f, "{ecosystem} `{name}` {version}")
    }
}

/// A package whose license is not clear, and what a person reads to attest it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct UnclearPackage {
    #[serde(flatten)]
    pub package: NamedPackage,
    #[serde(flatten)]
    pub license: Unclear,
}

/// An install that stops, because a person must attest the license of each of these packages.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct NeedsAttestation {
    pub packages: Vec<UnclearPackage>,
}

impl fmt::Display for NeedsAttestation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "the install stopped, because a license is not clear:")?;
        for UnclearPackage { package, license } in &self.packages {
            let stated = license.license.as_deref().unwrap_or("no license");
            writeln!(
                f,
                "  {package} states `{}`: {}\n    license_sha256 {}",
                sanitize_single_line(stated),
                sanitize_single_line(&license.detail),
                license.license_sha256
            )?;
        }
        write!(
            f,
            "A person must read the `text` of each license in the result of `--json`, and claim the right to use the package with `--attestations <file>`. Keep the claims of an earlier stop in the file until the install activates. An agent must never make this claim"
        )
    }
}

/// A package that a named environment has only because of the base, and that it does not get.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LeftOut {
    pub environment: String,
    #[serde(flatten)]
    pub package: NamedPackage,
    /// The package whose license is not clear and that it needs. Without one, its own license is not
    /// clear.
    #[schemars(required, schema_with = "nullable::<NamedPackage>")]
    pub needs: Option<NamedPackage>,
}

impl LeftOut {
    /// A lock can have a conda name with a capital letter, and another version of it without one.
    pub(super) fn is(&self, environment: &str, ecosystem: Ecosystem, name: &str) -> bool {
        self.environment == environment
            && self.package.ecosystem == ecosystem
            && self.package.name.eq_ignore_ascii_case(name)
    }
}

/// One line for each environment.
pub(super) fn warnings_of(left_out: &[LeftOut]) -> String {
    let mut lines = String::new();
    for left in left_out.chunk_by(|a, b| a.environment == b.environment) {
        let (unclear, users): (Vec<_>, Vec<_>) = left.iter().partition(|of| of.needs.is_none());
        let list = |of: &[&LeftOut]| {
            let names = of.iter().map(|of| of.package.to_string());
            names.collect::<Vec<_>>().join(", ")
        };
        let users = match &users[..] {
            [] => String::new(),
            users => format!(". These need one of them: {}", list(users)),
        };
        let Some(LeftOut {
            environment,
            package: NamedPackage {
                ecosystem, name, ..
            },
            ..
        }) = left.iter().min_by_key(|of| of.needs.is_some())
        else {
            continue;
        };
        lines.push_str(&format!(
            "warning: packages that `{environment}` leaves out: {}. No request needs them, and a license is not clear: {}{users}. To get one back, request it, for example with `--env {environment} --{} {}`\n",
            left.len(),
            list(&unclear),
            variant_name(ecosystem),
            sanitize_single_line(name),
        ));
    }
    lines
}

/// What the check found in an install that does not stop.
pub(super) struct Checked {
    /// The packages that are open and do not state it.
    pub(super) open_not_stated: Vec<NamedPackage>,
    pub(super) left_out: Vec<LeftOut>,
}

/// What the check needs from its step.
pub(super) struct LicenseCheck<'a> {
    pub(super) dir: &'a InstallDir,
    pub(super) plan: &'a Plan,
    pub(super) base: &'a LockFile,
    /// The folder with the new lockfiles.
    pub(super) locks: &'a Path,
    pub(super) attestations: &'a Attestations,
}

/// The lines of `open_not_stated` in the text of a result.
pub(super) fn named(open_not_stated: &[NamedPackage]) -> String {
    let lines = open_not_stated.iter().map(|package| {
        format!("  read the license of {package}: only its files or one of its fields say that it is open\n")
    });
    lines.collect()
}

/// The archives of `environment` that the check read. `lock` takes them from there.
pub(super) fn checked_dir(dir: &InstallDir, environment: &str) -> PathBuf {
    dir.root().join("checked").join(environment)
}

impl LicenseCheck<'_> {
    /// Check each archive that the base and the active generation do not have, and add the decisions
    /// for the builds.
    pub(super) async fn run(&self, of_builds: Vec<(NamedPackage, Decision)>) -> Result<Checked> {
        let of_builds = of_builds.into_iter();
        let mut decisions: Vec<_> = of_builds
            .map(|(of, decision)| (None, of, decision))
            .collect();
        let client = http_client()?;
        let client = &client;
        let archives = self.new_archives()?;
        let of_archives = stream::iter(&archives)
            .map(|(archive, dir)| async move {
                let package = NamedPackage::from(archive);
                let decision = decide_archive(client, archive, dir).await?;
                Ok::<_, PkgError>((Some(sha256_hex(&archive.sha256)), package, decision))
            })
            .buffer_unordered(DOWNLOAD_CONCURRENCY_LIMIT)
            .try_collect::<Vec<_>>();
        decisions.extend(of_archives.await?);

        let mut open_not_stated = Vec::new();
        let mut unclear = Vec::new();
        for (archive, package, decision) in decisions {
            match decision {
                Decision::Open => {}
                Decision::OpenNotStated => open_not_stated.push((archive, package)),
                Decision::Unclear(license) => {
                    let sha256 = license.license_sha256.clone();
                    let name = &package.name;
                    let claim = self.attestations.of(package.ecosystem, name, &sha256);
                    if claim.is_none() {
                        unclear.push((archive, (package, sha256), license));
                    }
                }
            }
        }
        let archives = unclear
            .iter()
            .filter_map(|(archive, ..)| archive.as_deref());
        let (left_out, stays) = self.leave_out(&archives.collect())?;
        let stays = |archive: &Option<String>| archive.as_ref().is_none_or(|of| stays(of));
        unclear.retain(|(archive, ..)| stays(archive));
        open_not_stated.retain(|(archive, _)| stays(archive));
        let mut open_not_stated: Vec<_> = open_not_stated.into_iter().map(|(_, of)| of).collect();
        open_not_stated.sort();
        // Two environments can have different builds of one version.
        open_not_stated.dedup();
        if unclear.is_empty() {
            return Ok(Checked {
                open_not_stated,
                left_out,
            });
        }
        let packages: BTreeMap<_, _> = unclear.into_iter().map(|(_, key, of)| (key, of)).collect();
        let packages = packages.into_iter();
        let packages = packages.map(|((package, _), license)| UnclearPackage { package, license });
        Err(PkgError::NeedsAttestation(Box::new(NeedsAttestation {
            packages: packages.collect(),
        })))
    }

    /// The packages that the named environments do not get, because `unclear` has their archive or the
    /// one of a package that they need, and no request needs them. The function tells if an archive
    /// stays in an environment.
    fn leave_out(
        &self,
        unclear: &HashSet<&str>,
    ) -> Result<(Vec<LeftOut>, impl Fn(&str) -> bool + use<>)> {
        let mut left_out = Vec::new();
        let mut gone: HashMap<String, bool> = HashMap::new();
        let project = ProjectManifest::from_file(&self.dir.generation().join(PROJECT_FILE))?;
        let environments = if unclear.is_empty() {
            BTreeMap::new()
        } else {
            read(
                self.locks,
                self.plan.platform,
                self.plan.generation,
                &project,
            )?
        };
        for (environment, packages) in &environments {
            let mut left = BTreeMap::new();
            let is_named = !["default", "tools"].contains(&environment.as_str());
            let archive = |of: &Locked| of.locked.sha256.clone().unwrap_or_default();
            let is_unclear = |of: &&Locked| is_named && unclear.contains(&*archive(of));
            for package in packages.all.iter().filter(is_unclear) {
                let (requests, users) = packages.needing(package);
                if !requests.is_empty() {
                    continue;
                }
                left.insert(NamedPackage::from(package), None);
                for user in users {
                    let needs = || Some(NamedPackage::from(package));
                    left.entry(NamedPackage::from(user)).or_insert_with(needs);
                }
            }
            for package in &packages.all {
                let leaves = left.contains_key(&NamedPackage::from(package));
                *gone.entry(archive(package)).or_insert(true) &= leaves;
            }
            left_out.extend(left.into_iter().map(|(package, needs)| LeftOut {
                environment: environment.clone(),
                package,
                needs,
            }));
        }
        Ok((left_out, move |archive: &str| {
            gone.get(archive) != Some(&true)
        }))
    }

    /// Each archive with the folder for it.
    fn new_archives(&self) -> Result<Vec<(LockedArchive, PathBuf)>> {
        let platform = self.plan.platform;
        let mut seen = HashSet::new();
        for environment in ["default", "tools"] {
            seen.extend(base_digests(self.base, environment, platform)?);
        }
        if let Some(active) = self.plan.active(self.dir) {
            for env in read_environments(&active, platform)? {
                let conda = env.conda.iter().map(|of| of.package_record.sha256);
                seen.extend(conda.chain(env.pypi.iter().map(pypi_sha256)).flatten());
            }
        }
        let mut archives = Vec::new();
        for lock in read_locks(self.locks)? {
            for (environment, _) in lock.environments() {
                // `generate` gives the license of a package that the install builds.
                let is_built = |of: &LockedArchive| {
                    ["default", environment]
                        .iter()
                        .any(|place| is_own(&of.url, self.plan.generation, place))
                };
                let mut new = archives_to_fetch(&lock, self.base, environment, platform)?;
                new.retain(|of| !is_built(of) && seen.insert(of.sha256));
                let dir = checked_dir(self.dir, environment);
                archives.extend(new.into_iter().map(|of| (of, dir.clone())));
            }
        }
        Ok(archives)
    }
}

impl From<&LockedArchive> for NamedPackage {
    fn from(archive: &LockedArchive) -> Self {
        Self {
            ecosystem: archive.ecosystem,
            name: archive.name.clone(),
            version: archive.version.clone(),
        }
    }
}

impl From<&Locked> for NamedPackage {
    fn from(package: &Locked) -> Self {
        Self {
            ecosystem: package.locked.section.ecosystem(),
            name: package.locked.name.clone(),
            version: package.locked.version.clone(),
        }
    }
}

impl<'a> From<&'a NamedPackage> for Package<'a> {
    fn from(package: &'a NamedPackage) -> Self {
        Self {
            ecosystem: package.ecosystem,
            name: &package.name,
            version: &package.version,
        }
    }
}

/// Without a download when the metadata is sufficient.
async fn decide_archive(
    client: &reqwest::Client,
    archive: &LockedArchive,
    dir: &Path,
) -> Result<Decision> {
    let package = NamedPackage::from(archive);
    let LockedArchive { name, version, .. } = archive;
    let mut stated = match archive.ecosystem {
        Ecosystem::Conda => Stated::of_field(name, archive.license.as_deref()),
        Ecosystem::Pypi => {
            // Without an answer of the index, the metadata in the wheel decides.
            let metadata = fetch_wheel_metadata(client, &archive.url, name, version).await;
            Stated::of_wheel(name, &metadata.ok().flatten().unwrap_or_default())
        }
    };
    if stated.is_open() {
        return Ok(decide((&package).into(), &stated, Some(Vec::new())));
    }
    create_dir(dir)?;
    fetch_archive(client, archive, &[], dir).await?;
    let path = dir.join(&archive.file_name);
    let failed = |err: String| PkgError::Install(format!("the license files of {package}: {err}"));
    let of = package.clone();
    // The digest and the unpack of a large archive would stop the other downloads.
    let decision = tokio::task::spawn_blocking(move || {
        let mut open = OpenArchive::open(&path).map_err(|err| err.to_string())?;
        let files = match of.ecosystem {
            Ecosystem::Conda => open.conda_licenses()?,
            Ecosystem::Pypi => {
                let (metadata, files) = open.wheel_licenses()?;
                stated = Stated::of_wheel(&of.name, &metadata.into());
                files
            }
        };
        Ok(decide(Package::from(&of), &stated, files))
    });
    let decision = decision.await.map_err(|err| failed(err.to_string()))?;
    decision.map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_with_only_users_has_a_warning() {
        let package = NamedPackage {
            ecosystem: Ecosystem::Pypi,
            name: "user".to_string(),
            version: "1.0".to_string(),
        };
        let left_out = LeftOut {
            environment: "x".to_string(),
            needs: Some(package.clone()),
            package,
        };
        assert!(warnings_of(&[left_out]).contains("`--env x --pypi user`"));
    }

    #[test]
    fn a_conda_name_with_a_capital_letter_is_the_same_package() {
        let of = |ecosystem| LeftOut {
            environment: "x".to_string(),
            package: NamedPackage {
                ecosystem,
                name: "Quiet".to_string(),
                version: "2.0".to_string(),
            },
            needs: None,
        };
        assert!(of(Ecosystem::Conda).is("x", Ecosystem::Conda, "quiet"));
        assert!(!of(Ecosystem::Conda).is("x", Ecosystem::Pypi, "quiet"));
        assert!(!of(Ecosystem::Conda).is("y", Ecosystem::Conda, "quiet"));
    }

    #[test]
    fn a_name_of_a_channel_does_not_change_the_line_of_a_result() {
        let package = NamedPackage {
            ecosystem: Ecosystem::Conda,
            name: "de\u{202e}mo".to_string(),
            version: "1.0\n2".to_string(),
        };
        assert_eq!(package.to_string(), "conda `de\\u{202e}mo` 1.0\\n2");
    }
}
