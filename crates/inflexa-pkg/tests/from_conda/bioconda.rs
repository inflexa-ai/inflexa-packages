//! The one package of a `--pypi` request that also the channels of `default` cannot give.

use super::*;

/// The row `python-edlib edlib` is in the list of names.
const PROJECT: &str = "edlib";
const OF_BIOCONDA: &str = "python-edlib";

/// `world`, with a channel `bioconda` for `tools` that has the packages of `bioconda`.
fn world_with(index: &Index, base: &[Pkg], forge: &[Pkg], bioconda: &[Pkg]) -> World {
    let world = world(index, base, forge);
    for subdir in ["noarch", PLATFORM] {
        world.write_index("bioconda", subdir, serde_json::Map::new());
    }
    for package in bioconda {
        world.publish("bioconda", package);
    }
    configure(&world, index, &world.url("bioconda"));
    world
}

fn configure(world: &World, index: &Index, bioconda: &str) {
    let text = format!(
        "[default]\nconda_channels = [\"{}\"]\npypi_indexes = [\"http://{}/simple\"]\n[tools]\nconda_channels = [\"{}\", \"{bioconda}\"]\n",
        world.url("forge"),
        index.address,
        world.url("tools"),
    );
    write_file(&world.path("channels.toml"), text);
}

/// The channel of bioconda has no package any more.
fn empty_bioconda(world: &World) {
    for subdir in ["noarch", PLATFORM] {
        world.write_index("bioconda", subdir, serde_json::Map::new());
    }
}

/// The project `edlib` under its name in bioconda.
fn renamed(version: &str) -> Pkg {
    let mut package = same(PROJECT, version);
    package.name = OF_BIOCONDA.to_string();
    package
}

/// The next build of `package`, for Python 3.11.
fn of_python_3_11(package: Pkg) -> Pkg {
    let mut package = package.build("1").depends(&["python 3.11.*"]);
    for (path, _) in &mut package.files {
        *path = path.replace("python3.12", "python3.11");
    }
    package
}

/// Whether an environment of a generation has the archive `file`.
fn has(world: &World, generation: &str, environment: &str, file: &str) -> bool {
    let archives = locked_archives(&world.path("project").join(generation));
    archives[environment].iter().any(|of| of.ends_with(file))
}

#[test]
fn scenario_only_bioconda_has_the_package() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let of_bioconda = [same("demo", "0.9"), same("demo", "1.0")];
    let world = world_with(&index, &[], &[], &of_bioconda);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    let text = world.text("project/.install-one/plan.json");
    let of_lock: Value = serde_json::from_str(&text).expect("parse plan.json");
    let offered = of_lock["offered"].as_array().expect("offered");
    assert_eq!(offered.len(), 1, "{offered:?}");
    let channel = world.url("bioconda");
    let taken = &plan.doc["from_conda"][0];
    let of_plan = text_of(taken, "channel");
    assert_eq!(of_plan.trim_end_matches('/'), channel, "{taken}");
    passed(world.build("one"));
    // `lock` takes the archive of `plan`, and it does not ask bioconda.
    empty_bioconda(&world);
    passed(world.lock("one"));
    passed(world.check("one"));
    let active = passed(world.activate("one"));
    assert_eq!(active.doc["from_conda"], plan.doc["from_conda"]);
    for run in [&plan, &active] {
        let line = format!("has `demo` 1.0 of {of_plan};");
        assert!(run.stderr.contains(&line), "{}", run.stderr);
    }
    let project = world.project_file("gen-1");
    assert_eq!(project["dependencies"]["demo"].as_str(), Some("*"));
    assert_eq!(project["from-pypi"]["demo"].as_str(), Some("demo"));
}

#[test]
fn scenario_the_package_has_another_name_in_bioconda() {
    let index = Index::new();
    index.sources(PROJECT, &["1.3"], REPOSITORY);
    // The library of the same name is no Python package.
    let library = pkg(PROJECT, "1.3");
    let world = world_with(&index, &[], &[], &[library, renamed("1.3")]);
    world.install("one", &["--pypi", "edlib>=1.2"]);
    let project = world.project_file("gen-1");
    assert_eq!(project["dependencies"][OF_BIOCONDA].as_str(), Some(">=1.2"));
    assert_eq!(
        project["from-pypi"][OF_BIOCONDA].as_str(),
        Some("edlib>=1.2")
    );
    assert!(requests_in(&world, "gen-1", &["pypi-dependencies"]).is_empty());
}

/// The package cannot take the package of the other name from bioconda as its dependency.
#[test]
fn only_the_first_name_with_a_candidate_comes_from_bioconda() {
    let index = Index::new();
    index.sources(PROJECT, &["1.3"], REPOSITORY);
    let own = same(PROJECT, "1.3").depends(&["python", OF_BIOCONDA]);
    let world = world_with(&index, &[], &[], &[own, renamed("1.3")]);
    let conflict = refuses(&world, &["--pypi", PROJECT], PROJECT);
    says(&conflict, "bioconda");
    says(&conflict, OF_BIOCONDA);
}

#[test]
fn scenario_another_name_with_only_an_address_in_common() {
    let index = Index::new();
    index.sources(PROJECT, &["1.3"], REPOSITORY);
    let of_fork = || python_package(PROJECT, "1.3", &source("fork", "1.3"), REPOSITORY);
    let mut fork = of_fork();
    fork.name = OF_BIOCONDA.to_string();
    let world = world_with(&index, &[], &[], &[fork]);
    let conflict = refuses(&world, &["--pypi", PROJECT], PROJECT);
    says(&conflict, "nothing proves that the two are one project");
    // With the name of the project, the address is a proof.
    let world = world_with(&index, &[], &[], &[of_fork()]);
    passed(world.plan("one", &["--pypi", PROJECT]));
}

