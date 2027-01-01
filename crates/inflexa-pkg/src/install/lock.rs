use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use rattler_conda_types::{RepoDataRecord, Subdir, Version};
use rattler_digest::Sha256Hash;
use schemars::JsonSchema;
use serde::Serialize;

use super::channels::{Installed, built_packages, is_own, read_environments, versions_of};
use super::data;
use super::from_conda::{archives_from_pypi, has_python};
use super::licenses::{
    Checked, LeftOut, LicenseCheck, NamedPackage, checked_dir, named, warnings_of,
};
use super::removed::changes;
use super::{
    CUSTOM_PKGS_DIR, ENVS_DIR, InstallDir, MAX_DOCUMENT_BYTES, MovedForBuild, PROJECT_FILE,
    PROJECT_LOCK, Plan, PlannedBuild, Source, create_dir, read_attestations, solve_request,
    write_json,
};
use crate::archive::OpenArchive;
use crate::config::ChannelConfig;
use crate::error::{PkgError, Result, sanitize_single_line, write_atomic};
use crate::fetch::{FetchRequest, FetchSummary, MAX_ARCHIVE_BYTES, fetch_archives};
use crate::lockfile::{extract_env_records, read_lockfile, require_env_records, without_packages};
use crate::materialize::conda::index_custom_conda_archives;
use crate::output::Report;
use crate::project::ProjectFile;
use crate::rendered::{RENDERED_RECIPE, ResolvedRecord, parse_rendered};
use crate::repair::Repair;
use crate::solve::{Dropped, Ecosystem, InstalledEnv, Moved, python_minor, solve_project};

#[derive(Debug, Clone)]
pub struct LockRequest {
    pub dir: InstallDir,
    pub base_lock: PathBuf,
    pub cache_dir: PathBuf,
    pub config: ChannelConfig,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LockSummary {
    pub environments: Vec<FetchSummary>,
    pub moved: Vec<Moved>,
    pub dropped: Vec<Dropped>,
    /// The packages that go below their version in the active generation, also to the one of the base.
    pub lowered: Vec<Lowered>,
    /// As in the result of `plan`, for the packages of the new lockfiles.
    pub open_not_stated: Vec<NamedPackage>,
    /// As in the result of `plan`. The new lockfiles do not have them.
    pub left_out: Vec<LeftOut>,
}

/// A conda package that has a lower version than in the active generation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Lowered {
    pub name: String,
    pub from: String,
    pub to: String,
    pub environment: String,
}

/// An archive of this install.
struct BuiltArchive {
    sha256: Option<Sha256Hash>,
    host: Vec<ResolvedRecord>,
}

impl Report for LockSummary {
    fn format_report(&self) -> String {
        let mut out = String::new();
        for environment in &self.environments {
            out.push_str(&environment.format_report());
        }
        for moved in &self.moved {
            out.push_str(&format!("{moved}\n"));
        }
        for dropped in &self.dropped {
            out.push_str(&format!(
                "dropped `{}` {} ({})\n",
                dropped.name, dropped.version, dropped.environment
            ));
        }
        for lowered in &self.lowered {
            out.push_str(&format!(
                "`{}` goes from {} to {} in `{}`: a package that was built with {} can need a new build\n",
                lowered.name, lowered.from, lowered.to, lowered.environment, lowered.from
            ));
        }
        out.push_str(&named(&self.open_not_stated));
        out.push_str(&warnings_of(&self.left_out));
        out
    }

    fn warnings(&self) -> Vec<&str> {
        self.moved.iter().filter_map(Moved::warning).collect()
    }
}

