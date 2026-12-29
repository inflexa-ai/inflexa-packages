//! Random small projects. Each case makes a base, a channel, R packages with dependencies between
//! them, and wheels, and then runs one to three installs. The builder solves the host environment
//! of each recipe against the channels that it gets, as `rattler-build` does.
//!
//! A case has one seed. `INSTALL_CASES=<first>..<last>` runs other cases than the ones of CI.

mod removals;
mod withdrawn;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rattler_conda_types::package::DistArchiveIdentifier;
use rattler_conda_types::{MatchSpec, Matches, PackageRecord, ParseStrictness, RepoDataRecord};
use rattler_solve::{ChannelPriority, RepoDataIter, SolveStrategy, SolverImpl, SolverTask};
use serde_json::{Value, json};
use url::Url;

use super::common::write_file;
use super::{
    JsonRun, PLATFORM, Pkg, Routes, World, hex_of_file, pkg, publish_wheels, python, serve,
    set_mode,
};

const CASES: std::ops::Range<u64> = 0..40;
/// From this seed on, a case is made so that a dependency with no recipe must often give way to a
/// request. The other cases almost never do it.
const GIVES_WAY: u64 = 1 << 32;
/// From this seed on, a project starts with a commit of GitHub, and a later install can go to a
/// package that does not permit it. The other cases almost never do it.
const KEEPS_COMMIT: u64 = 1 << 33;
/// From this seed on, a package that only the build of a later install needs leaves the project, or
/// another version of it stays. The other cases almost never do it.
const LEAVES: u64 = 3 << 32;
/// From this seed on, a package of the channel can need an older `LIBRARY` than the base has.
const LINKS_LIBRARY: u64 = 1 << 34;
const LIBRARY: &str = "libx";
/// Cases that failed on earlier versions of `install`, or that were at a limit of it: a dependency
/// that took the place of a request for conda (318, 608, 313), a refusal of the correct package
/// (484), a build without the old version of a package (803, 1809), a dependency that lost its
/// version before the build (48, 240, 329), one that did not give way to a request, and a build for a
/// recipe that the install does not use (4294968019, 4294968153). In 101911, a system requirement
/// hid a conflict, in 104917 a package went back to the version of the base, and in 4295000055 the
/// base had a dependency that was built. They run in the shapes that found them.
const FOUND: [u64; 23] = [
    318,
    608,
    313,
    484,
    803,
    1809,
    48,
    240,
    329,
    347_786,
    388_781,
    568_983,
    1_011_075,
    1_322_225,
    1_615_704,
    5711,
    20_425,
    4_294_974_242,
    4_294_968_019,
    4_294_968_153,
    101_911,
    104_917,
    4_295_000_055,
];
/// Cases of `Shape::Linking` with a package that only `host` needs: it left the project (118), a
/// request kept it in an older version (1131, 4295000016), it replaced the package of an earlier
/// request (4295000019), no channel gives it (100819, 101104), or it took the place of a commit
/// (4294968201).
const FOUND_LINKING: [u64; 7] = [
    118,
    1131,
    100_819,
    101_104,
    4_295_000_016,
    4_295_000_019,
    4_294_968_201,
];
/// A package of the channel that only `host` needs has a dependency that no channel has.
const FOUND_FOR_HOST: [u64; 3] = [8_589_947_209, 8_589_966_427, 8_589_995_346];
/// A package of the channel needs an older `LIBRARY`, and the install builds it for a `host`.
const FOUND_LIBRARY: [u64; 3] = [17_179_869_212, 17_179_869_215, 17_179_870_184];
/// Cases where a build permits the version of the lock, and the install builds another one.
const FOUND_KEPT: [u64; 2] = [8589934622, 12884901924];
/// The version of `r-base` in the base.
const R_BASE: &str = "4.6.2";
const NAMES: [&str; 6] = ["r-a", "r-b", "r-c", "r-d", "r-e", "r-f"];
/// Conda packages of Python. `py-a` gives the package `p-a` of PyPI.
const PYTHON_NAMES: [&str; 2] = ["py-a", "py-b"];
const WHEELS: [&str; 3] = ["p-a", "p-b", "p-c"];
const VERSIONS: [&str; 4] = ["1.0", "1.1", "2.0", "3.0"];
/// The packages that a solve of the builder starts with.
const RECIPES: &str = "recipes.d";
/// The packages that each recipe names, as its build saw them.
const HOSTS: &str = "hosts.d";

/// SplitMix64: a case is the same on each computer and with each version of a library.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % limit as u64).expect("below the limit")
    }

    fn percent(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn some_versions(&mut self, percent: usize) -> BTreeSet<usize> {
        let versions = 0..VERSIONS.len();
        versions.filter(|_| self.percent(percent)).collect()
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// What a case has. Each shape keeps the decisions of the one before it, thus a seed gives the same
/// packages and requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    /// Each package is built.
    Builds,
    /// The channel can give a package.
    Channels,
    /// A compiled package can need another one in `host` only, as `LinkingTo` does.
    Linking,
    /// The package of the channel can have looser requirements than its release on CRAN.
    Commit,
    /// The package of the channel can need an older `LIBRARY`.
    Library,
}

/// The shape of a new seed.
fn shape_of(seed: u64) -> Shape {
    if seed >= LINKS_LIBRARY {
        Shape::Library
    } else if seed >= KEEPS_COMMIT {
        Shape::Commit
    } else {
        Shape::Linking
    }
}

/// An R package upstream. A release has the same dependencies on CRAN, on GitHub, and in the
/// channel.
struct Upstream {
    is_arch: bool,
    /// It has a system requirement with no known package.
    is_unmapped: bool,
    /// What the channel has for each version.
    releases: Vec<Release>,
    /// For each version, its requirements.
    depends: Vec<Vec<String>>,
    /// For each version, the names that only the build needs.
    linking: Vec<BTreeSet<String>>,
    /// The version on CRAN now, as an index of `VERSIONS`.
    cran: usize,
    /// The version of each commit on GitHub.
    commits: [usize; 2],
    /// The versions whose package of the channel needs the older `LIBRARY`.
    with_older_library: BTreeSet<usize>,
}

/// How the package of the channel differs from the one that we build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Release {
    Same,
    /// It is for an R that the base does not have.
    OtherR,
    /// It needs a newer version of its first dependency.
    Strict,
    /// It has no version in its requirements.
    Loose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Conda,
    Cran,
    Github,
    Pypi,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Conda => "conda",
            Self::Cran => "cran",
            Self::Github => "github",
            Self::Pypi => "pypi",
        }
    }
}

#[derive(Debug, Clone)]
struct Request {
    name: &'static str,
    source: Source,
    /// For `Conda` and `Pypi`, the version. For `Github`, the commit.
    argument: String,
}

/// One package of the report of `generate`.
struct Generated {
    name: &'static str,
    version: usize,
    origin: String,
    is_locked: bool,
    root: Option<Source>,
}

/// The first install gives the project `dep` in its newest version, which needs a new `lib`. The
/// second one builds `root`, which needs `dep`, and requests the old `lib`.
#[derive(Clone, Copy)]
struct GivesWay {
    lib: &'static str,
    dep: &'static str,
    root: &'static str,
}

/// The first install gives the project a commit of `dep`. The second one gets `root`, which needs
/// `through` at run time or for its build. The version of `through` on CRAN does not permit the
/// commit, and an older one does.
#[derive(Clone, Copy)]
struct KeepsCommit {
    dep: &'static str,
    through: &'static str,
    root: &'static str,
}

/// `root` needs `dep` at run time, and a later version of `root` needs it only for its build. A newer
/// `dep` needs a newer `low` than the base has.
#[derive(Clone, Copy)]
struct Leaves {
    low: &'static str,
    dep: &'static str,
    root: &'static str,
    /// The first install has the later version of `root`, and it asks for an old `dep`.
    is_first: bool,
}

struct Case {
    gives_way: Option<GivesWay>,
    leaves: Option<Leaves>,
    keeps_commit: Option<KeepsCommit>,
    random: Random,
    /// The decisions about the packages of the channel. `None` builds each package, as the cases of
    /// `FOUND` did. A stream of its own keeps the other decisions of a seed.
    channels: Option<Random>,
    upstream: BTreeMap<&'static str, Upstream>,
    base: BTreeMap<&'static str, usize>,
    channel: BTreeMap<&'static str, BTreeSet<usize>>,
    world: World,
    /// The packages of the channel, with the ones of the base.
    records: Vec<PackageRecord>,
    log: String,
}

#[derive(Default)]
struct Count {
    installed: usize,
    conflict: usize,
    /// `plan` stopped for a system requirement.
    refused: usize,
    /// An install that took a package of CRAN from the channel.
    from_channel: usize,
    /// An install that built a package although the channel has it.
    fallback: usize,
    /// An install that kept another version of a dependency than the one of CRAN.
    kept: usize,
    /// An install that moved a dependency of the project because of a request.
    moved: usize,
    /// An install that took a package of the channel, and another request moved the base.
    moved_by_request: usize,
    /// A build stopped, because its `host` has no set of packages.
    no_host: usize,
    /// `plan` stopped, because a build permits the version of the lock and the install builds another
    /// one.
    other_build: usize,
    /// A conflict that no install has when a dependency is not built.
    built_dependency: usize,
    /// An install that built a package although the ones of the channel were sufficient.
    unneeded: usize,
    /// An install that built a recipe, because no `host` has a solution without it.
    for_host: usize,
}