#[test]
fn scenario_conda_forge_has_the_package() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let of_bioconda = [same("demo", "2.0")];
    let world = world_with(&index, &[], &[same("demo", "1.0")], &of_bioconda);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "1.0");
    // No second try for a package that a rule stops.
    let other = python_package("demo", "1.0", &source("other", "1.0"), "https://two.test");
    let world = world_with(&index, &[], &[other], &of_bioconda);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "nothing proves that the two are one project");
}

#[test]
fn scenario_the_package_of_conda_forge_does_not_solve() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let old = same("demo", "2.0").depends(&["python <3.8"]);
    let world = world_with(&index, &[], &[old], &[same("demo", "1.0")]);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "1.0");
}

#[test]
fn scenario_another_request_excludes_the_package_of_conda_forge() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "lib", &["1.0", "2.0"], &[]);
    let of_forge = same("demo", "1.0").depends(&["python", "lib <2"]);
    let lib = pkg("lib", "1.0").depends(&["python"]).pypi_name("lib");
    let world = world_with(&index, &[], &[of_forge, lib], &[same("demo", "1.0")]);
    let conflict = refuses(&world, &["--pypi", "demo", "--pypi", "lib>=2"], "demo");
    says(&conflict, "`lib >=2`");
}

/// The package of the person gives another version than the new request permits.
#[test]
fn scenario_a_person_has_a_request_for_the_other_name() {
    let index = Index::new();
    index.sources(PROJECT, &["1.0", "2.0"], REPOSITORY);
    let world = world_with(&index, &[], &[renamed("1.0")], &[renamed("2.0")]);
    world.install("one", &["--conda", "python-edlib ==1.0"]);
    let conflict = refuses(&world, &["--pypi", "edlib>=2"], PROJECT);
    let reason = text_of(&conflict, "reason");
    assert!(
        reason.contains("`[dependencies]` has a request for `python-edlib`"),
        "{reason}"
    );
}

#[test]
fn scenario_a_dependency_that_only_bioconda_has() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let demo = same("demo", "1.0").depends(&["python", "helper >=1", "lib"]);
    let bioconda = [demo, pkg("helper", "1.0"), pkg("lib", "2.0")];
    let world = world_with(&index, &[], &[pkg("lib", "1.0")], &bioconda);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "bioconda");
    says(&conflict, "helper >=1, for which no candidates were found");
}

#[test]
fn scenario_a_dependency_that_the_two_channels_have() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let demo = same("demo", "1.0").depends(&["python", "lib"]);
    let bioconda = [demo, pkg("lib", "2.0")];
    let world = world_with(&index, &[], &[pkg("lib", "1.0")], &bioconda);
    world.install("one", &["--pypi", "demo"]);
    assert!(has(&world, "gen-1", "default", "lib-1.0-0.conda"));
}

#[test]
fn scenario_a_package_that_needs_r() {
    for of_r in ["r-base", "bioconductor-x", "r-x >=1", " r-base"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let demo = same("demo", "1.0").depends(&["python", of_r]);
        let forge = ["r-base", "bioconductor-x", "r-x"].map(|name| pkg(name, "4.6"));
        let world = world_with(&index, &[], &forge, &[demo]);
        let why = "bioconda has no `demo` for Python that needs no R";
        says(&refuses(&world, &["--pypi", "demo"], "demo"), why);
    }
}

/// An R package can have the name of a project of PyPI.
#[test]
fn an_r_package_is_no_candidate() {
    let index = Index::new();
    index.sources("r-demo", &["1.0"], REPOSITORY);
    let world = world_with(&index, &[], &[], &[same("r-demo", "1.0")]);
    refuses(&world, &["--pypi", "r-demo"], "r-demo");
}

#[test]
fn scenario_a_later_install_without_bioconda() {
    for (environment, name) in [(&[][..], "default"), (&["--env", "x"], "x")] {
        let index = Index::new();
        index.sources(PROJECT, &["1.3"], REPOSITORY);
        let world = world_with(&index, &[], &[pkg("tiny", "1.0")], &[renamed("1.3")]);
        world.install("one", &[environment, &["--pypi", PROJECT]].concat());
        empty_bioconda(&world);
        world.install("two", &[environment, &["--conda", "tiny"]].concat());
        assert!(has(&world, "gen-2", name, "python-edlib-1.3-0.conda"));
    }
}

/// The base of a new release has another Python, and bioconda has the package for the two.
#[test]
fn scenario_a_base_with_another_python() {
    for (environment, name) in [(&[][..], "default"), (&["--env", "x"], "x")] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let old = same("demo", "1.0").depends(&["python 3.12.*"]);
        let new = of_python_3_11(same("demo", "1.0"));
        let forge = [pkg("tiny", "1.0"), pkg("other", "1.0")];
        let world = world_with(&index, &[], &forge, &[old, new]);
        world.install("one", &[environment, &["--pypi", "demo"]].concat());
        assert!(has(&world, "gen-1", name, "demo-1.0-0.conda"));
        world.install("two", &[environment, &["--conda", "other"]].concat());
        world.withdraw("forge", &python());
        world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
        let change = [environment, &["--conda", "tiny", "--remove", "other"]].concat();
        world.install("three", &change);
        assert!(has(&world, "gen-3", name, "demo-1.0-1.conda"));
        world.install("four", &[environment, &["--conda", "other"]].concat());
        assert!(has(&world, "gen-4", name, "demo-1.0-1.conda"));
    }
}

