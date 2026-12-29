//! Random installs with removals and new requests. One install must give the same files as an install
//! with the removals and then one with the new requests.
//!
//! A case has one seed. `REMOVAL_CASES=<first>..<last>` runs other cases than the ones of CI.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::super::as_two_installs;
use super::{Pkg, R_BASE, Random, World, pkg};

/// Cases that differ when the new requests start from a package that the base gives.
const GIVEN_BY_THE_BASE: [u64; 8] = [3, 5, 19, 22, 32, 66, 92, 136];
/// Cases that differ when one solve has the removals and the new requests.
const ONE_SOLVE: [u64; 8] = [6, 14, 46, 61, 70, 98, 124, 133];
const OTHERS: [u64; 8] = [0, 10, 13, 15, 27, 37, 67, 87];
/// From this seed on, the channels get newer versions after the first install, and the base is the one
/// of a new release.
const NEW_RELEASE: u64 = 1 << 32;
/// Cases of `NEW_RELEASE` where a removal moves a package, when `fetch` leaves out the archives that
/// the base has for another environment.
const OF_ANOTHER_ENVIRONMENT: [u64; 5] = [0, 33, 129, 139, 258];
const OTHER_RELEASES: [u64; 8] = [2, 17, 37, 44, 57, 72, 74, 88];
pub(super) const VERSIONS: [&str; 3] = ["1.0", "2.0", "3.0"];
/// A package needs only packages before it. `World` has `base-tool` 1.0 in `tools` of the base.
pub(super) const LIBS: [&str; 5] = ["base-tool", "lib-a", "lib-b", "lib-c", "lib-d"];

pub(super) fn requirement(random: &mut Random, name: &str) -> String {
    match random.below(6) {
        0 | 1 => name.to_string(),
        2 => format!("{name} <2"),
        3 => format!("{name} <3"),
        4 => format!("{name} >=2"),
        _ => format!("{name} ==2.0"),
    }
}

fn with_depends(package: Pkg, depends: &[String]) -> Pkg {
    let depends: Vec<&str> = depends.iter().map(String::as_str).collect();
    package.depends(&depends)
}

pub(super) fn channel(random: &mut Random) -> Vec<Pkg> {
    let mut packages = Vec::new();
    for (index, name) in LIBS.iter().enumerate() {
        for version in VERSIONS {
            let mut depends = Vec::new();
            for lower in &LIBS[..index] {
                if random.percent(35) {
                    depends.push(requirement(random, lower));
                }
            }
            if index > 2 && random.percent(25) {
                depends.push(requirement(random, "r-x"));
            }
            packages.push(with_depends(pkg(name, version), &depends));
        }
    }
    for version in VERSIONS {
        if random.percent(70) {
            let needs_lib = random.percent(40);
            let depends = needs_lib.then(|| requirement(random, "lib-a"));
            let depends: Vec<String> = depends.into_iter().collect();
            packages.push(with_depends(pkg("r-x", version), &depends));
        }
        if random.percent(50) {
            packages.push(pkg("r-y", version).depends(&["r-x"]));
        }
    }
    if random.percent(50) {
        packages.push(pkg("r-z", "1.0").depends(&["r-x", "r-base >=4.6,<4.7"]));
    }
    packages
}

/// The packages of `default` of the base, which the channel has too. They need nothing.
pub(super) fn base(random: &mut Random, channel: &mut [Pkg]) -> Vec<Pkg> {
    let mut base = vec![pkg("r-base", R_BASE)];
    for (name, percent) in [("lib-a", 60), ("lib-b", 30), ("r-x", 30)] {
        let mut versions: Vec<&mut Pkg> = channel.iter_mut().filter(|of| of.name == name).collect();
        if versions.is_empty() || !random.percent(percent) {
            continue;
        }
        versions.iter_mut().for_each(|of| of.depends.clear());
        base.push(versions[random.below(versions.len())].clone());
    }
    base
}

/// `me/x` of GitHub gives `r-x`, and its build can give the dependency `r-y`.
pub(super) fn publish_fork(random: &mut Random, world: &World) {
    let version = *random.pick(&VERSIONS);
    let mut depends = vec![requirement(random, "lib-a")];
    let mut report = vec![("r-x", version, "noarch", json!("github"))];
    let mut archives = Vec::new();
    if random.percent(50) {
        depends.push("r-y".to_string());
        report.push(("r-y", "2.0", "noarch", json!(null)));
        archives.push(pkg("r-y", "2.0").origin("built"));
    }
    archives.push(with_depends(pkg("r-x", version).origin("fork"), &depends));
    world.builds(&report, &archives);
}

/// `r-z` of CRAN, whose build gets `r-x`.
fn publish_release(random: &mut Random, world: &World) {
    let mut host = vec![requirement(random, "r-x")];
    if random.percent(50) {
        host.push(requirement(random, "lib-c"));
    }
    let run: &[&str] = if random.percent(50) { &["r-x"] } else { &[] };
    world.builds(
        &[("r-z", "1.0", "noarch", json!("cran"))],
        &[pkg("r-z", "1.0").depends(run)],
    );
    world.set_report("r-z", "requirements", json!({ "host": host, "run": run }));
}

