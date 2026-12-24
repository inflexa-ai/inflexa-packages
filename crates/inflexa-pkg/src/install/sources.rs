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

use super::{PlannedBuild, Source};
use crate::error::{PkgError, Result};
use crate::repodata::records_of;

/// A package of the closure with a recipe, from the report of `inflexa-r-recipes`.
#[derive(Debug, Clone)]
pub(super) struct Recipe {
    pub(super) build: PlannedBuild,
    pub(super) root: Option<Source>,
    host: Vec<MatchSpec>,
    run: Vec<MatchSpec>,
    /// `run` as the recipe has it.
    depends: Vec<String>,
    /// The system requirements with no known package.
    unmapped: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Requirements {
    host: Vec<String>,
    run: Vec<String>,
}

fn parse(requirement: &str) -> Result<MatchSpec> {
    MatchSpec::from_str(requirement, ParseStrictness::Lenient)
        .map_err(|err| PkgError::Install(format!("the requirement `{requirement}`: {err}")))
}

fn permits<'a>(
    mut specs: impl Iterator<Item = &'a MatchSpec>,
    name: &str,
    version: &Version,
) -> bool {
    specs.all(|spec| {
        let of = spec.version.as_ref();
        exact_name(spec) != Some(name) || of.is_none_or(|of| of.matches(version))
    })
}

fn exact_name(spec: &MatchSpec) -> Option<&str> {
    spec.name.as_exact().map(PackageName::as_normalized)
}

/// The name in a requirement of a record.
fn name_of_requirement(requirement: &str) -> &str {
    let end = requirement.find([' ', '=', '<', '>', '!', '~', '[']);
    &requirement[..end.unwrap_or(requirement.len())]
}

impl Recipe {
    pub(super) fn new(
        build: PlannedBuild,
        root: Option<Source>,
        requirements: Requirements,
        unmapped: Vec<String>,
    ) -> Result<Self> {
        let parse_all = |of: &[String]| of.iter().map(|spec| parse(spec)).collect::<Result<_>>();
        Ok(Self {
            host: parse_all(&requirements.host)?,
            run: parse_all(&requirements.run)?,
            depends: requirements.run,
            build,
            root,
            unmapped,
        })
    }

    pub(super) fn name(&self) -> &str {
        &self.build.name
    }

    fn has_version(&self, version: &Version) -> bool {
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

    /// Each requirement, with the name of the package that has it. The install does not build a
    /// package of a channel, thus its `host` does not count.
    fn needs(&self) -> impl Iterator<Item = (&'a str, &'a MatchSpec)> {
        let of_builds = self.builds.iter().copied();
        let of_builds = of_builds.flat_map(|of| of.needs().map(|need| (of.name(), need)));
        let of_channels = self.of_channels.iter().copied();
        let of_channels = of_channels.flat_map(|of| of.run.iter().map(|need| (of.name(), need)));
        of_builds.chain(of_channels)
    }

    /// Whether `locked` satisfies the `run` requirements of each package of a channel that it has in
    /// the version of the recipe.
    pub(super) fn are_satisfied(&self, locked: &[RepoDataRecord]) -> bool {
        let versions: BTreeMap<&str, &Version> = locked
            .iter()
            .map(|record| &record.package_record)
            .map(|package| (package.name.as_normalized(), package.version.version()))
            .collect();
        let is_locked = |of: &&&Recipe| {
            let version = versions.get(of.name());
            version.is_some_and(|version| of.has_version(version))
        };
        self.of_channels.iter().filter(is_locked).all(|of| {
            let mut versions = versions.iter();
            versions.all(|(name, version)| permits(of.run.iter(), name, version))
        })
    }

    /// Whether `version` of the package `name` satisfies each requirement.
    pub(super) fn permits(&self, name: &str, version: &Version) -> bool {
        permits(self.needs().map(|(_, need)| need), name, version)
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
        let is_permitted = |version| permits(std::iter::once(spec), need.name(), version);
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
            .filter(|spec| name_of_requirement(spec) == "r-base")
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

/// The builds in an order in which each one comes after each build that it needs, also through the
/// packages of `available`, the ones that `plan` gives to the builds. A package of a channel that
/// only `host` of a recipe names is not in `available`.
pub(super) fn build_order(
    sources: &Sources<'_>,
    available: &[&RepoDataRecord],
) -> Result<Vec<PlannedBuild>> {
    let mut needs: BTreeMap<&str, Vec<&str>> = available
        .iter()
        .map(|record| {
            let package = &record.package_record;
            let depends = package.depends.iter();
            let names = depends.map(|spec| name_of_requirement(spec)).collect();
            (package.name.as_normalized(), names)
        })
        .collect();
    for (name, need) in sources.needs() {
        needs.entry(name).or_default().extend(exact_name(need));
    }
    let is_build = |name: &str| sources.builds.iter().any(|recipe| recipe.name() == name);
    let mut order = Vec::new();
    for recipe in &sources.builds {
        let name = recipe.name();
        let mut found = BTreeSet::from([name]);
        let mut next = vec![name];
        while let Some(by) = next.pop() {
            for need in needs.get(by).into_iter().flatten() {
                if *need == name {
                    return Err(PkgError::Install(format!(
                        "the project cannot build `{name}` {}: it needs `{by}`, and `{by}` needs `{name}`. Request another version of one of the two packages",
                        recipe.build.version
                    )));
                }
                if found.insert(need) {
                    next.push(need);
                }
            }
        }
        // A build needs more builds than each one that it needs.
        let count = found.iter().filter(|name| is_build(name)).count();
        order.push((count, recipe.build.clone()));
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
        "no package of conda-forge is known for these system requirements, thus the build cannot work: {}",
        refused.join("; ")
    )))
}