#[test]
fn scenario_a_base_with_another_python_a_removal_and_a_wheel_that_needs_the_package() {
    // The conflict of the two requests has the first name.
    for wheel in ["a-user", "user"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        publish_wheels(&index.routes, wheel, &["1.0"], &["demo"]);
        let old = same("demo", "1.0").depends(&["python 3.12.*"]);
        let new = of_python_3_11(same("demo", "1.0"));
        let another = python_package("demo", "1.0", &source("other", "1.0"), "https://two.test");
        let forge = [pkg("tiny", "1.0"), pkg("other", "1.0")];
        let world_after = |new: Pkg| {
            let world = world_with(&index, &[], &forge, &[old.clone(), new]);
            world.install("one", &["--pypi", "demo", "--conda", "other"]);
            world.install("two", &["--pypi", wheel]);
            world.withdraw("forge", &python());
            world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
            world
        };
        for requests in [
            &["--remove", "other"][..],
            &["--remove", "other", "--conda", "tiny"],
            &["--remove", "other", "--pypi", "demo"],
            &["--conda", "tiny"],
        ] {
            let world = world_after(new.clone());
            let plan = passed(world.plan("names", requests));
            assert_eq!(plan.doc["from_conda"][0]["name"], "demo", "{}", plan.doc);
            world.install("three", requests);
            assert!(has(&world, "gen-3", "default", "demo-1.0-1.conda"));
            let lock = world.text("project/gen-3/project.lock");
            assert!(
                lock.contains(&format!("{}-1.0", wheel.replace('-', "_"))),
                "{lock}"
            );
            assert_eq!(lock.contains("/other-1.0"), requests[0] != "--remove");
        }
        let world = world_after(of_python_3_11(another));
        for requests in [&["--remove", "other"], &["--conda", "tiny"]] {
            let run = world.plan("no", requests);
            assert_eq!(run.code, 3, "{}", run.doc);
            let why = "nothing proves that the two are one project";
            assert!(run.stderr.contains(why), "{}", run.stderr);
        }
    }
}

/// The solve of the removals has the new build of bioconda for the PyPI request that `--conda` replaces.
#[test]
fn scenario_a_conda_request_beside_a_removal_and_a_base_with_another_python() {
    for (environment, name) in [(&[][..], "default"), (&["--env", "x"], "x")] {
        let index = Index::new();
        index.sources("demo", &["1.0", "2.0"], REPOSITORY);
        let old = same("demo", "1.0").depends(&["python 3.12.*"]);
        let new = of_python_3_11(same("demo", "1.0"));
        let forge = [pkg("other", "1.0")];
        let world = world_with(&index, &[], &forge, &[old, new]);
        let change = |requests: &[&'static str]| [environment, requests].concat();
        world.install("one", &change(&["--pypi", "demo", "--conda", "other"]));
        let kept = passed(world.plan("kept", &change(&["--remove", "other", "--conda", "demo"])));
        assert_eq!(kept.doc["from_conda"], json!([]), "{}", kept.doc);
        world.withdraw("forge", &python());
        world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
        for requests in [
            &["--conda", "demo"][..],
            &["--remove", "other", "--conda", "demo"],
        ] {
            let run = world.plan("no", &change(requests));
            assert_eq!(run.code, 3, "{requests:?}: {}", run.doc);
        }
        let again = change(&["--remove", "other", "--pypi", "demo"]);
        let again = passed(world.plan("again", &again));
        assert_eq!(again.doc["from_conda"][0]["name"], "demo", "{}", again.doc);
        world.publish("forge", &of_python_3_11(same("demo", "2.0")));
        world.install(
            "two",
            &change(&["--remove", "other", "--conda", "demo ==2.0"]),
        );
        assert!(has(&world, "gen-2", name, "demo-2.0-1.conda"));
    }
}

/// The wheel of `--pypi` needs a package that PyPI does not have, and that the same install or an earlier one
/// requests.
#[test]
fn a_new_wheel_needs_the_package() {
    for wheel in ["a-user", "user"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        publish_wheels(&index.routes, "part", &["1.0"], &["demo"]);
        publish_wheels(&index.routes, wheel, &["1.0"], &["part"]);
        let old = same("demo", "1.0").depends(&["python 3.12.*"]);
        let new = of_python_3_11(same("demo", "1.0"));
        let world = world_with(&index, &[], &[], &[old, new]);
        let all = ["--pypi", "demo", "--pypi", wheel, "--pypi", "part"];
        let plan = passed(world.plan("all", &all));
        let taken = plan.doc["from_conda"].as_array().expect("from_conda");
        assert_eq!(taken.len(), 1, "{taken:?}");
        world.install("one", &["--pypi", "demo"]);
        world.withdraw("forge", &python());
        world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
        world.install("two", &["--pypi", wheel]);
        assert!(has(&world, "gen-2", "default", "demo-1.0-1.conda"));
    }
}

/// The wheel needs `part`, which only the conda package of `demo` brings.
#[test]
fn an_earlier_wheel_needs_a_dependency_of_the_package() {
    for wheel in ["a-user", "user"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        index.sources("part", &["1.0"], REPOSITORY);
        publish_wheels(&index.routes, wheel, &["1.0"], &["part"]);
        let old = same("demo", "1.0").depends(&["python 3.12.*", "part"]);
        let mut new = of_python_3_11(same("demo", "1.0"));
        new = new.depends(&["python 3.11.*", "part"]);
        let forge = [same("part", "1.0"), pkg("tiny", "1.0"), pkg("other", "1.0")];
        let world = world_with(&index, &[], &forge, &[old, new]);
        world.install("one", &["--pypi", "demo", "--conda", "other"]);
        world.install("two", &["--pypi", wheel]);
        world.withdraw("forge", &python());
        world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
        passed(world.plan("add", &["--conda", "tiny"]));
        passed(world.plan("remove", &["--remove", "other"]));
        passed(world.plan("again", &["--pypi", "demo"]));
    }
}

/// `demo` has a wheel, and the conda request for `lib` excludes it. Thus conda is not asked.
#[test]
fn a_package_that_pypi_has_is_not_the_missing_one() {
    let index = Index::new();
    publish_wheels(&index.routes, "lib", &["1.0"], &[]);
    publish_wheels(&index.routes, "demo", &["1.0"], &["lib<2"]);
    publish_wheels(&index.routes, "a-user", &["1.0"], &["demo"]);
    let world = world_with(&index, &[], &[same("lib", "2.0")], &[same("demo", "1.0")]);
    world.install("one", &["--conda", "lib ==2.0"]);
    let run = world.plan("two", &["--pypi", "demo", "--pypi", "a-user"]);
    assert_eq!(run.code, 3, "{}", run.doc);
    let chain = &run.doc["conflict"]["chain"];
    assert_eq!(chain[0]["name"], "a-user", "{}", run.doc);
}

/// `a-user` has no wheel itself, thus the conflict stays its own one.
#[test]
fn a_package_that_conda_does_not_have_stays_the_conflict() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    index.sources("a-user", &["1.0"], REPOSITORY);
    let world = world_with(&index, &[], &[], &[same("demo", "1.0")]);
    let requests = ["--pypi", "demo", "--pypi", "a-user"];
    says(&refuses(&world, &requests, "a-user"), "a-user");
}