impl Count {
    fn paths(&self) -> [(&'static str, usize); 12] {
        [
            ("installs", self.installed),
            ("conflicts in `plan`", self.conflict),
            ("stops for a system requirement", self.refused),
            ("installs with a package of the channel", self.from_channel),
            ("builds of a package that the channel has", self.fallback),
            ("dependencies in another version than CRAN", self.kept),
            ("dependencies that gave way", self.moved),
            (
                "packages of a channel beside a move of a request",
                self.moved_by_request,
            ),
            ("builds with no solution for `host`", self.no_host),
            (
                "builds beside another version of the lock",
                self.other_build,
            ),
            ("conflicts of a built dependency", self.built_dependency),
            (
                "builds that only the solution of a `host` needs",
                self.for_host,
            ),
        ]
    }

    fn add(&mut self, other: &Self) {
        self.installed += other.installed;
        self.conflict += other.conflict;
        self.refused += other.refused;
        self.from_channel += other.from_channel;
        self.fallback += other.fallback;
        self.kept += other.kept;
        self.moved += other.moved;
        self.moved_by_request += other.moved_by_request;
        self.no_host += other.no_host;
        self.other_build += other.other_build;
        self.built_dependency += other.built_dependency;
        self.unneeded += other.unneeded;
        self.for_host += other.for_host;
    }
}

fn origin(source: Source, commit: &str) -> String {
    format!("{source:?} {commit}")
}

fn matches(requirement: &str, record: &PackageRecord) -> bool {
    MatchSpec::from_str(requirement, ParseStrictness::Lenient)
        .expect("requirement")
        .matches(record)
}

fn requirement_name(requirement: &str) -> &str {
    requirement.split(' ').next().unwrap_or(requirement)
}

fn sha256(record: &PackageRecord) -> String {
    super::hex(&record.sha256.expect("sha256"))
}

impl Case {
    fn new(seed: u64, shape: Shape, address: &str, routes: &Routes) -> Self {
        let mut random = Random(seed);
        let mut channels = (shape >= Shape::Channels).then_some(Random(!seed));
        let mut linking = (shape >= Shape::Linking).then_some(Random(seed.rotate_left(32)));
        let mut libraries = (shape >= Shape::Library).then_some(Random(!seed.rotate_left(32)));
        // A package needs only packages before it in this order, which is not the one of the names.
        let mut order = NAMES;
        for index in (1..order.len()).rev() {
            order.swap(index, random.below(index + 1));
        }
        let mut upstream = BTreeMap::new();
        for (index, name) in order.iter().enumerate() {
            let depends = VERSIONS
                .iter()
                .map(|_| {
                    let needs = order[..index].iter().filter(|_| random.percent(50));
                    let needs: Vec<&str> = needs.copied().collect();
                    needs
                        .iter()
                        .map(|need| match random.below(10) {
                            0..6 => (*need).to_string(),
                            6..9 => format!("{need} >=1.1"),
                            _ => format!("{need} >=2.0"),
                        })
                        .collect()
                })
                .collect();
            let mut release = || match channels.as_mut().map(|random| random.below(8)) {
                Some(0) => Release::OtherR,
                Some(1) => Release::Strict,
                Some(2) if shape >= Shape::Commit => Release::Loose,
                _ => Release::Same,
            };
            let releases = VERSIONS.iter().map(|_| release()).collect();
            let is_unmapped = channels.as_mut().is_some_and(|random| random.percent(10));
            let package = Upstream {
                is_arch: random.percent(30) || shape >= Shape::Library,
                is_unmapped,
                releases,
                depends,
                linking: vec![BTreeSet::new(); VERSIONS.len()],
                cran: 1 + random.below(3),
                commits: [random.below(VERSIONS.len()), random.below(VERSIONS.len())],
                with_older_library: libraries
                    .as_mut()
                    .map(|random| random.some_versions(40))
                    .unwrap_or_default(),
            };
            upstream.insert(*name, package);
        }

        let gives_way = (GIVES_WAY..KEEPS_COMMIT).contains(&seed).then(|| GivesWay {
            lib: order[0],
            dep: order[1 + random.below(3)],
            root: order[4 + random.below(2)],
        });
        if let Some(GivesWay { lib, dep, root }) = gives_way {
            let newest = 1 + random.below(3);
            let least = VERSIONS[1 + random.below(2)];
            // Another package that needs the new `lib` leaves no set of packages.
            for package in upstream.values_mut() {
                for requirement in package.depends.iter_mut().flatten() {
                    if requirement_name(requirement) == lib {
                        *requirement = lib.to_string();
                    }
                }
            }
            upstream.get_mut(lib).expect("lib").cran = 2 + random.below(2);
            let of_dep = upstream.get_mut(dep).expect("dep");
            of_dep.cran = newest;
            for (version, depends) in of_dep.depends.iter_mut().enumerate() {
                depends.retain(|requirement| requirement_name(requirement) != lib);
                if version >= newest {
                    depends.push(format!("{lib} >={least}"));
                }
            }
            for depends in &mut upstream.get_mut(root).expect("root").depends {
                depends.retain(|requirement| requirement_name(requirement) != dep);
                depends.push(dep.to_string());
            }
        }

        let keeps_commit = (KEEPS_COMMIT..LEAVES).contains(&seed).then(|| KeepsCommit {
            dep: order[0],
            through: order[1 + random.below(2)],
            root: order[3 + random.below(3)],
        });
        if let Some(KeepsCommit { dep, through, root }) = keeps_commit {
            let newest = 1 + random.below(3);
            let of_dep = upstream.get_mut(dep).expect("dep");
            of_dep.commits = [random.below(2); 2];
            of_dep.cran = 2 + random.below(2);
            let of_through = upstream.get_mut(through).expect("through");
            of_through.cran = newest;
            for (version, depends) in of_through.depends.iter_mut().enumerate() {
                depends.retain(|need| requirement_name(need) != dep);
                depends.push(if version < newest {
                    dep.to_string()
                } else {
                    format!("{dep} >=2.0")
                });
            }
            let of_root = upstream.get_mut(root).expect("root");
            for depends in &mut of_root.depends {
                depends.retain(|need| ![dep, through].contains(&requirement_name(need)));
                depends.push(through.to_string());
            }
            if random.percent(40) {
                of_root.is_arch = true;
                for linking in &mut of_root.linking {
                    linking.insert(through.to_string());
                }
            }
        }

        let leaves = (LEAVES..LINKS_LIBRARY).contains(&seed).then(|| Leaves {
            low: order[0],
            // It needs nothing else, thus the base can have it.
            dep: order[1],
            root: order[2 + random.below(4)],
            is_first: random.percent(25),
        });
        if let Some(of) = leaves {
            let newest = 1 + random.below(2);
            let least = VERSIONS[newest];
            let later = 1 + usize::from(!of.is_first);
            upstream.get_mut(of.low).expect("low").cran = 2 + random.below(2);
            let of_dep = upstream.get_mut(of.dep).expect("dep");
            of_dep.cran = newest;
            for (version, depends) in of_dep.depends.iter_mut().enumerate() {
                depends.retain(|need| requirement_name(need) != of.low);
                depends.push(if version < newest || random.percent(30) {
                    of.low.to_string()
                } else {
                    format!("{} >=2.0", of.low)
                });
            }
            let of_root = upstream.get_mut(of.root).expect("root");
            of_root.cran = 1;
            of_root.is_arch = true;
            for (version, depends) in of_root.depends.iter_mut().enumerate() {
                depends.retain(|need| ![of.low, of.dep].contains(&requirement_name(need)));
                depends.push(format!("{} >={least}", of.dep));
                if version >= later {
                    of_root.linking[version].insert(of.dep.to_string());
                }
            }
        }

        if let Some(linking) = &mut linking {
            let percent = if shape >= Shape::Library { 70 } else { 30 };
            for package in upstream.values_mut().filter(|package| package.is_arch) {
                for (depends, linking_of) in package.depends.iter().zip(&mut package.linking) {
                    let names = depends.iter().map(|of| requirement_name(of).to_string());
                    linking_of.extend(names.filter(|_| linking.percent(percent)));
                }
            }
        }

        let mut base: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut channel = BTreeMap::new();
        for name in order {
            // CRAN releases a version before a channel or the base can have it.
            let released = upstream[name].cran + 1;
            let mut versions: BTreeSet<usize> =
                (0..released).filter(|_| random.percent(45)).collect();
            let version = random.below(released);
            let is_complete = upstream[name].depends[version].iter().all(|requirement| {
                let need = base.get(requirement_name(requirement));
                need.is_some_and(|need| VERSIONS[*need] >= least_version(requirement))
            });
            let of_case = gives_way.filter(|of| name == of.lib || name == of.dep);
            if of_case.is_some() {
                versions.extend([0, upstream[name].cran]);
                let releases = &mut upstream.get_mut(name).expect("package").releases;
                releases.fill(Release::Same);
            }
            let of_commit = keeps_commit.filter(|of| name == of.dep || name == of.through);
            if let Some(of) = of_commit {
                let old = if name == of.dep {
                    upstream[name].commits[0]
                } else {
                    0
                };
                versions.extend([old, upstream[name].cran]);
                let releases = &mut upstream.get_mut(name).expect("package").releases;
                for version in [old, releases.len() - 1] {
                    releases[version] = Release::Same;
                }
            }
            let of_leaves = leaves.filter(|of| name == of.low || name == of.dep);
            if of_leaves.is_some() {
                versions.insert(0);
                if name == order[0] {
                    versions.insert(upstream[name].cran);
                }
                let releases = &mut upstream.get_mut(name).expect("package").releases;
                releases.fill(Release::Same);
                if name == order[0] || random.percent(40) {
                    base.insert(name, 0);
                }
            }
            // The build makes a package that the base does not have, or that is too old in it.
            let is_newest = of_case.is_some() && version == upstream[name].cran;
            if is_complete
                && !is_newest
                && of_commit.is_none()
                && of_leaves.is_none()
                && random.percent(50)
            {
                base.insert(name, version);
                versions.insert(version);
                let package = upstream.get_mut(name).expect("package");
                package.releases[version] = Release::Same;
                package.with_older_library.remove(&version);
            }
            channel.insert(name, versions);
        }
        let mut base_packages = vec![python(), pkg("r-base", R_BASE)];
        if shape >= Shape::Library {
            base_packages.push(pkg(LIBRARY, "2.0"));
        }
        for (name, version) in &base {
            base_packages.push(release(name, &upstream[name], *version));
        }
        let mut log = String::new();
        let mut python_packages = Vec::new();
        for name in PYTHON_NAMES {
            let mut versions = random.some_versions(50);
            let of = |version: usize| {
                pkg(name, VERSIONS[version]).pypi_name(&name.replacen("py-", "p-", 1))
            };
            python_packages.extend(versions.iter().map(|version| of(*version)));
            if random.percent(40) {
                let version = random.below(3);
                base_packages.push(of(version));
                versions.insert(version);
                writeln!(log, "{name}: base {}", VERSIONS[version]).expect("write log");
            }
            writeln!(log, "{name}: channel {versions:?}").expect("write log");
            channel.insert(name, versions);
        }
        let world = World::new(&base_packages, &python_packages);
        world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
        routes.lock().expect("routes").clear();
        for (index, name) in WHEELS.iter().enumerate() {
            let mut versions = random.some_versions(60);
            let mut requires = Vec::new();
            for need in &WHEELS[..index] {
                if random.percent(50) {
                    let least = VERSIONS[random.below(3)];
                    requires.push(format!("{need}>={least}"));
                }
            }
            let requires: Vec<&str> = requires.iter().map(String::as_str).collect();
            if requires.is_empty() && random.percent(40) {
                // `add_base_wheel` gives version 1.0.
                versions.insert(0);
                world.add_base_wheel(address, name, &[]);
                writeln!(log, "{name}: a wheel of the base").expect("write log");
            }
            writeln!(log, "{name}: wheels {versions:?}, needs {requires:?}").expect("write log");
            let versions: Vec<&str> = versions.iter().map(|version| VERSIONS[*version]).collect();
            publish_wheels(routes, name, &versions, &requires);
        }
        let mut records = Vec::new();
        for (name, package) in &upstream {
            for version in &channel[name] {
                let (_, record) = world.publish("forge", &release(name, package, *version));
                records.push(serde_json::from_value(record).expect("record"));
            }
        }
        let older = (shape >= Shape::Library).then(|| pkg(LIBRARY, "1.0"));
        for package in python_packages.iter().chain(&base_packages).chain(&older) {
            let (_, record) = world.publish("forge", package);
            records.push(serde_json::from_value(record).expect("record"));
        }
        write_scripts(&world);
        for name in order {
            let package = &upstream[name];
            let versions: Vec<&str> = channel[name].iter().map(|v| VERSIONS[*v]).collect();
            let of_version = VERSIONS.iter().zip(&package.depends);
            let depends: Vec<String> = of_version
                .zip(&package.linking)
                .map(|((version, depends), linking)| {
                    format!("{version}:{depends:?} (host only: {linking:?})")
                })
                .collect();
            writeln!(
                log,
                "{name}: arch {}, unmapped {}, base {:?}, channel {versions:?} of {:?} (older library: {:?}), cran {}, commits {:?}, needs {}",
                package.is_arch,
                package.is_unmapped,
                base.get(name).map(|version| VERSIONS[*version]),
                package.releases,
                package.with_older_library,
                VERSIONS[package.cran],
                package.commits.map(|version| VERSIONS[version]),
                depends.join(" ")
            )
            .expect("write log");
        }
        Self {
            gives_way,
            keeps_commit,
            leaves,
            random,
            channels,
            upstream,
            base,
            channel,
            world,
            records,
            log,
        }
    }

