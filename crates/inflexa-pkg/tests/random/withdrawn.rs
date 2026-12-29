//! Random installs after the channel withdraws archives that the base or the project has. Each one must
//! give the same files as the install from the channel that still lists them.
//!
//! A case has one seed. `WITHDRAWN_CASES=<first>..<last>` runs other cases than the ones of CI.

use serde_json::Value;

use super::super::{Files, JsonRun, assert_same_files, hide_behind_first, installed, undone};
use super::removals::{LIBS, VERSIONS, base, channel, publish_fork, requirement, run_cases};
use super::{Pkg, Random, World, pkg};

/// Without the version of the base (52 to 223), a package stays in the version of a request. In the
/// next ones, only a withdrawn archive needs a package of the channel. In the last one, the version of
/// the base is in the second channel, and the first one hides it.
const SEEDS: [u64; 10] = [
    52,
    115,
    139,
    154,
    198,
    223,
    4398,
    6408,
    6823,
    TWO_CHANNELS + 136,
];

/// From this seed on, `first` has some of the packages, and it hides those of `forge`.
const TWO_CHANNELS: u64 = 1 << 32;

/// The record of an archive comes from the channel or from the lock of the base. The one of the base
/// in these tests has no `channel`, `license`, and `size`.
fn archives(mut files: Files) -> Files {
    let is_same = |line: &&str| {
        let fields = ["  channel: ", "  license: ", "  size: "];
        !fields.iter().any(|field| line.starts_with(field))
    };
    for (_, text) in files
        .iter_mut()
        .filter(|(path, _)| path.ends_with("project.lock"))
    {
        *text = text.lines().filter(is_same).collect::<Vec<_>>().join("\n");
    }
    files
}

fn chain(run: &JsonRun) -> &Value {
    &run.doc["conflict"]["chain"]
}

fn has(world: &World, package: &Pkg) -> bool {
    let archives = format!("project/gen-1/custom-pkgs/default/{}", package.file_name());
    world.path(&archives).exists()
}

/// `false` when the channel withdraws nothing, or when `plan` refuses the first install.
fn is_compared(seed: u64) -> bool {
    let mut random = Random(seed);
    let mut packages = channel(&mut random);
    let base = base(&mut random, &mut packages);
    let world = World::new(&base, &packages);
    if seed >= TWO_CHANNELS {
        hide_behind_first(&world, "forge");
        for name in LIBS {
            if random.percent(40) {
                let version = *random.pick(&VERSIONS);
                println!("case {seed}: `first` has {name} {version}");
                world.publish("first", &pkg(name, version).origin("first"));
            }
        }
    }

    let (mut old, mut places) = (Vec::new(), Vec::new());
    for name in LIBS {
        if random.percent(50) {
            old.extend(["--conda".to_string(), requirement(&mut random, name)]);
            places.push(format!("conda:{name}"));
        }
    }
    let has_fork = random.percent(30);
    if has_fork {
        publish_fork(&mut random, &world);
        old.extend(["--github".to_string(), "me/x@c1".to_string()]);
        places.push("conda:r-x".to_string());
    }
    let (mut removals, mut new) = (Vec::new(), Vec::new());
    for place in places {
        if random.percent(50) {
            removals.extend(["--remove".to_string(), place]);
        }
    }
    for name in LIBS.into_iter().chain(["r-x", "r-y"]) {
        if random.percent(25) {
            new.extend(["--conda".to_string(), requirement(&mut random, name)]);
        }
    }
    let run = |id: &str, requests: &[String]| {
        println!("case {seed}, {id}: {}", requests.join(" "));
        let requests: Vec<&str> = requests.iter().map(String::as_str).collect();
        installed(&world, id, &requests).map(|(_, [_, files])| files)
    };
    if old.is_empty() || (removals.is_empty() && new.is_empty()) || run("one", &old).is_err() {
        return false;
    }

    // After the removals, the project does not have an archive that only a removed request needs.
    let is_one_step = removals.is_empty() || new.is_empty();
    let is_of_base = |of: &Pkg| base.iter().any(|base| base.file_name() == of.file_name());
    let withdrawn: Vec<&Pkg> = packages
        .iter()
        .filter(|of| {
            is_of_base(of) || (is_one_step && LIBS.contains(&of.name.as_str()) && has(&world, of))
        })
        .filter(|_| random.percent(70))
        .collect();
    if withdrawn.is_empty() {
        return false;
    }
    let requests = [removals, new].concat();
    let listed = undone(&world, || run("listed", &requests));
    for package in &withdrawn {
        println!("case {seed}: {} leaves the channel", package.file_name());
        world.withdraw("forge", package);
    }
    match (listed, run("withdrawn", &requests)) {
        (Ok(listed), Ok(withdrawn)) => assert_same_files(&archives(listed), &archives(withdrawn)),
        (Err(listed), Err(withdrawn)) => {
            assert_eq!(listed.code, withdrawn.code);
            assert_eq!(chain(&listed), chain(&withdrawn));
        }
        (Err(run), Ok(_)) => panic!("only the withdrawn one passes: {}", run.stderr),
        (Ok(_), Err(run)) => panic!("only the listed one passes: {}", run.stderr),
    }
    true
}

#[test]
fn random_installs_after_a_withdrawal_are_as_before_it() {
    run_cases("WITHDRAWN_CASES", SEEDS.to_vec(), is_compared);
}