/// The solve of the removals has the package under another name than the project.
#[test]
fn a_removal_gives_no_new_archive_with_another_name() {
    let index = Index::new();
    index.sources(PROJECT, &["1.3"], REPOSITORY);
    let old = same(PROJECT, "1.3").depends(&["python 3.12.*"]);
    let mut of_fork = python_package(PROJECT, "1.3", &source("fork", "1.3"), REPOSITORY);
    of_fork.name = OF_BIOCONDA.to_string();
    let needs = pkg("needs", "1.0").depends(&[OF_BIOCONDA]);
    let forge = [old, pkg("other", "1.0"), needs];
    let world = world_with(&index, &[], &forge, &[of_python_3_11(of_fork)]);
    world.install("one", &["--pypi", PROJECT, "--conda", "other"]);
    world.withdraw("forge", &python());
    world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
    let of_conda = ["--remove", "other", "--conda", OF_BIOCONDA];
    let with_pypi = [&of_conda[..], &["--pypi", PROJECT]].concat();
    let needs = ["--remove", "other", "--conda", "needs"];
    for requests in [&of_conda[2..], &of_conda, &with_pypi, &needs[2..], &needs] {
        let run = world.plan("no", requests);
        assert_eq!(run.code, 3, "{requests:?}: {}", run.doc);
    }
}

/// The solve of the removals has 1.0 for the old request, and `lock` must not prefer it.
#[test]
fn a_removal_does_not_hold_a_new_pypi_request_back() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let old = same("demo", "1.0").depends(&["python 3.12.*"]);
    let new = ["1.0", "2.0"].map(|version| of_python_3_11(same("demo", version)));
    let of_bioconda = [&[old][..], &new].concat();
    let world = world_with(&index, &[], &[pkg("other", "1.0")], &of_bioconda);
    world.install("one", &["--pypi", "demo<2", "--conda", "other"]);
    world.withdraw("forge", &python());
    world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
    world.install("two", &["--remove", "other", "--pypi", "demo"]);
    assert!(has(&world, "gen-2", "default", "demo-2.0-1.conda"));
}

/// `mover` needs the new build, and it drops the wheel `strict` of the base.
#[test]
fn an_earlier_package_asks_again_beside_a_wheel_with_a_drop() {
    // The conflict of the two requests has the first name.
    for mover in ["a-mover", "mover"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        publish_wheels(&index.routes, "strict", &["1.0"], &["part<2"]);
        publish_wheels(&index.routes, "part", &["1.0", "2.0"], &[]);
        publish_wheels(&index.routes, mover, &["1.0"], &["demo", "part>=2"]);
        let old = same("demo", "1.0").depends(&["python 3.12.*"]);
        let new = of_python_3_11(same("demo", "1.0"));
        let world = world_with(&index, &[], &[pkg("tiny", "1.0")], &[old, new]);
        let add_wheels = || {
            world.add_base_wheel(&index.address, "strict", &["part<2"]);
            world.add_base_wheel(&index.address, "part", &[]);
        };
        add_wheels();
        world.install("one", &["--pypi", "demo"]);
        world.install("two", &["--pypi", mover]);
        world.withdraw("forge", &python());
        world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
        add_wheels();
        passed(world.plan("again", &["--pypi", "demo"]));
        passed(world.plan("three", &["--conda", "tiny"]));
        passed(world.build("three"));
        assert_eq!(dropped(&passed(world.lock("three"))), ["strict"]);
    }
}