/// Solve the project with the packages of the build, and fill the new generation.
pub async fn lock(request: LockRequest) -> Result<LockSummary> {
    let dir = &request.dir;
    let mut plan = Plan::read(dir)?;
    let built = dir.root().join("built");
    create_dir(&built)?;
    let archives = take_built(&dir.build_out(), &built, &plan)?;

    let generation = dir.generation();
    let project_file = generation.join(PROJECT_FILE);
    let mut project = ProjectFile::read(&project_file)?;
    let base_lock = read_lockfile(&request.base_lock)?;
    let mut installed = Installed::read(dir, &plan, &base_lock)?;
    let mut packages = built_packages(dir, &plan, &built)?;
    packages.retain(|_, package| {
        let name = package.record.package_record.name.as_normalized();
        !plan.for_hosts.contains(name)
    });
    installed.select(&plan.of_project(), packages);
    let mut solved = solve_project(solve_request(
        &generation,
        &request.base_lock,
        project.manifest()?,
        request.config.clone(),
        &request.cache_dir,
        plan.platform,
        installed.for_solver(&dir.root().join("private"), plan.platform)?,
    ))
    .await?;

    let mut locks = Vec::new();
    let primary = generation.join(PROJECT_LOCK);
    let lock = read_lockfile(&primary)?;
    let records = require_env_records(&lock, "default", plan.platform)?.conda;
    let (base, _) = extract_env_records(&base_lock, "default", plan.platform)?;
    refuse_other_source(&plan, &archives, &records, &base)?;
    refuse_other_version(&plan, &archives, &records)?;
    data::refuse_lost(project.repairs(), &records, plan.generation)?;
    let stored = match plan.active(dir) {
        Some(active) => ProjectFile::read(&active.join(PROJECT_FILE))?
            .repairs()
            .clone(),
        None => BTreeSet::new(),
    };
    refuse_absent_data(project.repairs().difference(&stored), &archives, &records)?;
    refuse_other_project(
        &plan,
        &project,
        &read_environments(&generation, plan.platform)?,
        &solved.dropped,
    )?;
    let names: BTreeSet<&str> = records
        .iter()
        .map(|record| record.package_record.name.as_normalized())
        .collect();
    if project.retain_repairs(|name| names.contains(name)) {
        write_atomic(&project_file, &project.to_toml()?)?;
    }
    let attestations = dir.attestations();
    let Checked {
        open_not_stated,
        left_out,
    } = LicenseCheck {
        dir,
        plan: &plan,
        base: &base_lock,
        locks: &generation,
        attestations: &read_attestations(Some(&attestations))?,
    }
    .run(Vec::new())
    .await?;
    let is_build = |of: &NamedPackage| {
        of.ecosystem == Ecosystem::Conda && plan.builds.iter().any(|build| build.name == of.name)
    };
    plan.open_not_stated.retain(is_build);
    plan.open_not_stated.extend(open_not_stated);
    plan.open_not_stated.sort();
    let is_left = |environment: &str, ecosystem: Ecosystem, name: &str| {
        let mut left_out = left_out.iter();
        left_out.any(|of| of.is(environment, ecosystem, name))
    };
    let environments: BTreeSet<&str> = left_out.iter().map(|of| &*of.environment).collect();
    for name in environments {
        let path = generation.join(ENVS_DIR).join(format!("{name}.lock"));
        let lock = without_packages(&read_lockfile(&path)?, |ecosystem, of| {
            is_left(name, ecosystem, of)
        })?;
        write_atomic(&path, &lock)?;
    }
    solved
        .moved
        .retain(|of| !is_left(&of.environment, of.to_ecosystem, &of.to_package));
    plan.left_out = left_out;
    let lowered = match plan.active(dir) {
        Some(active) => lowered(
            &read_environments(&active, plan.platform)?,
            &read_environments(&generation, plan.platform)?,
        ),
        None => Vec::new(),
    };
    for (name, _) in lock.environments() {
        locks.push((name.to_string(), primary.clone()));
    }
    locks.sort();
    for name in solved.envs.keys() {
        let path = generation.join(ENVS_DIR).join(format!("{name}.lock"));
        locks.push((name.clone(), path));
    }
    let checked = locks.iter().map(|(name, _)| checked_dir(dir, name));
    let checked: Vec<PathBuf> = checked.collect();
    let mut environments = Vec::new();
    for (name, lock_path) in locks {
        let mut local_dirs = vec![built.clone()];
        local_dirs.extend(checked.iter().cloned());
        if let Some(active) = plan.active(dir) {
            let archives = active.join(CUSTOM_PKGS_DIR);
            local_dirs.push(archives.join(&name));
            // Each environment can have a package that the project built.
            local_dirs.push(archives.join("default"));
        }
        environments.push(
            fetch_archives(FetchRequest {
                lock_path,
                base_lock_path: request.base_lock.clone(),
                out_dir: generation.join(CUSTOM_PKGS_DIR).join(&name),
                environment: name,
                platform: Some(plan.platform),
                local_dirs,
            })
            .await?,
        );
    }
    // After the fetch, because `custom-pkgs/` tells which packages are not of the base.
    plan.changes = changes(dir, &plan, &base_lock)?;
    write_json(&dir.plan_file(), &plan)?;
    Ok(LockSummary {
        environments,
        moved: solved.moved,
        dropped: solved.dropped,
        lowered,
        open_not_stated: plan.open_not_stated,
        left_out: plan.left_out,
    })
}

