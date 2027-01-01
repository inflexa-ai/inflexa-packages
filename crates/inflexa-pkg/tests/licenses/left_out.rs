//! A named environment without the packages that no request needs and whose license is not clear.

use super::*;

const MOVES: [&str; 4] = ["--env", "x", "--conda", "lib >=2"];

/// `lib` 2.0 moves two packages of the base to a version whose license is not clear: the wheel
/// `silent`, and the conda package `quiet`. `user` needs `silent`, and `optional` has it as an extra.
fn world_with_unclear() -> World {
    world_with(&[])
}

fn world_with(more: &[(&str, &str)]) -> World {
    let lib = |version| pkg("lib", version).pypi_name("lib-on-pypi");
    let quiet = |version, needs| pkg("quiet", version).depends(&[needs]);
    let base = [python(), lib("1.0"), quiet("1.0", "lib <2")];
    let new = quiet("2.0", "lib >=2").license(None, &[("LICENSE", TERMS)]);
    let conda_user = pkg("conda-user", "1.0").depends(&["quiet"]);
    let (world, routes) = world_with_index(&base, &[lib("2.0"), new, conda_user]);
    let address = world.index_address();
    let of_base = "lib-on-pypi<2";
    publish_files(
        &routes,
        "silent",
        vec![
            wheel("silent", "1.0", &[of_base]),
            wheel_with("silent", "2.0", &["lib-on-pypi>=2"], "", TERMS),
        ],
    );
    world.add_base_wheel(&address, "silent", &[of_base]);
    let wheels = [
        ("user", "silent"),
        ("optional", "silent ; extra == \"full\""),
        ("chain", "optional[full] ; extra == \"all\""),
    ];
    for (name, requires) in wheels.iter().chain(more) {
        publish_wheels(&routes, name, &["1.0"], &[*requires]);
        world.add_base_wheel(&address, name, &[*requires]);
    }
    world
}

/// `<environment> <ecosystem> <name> <version>`, with the package that it needs.
fn left_out(run: &JsonRun) -> Vec<String> {
    let left = run.doc["left_out"].as_array().expect("left_out").iter();
    let left = left.map(|of| {
        let fields =
            ["environment", "ecosystem", "name", "version"].map(|field| text_of(of, field));
        let needs = of["needs"]["name"].as_str();
        let needs = needs.map_or(String::new(), |name| format!(" needs {name}"));
        fields.join(" ") + &needs
    });
    left.collect()
}

fn is_there(world: &World, generation: &str, environment: &str, file: &str) -> bool {
    let archives = locked_archives(&world.path("project").join(generation));
    archives[environment].iter().any(|of| of == file)
}

#[test]
fn scenario_a_named_environment_leaves_out_what_no_request_needs() {
    let world = world_with_unclear();
    let plan = passed(world.plan("one", &MOVES));
    passed(world.build("one"));
    let lock = passed(world.lock("one"));
    passed(world.check("one"));
    let activate = passed(world.activate("one"));
    let left = [
        "x conda quiet 2.0",
        "x pypi silent 2.0",
        "x pypi user 1.0 needs silent",
    ];
    let line = "warning: packages that `x` leaves out: 3. No request needs them, and a license is not clear: conda `quiet` 2.0, pypi `silent` 2.0. These need one of them: pypi `user` 1.0. To get one back, request it, for example with `--env x --conda quiet`\n";
    for step in [&plan, &lock, &activate] {
        assert_eq!(left_out(step), left);
        assert!(step.stderr.contains(line), "{}", step.stderr);
    }
    let moved = lock.doc["moved"].as_array().expect("moved").iter();
    let moved: Vec<&str> = moved.map(|of| text_of(of, "name")).collect();
    assert_eq!(moved, ["lib"]);
    assert_eq!(activate.doc["left"], json!([]), "`left_out` has them");
    assert_eq!(
        locked_archives(&world.path("project/gen-1"))["x"],
        [
            "chain-1.0-py3-none-any.whl",
            "lib-2.0-0.conda",
            "optional-1.0-py3-none-any.whl",
            &python().file_name(),
        ]
    );
    assert_eq!(
        names(&world.path("project/gen-1/custom-pkgs/x")),
        ["lib-2.0-0.conda"]
    );

    // The next install decides again, and a request asks.
    let more = passed(world.plan("two", &["--env", "x", "--pypi", "optional"]));
    assert_eq!(left_out(&more), left);
    let requests = ["--env", "x", "--pypi", "user"];
    let stop = world.plan("three", &requests);
    assert_eq!(asked(&stop), ["pypi silent 2.0 unknown"]);
    let plan = passed(world.plan_with("four", &requests, &claims(&stop)));
    assert_eq!(left_out(&plan), ["x conda quiet 2.0"]);
    passed(world.build("four"));
    passed(world.lock("four"));
    passed(world.check("four"));
    passed(world.activate("four"));
    for file in ["silent-2.0-py3-none-any.whl", "user-1.0-py3-none-any.whl"] {
        assert!(is_there(&world, "gen-2", "x", file), "{file}");
    }
}