fn publish_new_release(random: &mut Random, world: &World, channels: &[&str], packages: &[Pkg]) {
    for name in LIBS {
        if random.percent(50) {
            for channel in channels {
                world.publish(channel, &pkg(name, "4.0"));
            }
        }
    }
    let is_default = random.percent(50);
    let mut some = |start: Vec<Pkg>, percent: usize| {
        let mut base = start;
        for name in LIBS.into_iter().chain(["r-x"]) {
            // They need nothing, thus each set of them is a base.
            let versions = packages.iter().filter(|of| of.name == name);
            let versions: Vec<&Pkg> = versions.filter(|of| of.depends.is_empty()).collect();
            if !versions.is_empty() && random.percent(percent) {
                // An install takes the newest version most of the time.
                let newest = versions[versions.len() - 1];
                let other = *random.pick(&versions);
                base.push(if random.percent(60) { newest } else { other }.clone());
            }
        }
        base
    };
    // One environment of the base often has a package that the other one does not have.
    let (of_default, of_tools) = if is_default { (80, 15) } else { (15, 80) };
    let default = some(vec![pkg("r-base", R_BASE)], of_default);
    let mut tools = some(Vec::new(), of_tools);
    tools.retain(|of| !of.name.starts_with("r-"));
    world.set_base(&default, &tools);
}

/// `false` when `plan` refuses an install, or when the case has no such installs.
fn is_compared(seed: u64) -> bool {
    let mut random = Random(seed);
    let mut packages = channel(&mut random);
    let base = base(&mut random, &mut packages);
    let world = World::new(&base, &packages);
    let is_named = random.percent(20);
    let has_tools = !is_named && random.percent(50);
    let channels = if has_tools {
        &["forge", "tools"][..]
    } else {
        &["forge"]
    };
    for channel in &channels[1..] {
        for package in &packages {
            world.publish(channel, package);
        }
    }
    let section = |random: &mut Random, name: &str| {
        if has_tools && !name.starts_with("r-") && random.percent(60) {
            "tool"
        } else {
            "conda"
        }
    };

    let (mut old, mut removals, mut new) = (Vec::new(), Vec::new(), Vec::new());
    let mut places = Vec::new();
    for name in LIBS {
        if random.percent(40) {
            let section = section(&mut random, name);
            old.extend([format!("--{section}"), requirement(&mut random, name)]);
            places.push(format!("{section}:{name}"));
        }
    }
    if !is_named && random.percent(60) {
        publish_fork(&mut random, &world);
        old.extend(["--github".to_string(), "me/x@c1".to_string()]);
        places.push("conda:r-x".to_string());
    }
    for place in places {
        if random.percent(50) {
            removals.extend(["--remove".to_string(), place]);
        }
    }
    for name in LIBS.into_iter().chain(["r-x", "r-y"]) {
        if random.percent(25) {
            let section = section(&mut random, name);
            new.extend([format!("--{section}"), requirement(&mut random, name)]);
        }
    }
    let has_release = !is_named && random.percent(50);
    if has_release {
        new.extend(["--cran".to_string(), "z".to_string()]);
    }
    if removals.is_empty() || new.is_empty() {
        return false;
    }

    let environment = is_named.then_some(["--env", "legacy"]);
    let arguments = |requests: &[&[String]]| -> Vec<String> {
        let environment = environment.iter().flatten().map(ToString::to_string);
        requests.concat().into_iter().chain(environment).collect()
    };
    let run = |id: &str, requests: &[&[String]]| {
        let requests = arguments(requests);
        println!("case {seed}, {id}: {}", requests.join(" "));
        let requests: Vec<&str> = requests.iter().map(String::as_str).collect();
        as_two_installs(&world, id, &requests).is_ok()
    };
    if !run("one", &[&old]) {
        return false;
    }
    if seed >= NEW_RELEASE {
        publish_new_release(&mut random, &world, channels, &packages);
    }
    if has_release {
        publish_release(&mut random, &world);
    }
    run("two", &[&removals, &new])
}

#[test]
fn random_removals_with_new_requests_are_as_two_installs() {
    let releases = OF_ANOTHER_ENVIRONMENT.into_iter().chain(OTHER_RELEASES);
    let releases = releases.map(|of| NEW_RELEASE + of).collect();
    let cases = [
        GIVEN_BY_THE_BASE.to_vec(),
        ONE_SOLVE.to_vec(),
        OTHERS.to_vec(),
        releases,
    ];
    run_cases("REMOVAL_CASES", cases.concat(), is_compared);
}

/// `is_compared` gives `false` for a case that proves nothing. `variable` selects other cases.
pub(super) fn run_cases(variable: &str, cases: Vec<u64>, is_compared: impl Fn(u64) -> bool + Sync) {
    let range = std::env::var(variable).ok();
    let cases = range.as_ref().map_or(cases, |range| {
        let (first, last) = range.split_once("..").expect("<first>..<last>");
        (first.parse().expect("first case")..last.parse().expect("last case")).collect()
    });
    let next = AtomicUsize::new(0);
    let (skipped, failed) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
    let threads = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(&seed) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match catch_unwind(AssertUnwindSafe(|| is_compared(seed))) {
                        Ok(true) => {}
                        Ok(false) => skipped.lock().expect("skipped").push(seed),
                        Err(_) => failed.lock().expect("failed").push(seed),
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().expect("failed");
    let skipped = skipped.into_inner().expect("skipped");
    println!("{} cases, skipped: {skipped:?}", cases.len());
    assert!(failed.is_empty(), "run each one alone: {failed:?}");
    // A case that compares nothing looks like a success.
    assert!(range.is_some() || skipped.is_empty());
}