    fn requests(&mut self, install: usize, is_named: bool) -> Vec<Request> {
        let request = |name, source, argument: &str| Request {
            name,
            source,
            argument: argument.to_string(),
        };
        let mut requests = match (self.gives_way, self.keeps_commit, install) {
            (Some(of), _, 0) => vec![request(of.dep, Source::Conda, "*")],
            (Some(of), _, 1) => vec![
                request(of.root, Source::Cran, ""),
                request(of.lib, Source::Conda, "==1.0"),
            ],
            (_, Some(of), 0) => vec![request(of.dep, Source::Github, "c0")],
            (_, Some(of), 1) => vec![request(of.root, Source::Cran, "")],
            _ => match (self.leaves, install) {
                (Some(of), 0) if of.is_first => vec![
                    request(of.root, Source::Cran, ""),
                    request(of.dep, Source::Conda, "==1.0"),
                ],
                (Some(of), 0 | 1) => vec![request(of.root, Source::Cran, "")],
                _ => Vec::new(),
            },
        };
        let more = if requests.is_empty() {
            1 + self.random.below(3)
        } else {
            self.random.below(2)
        };
        for _ in 0..more {
            let source = match self.random.below(20) {
                0..6 => Source::Conda,
                6..8 => Source::Pypi,
                _ if is_named => continue,
                8..16 => Source::Cran,
                _ => Source::Github,
            };
            let name = match source {
                Source::Pypi => *self.random.pick(&WHEELS),
                Source::Conda if self.random.percent(20) => *self.random.pick(&PYTHON_NAMES),
                Source::Conda | Source::Cran | Source::Github => *self.random.pick(&NAMES),
            };
            if requests.iter().any(|request| request.name == name) {
                continue;
            }
            let argument = match source {
                Source::Conda => {
                    let versions: Vec<usize> = self.channel[name].iter().copied().collect();
                    if versions.is_empty() {
                        continue;
                    }
                    let version = VERSIONS[*self.random.pick(&versions)];
                    match self.random.below(4) {
                        0 | 1 => "*".to_string(),
                        2 => format!("=={version}"),
                        _ => format!(">={version}"),
                    }
                }
                Source::Pypi => match self.random.below(4) {
                    0 | 1 => String::new(),
                    2 => format!("=={}", self.random.pick(&VERSIONS)),
                    _ => format!(">={}", self.random.pick(&VERSIONS)),
                },
                Source::Cran => String::new(),
                Source::Github => format!("c{}", self.random.below(2)),
            };
            requests.push(Request {
                name,
                source,
                argument,
            });
        }
        requests
    }

    /// The closure of the R requests, as `inflexa-r-recipes generate --lock` gives it: a package of
    /// the base keeps its version when each requirement permits it. `None` when no release fits.
    fn generate(&self, requests: &[Request]) -> Option<Vec<Generated>> {
        let mut closure: BTreeMap<&'static str, Generated> = BTreeMap::new();
        let mut least: BTreeMap<&str, &str> = BTreeMap::new();
        let roots = requests
            .iter()
            .filter(|request| matches!(request.source, Source::Cran | Source::Github));
        let roots: BTreeMap<&str, &Request> =
            roots.map(|request| (request.name, request)).collect();
        loop {
            closure.clear();
            let mut next: Vec<&'static str> = roots.values().map(|request| request.name).collect();
            let before = least.clone();
            while let Some(name) = next.pop() {
                if closure.contains_key(name) {
                    continue;
                }
                let root = roots.get(name);
                let least_of = least.get(name).copied().unwrap_or(VERSIONS[0]);
                let upstream = &self.upstream[name];
                let locked = self.base.get(name).copied();
                let locked = locked.filter(|version| VERSIONS[*version] >= least_of);
                let (version, origin, is_locked) = match (root.map(|root| root.source), locked) {
                    (Some(Source::Github), _) => {
                        let commit = &root?.argument;
                        let version = upstream.commits[usize::from(commit == "c1")];
                        (version, origin(Source::Github, commit), false)
                    }
                    (_, Some(version)) => (version, String::new(), true),
                    (_, None) => (upstream.cran, origin(Source::Cran, ""), false),
                };
                if VERSIONS[version] < least_of {
                    return None;
                }
                for requirement in &upstream.depends[version] {
                    let need = requirement_name(requirement);
                    let need = *NAMES.iter().find(|name| **name == need)?;
                    let least = least.entry(need).or_insert(VERSIONS[0]);
                    *least = (*least).max(least_version(requirement));
                    next.push(need);
                }
                closure.insert(
                    name,
                    Generated {
                        name,
                        version,
                        origin,
                        is_locked,
                        root: root.map(|root| root.source),
                    },
                );
            }
            if before == least {
                return Some(closure.into_values().collect());
            }
        }
    }

    fn write_recipes(&self, closure: &[Generated]) {
        let recipes: Vec<Recipe<'_>> = closure
            .iter()
            .map(|generated| {
                let upstream = &self.upstream[generated.name];
                Recipe {
                    kind: match (generated.is_locked, upstream.is_arch) {
                        (true, _) => "locked",
                        (false, true) => "arch",
                        (false, false) => "noarch",
                    },
                    origin: &generated.origin,
                    unmapped: if upstream.is_unmapped { &["rust"] } else { &[] },
                    host: host_needs(upstream, generated.version),
                    run: run_needs(upstream, generated.version),
                    ..recipe(
                        generated.name,
                        VERSIONS[generated.version],
                        generated.root.map(Source::name),
                        &[],
                        &[],
                    )
                }
            })
            .collect();
        write_recipes(&self.world, &recipes);
    }