/// Each source gives the same project again, with a new proof.
#[test]
fn an_earlier_package_with_no_solution_has_its_pypi_request_again() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let old = same("demo", "1.0").depends(&["python 3.12.*"]);
    let new = of_python_3_11(same("demo", "1.0"));
    let other = python_package("demo", "1.0", &source("other", "1.0"), "https://two.test");
    let other = of_python_3_11(other);
    let world_after = |forge: &[Pkg], bioconda: &[Pkg]| {
        let world = world_with(
            &index,
            &[],
            &[&[pkg("tiny", "1.0")], forge].concat(),
            bioconda,
        );
        world.install("one", &["--pypi", "demo"]);
        world.withdraw("forge", &python());
        world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
        world
    };
    let world = world_after(std::slice::from_ref(&old), &[new]);
    let plan = passed(world.plan("two", &["--conda", "tiny"]));
    let taken = &plan.doc["from_conda"][0];
    assert!(text_of(taken, "channel").contains("bioconda"), "{taken}");
    for world in [
        world_after(&[], &[old.clone(), other.clone()]),
        world_after(std::slice::from_ref(&old), &[other]),
    ] {
        let conflict = refuses(&world, &["--conda", "tiny"], "demo");
        says(&conflict, "nothing proves that the two are one project");
    }
    let world = world_after(&[], &[old]);
    says(&refuses(&world, &["--conda", "tiny"], "demo"), "bioconda");
}

/// With the new base, the request of a person drops `core`, and `demo` needs its new build.
#[test]
fn an_earlier_package_asks_again_beside_a_drop_of_the_new_base() {
    // The conflict of the two requests has the first name.
    for wheel in ["a-user", "user"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let old = same("demo", "1.0").depends(&["python 3.12.*"]);
        let new = of_python_3_11(same("demo", "1.0"));
        let forge = [
            pkg("lib", "1.0"),
            pkg("old", "1.0").depends(&["lib <2"]),
            pkg("tiny", "1.0"),
        ];
        let world = world_with(&index, &[], &forge, &[old, new]);
        world.install("one", &["--conda", "old"]);
        world.install("two", &["--pypi", "demo"]);
        // The wheel has no solution without `demo`.
        publish_wheels(&index.routes, wheel, &["1.0"], &["demo"]);
        world.install("wheel", &["--pypi", wheel]);
        world.withdraw("forge", &python());
        let core = pkg("core", "1.0").depends(&["lib >=2"]);
        world.set_base(&[python_3_11(), pkg("lib", "2.0"), core], &[]);
        passed(world.plan("again", &["--pypi", "demo"]));
        passed(world.plan("three", &["--conda", "tiny"]));
        passed(world.build("three"));
        assert_eq!(dropped(&passed(world.lock("three"))), ["core"]);
        passed(world.check("three"));
        passed(world.activate("three"));
        assert!(has(&world, "gen-4", "default", "demo-1.0-1.conda"));
        let lock = world.text("project/gen-4/project.lock");
        assert!(
            lock.contains(&format!("{}-1.0", wheel.replace('-', "_"))),
            "{lock}"
        );
        world.install("removal", &["--remove", "old"]);
    }
}

#[test]
fn scenario_the_same_request_again_with_another_name() {
    for environment in [&[][..], &["--env", "x"]] {
        let index = Index::new();
        index.sources(PROJECT, &["1.3"], REPOSITORY);
        let world = world_with(&index, &[], &[], &[renamed("1.3"), renamed("2.0")]);
        world.install("one", &[environment, &["--pypi", "edlib<2"]].concat());
        // The index has no source archive of this version yet, thus nothing proves it.
        index.sources(PROJECT, &["1.3", "2.0"], REPOSITORY);
        let request = [environment, &["--pypi", "edlib>=2"]].concat();
        let plan = passed(world.plan("two", &request));
        let entry = &plan.doc["requests"][0];
        assert_eq!(entry["replaces"], "python-edlib <2", "{entry}");
        assert_eq!(plan.doc["from_conda"][0]["version"], "2.0");
        publish_wheels(&index.routes, PROJECT, &["2.0"], &[]);
        let plan = passed(world.plan("three", &request));
        let entry = &plan.doc["requests"][0];
        assert_eq!(entry["section"], "pypi", "{entry}");
        assert_eq!(entry["replaces"], "python-edlib <2", "{entry}");
        world.install("four", &request);
        let text = world.text("project/gen-2/project.toml");
        assert!(!text.contains(OF_BIOCONDA), "{text}");
    }
}

/// Each command of a person for the conda name also ends the table entry.
#[test]
fn a_command_for_the_conda_name_has_its_usual_effect() {
    let index = Index::new();
    index.sources(PROJECT, &["1.3"], REPOSITORY);
    let world = world_with(&index, &[], &[], &[renamed("1.3")]);
    world.install("one", &["--pypi", PROJECT]);
    world.install("two", &["--conda", OF_BIOCONDA]);
    let project = world.project_file("gen-2");
    assert!(project.get("from-pypi").is_none(), "{project}");
    world.install("three", &["--remove", OF_BIOCONDA]);
    let text = world.text("project/gen-3/project.toml");
    assert!(!text.contains(PROJECT), "{text}");
}