/// `plan` proved one archive of each package of `from-pypi`, and it found that a new one moves no Python and
/// drops no package. A channel can change before this step.
fn refuse_other_project(
    plan: &Plan,
    project: &ProjectFile,
    environments: &[InstalledEnv],
    dropped: &[Dropped],
) -> Result<()> {
    for of in &plan.from_conda {
        let mut environments = environments.iter();
        let environment = environments.find(|env| env.environment == of.environment);
        if !environment.is_some_and(|env| has_python(env, &of.python)) {
            return Err(PkgError::Install(format!(
                "`{}` of conda gives `--pypi {}`, because PyPI has no solution for Python {}, and the new lock has {}",
                of.name,
                of.request,
                of.python,
                match environment.and_then(|env| python_minor(&env.conda)) {
                    Some((major, minor)) => format!("Python {major}.{minor}"),
                    None => "no Python".to_string(),
                }
            )));
        }
        let mut new = dropped.iter().map(Dropped::key);
        let new = new.find(|key| key.0 == of.environment && !plan.dropped.contains(key));
        if let Some((_, _, name)) = new {
            return Err(PkgError::Install(format!(
                "`{}` of conda gives `--pypi {}`, and the new lock drops a package of the base, `{name}`, which `plan` kept. If a channel changed, a new run of the install decides again",
                of.name, of.request
            )));
        }
    }
    let archives = archives_from_pypi(project, environments);
    if let Some(of) = plan.archives.difference(&archives).next() {
        return Err(PkgError::Install(format!(
            "`plan` proved that `{}` of conda with the SHA-256 {} is the project of its PyPI request, and the new lock has another archive or another Python in `{}`. If a channel changed, a new run of the install takes the new archive",
            of.name, of.sha256, of.environment
        )));
    }
    Ok(())
}

/// The solver knows a name and a version, and not the source of a request. Thus this step, and not
/// the solver, makes sure that the lock has what the user asked for.
fn refuse_other_source(
    plan: &Plan,
    built: &BTreeMap<String, BuiltArchive>,
    locked: &[RepoDataRecord],
    base: &[RepoDataRecord],
) -> Result<()> {
    for root in &plan.roots {
        let record = locked
            .iter()
            .find(|record| record.package_record.name.as_normalized() == root.name)
            .ok_or_else(|| PkgError::Install(format!("the lock has no `{}`", root.name)))?;
        let sha256 = record.package_record.sha256;
        let is_own = is_own(&record.url, plan.generation, "default");
        let is_requested = match built.get(&root.name) {
            Some(archive) if !matches!(root.source, Source::Conda) => sha256 == archive.sha256,
            _ => !is_own,
        };
        if is_requested {
            continue;
        }
        let is_base =
            |base: &RepoDataRecord| sha256.is_some() && base.package_record.sha256 == sha256;
        let taken = if sha256.is_some() && sha256 == built.get(&root.name).and_then(|of| of.sha256)
        {
            "a build of this install".to_string()
        } else if is_own {
            "an earlier install of this project".to_string()
        } else if base.iter().any(is_base) {
            "the base".to_string()
        } else {
            format!("`{}`", record.url)
        };
        return Err(PkgError::Install(format!(
            "the request for `{}` is for the package of {}, but the solver took version {} of {taken}",
            root.name, root.source, record.package_record.version
        )));
    }
    Ok(())
}