    fn run(&mut self, count: &mut Count) -> Result<(), String> {
        // Each request that the project has now, and the install that made it.
        let mut asked: BTreeMap<&'static str, (usize, Request)> = BTreeMap::new();
        let mut asked_named: BTreeMap<&'static str, Request> = BTreeMap::new();
        let mut before: Option<BTreeMap<String, PackageRecord>> = None;
        // The version that the last request of each package asked for.
        let mut specifiers: BTreeMap<String, String> = BTreeMap::new();
        let mut specifiers_named: BTreeMap<String, String> = BTreeMap::new();
        let has_start =
            self.gives_way.is_some() || self.keeps_commit.is_some() || self.leaves.is_some();
        let installs = if has_start {
            2 + self.random.below(2)
        } else {
            *self.random.pick(&[1, 2, 3, 3])
        };
        for install in 0..installs {
            for package in self.upstream.values_mut() {
                if self.random.percent(30) && package.cran + 1 < VERSIONS.len() {
                    package.cran += 1;
                }
            }
            if let Some(of) = self.leaves.filter(|_| install == 1) {
                let of_root = self.upstream.get_mut(of.root).expect("root");
                of_root.cran = of_root.cran.max(2);
            }
            for (name, package) in &self.upstream {
                let versions = self.channel.get_mut(name).expect("channel");
                if self.random.percent(15) && versions.insert(package.cran) {
                    let release = release(name, package, package.cran);
                    let (_, record) = self.world.publish("forge", &release);
                    let record = serde_json::from_value(record).expect("record");
                    self.records.push(record);
                    let version = VERSIONS[package.cran];
                    writeln!(self.log, "the channel gets {name} {version}").expect("write log");
                }
            }
            let is_named = self.random.percent(10) && !(has_start && install < 2);
            let requests = self.requests(install, is_named);
            let Some(closure) = self.generate(&requests).filter(|_| !requests.is_empty()) else {
                continue;
            };
            self.write_recipes(&closure);
            let id = install.to_string();
            let mut arguments: Vec<String> = requests.iter().flat_map(Request::arguments).collect();
            if is_named {
                arguments.extend(["--env".to_string(), "legacy".to_string()]);
            }
            let builds_each = match &mut self.channels {
                Some(random) => random.percent(20),
                None => true,
            };
            if builds_each {
                arguments.push("--build".to_string());
            }
            let cran: Vec<String> = self
                .upstream
                .iter()
                .map(|(name, package)| format!("{name} {}", VERSIONS[package.cran]))
                .collect();
            writeln!(
                self.log,
                "install {id}: {} (cran {cran:?})",
                arguments.join(" ")
            )
            .expect("write log");
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();

            let mut specifiers_now = specifiers.clone();
            let mut named_now = specifiers_named.clone();
            let new = requests.iter().map(|request| request.specifier(&closure));
            if is_named {
                named_now.extend(new);
            } else {
                specifiers_now.extend(new);
            }

            let empty = BTreeMap::new();
            let project = before.as_ref().unwrap_or(&empty);
            let of_conda = requests
                .iter()
                .filter(|of| !is_named && of.source == Source::Conda);
            let of_conda: BTreeSet<&str> = of_conda.map(|request| request.name).collect();
            let recipes: Vec<&Generated> = closure.iter().filter(|of| !of.is_locked).collect();
            let given_version = |name: &str| match &before {
                Some(project) => project.get(name).map(|record| record.version.to_string()),
                None => self.base.get(name).map(|of| VERSIONS[*of].to_string()),
            };
            let in_channel = recipes.iter().copied().filter(|generated| {
                !builds_each
                    && generated.root != Some(Source::Github)
                    && self.is_in_channel(generated)
            });
            let in_channel: BTreeSet<&str> = in_channel.map(|of| of.name).collect();
            let (all, _) = self.sources(&recipes, &BTreeSet::new(), &of_conda, &given_version);
            let (mut least, mut from_channel) =
                self.sources(&recipes, &in_channel, &of_conda, &given_version);
            let is_needed = |name: &str| all.iter().any(|of| of.name == name);
            let given = recipes
                .iter()
                .filter(|of| !is_needed(of.name) && project.contains_key(of.name));
            let given: Vec<&Generated> = given.copied().collect();
            let is_free = |name: &str| {
                let mut sources = least.iter().chain(&from_channel);
                of_conda.contains(name) || sources.any(|of| of.name == name)
            };
            let r_versions = self.r_versions(before.as_ref(), is_free);
            let set = Set {
                specifiers: &specifiers_now,
                roots: requests
                    .iter()
                    .filter(|_| !is_named)
                    .map(|of| of.name)
                    .collect(),
                before: project,
            };
            // Whether the packages of the channel are sufficient.
            // The solver does not know that a loose package needs a newer dependency.
            let is_loose = from_channel
                .iter()
                .any(|of| self.upstream[of.name].releases[of.version] == Release::Loose);
            let takes_channel = !from_channel.is_empty()
                && !is_loose
                && self.is_possible(&set, &least, &from_channel, &r_versions, true);

            let plan = self.world.plan(&id, &arguments);
            if plan.code == 2 {
                let message = plan.doc["error"]["message"].as_str().expect("message");
                let builds = if takes_channel { &least } else { &all };
                let refused: Vec<&str> = builds
                    .iter()
                    .filter(|of| self.is_refused(of.name))
                    .map(|of| of.name)
                    .collect();
                let names_each = refused
                    .iter()
                    .all(|name| message.contains(&format!("`{name}`")) || !takes_channel);
                if refused.is_empty() || !names_each || !message.contains("needs rust") {
                    return Err(format!(
                        "`plan` stops, and {refused:?} are refused: {message}"
                    ));
                }
                count.refused += 1;
                continue;
            }
            if plan.code == 3 {
                let conflict = &plan.doc["conflict"];
                let chain = conflict["chain"].as_array().expect("chain");
                let mut names = Vec::new();
                for link in chain.iter().filter(|link| link["source"] == "project") {
                    let text = |field: &str| link[field].as_str().expect("text").to_string();
                    let name = text("name");
                    let of = [&specifiers_now, &named_now];
                    if !of
                        .iter()
                        .any(|of| of.get(&name) == Some(&text("specifier")))
                    {
                        return Err(format!("`plan` names {link}, which is no request"));
                    }
                    names.push(name);
                }
                // The oracle knows the conda packages of `default`.
                let is_known = !is_named && names.iter().all(|name| name.starts_with("r-"));
                if is_known {
                    // The packages of the channel, when a build cannot work.
                    let (builds, of_channel) = if all.iter().any(|of| self.is_refused(of.name)) {
                        (&least, from_channel.as_slice())
                    } else {
                        (&all, [].as_slice())
                    };
                    if self.is_possible(&set, builds, of_channel, &empty_pins(), true) {
                        return Err(format!("`plan` refuses a possible request: {conflict}"));
                    }
                    if self.is_possible(&set, &all, &[], &empty_pins(), false) {
                        count.built_dependency += 1;
                    }
                }
                count.conflict += 1;
                continue;
            }
            let message = plan.doc["error"]["message"].as_str().unwrap_or_default();
            if let Some((_, name)) = message.split_once("cannot build `") {
                let name = name.split('`').next().expect("a name");
                let of_sets = [&least, &all].map(|builds| {
                    let candidates = self.of_host(builds, &empty, &set);
                    let of = builds.iter().find(|of| of.name == name);
                    of.is_none_or(|of| self.solve_host(of, &candidates, &empty, None).is_some())
                });
                if of_sets == [true, true] {
                    return Err(format!("`host` of `{name}` has a solution: {message}"));
                }
                count.no_host += 1;
                continue;
            }
            if message.contains("but this install builds ") {
                self.refuse_kept(message, &set, [&least, &all])?;
                count.other_build += 1;
                continue;
            }
            self.expect("plan", &plan)?;
            writeln!(self.log, "  builds {}", plan.doc["builds"]).expect("write log");
            let builds = plan.doc["builds"].as_array().expect("builds");
            let builds: BTreeSet<&str> = builds
                .iter()
                .map(|build| build["name"].as_str().expect("name"))
                .collect();
            let names_of = |of: &[&Generated]| of.iter().map(|of| of.name).collect::<BTreeSet<_>>();
            let first = locked(
                &self.world.path("project").join(self.world.planned(&id)),
                "default",
            );
            // The solver prefers the newest package, and the version of the base before the one of the
            // project. Thus the packages of the channel can move a package that they need not move,
            // and the plan builds more than it must.
            let is_unneeded = takes_channel && self.leaves.is_some();
            let must_be_least = takes_channel && !is_unneeded;
            let is_more = builds.is_superset(&names_of(&least)) && builds.len() > least.len();
            let of_channel = from_channel.clone();
            if is_more && (must_be_least || builds != names_of(&all)) {
                let more = recipes.iter().copied();
                let more = more.filter(|of| builds.contains(of.name));
                self.check_builds_for_hosts(&least, &more.collect::<Vec<_>>(), &first, &set)?;
                least = recipes
                    .iter()
                    .copied()
                    .filter(|of| builds.contains(of.name))
                    .collect();
                from_channel = of_channel
                    .into_iter()
                    .filter(|of| !builds.contains(of.name))
                    .collect();
                count.for_host += 1;
            }
            let is_least = builds == names_of(&least);
            if !is_least && (must_be_least || builds != names_of(&all)) {
                return Err(format!(
                    "the plan builds {builds:?}, and not {:?} (the channel is sufficient: {takes_channel}) or {:?}",
                    names_of(&least),
                    names_of(&all)
                ));
            }
            if let Some(name) = builds.iter().find(|name| self.is_refused(name)) {
                return Err(format!("the plan builds `{name}`, which needs rust"));
            }

            let mut wanted = asked.clone();
            let mut wanted_named = asked_named.clone();
            for request in &requests {
                if is_named {
                    wanted_named.insert(request.name, request.clone());
                } else {
                    wanted.insert(request.name, (install, request.clone()));
                }
            }
            self.expect("build", &self.world.build(&id))?;
            let lock = self.world.lock(&id);
            self.expect("lock", &lock)?;
            let built = self.world.install_dir(&id).join("build/out");
            let built: BTreeSet<String> = super::names(&built)
                .iter()
                .map(|name| hex_of_file(&built.join(name)))
                .collect();
            self.expect("check", &self.world.check(&id))?;
            let activate = self.world.activate(&id);
            self.expect("activate", &activate)?;

            let generation = activate.doc["generation"].as_u64().expect("generation");
            let path = format!("project/gen-{generation}/project.lock");
            let now = locked(&self.world.path(&path), "default");
            if versions(&first) != versions(&now) {
                return Err(format!(
                    "`plan` solved {:?}, and `lock` solved {:?}",
                    versions(&first),
                    versions(&now)
                ));
            }
            let planned = if is_least { &least } else { &all };
            self.check_hosts(planned, &now, &set)?;
            let is_lower = |(name, new): &(&String, &PackageRecord)| {
                let old = project.get(*name);
                old.is_some_and(|old| old.version > new.version)
            };
            let lower: Vec<&str> = now
                .iter()
                .filter(is_lower)
                .map(|of| of.0.as_str())
                .collect();
            let named = lock.doc["lowered"].as_array().expect("lowered");
            let named: Vec<&str> = named
                .iter()
                .filter(|of| of["environment"] == "default")
                .map(|of| of["name"].as_str().expect("name"))
                .collect();
            if named != lower {
                return Err(format!("`lock` names {named:?}, and {lower:?} are lower"));
            }
            for of in from_channel.iter().filter(|_| is_least) {
                let is_it =
                    |record: &&PackageRecord| record.version.to_string() == VERSIONS[of.version];
                let needs = run_needs(&self.upstream[of.name], of.version);
                let mut needs = needs
                    .iter()
                    .filter(|_| now.get(of.name).filter(is_it).is_some());
                if let Some(need) = needs.find(|need| {
                    !now.get(requirement_name(need))
                        .is_some_and(|of| matches(need, of))
                }) {
                    return Err(format!(
                        "`{}` of the channel does not have `{need}`",
                        of.name
                    ));
                }
            }
            // Nothing is built that the new generation has from another place.
            for name in &builds {
                let locked = now.get(*name).filter(|of| !built.contains(&sha256(of)));
                let is_used = |by: &&&str| {
                    let host = host_of(&self.world, by);
                    host.iter().any(|of| requirement_name(of) == *name)
                };
                let is_used = builds.iter().find(is_used).is_some();
                if let Some(locked) = locked.filter(|_| !is_used) {
                    return Err(format!(
                        "the plan builds `{name}`, and the lock has {} of another place",
                        locked.version
                    ));
                }
            }
            let of_base = |name: &str| self.base.get(name).map(|version| VERSIONS[*version]);
            let mut moved: BTreeSet<&str> = BTreeSet::new();
            for (name, old) in &r_versions {
                let new = now.get(name).map(|record| record.version.to_string());
                // Without its last request, a package of the project leaves, or it has the version
                // of the base.
                if new.as_ref() != Some(old) && new.as_deref() != of_base(name) {
                    moved.insert(name);
                }
            }
            // The solver prefers the version of the base before the one of the project.
            let is_back = |name: &str| {
                let new = now.get(name).map(|record| record.version.to_string());
                new.is_some() && new.as_deref() == of_base(name)
            };
            let without = |names: &BTreeSet<&str>| {
                let mut pins = r_versions.clone();
                pins.retain(|name, _| !names.contains(name.as_str()));
                for (name, version) in &mut pins {
                    if let Some(of_base) = of_base(name).filter(|_| is_back(name)) {
                        *version = of_base.to_string();
                    }
                }
                pins
            };
            if is_least && !from_channel.is_empty() {
                for name in &moved {
                    let mut others = moved.clone();
                    others.remove(name);
                    if self.is_possible(&set, &all, &[], &without(&others), true) {
                        return Err(format!("a package of the channel moved `{name}`"));
                    }
                }
                count.moved_by_request += usize::from(!moved.is_empty());
            }
            count.unneeded += usize::from(!is_least && is_unneeded);
            if !is_unneeded
                && !is_least
                && !is_loose
                && self.is_possible(&set, &least, &from_channel, &without(&moved), true)
            {
                return Err(format!(
                    "the plan builds {builds:?}, and the channel moves only {moved:?} too"
                ));
            }
            count.installed += 1;
            count.from_channel += usize::from(is_least && !from_channel.is_empty());
            count.fallback += usize::from(!is_least);
            let version_of = |of: &BTreeMap<String, PackageRecord>, name: &str| {
                of.get(name).map(|record| record.version.to_string())
            };
            let of_project = given.iter().filter(|of| !of_conda.contains(of.name));
            for generated in of_project {
                let old = version_of(project, generated.name);
                count.kept += usize::from(old.as_deref() != Some(VERSIONS[generated.version]));
                count.moved += usize::from(old != version_of(&now, generated.name));
            }

            let is_of_forge =
                |record: &PackageRecord| self.records.iter().any(|of| of.sha256 == record.sha256);
            let own = project.iter().filter(|(_, old)| !is_of_forge(old));
            for (name, old) in own.filter(|(name, _)| !set.roots.contains(name.as_str())) {
                let new = now.get(name).filter(|new| is_of_forge(new));
                let is_new = |new: &&PackageRecord| {
                    let is_base = of_base(name) == Some(new.version.to_string().as_str());
                    new.version > old.version || (is_base && new.version < old.version)
                };
                if let Some(new) = new.filter(|new| !is_new(new)) {
                    return Err(format!(
                        "`{name}` {} of the project went to {} of a channel",
                        old.version, new.version
                    ));
                }
            }

            let wheels = locked_wheels(&self.world.path(&path), "default", &now);
            for (name, (made_by, request)) in &wanted {
                if request.source == Source::Pypi {
                    let version = wheels.get(*name).map(String::as_str);
                    if !version.is_some_and(|version| request.permits(version)) {
                        return Err(format!("{version:?} is not the package of {request:?}"));
                    }
                    continue;
                }
                let record = now
                    .get(*name)
                    .ok_or_else(|| format!("the lock has no `{name}`"))?;
                let is_of_channel = self.records.iter().any(|of| of.sha256 == record.sha256);
                let is_new = built.contains(&sha256(record));
                let is_satisfied = matches(&format!("{name} {}", specifiers_now[*name]), record);
                let has_source = if *made_by == install {
                    let generated = closure.iter().find(|generated| generated.name == *name);
                    match request.source {
                        Source::Conda => is_of_channel,
                        Source::Cran if generated.is_some_and(|of| of.is_locked) => is_of_channel,
                        Source::Cran if !builds.contains(name) => {
                            is_of_channel
                                && generated.is_some_and(|of| {
                                    record.version.to_string() == VERSIONS[of.version]
                                })
                        }
                        Source::Cran | Source::Github | Source::Pypi => is_new,
                    }
                } else {
                    let old = project.get(*name);
                    let was_own = old
                        .is_some_and(|old| self.records.iter().all(|of| of.sha256 != old.sha256));
                    match request.source {
                        // A build of a newer version can take the place of a dependency.
                        Source::Conda => {
                            let is_kept = old.is_some_and(|old| old.version == record.version);
                            is_of_channel || was_own || !is_kept
                        }
                        Source::Cran | Source::Pypi => true,
                        Source::Github => old.is_some_and(|old| old.sha256 == record.sha256),
                    }
                };
                let moved = lock.doc["moved"].as_array().expect("moved");
                let is_moved = *made_by != install && moved.iter().any(|of| of["name"] == **name);
                if !(is_satisfied && (has_source || is_moved)) {
                    return Err(format!(
                        "`{name}` {} is not the package of {request:?} of install {made_by}: satisfied {is_satisfied}, of the channel {is_of_channel}, built now {is_new}",
                        record.version
                    ));
                }
            }
            self.check_named(generation, &wanted_named)?;
            asked = wanted;
            asked_named = wanted_named;
            before = Some(now);
            specifiers = specifiers_now;
            specifiers_named = named_now;
        }
        Ok(())
    }