#[test]
fn an_environment_that_was_there_names_what_left_it() {
    let world = world_with_unclear();
    world.install("one", &["--env", "x", "--pypi", "optional"]);
    let run = world.prepare("two", &MOVES);
    assert_eq!(run.code, 0);
    let activate = passed(world.activate("two"));
    assert_eq!(left_out(&activate).len(), 3);
    let left = activate.doc["left"].as_array().expect("left").iter();
    let left: Vec<String> = left
        .map(|of| format!("{} {}", text_of(of, "name"), text_of(of, "version")))
        .collect();
    assert_eq!(left, ["quiet 1.0", "silent 1.0", "user 1.0"]);
}

#[test]
fn scenario_a_package_that_a_request_needs_still_asks() {
    let silent = "pypi silent 2.0 unknown";
    let quiet = "conda quiet 2.0 unknown";
    for (flag, request, asks) in [
        ("--pypi", "silent", silent),
        ("--pypi", "user", silent),
        ("--pypi", "optional[full]", silent),
        ("--pypi", "chain[all]", silent),
        ("--conda", "quiet", quiet),
        ("--conda", "conda-user", quiet),
    ] {
        let world = world_with_unclear();
        let requests = [&MOVES[..], &[flag, request]].concat();
        assert_eq!(asked(&world.plan("one", &requests)), [asks], "{request}");

        // Also for an earlier request.
        world.install("two", &["--env", "x", flag, request]);
        assert_eq!(asked(&world.plan("three", &MOVES)), [asks], "{request}");
    }
    // An extra that nobody names.
    for request in ["optional", "chain"] {
        let world = world_with_unclear();
        let requests = [&MOVES[..], &["--pypi", request]].concat();
        assert_eq!(left_out(&passed(world.plan("one", &requests))).len(), 3);
    }
}

#[test]
fn default_asks_for_each_license() {
    let world = world_with_unclear();
    assert_eq!(
        asked(&world.plan("one", &MOVES[2..])),
        ["conda quiet 2.0 unknown", "pypi silent 2.0 unknown"]
    );
}

#[test]
fn each_environment_decides_for_an_archive() {
    let world = world_with_unclear();
    let moves = |environment| ["--env", environment, "--conda", "lib >=2"];
    world.install("one", &moves("b"));
    let plan = passed(world.plan("two", &moves("x")));
    let of = |environment: &str| {
        [
            format!("{environment} conda quiet 2.0"),
            format!("{environment} pypi silent 2.0"),
            format!("{environment} pypi user 1.0 needs silent"),
        ]
    };
    assert_eq!(left_out(&plan), [of("b"), of("x")].concat());
    // `b` does not need the wheel. The one that needs it comes before `b`, and after it.
    for environment in ["a", "x"] {
        let requests = [&moves(environment)[..], &["--pypi", "user"]].concat();
        let stop = world.plan(&format!("ask-{environment}"), &requests);
        assert_eq!(asked(&stop), ["pypi silent 2.0 unknown"]);
    }
}

#[test]
fn a_wheel_that_a_request_needs_needs_python() {
    let next = pkg("python", "3.13.1").arch();
    let mover = pkg("mover", "1.0").constrains(&["python >=3.13"]);
    let forge = [next.license(None, &[("LICENSE", TERMS)]), mover];
    let (world, routes) = world_with_index(&[python()], &forge);
    publish_wheels(&routes, "demo", &["1.0"], &[]);
    let requests = ["--env", "x", "--conda", "mover", "--pypi", "demo"];
    assert_eq!(
        asked(&world.plan("one", &requests)),
        ["conda python 3.13.1 unknown"]
    );
}

#[test]
fn a_package_that_only_leaves_is_not_named_as_open() {
    let isc = spdx::license_id("ISC").expect("an id").text();
    let lib = |version| pkg("lib", version);
    let on = |name: &'static str, version, needs: &[&str]| pkg(name, version).depends(needs);
    let base = [
        lib("1.0"),
        on("quiet", "1.0", &["lib <2"]),
        on("user", "1.0", &["quiet", "lib <2"]),
        on("kept", "1.0", &["lib <2"]),
    ];
    let forge = [
        lib("2.0"),
        on("quiet", "2.0", &["lib >=2"]).license(None, &[("LICENSE", TERMS)]),
        on("user", "2.0", &["quiet", "lib >=2"]).license(None, &[("LICENSE", isc)]),
        on("kept", "2.0", &["lib >=2"]).license(None, &[("LICENSE", isc)]),
    ];
    let world = World::new(&base, &forge);
    let plan = passed(world.plan("one", &MOVES));
    assert_eq!(
        left_out(&plan),
        ["x conda quiet 2.0", "x conda user 2.0 needs quiet"]
    );
    let kept = json!({ "ecosystem": "conda", "name": "kept", "version": "2.0" });
    assert_eq!(plan.doc["open_not_stated"], json!([kept]));
}