/// Copy the archive of each planned package from the output of the build. Code of a stranger wrote
/// that folder, thus anything that the plan does not have stops the install. The result has each
/// archive by the name of its package.
fn take_built(out: &Path, built: &Path, plan: &Plan) -> Result<BTreeMap<String, BuiltArchive>> {
    let io_error = |path: &Path| {
        let path = path.display().to_string();
        move |source| PkgError::Io { path, source }
    };
    let mut expected: Vec<&PlannedBuild> = plan.builds.iter().collect();
    for entry in fs::read_dir(out).map_err(io_error(out))? {
        let entry = entry.map_err(io_error(out))?;
        let path = entry.path();
        // `file_type` of an entry does not follow a symlink.
        if !entry.file_type().map_err(io_error(&path))?.is_file() {
            return Err(PkgError::Install(format!(
                "the build left `{}`, which is not a regular file",
                path.display()
            )));
        }
        // Before the copy: a build can leave any number of files.
        let file_name = entry.file_name();
        let name_and_version = file_name
            .to_str()
            .and_then(|name| name.strip_suffix(".conda"))
            .and_then(|stem| stem.rsplit_once('-'))
            .and_then(|(stem, _build)| stem.rsplit_once('-'));
        let index = expected.iter().position(|build| {
            name_and_version == Some((build.name.as_str(), build.version.as_str()))
        });
        let Some(index) = index else {
            return Err(PkgError::Install(format!(
                "the build left `{}`, which is not in the plan",
                file_name.to_string_lossy()
            )));
        };
        let build = expected.swap_remove(index);
        let size = entry.metadata().map_err(io_error(&path))?.len();
        if size > MAX_ARCHIVE_BYTES {
            let mut repairs = plan.repairs.iter();
            let hint = if repairs.any(|of| of.package == build.name && of.is_data()) {
                ". The data of its `--data` is a part of the archive: use code that gets less data"
            } else {
                ""
            };
            return Err(PkgError::Install(format!(
                "the build left `{}`, which has more than {MAX_ARCHIVE_BYTES} bytes{hint}",
                path.display()
            )));
        }
        let copy = built.join(&file_name);
        fs::copy(&path, &copy).map_err(io_error(&path))?;
        // The copy has the mode that the build gave, and each user of the project must read it.
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o644)).map_err(io_error(&copy))?;
    }

    if let Some(build) = expected.first() {
        return Err(PkgError::Install(format!(
            "the build made no archive of `{}` {}",
            build.name, build.version
        )));
    }

    let mut archives = BTreeMap::new();
    for custom in index_custom_conda_archives(built)?.into_values() {
        let record = custom.record()?;
        let package = &record.package_record;
        let name = package.name.as_normalized();
        let version = package.version.to_string();
        let is_planned = plan.builds.iter().any(|build| {
            let platform = if build.noarch {
                Subdir::NoArch
            } else {
                plan.platform
            };
            build.name == name && build.version == version && package.subdir == platform.as_str()
        });
        let file_name = custom.archive_path.file_name().unwrap_or_default();
        let has_own_name = file_name == record.identifier.to_file_name().as_str();
        if !(is_planned && has_own_name) {
            return Err(PkgError::Install(format!(
                "the build left `{}` ({name} {version} for {}), which is not in the plan",
                file_name.to_string_lossy(),
                package.subdir
            )));
        }
        let archive = BuiltArchive {
            sha256: package.sha256,
            host: packages_of_host(&custom.archive_path, name)?,
        };
        archives.insert(name.to_string(), archive);
    }
    Ok(archives)
}

