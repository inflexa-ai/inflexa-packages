//! Random small projects. Each case makes a base, a channel, R packages with dependencies between
//! them, and wheels, and then runs one to three installs. The builder solves the host environment
//! of each recipe against the channels that it gets, as `rattler-build` does.
//!
//! A case has one seed. `INSTALL_CASES=<first>..<last>` runs other cases than the ones of CI.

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
/// Cases that failed on earlier versions of `install`: a dependency that took the place of a request
/// for conda (318, 608, 313), a refusal of the correct package (484), a build without the old version
/// of a package (803, 1809), a dependency that lost its version before the build (48, 240), and one
/// that did not give way to a request (388781). 5711 is at a limit.
const FOUND: [u64; 10] = [318, 608, 313, 484, 803, 1809, 48, 240, 388_781, 5711];
const NAMES: [&str; 6] = ["r-a", "r-b", "r-c", "r-d", "r-e", "r-f"];
/// Conda packages of Python. `py-a` gives the package `p-a` of PyPI.
const PYTHON_NAMES: [&str; 2] = ["py-a", "py-b"];
const WHEELS: [&str; 3] = ["p-a", "p-b", "p-c"];
const VERSIONS: [&str; 4] = ["1.0", "1.1", "2.0", "3.0"];
/// The packages that a solve of the builder starts with.
const RECIPES: &str = "recipes.d";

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