    /// The smallest set of builds that has each request that `in_channel` does not have, and each
    /// recipe that one of the set needs and that nothing gives in a permitted version. Then the
    /// packages that the channel gives: the ones of `in_channel`, and what they need.
    fn sources<'a>(
        &self,
        recipes: &[&'a Generated],
        in_channel: &BTreeSet<&str>,
        of_conda: &BTreeSet<&str>,
        given_version: &impl Fn(&str) -> Option<String>,
    ) -> (Vec<&'a Generated>, Vec<&'a Generated>) {
        let mut builds: Vec<&'a Generated> = Vec::new();
        let mut of_channel: Vec<&'a Generated> = Vec::new();
        for generated in recipes.iter().copied().filter(|of| of.root.is_some()) {
            if in_channel.contains(generated.name) {
                of_channel.push(generated);
            } else {
                builds.push(generated);
            }
        }
        loop {
            let has = |of: &[&Generated], name: &str| of.iter().any(|of| of.name == name);
            let is_missing = |of: &Generated, needs: &[String]| {
                !of_conda.contains(of.name)
                    && needs.iter().any(|need| {
                        requirement_name(need) == of.name
                            && given_version(of.name)
                                .is_none_or(|version| version.as_str() < least_version(need))
                    })
            };
            let new = |of: &&&Generated| !has(&builds, of.name) && !has(&of_channel, of.name);
            let for_build = recipes.iter().filter(new).find(|of| {
                builds
                    .iter()
                    .any(|by| is_missing(of, &host_needs(&self.upstream[by.name], by.version)))
            });
            if let Some(found) = for_build {
                if in_channel.contains(found.name) {
                    of_channel.push(found);
                } else {
                    builds.push(found);
                }
                continue;
            }
            let for_channel = recipes.iter().filter(new).find(|of| {
                of_channel
                    .iter()
                    .any(|by| is_missing(of, &run_needs(&self.upstream[by.name], by.version)))
            });
            match for_channel {
                Some(found) => of_channel.push(found),
                None => return (builds, of_channel),
            }
        }
    }

    fn is_refused(&self, name: &str) -> bool {
        let upstream = &self.upstream[name];
        upstream.is_unmapped && upstream.is_arch
    }

    /// Whether the newest package of the channel for our R is the one of the recipe.
    fn is_in_channel(&self, generated: &Generated) -> bool {
        let upstream = &self.upstream[generated.name];
        let newest = self.channel[generated.name]
            .iter()
            .filter(|version| upstream.releases[**version] != Release::OtherR)
            .max();
        newest == Some(&generated.version)
    }

    /// The R packages that a package of the channel may not move.
    fn r_versions(
        &self,
        before: Option<&BTreeMap<String, PackageRecord>>,
        is_free: impl Fn(&str) -> bool,
    ) -> BTreeMap<String, String> {
        let base = self
            .base
            .iter()
            .map(|(name, version)| (name.to_string(), VERSIONS[*version].to_string()));
        let mut r_versions: BTreeMap<String, String> = base.collect();
        if let Some(before) = before {
            r_versions.retain(|name, _| before.contains_key(name));
            r_versions.extend(versions(before));
        }
        r_versions.retain(|name, _| name.starts_with("r-") && !is_free(name));
        r_versions
    }

    /// The package that the build of a recipe makes.
    fn planned_record(&self, generated: &Generated) -> PackageRecord {
        let upstream = &self.upstream[generated.name];
        let mut package = package(generated.name, upstream, generated.version, "");
        package.depends = run_needs(upstream, generated.version);
        let folder = tempfile::TempDir::new().expect("tempdir");
        let (_, record) = package.write(folder.path());
        serde_json::from_value(record).expect("record")
    }