/// The packages of `host` that the builder wrote into the archive.
fn packages_of_host(archive: &Path, of: &str) -> Result<Vec<ResolvedRecord>> {
    let invalid = |detail: String| {
        PkgError::Install(format!(
            "`{RENDERED_RECIPE}` in the build of `{of}`: {}",
            sanitize_single_line(&detail)
        ))
    };
    let mut open = OpenArchive::open(archive).map_err(|source| PkgError::Io {
        path: archive.display().to_string(),
        source,
    })?;
    let rendered = open
        .info_file(RENDERED_RECIPE, MAX_DOCUMENT_BYTES)
        .map_err(invalid)?
        .ok_or_else(|| invalid("the archive does not have it".to_string()))?;
    let outputs = parse_rendered(&String::from_utf8_lossy(&rendered)).map_err(invalid)?;
    let hosts = outputs
        .into_iter()
        .filter_map(|output| output.finalized_dependencies.host);
    let packages: Vec<ResolvedRecord> = hosts.flat_map(|host| host.resolved).collect();
    // Each recipe of an R package needs `r-base`.
    if packages.is_empty() {
        return Err(invalid("it has no package of `host`".to_string()));
    }
    Ok(packages)
}

/// Each package that a build used has the version of the new generation, except where `plan` found
/// that `host` does not permit it. The final lock decides: `plan`, the builder, and `lock` each solve
/// again. A build can use a package that the generation does not have.
fn refuse_other_version(
    plan: &Plan,
    built: &BTreeMap<String, BuiltArchive>,
    locked: &[RepoDataRecord],
) -> Result<()> {
    let locked: BTreeMap<String, Version> = versions_of(locked).collect();
    for (of, archive) in built {
        for used in &archive.host {
            let Some(of_lock) = locked.get(&used.name) else {
                continue;
            };
            let text = used.version.as_deref().unwrap_or_default();
            let version = Version::from_str(text).ok();
            let moved = plan.moved.get(of).into_iter().flatten();
            let is_moved = |moved: &MovedForBuild| {
                moved.name == used.name
                    && moved.of_lock == *of_lock
                    && version.as_ref() == Some(&moved.of_build)
            };
            if version.as_ref() != Some(of_lock) && !moved.into_iter().any(is_moved) {
                return Err(PkgError::Install(format!(
                    "the build of `{of}` used `{}` {}, and the new generation has {of_lock}",
                    used.name,
                    sanitize_single_line(text)
                )));
            }
        }
    }
    Ok(())
}

/// `plan` knows only what the recipes need. An archive can need less, or another version, and then the
/// project does not get the build that has the data of this install.
fn refuse_absent_data<'a>(
    mut repairs: impl Iterator<Item = &'a Repair>,
    built: &BTreeMap<String, BuiltArchive>,
    locked: &[RepoDataRecord],
) -> Result<()> {
    let locked: BTreeSet<Sha256Hash> = locked
        .iter()
        .filter_map(|record| record.package_record.sha256)
        .collect();
    let is_absent = |of: &&Repair| {
        let sha256 = built.get(&of.package).and_then(|of| of.sha256);
        of.is_data() && !sha256.is_some_and(|of| locked.contains(&of))
    };
    let Some(Repair { package, .. }) = repairs.find(is_absent) else {
        return Ok(());
    };
    Err(PkgError::Install(format!(
        "`--data`: the project does not get the build of `{package}` that has the data, because an archive of this install needs less than its recipe says, or another version. Request `{package}` from its source in the same install, with `--cran`, `--bioc`, or `--github`"
    )))
}