#[test]
fn scenario_the_limit_of_the_person_in_a_later_install() {
    let index = Index::new();
    index.sources(PROJECT, &["1.0", "1.1"], REPOSITORY);
    let tiny = pkg("tiny", "1.0").depends(&["python-edlib <1.1"]);
    // The base cannot have it: only the project has an archive of this version.
    let forge = [tiny, renamed("1.0.post1")];
    let world = world_with(&index, &[], &forge, &[renamed("1.1")]);
    world.install("one", &["--pypi", "edlib>1.0"]);
    let run = world.plan("no", &["--conda", "tiny"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let conflict = &run.doc["conflict"];
    let reason = text_of(conflict, "reason");
    for word in ["`python-edlib` of conda", "`--pypi edlib>1.0`", "1.0.post1"] {
        assert!(reason.contains(word), "{reason}");
    }
    let hint = text_of(conflict, "hint");
    assert!(hint.contains("`--remove conda:python-edlib`"), "{hint}");
}

#[test]
fn scenario_the_package_of_bioconda_needs_a_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let base = [
        pkg("lib", "2.0"),
        pkg("core", "1.0").depends(&["lib >=2"]),
        same("demo", "2.0"),
    ];
    let demo = || same("demo", "1.0").depends(&["python", "lib <2"]);
    let world = world_with(&index, &base, &[pkg("lib", "1.0")], &[demo()]);
    let why = "drops a package of the base, `core`";
    says(&refuses(&world, &["--pypi", "demo<2"], "demo"), why);
    // The hint is there for the same package of conda-forge.
    let world = world_with(&index, &base, &[pkg("lib", "1.0"), demo()], &[]);
    let conflict = refuses(&world, &["--pypi", "demo<2"], "demo");
    says_with_hint(&conflict, why, "demo <2", "[dependencies]");
}

#[test]
fn scenario_a_conda_request() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world_with(&index, &[], &[], &[same("demo", "1.0")]);
    let run = world.plan("no", &["--conda", "demo"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let reason = text_of(&run.doc["conflict"], "reason");
    assert!(
        reason.contains("No candidates were found for demo"),
        "{reason}"
    );
}

#[test]
fn scenario_bioconda_does_not_answer() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world_with(&index, &[], &[], &[]);
    for path in [
        "repodata.json",
        "repodata.json.zst",
        "repodata_shards.msgpack.zst",
    ] {
        for subdir in ["noarch", PLATFORM] {
            index.put(&format!("/bioconda/{subdir}/{path}"), SERVER_ERROR);
        }
    }
    configure(
        &world,
        &index,
        &format!("http://{}/bioconda", index.address),
    );
    let run = world.plan("no", &["--pypi", "demo"]);
    refused(&run, 4);
    assert!(names(&world.path("project")).is_empty());
}

/// The archives of one package that is not the cause do not stay for the search of the cause.
#[test]
fn a_package_of_bioconda_can_exclude_another_request() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    index.sources("one", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "lib", &["1.0", "2.0"], &[]);
    let demo = same("demo", "1.0").depends(&["python", "lib <2"]);
    let lib = pkg("lib", "1.0").depends(&["python"]).pypi_name("lib");
    let world = world_with(&index, &[], &[lib], &[demo, same("one", "1.0")]);
    let requests = ["--pypi", "one", "--pypi", "demo", "--pypi", "lib>=2"];
    says(&refuses(&world, &requests, "demo"), "`lib >=2`");
}

/// Each of the two environments needs the new build of its package.
#[test]
fn scenario_a_base_with_another_python_and_two_environments() {
    for environments in [["default", "x"], ["x", "default"]] {
        let index = Index::new();
        let mut of_bioconda = Vec::new();
        for (name, lib) in [("demo", "lib <2"), ("other", "lib")] {
            index.sources(name, &["1.0"], REPOSITORY);
            of_bioconda.push(same(name, "1.0").depends(&["python 3.12.*"]));
            let mut new = of_python_3_11(same(name, "1.0"));
            new.depends.push(lib.to_string());
            of_bioconda.push(new);
        }
        index.sources("late", &["1.0"], REPOSITORY);
        of_bioconda.push(same("late", "1.0").depends(&["python", "late-lib <2"]));
        let forge = [
            pkg("lib", "1.0"),
            pkg("late-lib", "1.0"),
            pkg("tiny", "1.0"),
        ];
        let world = world_with(&index, &[], &forge, &of_bioconda);
        for (environment, name) in environments.iter().zip(["demo", "other"]) {
            let environment = match *environment {
                "default" => &[][..],
                name => &["--env", name],
            };
            world.install(name, &[environment, &["--pypi", name]].concat());
        }
        world.withdraw("forge", &python());
        let core = pkg("core", "1.0").depends(&["lib >=2"]);
        let late_core = pkg("late-core", "1.0").depends(&["late-lib >=2"]);
        let late_lib = pkg("late-lib", "2.0");
        world.set_base(
            &[python_3_11(), pkg("lib", "2.0"), core, late_lib, late_core],
            &[],
        );
        passed(world.plan("three", &["--conda", "tiny"]));
        passed(world.build("three"));
        assert_eq!(dropped(&passed(world.lock("three"))), ["core"]);
        // The request of a person for a new package still stops at a new drop.
        let conflict = refuses(&world, &["--pypi", "late"], "late");
        says(&conflict, "drops a package of the base, `late-core`");
    }
}