    /// Each package that a build can get: the ones of the lock and of the project, the ones that the
    /// install builds, and the ones of the channel. Only the lock can have another package with the
    /// name of a build, and the channel does not give a package that the project built in the same
    /// version. A package of the project that a request replaces does not count.
    fn of_host(
        &self,
        builds: &[&Generated],
        lock: &BTreeMap<String, PackageRecord>,
        set: &Set<'_>,
    ) -> Vec<RepoDataRecord> {
        let is_of_forge =
            |record: &PackageRecord| self.records.iter().any(|of| of.sha256 == record.sha256);
        let is_kept = |name: &str| name.starts_with("r-") && !set.roots.contains(name);
        let own: Vec<&PackageRecord> = set
            .before
            .iter()
            .filter(|(name, record)| is_kept(name) && !is_of_forge(record))
            .map(|(_, record)| record)
            .collect();
        let is_same =
            |a: &PackageRecord, b: &PackageRecord| (&a.name, &a.version) == (&b.name, &b.version);
        let of_forge = self.records.iter();
        let of_forge = of_forge.filter(|record| !own.iter().any(|own| is_same(own, record)));
        let is_built = |record: &&PackageRecord| {
            let name = record.name.as_normalized();
            builds.iter().any(|of| of.name == name)
        };
        let builds: Vec<PackageRecord> = builds.iter().map(|of| self.planned_record(of)).collect();
        let more = own.iter().copied().chain(of_forge);
        let more = more.filter(|record| !is_built(record));
        let mut found: Vec<PackageRecord> = Vec::new();
        for record in builds.iter().chain(lock.values()).chain(more) {
            if !found.iter().any(|of| is_same(of, record)) {
                found.push(record.clone());
            }
        }
        let to_record = |package_record: PackageRecord| {
            let (name, version) = (&package_record.name, &package_record.version);
            let file = format!("{}-{version}-0.conda", name.as_normalized());
            let record = serde_json::to_value(&package_record).expect("record");
            repodata_record("each", &format!("/each/{file}"), record)
        };
        found.into_iter().map(to_record).collect()
    }

    /// The solver, and no rule, says which packages a build can get. Each package that `lock` has,
    /// without the ones of `free`, must have the version of `lock` when the solution has it.
    fn solve_host(
        &self,
        of: &Generated,
        candidates: &[RepoDataRecord],
        lock: &BTreeMap<String, PackageRecord>,
        free: Option<&BTreeSet<&str>>,
    ) -> Option<Vec<RepoDataRecord>> {
        let is_kept = |name: &&String| free.is_none_or(|free| !free.contains(name.as_str()));
        let kept = lock.keys().filter(is_kept);
        let constraints: Vec<String> = kept
            .map(|name| format!("{name} =={}", lock[name].version))
            .collect();
        let needs = host_needs(&self.upstream[of.name], of.version);
        solve(&[], &[candidates.to_vec()], &needs, &constraints).ok()
    }

    /// The stop for `the project keeps <kept>, which the build of <name> permits, but this install
    /// builds <version>`: the project can keep it, the build permits it, and the install builds another
    /// version.
    fn refuse_kept(
        &self,
        message: &str,
        set: &Set<'_>,
        of_sets: [&Vec<&Generated>; 2],
    ) -> Result<(), String> {
        let words: Vec<&str> = message.split([' ', ',', '`']).collect();
        let words: Vec<&str> = words.into_iter().filter(|word| !word.is_empty()).collect();
        let after = |word: &str| {
            let at = words.iter().position(|of| *of == word).expect("a word");
            (words[at + 1], words[at + 2])
        };
        let (kept, version) = after("keeps");
        let (name, _) = after("of");
        let (built, _) = after("builds");
        let known = set.before.values().chain(&self.records);
        let is_kept = |record: &&PackageRecord| {
            record.name.as_normalized() == kept && record.version.to_string() == version
        };
        let Some(record) = known.into_iter().find(is_kept) else {
            return Err(format!("nothing has `{kept}` {version}: {message}"));
        };
        let lock = BTreeMap::from([(kept.to_string(), record.clone())]);
        let mut specifiers = set.specifiers.clone();
        let exact = format!("=={version}");
        let old = specifiers.insert(kept.to_string(), exact);
        let is_permitted = old.is_none_or(|old| matches(&format!("{kept} {old}"), record));
        let with_kept = Set {
            specifiers: &specifiers,
            roots: set.roots.clone(),
            before: set.before,
        };
        let is_true = of_sets.into_iter().any(|builds| {
            let of = |name: &str| builds.iter().find(|of| of.name == name);
            let Some((of_kept, of_name)) = of(kept).zip(of(name)) else {
                return false;
            };
            let candidates = self.of_host(builds, &lock, set);
            let host = self.solve_host(of_name, &candidates, &lock, None);
            VERSIONS[of_kept.version] == built
                && built != version
                && host.is_some_and(|host| host.iter().any(|of| is_kept(&&of.package_record)))
                && self.is_possible(&with_kept, builds, &[], &empty_pins(), false)
        });
        if is_permitted && is_true {
            return Ok(());
        }
        Err(format!("the stop is false: {message}"))
    }

    /// `builds` has more recipes than `least`. Each `host` must have a solution with the libraries of
    /// `lock`, and some `host` must have none when one of the added recipes is absent.
    fn check_builds_for_hosts(
        &self,
        least: &[&Generated],
        builds: &[&Generated],
        lock: &BTreeMap<String, PackageRecord>,
        set: &Set<'_>,
    ) -> Result<(), String> {
        let names = lock.keys().map(String::as_str);
        let of_r = names.filter(|name| name.starts_with("r-") && *name != "r-base");
        let free: BTreeSet<&str> = of_r.collect();
        let has_hosts = |builds: &[&Generated]| {
            let candidates = self.of_host(builds, lock, set);
            let mut hosts = builds
                .iter()
                .map(|of| self.solve_host(of, &candidates, lock, Some(&free)));
            hosts.all(|host| host.is_some())
        };
        if !has_hosts(builds) {
            return Err("an added build does not give each `host` a solution".to_string());
        }
        let is_added = |of: &&&Generated| !least.iter().any(|old| old.name == of.name);
        for added in builds.iter().filter(is_added) {
            let others = builds.iter().copied().filter(|of| of.name != added.name);
            if has_hosts(&others.collect::<Vec<_>>()) {
                return Err(format!(
                    "the plan builds `{}`, and each `host` has a solution without it",
                    added.name
                ));
            }
        }
        Ok(())
    }

