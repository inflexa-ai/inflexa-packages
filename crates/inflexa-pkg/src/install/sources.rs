//! Where `plan` takes an R package from, when `generate` has a recipe for it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::str::FromStr;

use rattler_conda_types::package::DistArchiveIdentifier;
use rattler_conda_types::{
    Channel, MatchSpec, Matches, NoArchType, PackageName, PackageRecord, ParseStrictness,
    RepoDataRecord, Subdir, Version,
};
use rattler_digest::{Sha256, compute_bytes_digest};
use serde::Deserialize;

use super::failure::OfRecipe;
use super::{PlannedBuild, Source};
use crate::error::{PkgError, Result};
use crate::licenses::RLicense;
use crate::repair::Repair;
use crate::repodata::records_of;

/// A package of the closure with a recipe, from the report of `inflexa-r-recipes`.
#[derive(Debug, Clone)]
pub(super) struct Recipe {
    pub(super) build: PlannedBuild,
    pub(super) root: Option<Source>,
    pub(super) host: Vec<MatchSpec>,
    run: Vec<MatchSpec>,
    /// `run` as the recipe has it.
    depends: Vec<String>,
    /// The system requirements with no known package, each one with the reason.
    unmapped: Vec<String>,
    pub(super) repairs: Vec<Repair>,
    pub(super) facts: OfRecipe,
    pub(super) license: RLicense,
}

#[derive(Debug, Deserialize)]
pub(super) struct Requirements {
    host: Vec<String>,
    run: Vec<String>,
}

impl Requirements {
    /// The conda name of each R package that the package needs at run time.
    pub(super) fn r_packages(&self) -> BTreeSet<String> {
        let names = self.run.iter().filter_map(|spec| spec.split(' ').next());
        let names = names.filter(|name| name.starts_with("r-"));
        names.map(str::to_string).collect()
    }
}

fn parse(requirement: &str) -> Result<MatchSpec> {
    MatchSpec::from_str(requirement, ParseStrictness::Lenient)
        .map_err(|err| PkgError::Install(format!("the requirement `{requirement}`: {err}")))
}

/// Whether a package with the name of `need` can have this version.
fn permits(need: &MatchSpec, version: &Version) -> bool {
    need.version.as_ref().is_none_or(|of| of.matches(version))
}

fn exact_name(spec: &MatchSpec) -> Option<&str> {
    spec.name.as_exact().map(PackageName::as_normalized)
}

/// Whether `requirement`, one of a record, is for the package `name`.
fn is_for(requirement: &str, name: &str) -> bool {
    PackageName::normalized_name_from_matchspec_str(requirement) == name
}

impl Recipe {
    pub(super) fn new(
        build: PlannedBuild,
        root: Option<Source>,
        requirements: Requirements,
        unmapped: Vec<String>,
        repairs: Vec<Repair>,
        facts: OfRecipe,
        license: RLicense,
    ) -> Result<Self> {
        let parse_all = |of: &[String]| of.iter().map(|spec| parse(spec)).collect::<Result<_>>();
        Ok(Self {
            host: parse_all(&requirements.host)?,
            run: parse_all(&requirements.run)?,
            depends: requirements.run,
            build,
            root,
            unmapped,
            repairs,
            facts,
            license,
        })
    }

    pub(super) fn name(&self) -> &str {
        &self.build.name
    }

    pub(super) fn has_version(&self, version: &Version) -> bool {
        Version::from_str(&self.build.version).is_ok_and(|own| own == *version)
    }

    fn needs(&self) -> impl Iterator<Item = &MatchSpec> {
        self.host.iter().chain(&self.run)
    }