/// The Python of one environment says nothing about the one of the other.
#[test]
fn each_environment_has_its_own_python_when_a_package_asks_again() {
    let index = Index::new();
    let mut of_bioconda = Vec::new();
    for (name, python) in [("demo", "python 3.12.*"), ("other", "python 3.11.*")] {
        index.sources(name, &["1.0"], REPOSITORY);
        for (build, lib) in [("0", "lib 1.0"), ("1", "lib 2.0")] {
            let mut package = same(name, "1.0");
            if name == "other" {
                package = of_python_3_11(package);
            }
            of_bioconda.push(package.build(build).depends(&[python, lib]));
        }
    }
    let lib = pkg("lib", "1.0");
    let forge = [python_3_11(), pkg("tiny", "1.0")];
    let world = world_with(&index, std::slice::from_ref(&lib), &forge, &of_bioconda);
    world.install("one", &["--pypi", "demo"]);
    world.install("two", &["--env", "x", "--conda", "python 3.11.*"]);
    world.install("three", &["--env", "x", "--pypi", "other"]);
    world.withdraw("forge", &lib);
    world.set_base(&[python(), pkg("lib", "2.0")], &[]);
    world.install("four", &["--conda", "tiny"]);
    assert!(has(&world, "gen-4", "default", "demo-1.0-1.conda"));
    assert!(has(&world, "gen-4", "x", "other-1.0-1.conda"));
}

/// The conda package has the version `version`, and its Python package has another one.
fn with_version(mut package: Pkg, version: &str) -> Pkg {
    package.version = version.to_string();
    package
}

/// The solver knows only the version of the conda package.
#[test]
fn the_request_is_about_the_version_of_the_python_package() {
    let index = Index::new();
    for project in [PROJECT, "demo"] {
        index.sources(project, &["1.0", "2.0"], REPOSITORY);
    }
    let of_source = with_version(renamed("1.0"), "2.4");
    let of_address = python_package("demo", "1.0", &source("other", "1.0"), REPOSITORY);
    let of_address = with_version(of_address, "2.4");
    let world = world_with(&index, &[], &[of_address], &[of_source]);
    for project in [PROJECT, "demo"] {
        let request = format!("{project}>=2");
        let conflict = refuses(&world, &["--pypi", &request], project);
        says(
            &conflict,
            "its version 2.4 has the version 1.0 of the Python package",
        );
        let plan = passed(world.plan(project, &["--pypi", project]));
        let taken = &plan.doc["from_conda"][0];
        assert_eq!(taken["version"], "1.0", "{taken}");
    }
}

#[test]
fn two_other_versions_of_the_source_are_no_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0", "10.0"], REPOSITORY);
    let mut demo = with_version(same("demo", "1.0"), "2.4");
    let second = source("demo", "10.0");
    demo.recipe = demo.recipe.map(|of| format!("{of}  sha256: {second}\n"));
    let world = world_with(&index, &[], &[demo], &[]);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(
        &conflict,
        "names more than one version of the Python package",
    );
}

/// An archive can have the metadata of one package in two forms.
#[test]
fn the_metadata_can_have_the_version_two_times() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    for (second, version) in [("1.0", Some("1.0")), ("1.5", None)] {
        let demo = python_package("demo", "1.0", &source("other", "1.0"), REPOSITORY);
        let mut demo = with_version(demo, "2.4");
        demo.files.push((
            "lib/python3.12/site-packages/demo.egg-info".to_string(),
            format!("Metadata-Version: 2.1\nName: demo\nVersion: {second}\n"),
        ));
        let world = world_with(&index, &[], &[demo], &[]);
        if let Some(version) = version {
            let plan = passed(world.plan("one", &["--pypi", "demo"]));
            assert_eq!(plan.doc["from_conda"][0]["version"], version);
        } else {
            let conflict = refuses(&world, &["--pypi", "demo"], "demo");
            says(
                &conflict,
                "names more than one version of the Python package",
            );
        }
    }
}

/// `opencamlib` 2023.01.11 of conda has 2022.12.18, and PyPI has the two.
#[test]
fn pypi_has_the_two_versions() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let demo = python_package("demo", "1.0", &source("other", "1.0"), REPOSITORY);
    let world = world_with(&index, &[], &[with_version(demo, "2.0")], &[]);
    let conflict = refuses(&world, &["--pypi", "demo>=2"], "demo");
    says(
        &conflict,
        "its version 2.0 has the version 1.0 of the Python package",
    );
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "1.0");
}

/// The maintainer of the conda package can build a tag that PyPI never got.
#[test]
fn pypi_has_no_one_of_the_two_versions() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let demo = python_package("demo", "1.5", &source("other", "1.5"), REPOSITORY);
    let world = world_with(&index, &[], &[with_version(demo, "2.4")], &[]);
    let conflict = refuses(&world, &["--pypi", "demo>=2"], "demo");
    says(
        &conflict,
        "its version 2.4 has the version 1.5 of the Python package",
    );
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "1.5");
}

#[test]
fn a_suffix_of_conda_does_not_stop_the_package() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let demo = with_version(same("demo", "1.0"), "1.0.post0");
    let world = world_with(&index, &[], &[demo], &[]);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    let taken = &plan.doc["from_conda"][0];
    assert_eq!(taken["version"], "1.0", "{taken}");
    assert_eq!(taken["conda_version"], "1.0.post0", "{taken}");
    let words = "has `demo` 1.0 (the conda version is 1.0.post0) of ";
    assert!(plan.stderr.contains(words), "{}", plan.stderr);
}