/// An R package upstream. A release has the same dependencies on CRAN, on GitHub, and in the
/// channel.
struct Upstream {
    is_arch: bool,
    /// For each version, its requirements.
    depends: Vec<Vec<String>>,
    /// The version on CRAN now, as an index of `VERSIONS`.
    cran: usize,
    /// The version of each commit on GitHub.
    commits: [usize; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Conda,
    Cran,
    Github,
    Pypi,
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

struct Case {
    seed: u64,
    gives_way: Option<GivesWay>,
    random: Random,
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
    installed: u64,
    conflict: u64,
    impossible: u64,
    /// A recipe excludes the version that a conda request took (I13).
    old_request: Vec<u64>,
    /// A dependency is built in a newer version than necessary, and conflicts with a request (I48).
    new_dependency: Vec<u64>,
    /// An install that passed after a dependency with no recipe gave way to a request (I48).
    moved: u64,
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
    fn new(seed: u64, address: &str, routes: &Routes) -> Self {
        let mut random = Random(seed);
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
            let package = Upstream {
                is_arch: random.percent(30),
                depends,
                cran: 1 + random.below(3),
                commits: [random.below(VERSIONS.len()), random.below(VERSIONS.len())],
            };
            upstream.insert(*name, package);
        }

        let gives_way = (seed >= GIVES_WAY).then(|| GivesWay {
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
            }
            // The build makes a package that the base does not have, or that is too old in it.
            let is_newest = of_case.is_some() && version == upstream[name].cran;
            if is_complete && !is_newest && random.percent(50) {
                base.insert(name, version);
                versions.insert(version);
            }
            channel.insert(name, versions);
        }
        let mut base_packages = vec![python()];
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
        for package in python_packages.iter().chain(&base_packages) {
            let (_, record) = world.publish("forge", package);
            records.push(serde_json::from_value(record).expect("record"));
        }
        let executable = std::env::current_exe().expect("test executable");
        world.script(
            "rattler-build",
            &format!(
                "printf '%s\\n' \"$@\" > \"$root/build.args\"\nexport BUILD_ARGS=\"$root/build.args\"\nexec '{}' --exact random::the_builder --ignored --nocapture\n",
                executable.display()
            ),
        );
        world.script(
            "inflexa-r-recipes",
            "while [ \"$1\" != --out ]; do shift; done\nmkdir -p \"$2\"\ncp -R \"$root/recipes.d/.\" \"$2/\"\ncat \"$root/report.json\"\n",
        );
        for name in order {
            let package = &upstream[name];
            let versions: Vec<&str> = channel[name].iter().map(|v| VERSIONS[*v]).collect();
            let of_version = VERSIONS.iter().zip(&package.depends);
            let depends: Vec<String> = of_version
                .map(|(version, depends)| format!("{version}:{depends:?}"))
                .collect();
            writeln!(
                log,
                "{name}: base {:?}, channel {versions:?}, cran {}, commits {:?}, needs {}",
                base.get(name).map(|version| VERSIONS[*version]),
                VERSIONS[package.cran],
                package.commits.map(|version| VERSIONS[version]),
                depends.join(" ")
            )
            .expect("write log");
        }
        Self {
            seed,
            gives_way,
            random,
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
        let mut requests = match (self.gives_way, install) {
            (Some(of), 0) => vec![request(of.dep, Source::Conda, "*")],
            (Some(of), 1) => vec![
                request(of.root, Source::Cran, ""),
                request(of.lib, Source::Conda, "==1.0"),
            ],
            _ => Vec::new(),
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
        let folder = self.world.path(RECIPES);
        if folder.exists() {
            fs::remove_dir_all(&folder).expect("delete recipes");
        }
        fs::create_dir(&folder).expect("create recipes");
        let mut packages = Vec::new();
        for generated in closure {
            let upstream = &self.upstream[generated.name];
            packages.push(json!({
                "name": generated.name,
                "version": VERSIONS[generated.version],
                "kind": match (generated.is_locked, upstream.is_arch) {
                    (true, _) => "locked",
                    (false, true) => "arch",
                    (false, false) => "noarch",
                },
                "root": generated.root.map(|root| format!("{root:?}").to_lowercase()),
            }));
            if !generated.is_locked {
                let recipe = json!({
                    "name": generated.name,
                    "version": VERSIONS[generated.version],
                    "arch": upstream.is_arch,
                    "origin": generated.origin,
                    "depends": upstream.depends[generated.version],
                });
                write_file(
                    &folder.join(generated.name).join("recipe.yaml"),
                    recipe.to_string(),
                );
            }
        }
        let report = json!({ "schema": 1, "packages": packages, "report": [] });
        write_file(&self.world.path("report.json"), report.to_string());
    }

    fn run(&mut self, count: &mut Count) -> Result<(), String> {
        // Each request that the project has now, and the install that made it.
        let mut asked: BTreeMap<&'static str, (usize, Request)> = BTreeMap::new();
        let mut asked_named: BTreeMap<&'static str, Request> = BTreeMap::new();
        let mut before: BTreeMap<String, PackageRecord> = BTreeMap::new();
        // Each version that a request of the project asked for.
        let mut specifiers: BTreeSet<(String, String)> = BTreeSet::new();
        let installs = match self.gives_way {
            Some(_) => 2 + self.random.below(2),
            None => *self.random.pick(&[1, 2, 3, 3]),
        };
        for install in 0..installs {
            for package in self.upstream.values_mut() {
                if self.random.percent(30) && package.cran + 1 < VERSIONS.len() {
                    package.cran += 1;
                }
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
            let is_named = self.random.percent(10) && !(self.gives_way.is_some() && install < 2);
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
            specifiers_now.extend(requests.iter().map(|request| request.specifier(&closure)));

            let plan = self.world.plan(&id, &arguments);
            if plan.code == 3 {
                let chain = plan.doc["conflict"]["chain"].as_array().expect("chain");
                for link in chain.iter().filter(|link| link["source"] == "project") {
                    let text = |field: &str| link[field].as_str().expect("text").to_string();
                    if !specifiers_now.contains(&(text("name"), text("specifier"))) {
                        return Err(format!("`plan` names {link}, which is no request"));
                    }
                }
                count.conflict += 1;
                continue;
            }
            self.expect("plan", &plan)?;
            writeln!(self.log, "  builds {}", plan.doc["builds"]).expect("write log");
            let mut wanted = asked.clone();
            let mut wanted_named = asked_named.clone();
            for request in &requests {
                if is_named {
                    wanted_named.insert(request.name, request.clone());
                } else {
                    wanted.insert(request.name, (install, request.clone()));
                }
            }

            let builds = plan.doc["builds"].as_array().expect("builds");
            let first = self.world.install_dir(&id).join("planned/project.lock");
            let first = locked(&first, "default");
            let of_builds: Vec<&Generated> = closure
                .iter()
                .filter(|generated| builds.iter().any(|build| build["name"] == generated.name))
                .collect();
            let of_first = |name: &str| first.get(name).map(|record| record.version.to_string());
            let without_recipe = closure.iter().filter(|generated| {
                let name = generated.name;
                let is_request = requests
                    .iter()
                    .any(|request| request.source == Source::Conda && request.name == name);
                // The private channel has each package that the project built.
                let is_own = before
                    .get(name)
                    .is_some_and(|old| self.records.iter().all(|of| of.sha256 != old.sha256));
                let is_built = of_builds.iter().any(|build| build.name == name);
                !(generated.is_locked || is_built || is_request || is_own)
            });
            let (kept, moved): (Vec<&Generated>, Vec<&Generated>) = without_recipe
                .partition(|of| of_first(of.name).as_deref() == Some(VERSIONS[of.version]));
            let gave_way = !moved.is_empty();
            for generated in moved {
                let mut pins: BTreeMap<&str, usize> =
                    kept.iter().map(|of| (of.name, of.version)).collect();
                pins.insert(generated.name, generated.version);
                if self.is_possible(&wanted, install, &of_builds, &before, false, &pins) {
                    return Err(format!(
                        "no recipe of `{}` {}, and the first solve has {:?}",
                        generated.name,
                        VERSIONS[generated.version],
                        of_first(generated.name)
                    ));
                }
            }

            let build = self.world.build(&id);
            let (step, lock) = if build.code == 0 {
                ("lock", self.world.lock(&id))
            } else {
                ("build", build)
            };
            if lock.code != 0 {
                let expected = if step == "build" { 1 } else { 3 };
                if lock.code != expected {
                    return Err(format!("`{step}` exits {}: {}", lock.code, lock.doc));
                }
                let is_possible = |uses_each_build: bool| {
                    let pins = BTreeMap::new();
                    self.is_possible(
                        &wanted,
                        install,
                        &of_builds,
                        &before,
                        uses_each_build,
                        &pins,
                    )
                };
                let of_conda = requests.iter().filter(|of| of.source == Source::Conda);
                let of_conda: BTreeSet<&str> = of_conda.map(|request| request.name).collect();
                let of_project: BTreeSet<&str> = wanted.keys().copied().collect();
                if !is_possible(false) {
                    count.impossible += 1;
                } else if step == "build"
                    && self.names_excluded(&of_conda, &of_builds, &first, &lock)
                {
                    count.old_request.push(self.seed);
                } else if !is_possible(true)
                    && (step == "lock"
                        || self.names_excluded(&of_project, &of_builds, &first, &lock))
                {
                    count.new_dependency.push(self.seed);
                } else {
                    return Err(format!("`{step}` refused: {}\n{}", lock.doc, lock.stderr));
                }
                continue;
            }
            let built = self.world.install_dir(&id).join("build/out");
            let built: BTreeSet<String> = super::names(&built)
                .iter()
                .map(|name| hex_of_file(&built.join(name)))
                .collect();
            self.expect("check", &self.world.check(&id))?;
            let activate = self.world.activate(&id);
            self.expect("activate", &activate)?;
            count.installed += 1;
            count.moved += u64::from(gave_way);

            let generation = activate.doc["generation"].as_u64().expect("generation");
            let path = format!("project/gen-{generation}/project.lock");
            let now = locked(&self.world.path(&path), "default");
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
                let is_satisfied = self.is_version_of(request, record);
                let has_source = if *made_by == install {
                    let is_locked = closure
                        .iter()
                        .any(|generated| generated.name == *name && generated.is_locked);
                    match request.source {
                        Source::Conda => is_of_channel,
                        Source::Cran if is_locked => is_of_channel,
                        Source::Cran | Source::Github | Source::Pypi => is_new,
                    }
                } else {
                    match request.source {
                        // A build of a newer version can take the place of a dependency.
                        Source::Conda => {
                            let is_kept = before.get(*name).is_some_and(|old| {
                                old.version == record.version
                                    && self.records.iter().any(|of| of.sha256 == old.sha256)
                            });
                            is_of_channel || !is_kept
                        }
                        Source::Pypi => true,
                        Source::Cran => {
                            let was_own = before.get(*name).is_some_and(|old| {
                                self.records.iter().all(|of| of.sha256 != old.sha256)
                            });
                            !(was_own && is_of_channel)
                        }
                        Source::Github => before
                            .get(*name)
                            .is_some_and(|old| old.sha256 == record.sha256),
                    }
                };
                let moved = lock.doc["moved"].as_array().expect("moved");
                let is_moved = *made_by != install && moved.iter().any(|of| of["name"] == **name);
                if !(is_satisfied && has_source || is_moved) {
                    return Err(format!(
                        "`{name}` {} is not the package of {request:?} of install {made_by}: satisfied {is_satisfied}, of the channel {is_of_channel}, built now {is_new}",
                        record.version
                    ));
                }
            }
            self.check_named(generation, &wanted_named)?;
            asked = wanted;
            asked_named = wanted_named;
            before = now;
            specifiers = specifiers_now;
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

    /// Whether a build stopped because the first solve gave one of the requested packages in a
    /// version that a recipe excludes. The message names the requirement, and `--conda` with that
    /// requirement is the way out.
    fn names_excluded(
        &self,
        requested: &BTreeSet<&str>,
        builds: &[&Generated],
        first: &BTreeMap<String, PackageRecord>,
        build: &JsonRun,
    ) -> bool {
        let of_builds = builds
            .iter()
            .flat_map(|generated| &self.upstream[generated.name].depends[generated.version]);
        let mut excluded = of_builds.filter(|requirement| {
            let name = requirement_name(requirement);
            requested.contains(name)
                // The builder takes the package that it built, and not the one of the first solve.
                && builds.iter().all(|generated| generated.name != name)
                && first
                    .get(name)
                    .is_some_and(|record| !matches(requirement, record))
        });
        excluded.any(|requirement| build.stderr.contains(requirement.as_str()))
    }

    /// Whether some set of packages has each request from its source, each package of the build, and
    /// each dependency. A package that the project built keeps its source, unless this install gives
    /// it another one.
    ///
    /// With `uses_each_build`, the set has each package that the plan builds, also when an older
    /// version is sufficient. `pins` are the versions that a set must have.
    fn is_possible(
        &self,
        wanted: &BTreeMap<&'static str, (usize, Request)>,
        install: usize,
        builds: &[&Generated],
        before: &BTreeMap<String, PackageRecord>,
        uses_each_build: bool,
        pins: &BTreeMap<&str, usize>,
    ) -> bool {
        let of_channel = self
            .records
            .iter()
            .map(|record| (Source::Conda, record.clone()));
        let of_project = before
            .values()
            .filter(|record| self.records.iter().all(|of| of.sha256 != record.sha256));
        let of_project = of_project.map(|record| (Source::Github, record.clone()));
        let mut candidates: Vec<(Source, PackageRecord)> = of_channel.chain(of_project).collect();
        let mut new = BTreeSet::new();
        for generated in builds {
            let package = package(
                generated.name,
                &self.upstream[generated.name],
                generated.version,
                &generated.origin,
            );
            let folder = tempfile::TempDir::new().expect("tempdir");
            let (_, record) = package.write(folder.path());
            let record: PackageRecord = serde_json::from_value(record).expect("record");
            new.insert(sha256(&record));
            candidates.push((Source::Cran, record));
        }
        let own: BTreeSet<String> = candidates
            .iter()
            .filter(|(source, _)| *source != Source::Conda)
            .map(|(_, record)| record.name.as_normalized().to_string())
            .collect();
        let is_built = |name: &str| builds.iter().any(|generated| generated.name == name);
        candidates.retain(|(source, record)| {
            let name = record.name.as_normalized();
            let is_own = *source != Source::Conda;
            let is_new = new.contains(&sha256(record));
            let pin = pins.get(name).map(|version| VERSIONS[*version]);
            if pin.is_some_and(|version| record.version.to_string() != version) {
                return false;
            }
            let Some((made_by, request)) = wanted.get(name) else {
                return is_own || !own.contains(name);
            };
            let has_source = match request.source {
                // A newer build can take the place of a dependency of an earlier install.
                Source::Conda if *made_by != install => is_own || !own.contains(name),
                Source::Conda => !is_own,
                Source::Cran if *made_by == install && !is_built(name) => !is_own,
                _ if *made_by == install => is_new,
                Source::Cran | Source::Github | Source::Pypi => is_own || !own.contains(name),
            };
            has_source && self.is_version_of(request, record)
        });
        if uses_each_build {
            let is_new = |record: &PackageRecord| new.contains(&sha256(record));
            let made: BTreeSet<String> = candidates
                .iter()
                .filter(|(_, record)| is_new(record))
                .map(|(_, record)| record.name.as_normalized().to_string())
                .collect();
            // A request of the project can exclude the version of a build.
            if made.len() < builds.len() {
                return false;
            }
            candidates.retain(|(_, record)| {
                is_new(record) || !made.contains(record.name.as_normalized())
            });
        }
        // The wheels do not depend on what the build gives.
        let conda = wanted
            .values()
            .filter(|(_, request)| request.source != Source::Pypi);
        let next = builds
            .iter()
            .map(|generated| generated.name)
            .chain(conda.map(|(_, request)| request.name))
            .map(ToString::to_string)
            .collect();
        is_solvable(&candidates, next, &mut BTreeMap::new())
    }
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
    candidates: &'a [(Source, PackageRecord)],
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
    for (_, record) in candidates {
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

fn release(name: &str, upstream: &Upstream, version: usize) -> Pkg {
    package(name, upstream, version, &origin(Source::Conda, ""))
}

fn package(name: &str, upstream: &Upstream, version: usize, origin: &str) -> Pkg {
    let depends: Vec<&str> = upstream.depends[version]
        .iter()
        .map(String::as_str)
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
    let cases: Vec<u64> = std::env::var("INSTALL_CASES").map_or_else(
        |_| {
            CASES
                .chain(FOUND)
                .chain(GIVES_WAY..GIVES_WAY + 10)
                .collect()
        },
        |range| {
            let (first, last) = range.split_once("..").expect("<first>..<last>");
            (first.parse().expect("first case")..last.parse().expect("last case")).collect()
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
                    let Some(seed) = cases.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        return;
                    };
                    let mut count = Count::default();
                    let mut case = Case::new(*seed, &address, &routes);
                    if let Err(failure) = case.run(&mut count) {
                        let text = format!("case {seed}\n{}{failure}", case.log);
                        failures.lock().expect("failures").push(text);
                    }
                    let mut total = total.lock().expect("count");
                    total.installed += count.installed;
                    total.conflict += count.conflict;
                    total.impossible += count.impossible;
                    total.old_request.extend(count.old_request);
                    total.new_dependency.extend(count.new_dependency);
                    total.moved += count.moved;
                }
            });
        }
    });
    let mut total = total.into_inner().expect("count");
    total.old_request.sort_unstable();
    total.new_dependency.sort_unstable();
    println!(
        "{} cases: {} installs, {} conflicts in `plan`, {} requests that no set of packages satisfies",
        cases.len(),
        total.installed,
        total.conflict,
        total.impossible,
    );
    println!("limit of I13: cases {:?}", total.old_request);
    println!("limit of I48: cases {:?}", total.new_dependency);
    println!("a dependency gave way: {} installs", total.moved);
    let mut failures = failures.into_inner().expect("failures");
    failures.sort_by_key(String::len);
    assert!(
        failures.is_empty(),
        "{} cases failed\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    if std::env::var_os("INSTALL_CASES").is_none() {
        // A new case at a limit can be a fault. Find its cause before you add it here.
        assert_eq!(total.old_request, [21]);
        assert_eq!(total.new_dependency, [5711]);
        assert!(total.moved > 1);
        // Without this, a fault of the test that stops each install looks like a success.
        assert!(total.installed > 4 * (total.conflict + total.impossible));
    }
}

/// `rattler-build build`: the script of `Case::new` runs this test as a program.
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
    let mut waiting: BTreeMap<String, Value> = BTreeMap::new();
    for entry in fs::read_dir(values("--recipe-dir")[0]).expect("read recipes") {
        let path = entry.expect("entry").path().join("recipe.yaml");
        let recipe: Value =
            serde_json::from_slice(&fs::read(path).expect("read recipe")).expect("parse recipe");
        waiting.insert(recipe["name"].as_str().expect("name").to_string(), recipe);
    }
    let mut built: Vec<RepoDataRecord> = Vec::new();
    let channels: Vec<Vec<RepoDataRecord>> =
        values("--channel").into_iter().map(read_channel).collect();
    while !waiting.is_empty() {
        // The order knows the requirements of a recipe, and not the ones of a package of a channel.
        let is_ready = |recipe: &Value| {
            let mut depends = texts(&recipe["depends"]).into_iter();
            depends.all(|requirement| !waiting.contains_key(requirement_name(&requirement)))
        };
        let next = waiting.iter().find(|(_, recipe)| is_ready(recipe));
        let name = next.map(|(name, _)| name.clone()).expect("no cycle");
        let recipe = waiting.remove(&name).expect("recipe");
        let depends = texts(&recipe["depends"]);
        solve(&built, &channels, &depends)
            .unwrap_or_else(|err| panic!("cannot build `{name}`: {err}"));
        let mut package = pkg(&name, recipe["version"].as_str().expect("version"))
            .origin(recipe["origin"].as_str().expect("origin"));
        package.depends = depends;
        if recipe["arch"] == true {
            package = package.arch();
        }
        let (archive, record) = package.write(output);
        set_mode(&archive, 0o644);
        built.push(repodata_record(
            "output",
            &archive.display().to_string(),
            record,
        ));
    }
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
        for (file, record) in index["packages.conda"].as_object().expect("records") {
            let path = format!("{folder}/{subdir}/{file}");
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
) -> Result<(), rattler_solve::SolveError> {
    let specs = depends
        .iter()
        .map(|depend| MatchSpec::from_str(depend, ParseStrictness::Lenient).expect("requirement"))
        .collect();
    let available = std::iter::once(built).chain(channels.iter().map(Vec::as_slice));
    let task = SolverTask {
        available_packages: available.map(|records| RepoDataIter(records.iter())),
        locked_packages: Vec::new(),
        pinned_packages: Vec::new(),
        additional_packages: Vec::new(),
        virtual_packages: Vec::new(),
        specs,
        constraints: Vec::new(),
        timeout: None,
        channel_priority: ChannelPriority::Strict,
        exclude_newer: None,
        strategy: SolveStrategy::Highest,
        dependency_overrides: Vec::new(),
        excluded_candidates: Default::default(),
        cancellation_token: None,
    };
    rattler_solve::resolvo::Solver.solve(task).map(|_| ())
}
