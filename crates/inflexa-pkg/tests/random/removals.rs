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

/// Cases that differ when the new requests start from a package whose archive the base has for
/// another environment.
const ARCHIVES_OF_THE_BASE: [u64; 12] = [3, 5, 19, 22, 32, 66, 72, 92, 112, 124, 135, 136];
/// Cases that differ when one solve has the removals and the new requests.
const ONE_SOLVE: [u64; 11] = [6, 14, 46, 61, 70, 97, 98, 104, 106, 131, 133];
const OTHERS: [u64; 14] = [0, 10, 13, 15, 24, 27, 29, 37, 40, 62, 67, 87, 101, 121];
const VERSIONS: [&str; 3] = ["1.0", "2.0", "3.0"];
/// A package needs only packages before it. `World` has `base-tool` 1.0 in `tools` of the base.
const LIBS: [&str; 5] = ["base-tool", "lib-a", "lib-b", "lib-c", "lib-d"];

fn requirement(random: &mut Random, name: &str) -> String {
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

fn channel(random: &mut Random) -> Vec<Pkg> {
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
fn base(random: &mut Random, channel: &mut [Pkg]) -> Vec<Pkg> {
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
fn publish_fork(random: &mut Random, world: &World) {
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

/// `false` when `plan` refuses an install, or when the case has no such installs.
fn is_compared(seed: u64) -> bool {
    let mut random = Random(seed);
    let mut packages = channel(&mut random);
    let base = base(&mut random, &mut packages);
    let world = World::new(&base, &packages);
    let is_named = random.percent(20);
    let has_tools = !is_named && random.percent(50);
    if has_tools {
        for package in &packages {
            world.publish("tools", package);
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
    if has_release {
        publish_release(&mut random, &world);
    }
    run("two", &[&removals, &new])
}

#[test]
fn random_removals_with_new_requests_are_as_two_installs() {
    let range = std::env::var("REMOVAL_CASES").ok();
    let cases: Vec<u64> = range.as_ref().map_or_else(
        || [&ARCHIVES_OF_THE_BASE[..], &ONE_SOLVE, &OTHERS].concat(),
        |range| {
            let (first, last) = range.split_once("..").expect("<first>..<last>");
            (first.parse().expect("first case")..last.parse().expect("last case")).collect()
        },
    );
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