/// PyPI has no version `0.0.0`.
#[test]
fn a_placeholder_in_the_metadata_is_no_version() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let demo = python_package("demo", "0.0.0", &source("other", "2.0"), REPOSITORY);
    let world = world_with(&index, &[], &[with_version(demo, "2.0")], &[]);
    let plan = passed(world.plan("one", &["--pypi", "demo>=2"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "2.0");
}

#[test]
fn another_archive_of_an_earlier_package_has_a_permitted_version() {
    let index = Index::new();
    index.sources("demo", &["0.5", "1.0"], REPOSITORY);
    let tiny = pkg("tiny", "1.0").depends(&["demo >=2"]);
    let forge = [same("demo", "1.0"), tiny];
    let world = world_with(&index, &[], &forge, &[]);
    world.install("one", &["--pypi", "demo>=1"]);
    world.publish("forge", &with_version(same("demo", "0.5"), "2.4"));
    let run = world.plan("no", &["--conda", "tiny"]);
    outdated(&run, "default", &["its version 2.4 has the version 0.5"]);
}

/// conda writes some versions without their last zeros.
#[test]
fn a_version_is_equal_in_pep_440() {
    let index = Index::new();
    index.sources("demo", &["2025.11.0"], REPOSITORY);
    let mut demo = same("demo", "2025.11.0");
    demo.version = "2025.11".to_string();
    let world = world_with(&index, &[], &[], &[demo]);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "2025.11");
}

#[test]
fn a_channel_with_credentials_gives_its_archive_to_the_lock() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world_with(&index, &[], &[], &[same("demo", "1.0")]);
    for subdir in ["noarch", PLATFORM] {
        let of_channel = world.path("bioconda").join(subdir);
        for file in names(&of_channel) {
            let bytes = fs::read(of_channel.join(&file)).expect("read file");
            index.put(&format!("/bioconda/{subdir}/{file}"), bytes);
        }
    }
    let channel = format!("http://user:secret@{}/bioconda", index.address);
    configure(&world, &index, &channel);
    world.install("one", &["--pypi", "demo"]);
    assert!(has(&world, "gen-1", "default", "demo-1.0-0.conda"));
    let project = world.path("project");
    for file in ["gen-1/project.toml", "gen-1/project.lock"] {
        let text = fs::read_to_string(project.join(file)).expect("read file");
        assert!(!text.contains("secret"), "{text}");
    }
}

/// The limit is for the requests of one install, and these packages come from two.
#[test]
fn many_earlier_packages_ask_again() {
    let index = Index::new();
    let names: Vec<String> = (0..11).map(|of| format!("demo{of}")).collect();
    let mut of_bioconda = Vec::new();
    for name in &names {
        index.sources(name, &["1.0"], REPOSITORY);
        of_bioconda.push(same(name, "1.0").depends(&["python 3.12.*"]));
        of_bioconda.push(of_python_3_11(same(name, "1.0")));
    }
    let world = world_with(&index, &[], &[pkg("tiny", "1.0")], &of_bioconda);
    let (first, second) = names.split_at(6);
    for (id, names) in [("one", first), ("two", second)] {
        let requests = names.iter().flat_map(|name| ["--pypi", name]);
        world.install(id, &requests.collect::<Vec<_>>());
    }
    world.withdraw("forge", &python());
    world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
    let plan = passed(world.plan("three", &["--conda", "tiny"]));
    let taken = plan.doc["from_conda"].as_array().expect("from_conda");
    assert_eq!(taken.len(), 11);
}

/// `older` compares with the channels of `default`.
#[test]
fn a_package_of_bioconda_is_not_older_than_the_one_of_conda_forge() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let old = same("demo", "2.0").depends(&["python <3.8"]);
    let world = world_with(&index, &[], &[old], &[same("demo", "1.0")]);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["older"], json!([]), "{}", plan.doc);
    world.install("two", &["--pypi", "demo"]);
    let plan = passed(world.plan("three", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "1.0");
    assert_eq!(plan.doc["older"], json!([]), "{}", plan.doc);
    configure(&world, &index, &world.url("tools"));
    let plan = passed(world.plan("four", &["--pypi", "demo"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "1.0");
    assert_eq!(plan.doc["older"], json!([]), "{}", plan.doc);
    let old = same("demo", "2.0").depends(&["python <3.8"]);
    let world = world_with(&index, &[], &[old, same("demo", "1.0")], &[]);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    assert_eq!(plan.doc["older"][0]["newest"], "2.0", "{}", plan.doc);
}

/// PyPI has a wheel for the new Python, thus the earlier package is not one of the ten.
#[test]
fn an_earlier_package_of_pypi_does_not_change_the_limit() {
    let index = Index::new();
    let names: Vec<String> = (10..21).map(|of| format!("demo{of}")).collect();
    index.sources("early", &["1.0"], REPOSITORY);
    let mut of_bioconda = vec![same("early", "1.0").depends(&["python 3.12.*"])];
    for name in &names {
        index.sources(name, &["1.0"], REPOSITORY);
        of_bioconda.push(of_python_3_11(same(name, "1.0")));
    }
    let world = world_with(&index, &[], &[], &of_bioconda);
    world.install("one", &["--pypi", "early"]);
    world.withdraw("forge", &python());
    world.set_base(&[python_3_11()], &[pkg("base-tool", "1.0")]);
    publish_wheels(&index.routes, "early", &["1.0"], &[]);
    let requests: Vec<&str> = names.iter().flat_map(|name| ["--pypi", name]).collect();
    passed(world.plan("two", &requests[..20]));
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}", run.doc);
    says(&run.doc["conflict"], "at most 10 packages from conda");
}