    /// Each build saw the version of the new generation for each package that it had, except where no
    /// solution has this version beside the other ones that it saw.
    fn check_hosts(
        &self,
        builds: &[&Generated],
        now: &BTreeMap<String, PackageRecord>,
        set: &Set<'_>,
    ) -> Result<(), String> {
        let candidates = self.of_host(builds, now, set);
        for build in builds {
            let host = host_of(&self.world, build.name);
            let host = host.iter().map(|of| of.split_once(' ').expect("a package"));
            let moved: BTreeMap<&str, &str> = host
                .filter(|(name, version)| {
                    now.get(*name)
                        .is_some_and(|of| of.version.to_string() != *version)
                })
                .collect();
            for (name, version) in &moved {
                let is_other = |other: &&str| other != name;
                let free = moved.keys().copied().filter(is_other).collect();
                if self
                    .solve_host(build, &candidates, now, Some(&free))
                    .is_some()
                {
                    return Err(format!(
                        "the build of `{}` saw `{name}` {version}, and a solution has the one of the lock",
                        build.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// A named environment takes a package that the project built before the one of a channel, thus
    /// only the versions are examined.
    fn check_named(
        &self,
        generation: u64,
        wanted: &BTreeMap<&'static str, Request>,
    ) -> Result<(), String> {
        if wanted.is_empty() {
            return Ok(());
        }
        let path = format!("project/gen-{generation}/envs/legacy.lock");
        let path = self.world.path(&path);
        let conda = locked(&path, "legacy");
        let wheels = locked_wheels(&path, "legacy", &conda);
        for (name, request) in wanted {
            let is_satisfied = match request.source {
                Source::Pypi => wheels
                    .get(*name)
                    .is_some_and(|version| request.permits(version)),
                Source::Conda | Source::Cran | Source::Github => conda
                    .get(*name)
                    .is_some_and(|record| self.is_version_of(request, record)),
            };
            if !is_satisfied {
                return Err(format!("`legacy` does not have the package of {request:?}"));
            }
        }
        Ok(())
    }

    fn expect(&self, step: &str, run: &JsonRun) -> Result<(), String> {
        if run.code == 0 {
            return Ok(());
        }
        Err(format!(
            "`{step}` exits {}: {}\n{}",
            run.code, run.doc, run.stderr
        ))
    }

    /// The version that `project.toml` asks for.
    fn is_version_of(&self, request: &Request, record: &PackageRecord) -> bool {
        match request.source {
            Source::Conda => matches(&format!("{} {}", request.name, request.argument), record),
            Source::Cran | Source::Pypi => true,
            Source::Github => {
                let version =
                    self.upstream[request.name].commits[usize::from(request.argument == "c1")];
                record.version.to_string() == VERSIONS[version]
            }
        }
    }

    /// Whether some set of packages has each request, when the install makes `builds`. A package that
    /// the project built hides the one of the channel with its version, and a new one hides each one
    /// of the channel and the old one of a request. `pins` are the versions that the set can have
    /// beside the ones of the base, and it must have the packages of the base. Without `hides`, a
    /// dependency can also come from the channel or from the project.
    fn is_possible(
        &self,
        set: &Set<'_>,
        builds: &[&Generated],
        of_channel: &[&Generated],
        pins: &BTreeMap<String, String>,
        hides: bool,
    ) -> bool {
        let is_of_forge =
            |record: &PackageRecord| self.records.iter().any(|of| of.sha256 == record.sha256);
        let mut own: Vec<PackageRecord> = Vec::new();
        for record in set.before.values().filter(|record| !is_of_forge(record)) {
            let name = record.name.as_normalized();
            let is_root = set.roots.contains(name);
            let build = builds.iter().find(|generated| generated.name == name);
            let is_same =
                build.is_some_and(|of| VERSIONS[of.version] == record.version.to_string());
            if !(is_root || is_same) {
                own.push(record.clone());
            }
        }
        for generated in builds {
            own.push(self.planned_record(generated));
        }
        let is_base = |record: &PackageRecord| {
            let of_base = self.base.get(record.name.as_normalized());
            of_base.is_some_and(|of| VERSIONS[*of] == record.version.to_string())
        };
        let is_visible = |record: &&PackageRecord| {
            let name = record.name.as_normalized();
            let is_build = builds.iter().any(|of| of.name == name);
            let mut own = own.iter().filter(|of| of.name.as_normalized() == name);
            !(is_build && (hides || set.roots.contains(name)))
                && !own.any(|own| {
                    let is_older = own.version > record.version && !is_build && !is_base(record);
                    own.version == record.version || is_older
                })
        };
        let of_forge = self.records.iter().filter(is_visible).map(|record| {
            let mut record = record.clone();
            // The set must also have what the release on CRAN needs.
            let is_it = |of: &&&Generated| {
                of.name == record.name.as_normalized()
                    && record.version.to_string() == VERSIONS[of.version]
            };
            if let Some(of) = of_channel.iter().find(is_it) {
                record
                    .depends
                    .extend(run_needs(&self.upstream[of.name], of.version));
            }
            record
        });
        let mut candidates: Vec<PackageRecord> = of_forge.collect();
        candidates.extend(own.iter().cloned());
        candidates.retain(|record| {
            let name = record.name.as_normalized();
            let specifier = set.specifiers.get(name);
            let pin = pins.get(name);
            specifier.is_none_or(|of| matches(&format!("{name} {of}"), record))
                && pin.is_none_or(|of| {
                    let version = record.version.to_string();
                    let of_base = self.base.get(name).map(|version| VERSIONS[*version]);
                    *of == version || of_base == Some(version.as_str())
                })
        });
        // The wheels do not depend on what the build gives.
        let next = set
            .specifiers
            .keys()
            .filter(|name| !name.starts_with("p-"))
            .chain(
                pins.keys()
                    .filter(|name| self.base.contains_key(name.as_str())),
            )
            .cloned()
            .collect();
        is_solvable(&candidates, next, &mut BTreeMap::new())
    }
}

/// A package of the report of `generate`, with its recipe.
pub(super) struct Recipe<'a> {
    name: &'a str,
    version: &'a str,
    kind: &'a str,
    root: Option<&'a str>,
    origin: &'a str,
    unmapped: &'a [&'a str],
    host: Vec<String>,
    run: Vec<String>,
}

/// A compiled package.
pub(super) fn recipe<'a>(
    name: &'a str,
    version: &'a str,
    root: Option<&'a str>,
    host: &[&str],
    run: &[&str],
) -> Recipe<'a> {
    Recipe {
        name,
        version,
        kind: "arch",
        root,
        origin: "",
        unmapped: &[],
        host: host.iter().map(ToString::to_string).collect(),
        run: run.iter().map(ToString::to_string).collect(),
    }
}

/// What `generate` gives from now on. `the_builder` builds it, thus each `host` needs a solution.
pub(super) fn write_recipes(world: &World, recipes: &[Recipe<'_>]) {
    let folder = world.path(RECIPES);
    if folder.exists() {
        fs::remove_dir_all(&folder).expect("delete recipes");
    } else {
        write_scripts(world);
    }
    fs::create_dir(&folder).expect("create recipes");
    let mut packages = Vec::new();
    for of in recipes {
        packages.push(json!({
            "name": of.name, "version": of.version, "kind": of.kind, "root": of.root,
            "unmapped": of.unmapped, "requirements": { "host": of.host, "run": of.run },
        }));
        if of.kind != "locked" {
            let recipe = json!({
                "name": of.name, "version": of.version, "arch": of.kind == "arch",
                "origin": of.origin, "host": of.host, "run": of.run,
            });
            write_file(
                &folder.join(of.name).join("recipe.yaml"),
                recipe.to_string(),
            );
        }
    }
    world.write_report(&packages);
}

/// The packages that the build of `name` saw.
pub(super) fn host_of(world: &World, name: &str) -> Vec<String> {
    let path = world.path(&format!("{HOSTS}/{name}"));
    let host = fs::read_to_string(path).expect("the host of a build");
    host.lines().map(ToString::to_string).collect()
}

/// The programs that `install` starts: `generate` gives the folder `RECIPES`, and `the_builder` is
/// the builder.
fn write_scripts(world: &World) {
    let executable = std::env::current_exe().expect("test executable");
    world.script(
        "rattler-build",
        &format!(
            "printf '%s\\n' \"$@\" > \"$root/build.args\"\nexport BUILD_ARGS=\"$root/build.args\"\nexport HOSTS=\"$root/hosts.d\"\nmkdir -p \"$HOSTS\"\nexec '{}' --exact random::the_builder --ignored --nocapture\n",
            executable.display()
        ),
    );
    world.script(
        "inflexa-r-recipes",
        "while [ \"$1\" != --out ]; do shift; done\nmkdir -p \"$2\"\ncp -R \"$root/recipes.d/.\" \"$2/\"\ncat \"$root/answer.json\"\n",
    );
}

/// What one install asks the solver for.
struct Set<'a> {
    specifiers: &'a BTreeMap<String, String>,
    /// The requests of this install.
    roots: BTreeSet<&'a str>,
    before: &'a BTreeMap<String, PackageRecord>,
}

fn empty_pins() -> BTreeMap<String, String> {
    BTreeMap::new()
}

fn versions(records: &BTreeMap<String, PackageRecord>) -> BTreeMap<String, String> {
    records
        .iter()
        .map(|(name, record)| (name.clone(), record.version.to_string()))
        .collect()
}

/// The conda packages of an environment in a lockfile.
fn locked(path: &Path, environment: &str) -> BTreeMap<String, PackageRecord> {
    let lock = rattler_lock::LockFile::from_path(path).expect("lockfile");
    let environment = lock.environment(environment).expect("environment");
    let platform = environment.platforms().next().expect("platform");
    let records = environment
        .conda_repodata_records(platform)
        .expect("records")
        .expect("conda packages");
    records
        .into_iter()
        .map(|record| {
            let name = record.package_record.name.as_normalized().to_string();
            (name, record.package_record)
        })
        .collect()
}

/// The packages of PyPI that an environment has, from a wheel or from a conda package.
fn locked_wheels(
    path: &Path,
    environment: &str,
    conda: &BTreeMap<String, PackageRecord>,
) -> BTreeMap<String, String> {
    let lock = rattler_lock::LockFile::from_path(path).expect("lockfile");
    let environment = lock.environment(environment).expect("environment");
    let platform = environment.platforms().next().expect("platform");
    let mut wheels: BTreeMap<String, String> = conda
        .iter()
        .filter(|(name, _)| name.starts_with("py-"))
        .map(|(name, record)| (name.replacen("py-", "p-", 1), record.version.to_string()))
        .collect();
    for package in environment.pypi_packages(platform).into_iter().flatten() {
        let version = package.version().expect("version").to_string();
        let old = wheels.insert(package.name().to_string(), version);
        assert!(old.is_none(), "conda and PyPI give `{}`", package.name());
    }
    wheels
}

fn is_solvable<'a>(
    candidates: &'a [PackageRecord],
    mut next: Vec<String>,
    chosen: &mut BTreeMap<String, &'a PackageRecord>,
) -> bool {
    let Some(requirement) = next.pop() else {
        return true;
    };
    let name = requirement_name(&requirement);
    if let Some(record) = chosen.get(name) {
        return matches(&requirement, record) && is_solvable(candidates, next, chosen);
    }
    for record in candidates {
        if record.name.as_normalized() == name && matches(&requirement, record) {
            chosen.insert(name.to_string(), record);
            let mut all = next.clone();
            all.extend(record.depends.iter().cloned());
            if is_solvable(candidates, all, chosen) {
                return true;
            }
            chosen.remove(name);
        }
    }
    false
}

/// `<name> >=<version>`, or the lowest version when the requirement has none.
fn least_version(requirement: &str) -> &'static str {
    let least = requirement.split_once(">=").map(|(_, version)| version);
    VERSIONS
        .into_iter()
        .find(|version| Some(*version) == least)
        .unwrap_or(VERSIONS[0])
}

/// The `host` requirements of the recipe of a version.
fn host_needs(upstream: &Upstream, version: usize) -> Vec<String> {
    let mut needs = upstream.depends[version].clone();
    needs.push(format!("r-base =={R_BASE}"));
    needs
}

/// The `run` requirements of the recipe of a version.
fn run_needs(upstream: &Upstream, version: usize) -> Vec<String> {
    let mut needs = host_needs(upstream, version);
    needs.retain(|need| !upstream.linking[version].contains(requirement_name(need)));
    needs
}

/// The package of the channel.
fn release(name: &str, upstream: &Upstream, version: usize) -> Pkg {
    let mut package = package(name, upstream, version, &origin(Source::Conda, ""));
    let series = match upstream.releases[version] {
        Release::Same => ">=4.6,<4.7",
        Release::OtherR => ">=4.5,<4.6",
        Release::Strict => {
            if let Some(first) = package.depends.first_mut() {
                *first = format!("{} >=2.0", requirement_name(first));
            }
            ">=4.6,<4.7"
        }
        Release::Loose => {
            for need in &mut package.depends {
                *need = requirement_name(need).to_string();
            }
            ">=4.6,<4.7"
        }
    };
    package.depends.push(format!("r-base {series}"));
    if upstream.with_older_library.contains(&version) {
        package.depends.push(format!("{LIBRARY} <2.0"));
    }
    package
}

fn package(name: &str, upstream: &Upstream, version: usize, origin: &str) -> Pkg {
    let linking = &upstream.linking[version];
    let depends: Vec<&str> = upstream.depends[version]
        .iter()
        .map(String::as_str)
        .filter(|need| !linking.contains(requirement_name(need)))
        .collect();
    let package = pkg(name, VERSIONS[version])
        .depends(&depends)
        .origin(origin);
    if upstream.is_arch {
        package.arch()
    } else {
        package
    }
}

impl Request {
    fn arguments(&self) -> [String; 2] {
        let name = self.name.trim_start_matches("r-");
        match self.source {
            Source::Conda => ["--conda".into(), format!("{} {}", self.name, self.argument)],
            Source::Cran => ["--cran".into(), name.to_string()],
            Source::Github => ["--github".into(), format!("me/{name}@{}", self.argument)],
            Source::Pypi => ["--pypi".into(), format!("{}{}", self.name, self.argument)],
        }
    }

