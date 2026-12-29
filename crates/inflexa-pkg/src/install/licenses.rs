//! The stop of an install at each license that is not clear.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use futures_util::{StreamExt, TryStreamExt, stream};
use rattler_lock::LockFile;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::channels::{is_own, read_environments, read_locks};
use super::{InstallDir, Plan, create_dir};
use crate::archive::OpenArchive;
use crate::error::{PkgError, Result, sanitize_single_line};
use crate::fetch::{
    DOWNLOAD_CONCURRENCY_LIMIT, LockedArchive, archives_to_fetch, base_digests, fetch_archive,
    http_client,
};
use crate::licenses::{Attestations, Decision, Package, RLicense, Stated, Unclear, decide};
use crate::lockfile::pypi_sha256;
use crate::output::variant_name;
use crate::sbom::pypi::fetch_wheel_metadata;
use crate::solve::Ecosystem;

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
    /// Check each archive that the base and the active generation do not have, and each of `builds`.
    /// The result has the packages that are open and do not state it.
    pub(super) async fn run(
        &self,
        builds: &[(NamedPackage, &RLicense)],
    ) -> Result<Vec<NamedPackage>> {
        let mut decisions = Vec::new();
        for (package, license) in builds {
            let stated = Stated::of_field(&package.name, Some(&license.stated));
            let files = Some(license.files.clone());
            decisions.push((package.clone(), decide(package.into(), &stated, files)));
        }
        let client = http_client()?;
        let client = &client;
        let archives = self.new_archives()?;
        let of_archives = stream::iter(&archives)
            .map(|(archive, dir)| async move {
                let package = NamedPackage::from(archive);
                let decision = decide_archive(client, archive, dir).await?;
                Ok::<_, PkgError>((package, decision))
            })
            .buffer_unordered(DOWNLOAD_CONCURRENCY_LIMIT)
            .try_collect::<Vec<_>>();
        decisions.extend(of_archives.await?);

        let mut open_not_stated = Vec::new();
        let mut unclear = BTreeMap::new();
        for (package, decision) in decisions {
            match decision {
                Decision::Open => {}
                Decision::OpenNotStated => open_not_stated.push(package),
                Decision::Unclear(license) => {
                    let sha256 = license.license_sha256.clone();
                    let name = &package.name;
                    let claim = self.attestations.of(package.ecosystem, name, &sha256);
                    if claim.is_none() {
                        unclear.insert((package, sha256), license);
                    }
                }
            }
        }
        open_not_stated.sort();
        // Two environments can have different builds of one version.
        open_not_stated.dedup();
        if unclear.is_empty() {
            return Ok(open_not_stated);
        }
        let packages = unclear.into_iter();
        let packages = packages.map(|((package, _), license)| UnclearPackage { package, license });
        Err(PkgError::NeedsAttestation(Box::new(NeedsAttestation {
            packages: packages.collect(),
        })))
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
    fetch_archive(client, archive, &[dir.to_path_buf()], dir).await?;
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
    fn a_name_of_a_channel_does_not_change_the_line_of_a_result() {
        let package = NamedPackage {
            ecosystem: Ecosystem::Conda,
            name: "de\u{202e}mo".to_string(),
            version: "1.0\n2".to_string(),
        };
        assert_eq!(package.to_string(), "conda `de\\u{202e}mo` 1.0\\n2");
    }
}