    /// The record that the solver sees for this package before its build.
    pub(super) fn record(
        &self,
        platform: Subdir,
    ) -> Result<(PackageRecord, DistArchiveIdentifier)> {
        let PlannedBuild {
            name,
            version,
            noarch,
            source: _,
        } = &self.build;
        let invalid = |err: String| PkgError::Install(format!("the recipe of `{name}`: {err}"));
        let mut record = PackageRecord::new(
            PackageName::from_str(name).map_err(|err| invalid(err.to_string()))?,
            Version::from_str(version).map_err(|err| invalid(err.to_string()))?,
            "planned".parse().map_err(|err| invalid(format!("{err}")))?,
        );
        record.depends.clone_from(&self.depends);
        record.subdir = platform.to_string();
        if *noarch {
            record.noarch = NoArchType::generic();
            record.subdir = Subdir::NoArch.to_string();
        }
        let file = format!("{name}-{version}-planned.conda");
        record.sha256 = Some(compute_bytes_digest::<Sha256>(&file));
        let file =
            DistArchiveIdentifier::from_str(&file).map_err(|err| invalid(err.to_string()))?;
        Ok((record, file))
    }
}

/// Where the packages come from that the install uses and that the project does not have.
pub(super) struct Sources<'a> {
    pub(super) builds: Vec<&'a Recipe>,
    pub(super) of_channels: Vec<&'a Recipe>,
}

impl<'a> Sources<'a> {
    fn all(&self) -> impl Iterator<Item = &'a Recipe> {
        self.builds.iter().chain(&self.of_channels).copied()
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.all().any(|recipe| recipe.name() == name)
    }

    /// Whether `locked` satisfies the `run` requirements of each package of a channel that it has in
    /// the version of the recipe.
    pub(super) fn are_satisfied(&self, locked: &BTreeMap<String, Version>) -> bool {
        let is_locked = |of: &&&Recipe| {
            let version = locked.get(of.name());
            version.is_some_and(|version| of.has_version(version))
        };
        let mut needs = self
            .of_channels
            .iter()
            .filter(is_locked)
            .flat_map(|of| &of.run);
        needs.all(|need| {
            let version = exact_name(need).and_then(|name| locked.get(name));
            version.is_none_or(|version| permits(need, version))
        })
    }
}

/// Go from the requests to each package that another one needs. A package comes from a channel when
/// `in_channels` has it, or when only packages of the channels need it at run time. A dependency is
/// not in the result when a conda request of the install names it, or when `project` has it in a
/// version that each package on the way permits.
pub(super) fn sources<'a>(
    recipes: &'a [Recipe],
    in_channels: &BTreeSet<String>,
    conda: &BTreeSet<String>,
    project: &BTreeMap<String, Version>,
) -> Sources<'a> {
    let by_name: BTreeMap<&str, &Recipe> = recipes.iter().map(|of| (of.name(), of)).collect();
    let missing = |spec: &MatchSpec| {
        let need = *by_name.get(exact_name(spec)?)?;
        let is_permitted = |version| permits(spec, version);
        let is_given =
            conda.contains(need.name()) || project.get(need.name()).is_some_and(is_permitted);
        (!is_given).then_some(need)
    };
    let mut next: Vec<&Recipe> = recipes.iter().filter(|of| of.root.is_some()).collect();
    let mut found: BTreeSet<&str> = next.iter().map(|recipe| recipe.name()).collect();
    let mut builds = Vec::new();
    let mut of_channels = Vec::new();
    while let Some(recipe) = next.pop() {
        if in_channels.contains(recipe.name()) {
            of_channels.push(recipe);
            continue;
        }
        builds.push(recipe);
        next.extend(
            recipe
                .needs()
                .filter_map(missing)
                .filter(|need| found.insert(need.name())),
        );
    }
    let mut next = of_channels.clone();
    while let Some(recipe) = next.pop() {
        for need in recipe.run.iter().filter_map(missing) {
            if found.insert(need.name()) {
                of_channels.push(need);
                next.push(need);
            }
        }
    }
    Sources {
        builds,
        of_channels,
    }
}