#[test]
fn a_request_of_another_environment_does_not_count() {
    for request in ["user", "optional[full]"] {
        let world = world_with_unclear();
        world.install("one", &["--env", "y", "--pypi", request]);
        let requests = [&MOVES[..], &["--pypi", "optional"]].concat();
        assert_eq!(left_out(&passed(world.plan("two", &requests))).len(), 3);
    }
}

#[test]
fn a_package_leaves_only_its_environment_and_its_source() {
    let world = world_with_unclear();
    world.publish("forge", &pkg("silent", "1.0"));
    let lib = pkg("lib", "3.0").pypi_name("lib-on-pypi");
    world.publish("forge", &lib);
    world.publish("forge", &pkg("quiet", "3.0").depends(&["lib >=3"]));
    world.install(
        "one",
        &["--env", "b", "--conda", "lib >=3", "--conda", "quiet"],
    );
    let requests = ["--env", "x", "--conda", "lib ==2.0", "--conda", "silent"];
    passed(world.plan("two", &requests));
    passed(world.build("two"));
    let lock = passed(world.lock("two"));
    assert!(left_out(&lock).contains(&"x conda quiet 2.0".to_string()));
    let moved = lock.doc["moved"].as_array().expect("moved").iter();
    let moved = moved.filter(|of| of["name"] == "quiet");
    let moved: Vec<_> = moved
        .map(|of| (text_of(of, "environment"), text_of(of, "to")))
        .collect();
    assert_eq!(moved, [("b", "3.0")]);

    let generation = world.install_dir("two").join("gen");
    let archives = &locked_archives(&generation)["x"];
    assert!(archives.contains(&"silent-1.0-0.conda".to_string()));
    assert!(!archives.contains(&"silent-2.0-py3-none-any.whl".to_string()));
    let read = |path| rattler_lock::LockFile::from_path(&generation.join(path)).expect("a lock");
    let (named, project) = (read("envs/x.lock"), read("project.lock"));
    let named = named.environment("x").expect("x");
    let default = project.environment("default").expect("default");
    assert_eq!(named.channels(), default.channels());
    assert!(default.pypi_indexes().is_some());
    assert_eq!(named.pypi_indexes(), default.pypi_indexes());
}

#[test]
fn scenario_an_extra_that_only_another_package_names() {
    // No request names `other`.
    let world = world_with(&[("other", "optional[full]"), ("app", "optional")]);
    let left = [
        "x conda quiet 2.0",
        "x pypi other 1.0 needs silent",
        "x pypi silent 2.0",
        "x pypi user 1.0 needs silent",
    ];
    // `app` and `optional` do not need `silent`, thus they do not ask for it and do not leave with it.
    for request in [&[][..], &["--pypi", "optional"], &["--pypi", "app"]] {
        let requests = [&MOVES[..], request].concat();
        let plan = passed(world.plan(&format!("one-{}", request.concat().len()), &requests));
        assert_eq!(left_out(&plan), left, "{request:?}");
    }
    let requests = [&MOVES[..], &["--pypi", "other"]].concat();
    assert_eq!(
        asked(&world.plan("ask", &requests)),
        ["pypi silent 2.0 unknown"]
    );
}

#[test]
fn tools_asks_and_each_named_environment_has_its_warning() {
    let lib = |version| pkg("lib", version);
    let quiet = |version, needs| pkg("quiet", version).depends(&[needs]);
    let base = [lib("1.0"), quiet("1.0", "lib <2")];
    let new = quiet("2.0", "lib >=2").license(None, &[("LICENSE", TERMS)]);
    let world = World::new(&base, &[lib("2.0"), new.clone()]);
    world.set_base(&base, &base);
    world.publish("tools", &lib("2.0"));
    world.publish("tools", &new);
    let stop = world.plan("one", &["--tool", "lib >=2"]);
    assert_eq!(asked(&stop), ["conda quiet 2.0 unknown"]);

    world.install("two", &["--env", "b", "--conda", "lib >=2"]);
    let plan = passed(world.plan("three", &MOVES));
    for environment in ["b", "x"] {
        let line = format!("warning: packages that `{environment}` leaves out: 1. ");
        assert_eq!(plan.stderr.matches(&line).count(), 1, "{}", plan.stderr);
        let request = format!("`--env {environment} --conda quiet`\n");
        assert_eq!(plan.stderr.matches(&request).count(), 1, "{}", plan.stderr);
    }
}