    /// The name and the version that `project.toml` has for it.
    fn specifier(&self, closure: &[Generated]) -> (String, String) {
        let version = || {
            let generated = closure.iter().find(|generated| generated.name == self.name);
            VERSIONS[generated.expect("a root of the closure").version]
        };
        let specifier = match self.source {
            Source::Conda => self.argument.clone(),
            Source::Pypi if self.argument.is_empty() => "*".to_string(),
            Source::Pypi => self.argument.clone(),
            Source::Cran => format!(">={}", version()),
            Source::Github => format!("=={}", version()),
        };
        (self.name.to_string(), specifier)
    }

    /// Whether a version satisfies a request for PyPI. The order of `VERSIONS` is the one of texts.
    fn permits(&self, version: &str) -> bool {
        let (operator, wanted) = self.argument.split_at(self.argument.len().min(2));
        match operator {
            "==" => version == wanted,
            _ => version >= wanted,
        }
    }
}

#[test]
fn random_installs_give_the_packages_of_their_requests() {
    let cases: Vec<(u64, Shape)> = std::env::var("INSTALL_CASES").map_or_else(
        |_| {
            let new = CASES
                .chain(FOUND_LINKING)
                .chain(FOUND_KEPT)
                .chain(FOUND_FOR_HOST)
                .chain(FOUND_LIBRARY)
                .chain(GIVES_WAY..GIVES_WAY + 10);
            let new = new
                .chain(KEEPS_COMMIT..KEEPS_COMMIT + 20)
                .chain(LEAVES..LEAVES + 20)
                .chain(LINKS_LIBRARY..LINKS_LIBRARY + 20);
            let new = new.map(|seed| (seed, shape_of(seed)));
            let found = |shape| FOUND.map(move |seed| (seed, shape));
            new.chain(found(Shape::Builds))
                .chain(found(Shape::Channels))
                .collect()
        },
        |range| {
            let (first, last) = range.split_once("..").expect("<first>..<last>");
            let range = first.parse().expect("first case")..last.parse().expect("last case");
            range.map(|seed| (seed, shape_of(seed))).collect()
        },
    );
    let next = AtomicUsize::new(0);
    let total = Mutex::new(Count::default());
    let failures = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let routes = Routes::default();
                let address = serve(&routes);
                loop {
                    let case = cases.get(next.fetch_add(1, Ordering::Relaxed));
                    let Some((seed, shape)) = case.copied() else {
                        return;
                    };
                    let mut count = Count::default();
                    let mut case = Case::new(seed, shape, &address, &routes);
                    if let Err(failure) = case.run(&mut count) {
                        let text = format!("case {seed} ({shape:?})\n{}{failure}", case.log);
                        failures.lock().expect("failures").push(text);
                    }
                    total.lock().expect("count").add(&count);
                }
            });
        }
    });
    let total = total.into_inner().expect("count");
    println!("{} cases", cases.len());
    println!("{} installs with an unneeded build", total.unneeded);
    for (path, count) in total.paths() {
        println!("{count} {path}");
    }
    let mut failures = failures.into_inner().expect("failures");
    failures.sort_by_key(String::len);
    assert!(
        failures.is_empty(),
        "{} cases failed\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    if std::env::var_os("INSTALL_CASES").is_none() {
        assert!(total.unneeded * 50 <= total.installed);
        // A path that no case takes looks like a success.
        for (path, count) in total.paths() {
            assert!(count > 0, "no case has {path}");
        }
        assert!(total.installed > 4 * (total.conflict + total.refused));
    }
}

#[test]
fn scenario_no_channel_has_the_version_that_host_needs() {
    let world = World::new(&super::r_base(), &[pkg("r-headers", "1.0")]);
    write_scripts(&world);
    world.install("one", &["--conda", "r-headers"]);
    let before = super::snapshot(&world.path("project/gen-1"));
    write_recipes(
        &world,
        &[
            recipe(
                "r-demo",
                "1.0",
                Some("cran"),
                &["r-base", "r-headers >=2.0"],
                &["r-base"],
            ),
            recipe("r-headers", "2.0", None, &["r-base"], &["r-base"]),
        ],
    );
    let plan = world.plan("two", &["--cran", "demo", "--conda", "r-headers"]);
    let message = super::refused(&plan, 1);
    assert!(message.contains("cannot build `r-demo` 1.0"), "{message}");
    assert!(message.contains("r-headers >=2.0"), "{message}");
    assert_eq!(super::snapshot(&world.path("project/gen-1")), before);
    assert_eq!(super::names(&world.path("project")), ["gen-1"]);
}

/// `rattler-build build`: the script of `write_scripts` runs this test as a program.
#[test]
#[ignore = "the program that `install build` starts"]
fn the_builder() {
    let arguments = std::env::var("BUILD_ARGS").expect("BUILD_ARGS");
    let arguments = fs::read_to_string(arguments).expect("read arguments");
    let arguments: Vec<&str> = arguments.lines().collect();
    let values = |flag: &str| -> Vec<&str> {
        let pairs = arguments.windows(2).filter(|pair| pair[0] == flag);
        pairs.map(|pair| pair[1]).collect()
    };
    let output = Path::new(values("--output-dir")[0]);
    let recipe = fs::read(values("--recipe")[0]).expect("read recipe");
    let recipe: Value = serde_json::from_slice(&recipe).expect("parse recipe");
    let name = recipe["name"].as_str().expect("name");
    // The index of the output folder: a line has the path and the record of an archive.
    let index = output.join("index");
    let built = fs::read_to_string(&index).unwrap_or_default();
    let mut lines: Vec<String> = built.lines().map(ToString::to_string).collect();
    let built: Vec<RepoDataRecord> = lines
        .iter()
        .map(|line| {
            let (path, record) = line.split_once(' ').expect("a path and a record");
            let record = serde_json::from_str(record).expect("parse record");
            repodata_record("output", path, record)
        })
        .collect();
    let channels: Vec<Vec<RepoDataRecord>> =
        values("--channel").into_iter().map(read_channel).collect();
    let host = solve(&built, &channels, &texts(&recipe["host"]), &[])
        .unwrap_or_else(|err| panic!("cannot build `{name}`: {err}"));
    let host: Vec<&PackageRecord> = host.iter().map(|record| &record.package_record).collect();
    let used = host.iter().map(|package| {
        let name = package.name.as_normalized();
        json!({ "name": name, "version": package.version, "build": package.build })
    });
    let mut used: Vec<Value> = used.collect();
    // The recipe of a named test can have no `host`, and each real one has `r-base`.
    used.push(super::used("host-tool", "1.0"));
    let host: Vec<String> = host
        .iter()
        .map(|package| format!("{} {}\n", package.name.as_normalized(), package.version))
        .collect();
    let hosts = std::env::var("HOSTS").expect("HOSTS");
    write_file(&Path::new(&hosts).join(name), host.concat());
    let mut package = pkg(name, recipe["version"].as_str().expect("version"))
        .origin(recipe["origin"].as_str().expect("origin"));
    package.depends = texts(&recipe["run"]);
    package.host = Some(used);
    if recipe["arch"] == true {
        package = package.arch();
    }
    let (archive, record) = package.write(output);
    set_mode(&archive, 0o644);
    lines.push(format!("{} {record}", archive.display()));
    write_file(&index, lines.join("\n"));
}

fn texts(list: &Value) -> Vec<String> {
    serde_json::from_value(list.clone()).expect("list of texts")
}

fn repodata_record(channel: &str, path: &str, record: Value) -> RepoDataRecord {
    let file = path.rsplit('/').next().unwrap_or(path);
    RepoDataRecord {
        package_record: serde_json::from_value(record).expect("record"),
        identifier: DistArchiveIdentifier::from_str(file).expect("file name"),
        url: Url::parse(&format!("file://{path}")).expect("URL"),
        channel: Some(channel.to_string()),
    }
}

fn read_channel(url: &str) -> Vec<RepoDataRecord> {
    let folder = url.strip_prefix("file://").expect("a local channel");
    let mut records = Vec::new();
    for subdir in ["noarch", PLATFORM] {
        let index = Path::new(folder).join(subdir).join("repodata.json");
        let index: Value =
            serde_json::from_slice(&fs::read(index).expect("read index")).expect("parse index");
        let place = index["info"]["base_url"].as_str().map_or_else(
            || format!("{folder}/{subdir}/"),
            |url| url.trim_start_matches("file://").to_string(),
        );
        for (file, record) in index["packages.conda"].as_object().expect("records") {
            let path = format!("{place}{file}");
            assert!(Path::new(&path).exists(), "no archive `{path}`");
            records.push(repodata_record(url, &path, record.clone()));
        }
    }
    records
}

/// The output folder is the first channel, and a package comes from the first channel that has it.
fn solve(
    built: &[RepoDataRecord],
    channels: &[Vec<RepoDataRecord>],
    depends: &[String],
    constraints: &[String],
) -> Result<Vec<RepoDataRecord>, rattler_solve::SolveError> {
    let parse = |of: &[String]| -> Vec<MatchSpec> {
        let parse = |of: &String| MatchSpec::from_str(of, ParseStrictness::Lenient);
        of.iter()
            .map(|of| parse(of).expect("requirement"))
            .collect()
    };
    let available = std::iter::once(built).chain(channels.iter().map(Vec::as_slice));
    let task = SolverTask {
        available_packages: available.map(|records| RepoDataIter(records.iter())),
        locked_packages: Vec::new(),
        pinned_packages: Vec::new(),
        additional_packages: Vec::new(),
        virtual_packages: Vec::new(),
        specs: parse(depends),
        constraints: parse(constraints),
        timeout: None,
        channel_priority: ChannelPriority::Strict,
        exclude_newer: None,
        strategy: SolveStrategy::Highest,
        dependency_overrides: Vec::new(),
        excluded_candidates: Default::default(),
        cancellation_token: None,
    };
    let solved = rattler_solve::resolvo::Solver.solve(task)?;
    Ok(solved.records)
}