/// The packages that go below their version in the active generation. A package that stays can have a
/// build that used the higher version.
fn lowered(old: &[InstalledEnv], new: &[InstalledEnv]) -> Vec<Lowered> {
    let mut lowered = Vec::new();
    for env in new {
        let old = old.iter().find(|of| of.environment == env.environment);
        let old: BTreeMap<String, Version> =
            versions_of(old.into_iter().flat_map(|of| &of.conda)).collect();
        let new: BTreeMap<String, Version> = versions_of(&env.conda).collect();
        for (name, to) in new {
            if let Some(from) = old.get(&name).filter(|from| **from > to) {
                lowered.push(Lowered {
                    from: from.to_string(),
                    to: to.to_string(),
                    environment: env.environment.clone(),
                    name,
                });
            }
        }
    }
    lowered
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {

    use rattler_conda_types::package::DistArchiveIdentifier;
    use rattler_conda_types::{PackageName, PackageRecord, Version};
    use url::Url;

    use super::super::Root;
    use super::*;

    fn record(url: &str, sha256: u8) -> RepoDataRecord {
        let name = PackageName::from_str("r-demo").expect("name");
        let version = Version::from_str("1.0").expect("version");
        let mut package_record = PackageRecord::new(name, version, "0".parse().expect("build"));
        package_record.sha256 = Some(Sha256Hash::from([sha256; 32]));
        RepoDataRecord {
            package_record,
            identifier: DistArchiveIdentifier::from_str("r-demo-1.0-0.conda").expect("file name"),
            url: Url::parse(url).expect("URL"),
            channel: None,
        }
    }

    #[test]
    fn a_lock_with_another_source_than_the_request_is_refused() {
        let own = "file:///p/gen-2/custom-pkgs/default/r-demo-1.0-0.conda";
        let forge = "https://forge.test/noarch/r-demo-1.0-0.conda";
        let base = [record(forge, 1)];
        // The archive that this install built has the digest 9.
        for (source, is_built, locked, taken) in [
            (Source::Github, true, record(own, 9), None),
            (Source::Github, true, record(forge, 1), Some("the base")),
            (
                Source::Github,
                true,
                record(own, 2),
                Some("an earlier install"),
            ),
            (Source::Cran, true, record(forge, 3), Some(forge)),
            (Source::Cran, false, record(forge, 1), None),
            (Source::Conda, false, record(forge, 3), None),
            (Source::Conda, true, record(forge, 3), None),
            (Source::Conda, true, record(own, 9), Some("a build of this")),
            (
                Source::Conda,
                false,
                record(own, 2),
                Some("an earlier install"),
            ),
        ] {
            let plan = Plan {
                generation: 2,
                platform: Subdir::Linux64,
                r2_channel: None,
                builds: Vec::new(),
                for_hosts: BTreeSet::new(),
                moved: BTreeMap::new(),
                repairs: Vec::new(),
                lost_names: Vec::new(),
                roots: vec![Root {
                    name: "r-demo".to_string(),
                    source,
                }],
                removed: BTreeSet::new(),
                older: Vec::new(),
                from_conda: Vec::new(),
                offered: Vec::new(),
                archives: BTreeSet::new(),
                dropped: BTreeSet::new(),
                open_not_stated: Vec::new(),
                left_out: Vec::new(),
                changes: crate::install::removed::Changes::default(),
            };
            let archive = BuiltArchive {
                sha256: Some(Sha256Hash::from([9; 32])),
                host: Vec::new(),
            };
            let built = is_built.then(|| ("r-demo".to_string(), archive));
            let result = refuse_other_source(&plan, &built.into_iter().collect(), &[locked], &base);
            let message = result.err().map(|err| err.to_string());
            match (&message, taken) {
                (None, None) => {}
                (Some(message), Some(taken)) => {
                    let source = source.to_string();
                    for part in ["`r-demo`", source.as_str(), taken] {
                        assert!(message.contains(part), "{message}");
                    }
                }
                _ => panic!("{source}: {message:?}, not {taken:?}"),
            }
        }
    }
}