/// The names of the recipes that a channel makes unnecessary. The first channel that has a name
/// hides it in each later channel, and its newest package for the R of the base must be the one
/// of the recipe: a request permits each newer version too.
pub(super) async fn in_channels(
    recipes: &[&Recipe],
    channels: &[Channel],
    platform: Subdir,
    base: &[RepoDataRecord],
    cache_dir: &Path,
) -> Result<BTreeSet<String>> {
    let names: BTreeSet<String> = recipes
        .iter()
        .map(|recipe| recipe.name().to_string())
        .collect();
    if names.is_empty() {
        return Ok(names);
    }
    let r_base = base
        .iter()
        .map(|record| &record.package_record)
        .find(|package| package.name.as_normalized() == "r-base");
    let is_for_base = |package: &PackageRecord| {
        let mut of_r = package
            .depends
            .iter()
            .filter(|spec| is_for(spec, "r-base"))
            .peekable();
        of_r.peek().is_some()
            && of_r.all(|spec| {
                let spec = MatchSpec::from_str(spec, ParseStrictness::Lenient);
                spec.is_ok_and(|spec| r_base.is_some_and(|r_base| spec.matches(r_base)))
            })
    };
    // The newest version for the R of the base in the first channel with the name.
    let mut newest: BTreeMap<String, Option<Version>> = BTreeMap::new();
    let subdirs = [platform, Subdir::NoArch];
    for records in records_of(channels, &subdirs, &names, cache_dir).await? {
        let mut of_channel: BTreeMap<String, Option<Version>> = BTreeMap::new();
        for record in &records {
            let package = &record.package_record;
            let version = is_for_base(package).then(|| package.version.version().clone());
            let best = of_channel
                .entry(package.name.as_normalized().to_string())
                .or_default();
            *best = version.max(best.take());
        }
        for (name, version) in of_channel {
            newest.entry(name).or_insert(version);
        }
    }
    Ok(recipes
        .iter()
        .filter(|recipe| {
            let version = newest.get(recipe.name()).and_then(Option::as_ref);
            version.is_some_and(|version| recipe.has_version(version))
        })
        .map(|recipe| recipe.name().to_string())
        .collect())
}

/// The builds in an order in which each one comes after each build whose package is in its `host`.
pub(super) fn build_order(
    builds: &[&Recipe],
    hosts: &BTreeMap<String, Vec<RepoDataRecord>>,
) -> Result<Vec<PlannedBuild>> {
    let names: BTreeSet<&str> = builds.iter().map(|recipe| recipe.name()).collect();
    let mut order = Vec::new();
    for recipe in builds {
        let name = recipe.name();
        let mut found = BTreeSet::from([name]);
        let mut next = vec![name];
        while let Some(by) = next.pop() {
            let host = &hosts[by];
            for package in host.iter().map(|record| &record.package_record) {
                let need = package.name.as_normalized();
                if need == name {
                    // A package of the host can be the one that needs it.
                    let needs = |of: &&RepoDataRecord| {
                        let mut depends = of.package_record.depends.iter();
                        depends.any(|depend| is_for(depend, name))
                    };
                    let between = host.iter().find(needs).filter(|_| by == name);
                    let by = between.map_or(by, |of| of.package_record.name.as_normalized());
                    return Err(PkgError::Install(format!(
                        "the project cannot build `{name}` {}: it needs `{by}`, and `{by}` needs `{name}`. Request another version of one of the two packages",
                        recipe.build.version
                    )));
                }
                if names.contains(need) && found.insert(need) {
                    next.push(need);
                }
            }
        }
        // A build needs more builds than each one that it needs.
        order.push((found.len(), recipe.build.clone()));
    }
    order.sort_by(|(a, first), (b, second)| (a, &first.name).cmp(&(b, &second.name)));
    Ok(order.into_iter().map(|(_, build)| build).collect())
}

/// Stop before a build that cannot work. A `noarch` package starts the program and does not build
/// with it, thus the check of the install decides, and the report of `generate` has a note.
pub(super) fn refuse_unmapped(recipes: &[&Recipe]) -> Result<()> {
    let refused: Vec<String> = recipes
        .iter()
        .filter(|recipe| !recipe.build.noarch && !recipe.unmapped.is_empty())
        .map(|recipe| {
            format!(
                "`{}` {} needs {}",
                recipe.build.name,
                recipe.build.version,
                recipe.unmapped.join(", ")
            )
        })
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    Err(PkgError::Usage(format!(
        "a system requirement has no package of conda-forge that we can use, thus the build cannot work: {}. Look for another package that does the same, or for a version without this requirement, with `--github <owner/repo@ref>`",
        refused.join("; ")
    )))
}
