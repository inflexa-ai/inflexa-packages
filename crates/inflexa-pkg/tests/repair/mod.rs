//! A failed build, its cause, and the repair of it. `build.fails` has the output of the build.

use super::*;

const LZMA: &str = "r-demo=library:liblzma";
const NO_LZMA: &str = "ld: cannot find -llzma: No such file or directory\n";
const NO_EXTRA: &str = "Error: there is no package called ‘Extra’\n";
const NO_ZLIB: &str = "a.c:1:10: fatal error: zlib.h: No such file or directory\n";
const NO_BASE: &str = "Error: there is no package called ‘In.Base’\n";
const OF_BASE: &str = "r-demo=package:r-in.base";
/// The refusal of a file for `--after`.
const NO_RESULT: &str = "is not the result of a failed `build` that a plan can repair";
const ERROR: &str = "a.c:3:1: error: expected `;`\n";

/// A project with `r-in.base`, and a request for the compiled package `demo`.
fn world() -> World {
    let mut base = r_base();
    base.push(pkg("r-in.base", "1.0"));
    let world = World::new(&base, &[pkg("liblzma", "5.8")]);
    set_archives(&world, &[]);
    world
}

/// The build of `r-demo` needs these packages.
fn set_archives(world: &World, depends: &[&str]) {
    world.builds(
        &[("r-demo", "1.0", "arch", json!("cran"))],
        &[pkg("r-demo", "1.0").arch().depends(depends)],
    );
    let mut report: Value = serde_json::from_str(&world.text("report.json")).expect("report");
    let library = |rule: &str, name: &str| json!({ "rule": rule, "headers": [format!("{name}.h"), format!("{name}/")], "links": [name], "modules": [rule] });
    report["libraries"] = json!([library("liblzma", "lzma"), library("zlib", "zlib")]);
    report["known"] = json!(["r-demo", "r-extra", "r-in.base"]);
    write_file(&world.path("report.json"), report.to_string());
}

/// What `generate` does with the repairs that it gets.
fn takes(world: &World, repairs: &[&str]) {
    world.set_report("r-demo", "repairs", json!(repairs));
    let of_library = |of: &&str| of.split_once("library:").map(|(_, rule)| rule.to_string());
    let libraries: Vec<String> = repairs.iter().filter_map(of_library).collect();
    world.set_report("r-demo", "libraries", json!(libraries));
}

/// The repairs that `plan` gave to `generate`.
fn given_repairs(world: &World) -> Vec<String> {
    let args = world.text("generate.args");
    let repairs = args.lines().filter_map(|arg| arg.strip_prefix("--repair="));
    repairs.map(str::to_string).collect()
}

/// `build` with an output that ends in a failure, and the count of the builds.
fn fails(world: &World, id: &str, output: &str, jobs: &str) -> (JsonRun, usize) {
    write_file(&world.path("build.fails"), output);
    let (run, builds) = world.build_with_jobs(id, Some(jobs));
    fs::remove_file(world.path("build.fails")).expect("delete marker");
    assert_eq!(run.doc["outcome"], "not-built", "{}", run.doc);
    let message = text_of(&run.doc, "message");
    assert!(run.stderr.contains(message), "{}", run.stderr);
    assert!(
        message.starts_with("the build of `r-demo` 1.0 failed: "),
        "{message}"
    );
    assert!(names(&world.install_dir(id).join("build/out")).is_empty());
    write_file(&world.path("not-built.json"), run.doc.to_string());
    (run, builds.len())
}

fn failed_once(world: &World, output: &str) -> JsonRun {
    passed(world.plan("one", &["--cran", "demo"]));
    fails(world, "one", output, "1").0
}

fn plan_after(world: &World, id: &str) -> JsonRun {
    let after = world.path("not-built.json");
    let after = after.to_str().expect("UTF-8");
    world.plan(id, &["--cran", "demo", "--after", after])
}

fn cause(run: &JsonRun) -> (String, Option<String>) {
    let failures = run.doc["failures"].as_array().expect("failures");
    let cause = &failures.last().expect("a failure")["cause"];
    let name = cause["name"].as_str().map(str::to_string);
    (text_of(cause, "kind").to_string(), name)
}

fn is(kind: &str, name: Option<&str>) -> (String, Option<String>) {
    (kind.to_string(), name.map(str::to_string))
}

#[test]
fn scenario_one_library_is_absent() {
    let world = world();
    let run = failed_once(&world, NO_LZMA);
    assert_eq!(run.code, 7);
    assert_eq!(cause(&run), is("library", Some("lzma")));
    assert_eq!(run.doc["candidates"], json!([LZMA]));
    assert_eq!(run.doc["repair"], json!(LZMA));
    assert_eq!(run.doc["repairs"], json!([]));

    set_archives(&world, &["liblzma >=5.8"]);
    takes(&world, &[LZMA]);
    let plan = passed(plan_after(&world, "two"));
    assert_eq!(given_repairs(&world), [LZMA]);
    assert_eq!(plan.doc["repairs"], json!([LZMA]));
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    let active = passed(world.activate("two"));
    assert_eq!(active.doc["repairs"], json!([LZMA]));
    assert!(active.stderr.contains(LZMA), "{}", active.stderr);
    assert_has(
        &world.locked("gen-1/project.lock", "default"),
        &["liblzma 5.8", "r-demo 1.0"],
    );
    assert_eq!(json!(world.project_file("gen-1")["repairs"]), json!([LZMA]));

    // A second install of the package.
    let plan = passed(world.plan("three", &["--cran", "demo"]));
    assert_eq!(given_repairs(&world), [LZMA]);
    assert_eq!(plan.doc["repairs"], json!([LZMA]));

    // A stored repair has no effect any more.
    takes(&world, &[]);
    let plan = passed(world.plan("four", &["--cran", "demo"]));
    assert_eq!(plan.doc["repairs"], json!([]));
}

/// Install `r-demo` with the repair `LZMA`.
fn repaired() -> World {
    let world = world();
    set_archives(&world, &["liblzma >=5.8"]);
    takes(&world, &[LZMA]);
    world.install("zero", &["--cran", "demo", "--repair", LZMA]);
    world
}

#[test]
fn scenario_a_repair_leaves_with_its_package() {
    let world = repaired();
    // Also a package that another one needs, and that no request names.
    world.publish("forge", &pkg("r-more", "1.0").depends(&["r-demo"]));
    world.install("one", &["--conda", "r-more"]);
    world.install("two", &["--remove", "r-demo"]);
    assert_has(
        &world.locked("gen-3/project.lock", "default"),
        &["r-demo 1.0"],
    );
    assert_eq!(json!(world.project_file("gen-3")["repairs"]), json!([LZMA]));
    world.install("three", &["--remove", "r-more"]);
    assert_eq!(world.project_file("gen-4").get("repairs"), None);
    passed(world.plan("four", &["--cran", "demo"]));
    assert!(given_repairs(&world).is_empty());
}

#[test]
fn scenario_a_channel_has_a_package_with_a_stored_repair() {
    let world = repaired();
    let of_channel = for_our_r(pkg("r-demo", "1.1")).arch();
    world.publish("forge", &of_channel);
    let mut report: Value = serde_json::from_str(&world.text("report.json")).expect("report");
    report["packages"][0]["version"] = json!("1.1");
    write_file(&world.path("report.json"), report.to_string());
    let plan = passed(world.plan("one", &["--cran", "demo"]));
    assert_eq!(plan.doc["builds"], json!([]));
    assert_eq!(plan.doc["repairs"], json!([]));

    // The package of the channel does not have the repair.
    let run = world.plan("two", &["--cran", "demo", "--repair", LZMA]);
    assert!(refused(&run, 2).contains(&format!("`{LZMA}`")));
}

#[test]
fn scenario_a_stored_repair_makes_a_build_fail() {
    let world = repaired();
    passed(world.plan("one", &["--cran", "demo", "--build"]));
    let (run, _) = fails(&world, "one", ERROR, "1");
    assert_eq!(run.code, 1);
    let message = text_of(&run.doc, "message");
    let way_out = format!("The project keeps the repair `{LZMA}` of this package");
    assert!(message.contains(&way_out), "{message}");
    assert!(message.contains("`--remove`"), "{message}");
    // The next install has it with no flag.
    assert!(!message.contains(&format!("--repair {LZMA}")), "{message}");

    // The repair of another package is not the reason.
    let input = world.install_dir("one").join("build/in/build.json");
    let text = fs::read_to_string(&input).expect("read build.json");
    write_file(&input, text.replace(LZMA, "r-other=library:liblzma"));
    let (run, _) = fails(&world, "one", ERROR, "1");
    let message = text_of(&run.doc, "message");
    assert!(!message.contains("r-other"), "{message}");

    // The project does not have this one.
    world.set_report("r-demo", "from_published", json!(["Makevars"]));
    takes(&world, &["r-demo=script"]);
    let requests = ["--cran", "demo", "--build", "--repair", "r-demo=script"];
    passed(world.plan("two", &requests));
    let (run, _) = fails(&world, "two", ERROR, "1");
    let message = text_of(&run.doc, "message");
    assert!(
        message.contains("This install had `--repair r-demo=script`"),
        "{message}"
    );
    assert!(!message.contains("The project keeps"), "{message}");
}

#[test]
fn scenario_another_install_becomes_active_between_two_rounds() {
    let world = world();
    failed_once(&world, NO_LZMA);
    world.install("other", &["--conda", "liblzma"]);
    takes(&world, &[LZMA]);
    passed(plan_after(&world, "two"));
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    passed(world.activate("two"));
    let locked = world.locked("gen-2/project.lock", "default");
    assert_has(&locked, &["liblzma 5.8", "r-demo 1.0"]);
    assert_eq!(json!(world.project_file("gen-2")["repairs"]), json!([LZMA]));
}

#[test]
fn scenario_a_removal_becomes_active_between_two_rounds() {
    for is_removed in [false, true] {
        let world = repaired();
        passed(world.plan("one", &["--cran", "demo", "--build"]));
        let (run, _) = fails(&world, "one", NO_ZLIB, "1");
        assert_eq!(run.doc["repair"], json!("r-demo=library:zlib"));
        // The stored repair is not one of this install.
        assert_eq!(run.doc["repairs"], json!([]));
        if is_removed {
            world.install("other", &["--remove", "r-demo"]);
        }
        takes(&world, &["r-demo=library:zlib"]);
        passed(plan_after(&world, "two"));
        let stored = (!is_removed).then_some(LZMA);
        let expected: Vec<&str> = stored.into_iter().chain(["r-demo=library:zlib"]).collect();
        assert_eq!(given_repairs(&world), expected);
    }
}

#[test]
fn a_plan_that_fails_after_a_repair_names_the_failed_build() {
    let world = world();
    failed_once(&world, NO_LZMA);
    takes(&world, &[LZMA]);
    let parts = ["`r-demo` 1.0", "`lzma`", LZMA];
    let check = |detail: &str, message: &str| {
        for part in parts.into_iter().chain([detail]) {
            assert!(message.contains(part), "{part}: {message}");
        }
    };
    world.set_report(
        "r-demo",
        "requirements",
        json!({ "host": ["r-base", "nothing-has-it"], "run": ["r-base"] }),
    );
    check("nothing-has-it", refused(&plan_after(&world, "two"), 1));

    world.set_report(
        "r-demo",
        "requirements",
        json!({ "host": ["r-base"], "run": ["r-base", "nothing-has-it"] }),
    );
    let run = plan_after(&world, "two");
    assert_eq!((run.code, &run.doc["outcome"]), (3, &json!("conflict")));
    let conflict = &run.doc["conflict"];
    check("nothing-has-it", text_of(conflict, "reason"));
    // A hint is only a text that a solve proved.
    assert_eq!(conflict["hint"], Value::Null);

    let no_answer = "the index does not answer";
    write_file(&world.path("generate.fails"), no_answer);
    let run = plan_after(&world, "two");
    check(no_answer, refused(&run, 4));
    assert_eq!(run.doc["error"]["class"], "network");
    assert_eq!(run.doc["error"]["target"], "inflexa-r-recipes");
}

#[test]
fn a_license_that_is_not_clear_after_a_repair_asks_a_person() {
    let world = world();
    failed_once(&world, NO_LZMA);
    takes(&world, &[LZMA]);
    let license = json!({ "stated": "Only for research", "files": [] });
    world.set_report("r-demo", "license", license);
    let run = plan_after(&world, "two");
    assert_eq!(run.code, 6, "{}", run.doc);
    assert_eq!(run.doc["outcome"], "needs-attestation");
    assert_eq!(run.doc["packages"][0]["name"], "r-demo");
}

#[test]
fn scenario_a_failed_install_stores_nothing() {
    let world = world();
    world.install("zero", &["--conda", "liblzma"]);
    let before = snapshot(&world.path("project"));
    failed_once(&world, NO_LZMA);
    takes(&world, &[LZMA]);
    passed(plan_after(&world, "two"));
    // The library is absent also after the repair.
    let (run, _) = fails(&world, "two", NO_LZMA, "1");
    assert_eq!(run.code, 1);
    assert_eq!(run.doc["candidates"], json!([]));
    assert_eq!(run.doc["repair"], Value::Null);
    // Also when the output has another absent library.
    let (run, _) = fails(&world, "two", &format!("{NO_LZMA}{NO_ZLIB}"), "1");
    assert_eq!(run.code, 1);
    assert_eq!(run.doc["candidates"], json!(["r-demo=library:zlib"]));
    assert_eq!(run.doc["failures"].as_array().expect("failures").len(), 2);
    assert_eq!(run.doc["repairs"], json!([LZMA]));
    for id in ["one", "two"] {
        fs::remove_dir_all(world.install_dir(id)).expect("delete the install");
    }
    assert_eq!(snapshot(&world.path("project")), before);
    passed(world.plan("three", &["--cran", "demo"]));
    assert!(given_repairs(&world).is_empty());
}

/// `generate` finds the package in `NAMESPACE` each time, thus nobody has to name the repair again.
#[test]
fn scenario_a_package_of_namespace_is_no_repair_of_the_project() {
    const OF_NAMESPACE: &str = "r-demo=package:r-extra";
    let world = world();
    takes(&world, &[OF_NAMESPACE]);
    let run = failed_once(&world, NO_LZMA);
    assert_eq!(run.doc["repair"], json!(LZMA));
    assert_eq!(run.doc["repairs"], json!([]));

    set_archives(&world, &["liblzma >=5.8"]);
    takes(&world, &[OF_NAMESPACE, LZMA]);
    let plan = passed(plan_after(&world, "two"));
    assert_eq!(given_repairs(&world), [LZMA]);
    assert_eq!(plan.doc["repairs"], json!([OF_NAMESPACE, LZMA]));
    let line = format!("  repair {OF_NAMESPACE}\n");
    assert!(plan.stderr.contains(&line), "{}", plan.stderr);
    let (run, _) = fails(&world, "two", ERROR, "1");
    assert_eq!(run.doc["repairs"], json!([LZMA]));
    let message = text_of(&run.doc, "message");
    assert!(!message.contains(OF_NAMESPACE), "{message}");
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    let active = passed(world.activate("two"));
    assert_eq!(active.doc["repairs"], json!([OF_NAMESPACE, LZMA]));
    let line = format!("repaired: {OF_NAMESPACE}\n");
    assert!(active.stderr.contains(&line), "{}", active.stderr);
    assert_eq!(json!(world.project_file("gen-1")["repairs"]), json!([LZMA]));

    // The same repair of a person stays.
    let requests = ["--cran", "demo", "--build", "--repair", OF_NAMESPACE];
    world.install("three", &requests);
    let stored = json!(world.project_file("gen-2")["repairs"]);
    assert_eq!(stored, json!([LZMA, OF_NAMESPACE]));
}

/// `r-demo` imports a name that `r-dep` 1.1.0 lost, and `r-user` needs `r-demo`. `forge` has the packages
/// of `published`.
fn lost(older: Value, published: &[Pkg]) -> World {
    let world = self::world();
    world.builds(
        &[
            ("r-user", "1.0", "arch", json!("cran")),
            ("r-demo", "1.0", "arch", Value::Null),
            ("r-dep", "1.0.5", "arch", Value::Null),
        ],
        &[
            pkg("r-user", "1.0").arch().depends(&["r-demo", "r-dep"]),
            pkg("r-demo", "1.0").arch().depends(&["r-dep <=1.0.5"]),
            pkg("r-dep", "1.0.5").arch(),
        ],
    );
    let mut report: Value = serde_json::from_str(&world.text("report.json")).expect("report");
    report["lost_names"] = json!([{
        "package": "r-demo", "dependency": "r-dep", "newest": "1.1.0", "older": older, "names": "%>%",
    }]);
    write_file(&world.path("report.json"), report.to_string());
    for package in published {
        world.publish("forge", package);
    }
    world
}

/// Also when a channel has the package that misses the name, because the install builds the older
/// version of the dependency.
#[test]
fn scenario_a_dependency_lost_a_function() {
    const LOST: &str =
        "`r-demo` imports %>%, which `r-dep` 1.1.0 does not export, thus the install takes 1.0.5";
    let demo = for_our_r(pkg("r-demo", "1.0").arch().depends(&["r-dep"]));
    for (published, builds) in [
        (vec![], vec!["r-dep", "r-demo", "r-user"]),
        (vec![demo], vec!["r-dep", "r-user"]),
    ] {
        let world = lost(json!("1.0.5"), &published);
        let plan = passed(world.plan("one", &["--cran", "user"]));
        let built = plan.doc["builds"].as_array().expect("builds");
        assert!(built.iter().map(|of| &of["name"]).eq(&builds), "{built:?}");
        assert_eq!(plan.doc["lost_names"][0]["older"], "1.0.5");
        let line = format!("  {LOST}\n");
        assert!(plan.stderr.contains(&line), "{}", plan.stderr);
        passed(world.build("one"));
        passed(world.lock("one"));
        passed(world.check("one"));
        let active = passed(world.activate("one"));
        assert_eq!(active.doc["lost_names"], plan.doc["lost_names"]);
        let line = format!("{LOST}\n");
        assert!(active.stderr.contains(&line), "{}", active.stderr);
    }
}

#[test]
fn the_text_of_a_lost_name_has_the_version_of_the_install() {
    let dep = |version: &str| for_our_r(pkg("r-dep", version).arch());
    let demo = for_our_r(pkg("r-demo", "1.0").arch().depends(&["r-dep"]));
    let user = for_our_r(pkg("r-user", "1.0").arch().depends(&["r-demo", "r-dep"]));
    for (request, older, published, expected) in [
        // The bound of the recipe also permits the version of the request.
        (
            "r-dep ==1.0.4",
            json!("1.0.5"),
            vec![dep("1.0.4")],
            Some(json!("1.0.4")),
        ),
        (
            "r-dep ==1.0.4",
            Value::Null,
            vec![dep("1.0.4")],
            Some(Value::Null),
        ),
        // The install builds only the dependency.
        ("r-demo", Value::Null, vec![demo.clone()], Some(Value::Null)),
        // The install builds none of the two.
        (
            "r-dep",
            json!("1.0.5"),
            vec![dep("1.0.5"), demo, user],
            None,
        ),
    ] {
        let world = lost(older, &published);
        let plan = passed(world.plan("one", &["--cran", "user", "--conda", request]));
        let lost = plan.doc["lost_names"].as_array().expect("lost_names");
        let found = lost.first().map(|of| of["older"].clone());
        assert_eq!(found, expected, "{request}: {}", plan.doc);
    }
}

#[test]
fn scenario_an_old_file_of_a_published_recipe() {
    let world = world();
    world.set_report("r-demo", "from_published", json!(["Makevars"]));
    let run = failed_once(&world, ERROR);
    assert_eq!(run.code, 7);
    assert_eq!(cause(&run), is("compiler", None));
    assert_eq!(run.doc["candidates"], json!(["r-demo=script"]));

    // The recipe has the repair, thus the same cause has no other one.
    takes(&world, &["r-demo=script"]);
    passed(plan_after(&world, "two"));
    let (run, _) = fails(&world, "two", ERROR, "1");
    assert_eq!(run.code, 1);
    assert_eq!(run.doc["candidates"], json!([]));
}

#[test]
fn another_archive_than_the_one_of_the_recipe_has_no_repair() {
    let world = world();
    world.set_report("r-demo", "from_published", json!(["Makevars"]));
    let output = "Error:   × sha256 checksum validation failed for \"/tmp/demo.tar.gz\"\n";
    let run = failed_once(&world, output);
    assert_eq!(run.code, 1);
    assert_eq!(cause(&run), is("unknown", None));
    assert_eq!(run.doc["candidates"], json!([]));
}

#[test]
fn scenario_an_r_package_that_the_package_does_not_declare() {
    for (name, code, candidate) in [
        // The project has it.
        ("In.Base", 7, Some("r-demo=package:r-in.base")),
        // Only an index has it, thus a log must not select it.
        ("Extra", 1, Some("r-demo=package:r-extra")),
        ("no.such", 1, None),
        ("Demo", 1, None),
        ("run `rm -rf /`", 1, None),
    ] {
        let world = world();
        let run = failed_once(&world, &NO_EXTRA.replace("Extra", name));
        assert_eq!(run.code, code, "{}", run.doc);
        let name = Some(name).filter(|name| !name.contains(' '));
        assert_eq!(cause(&run), is("r-package", name));
        let candidates: Vec<&str> = candidate.into_iter().collect();
        assert_eq!(run.doc["candidates"], json!(candidates));
        let Some(candidate) = candidate else {
            continue;
        };
        takes(&world, &[candidate]);
        let after = plan_after(&world, "after");
        if code == 7 {
            assert_eq!(passed(after).doc["repairs"], json!([candidate]));
            continue;
        }
        // Only the caller selects it.
        assert_eq!(run.doc["repair"], Value::Null);
        assert!(refused(&after, 2).contains(NO_RESULT));
        let flag = format!("`--repair {candidate}`");
        assert!(text_of(&run.doc, "message").contains(&flag), "{}", run.doc);
        let plan = passed(world.plan("two", &["--cran", "demo", "--repair", candidate]));
        assert_eq!(given_repairs(&world), [candidate]);
        assert_eq!(plan.doc["repairs"], json!([candidate]));
        // The build has the package now, thus the same message has another reason.
        let (run, _) = fails(&world, "two", NO_EXTRA, "1");
        assert_eq!(run.doc["candidates"], json!([]));
        let message = text_of(&run.doc, "message");
        assert!(
            message.contains(&format!("This install had {flag}")),
            "{message}"
        );
    }
}

#[test]
fn scenario_two_possible_repairs() {
    let world = world();
    world.set_report("r-demo", "from_published", json!(["Makevars"]));
    let run = failed_once(&world, NO_LZMA);
    assert_eq!(run.code, 1);
    assert_eq!(run.doc["candidates"], json!([LZMA, "r-demo=script"]));
    let message = text_of(&run.doc, "message");
    let choice = format!("`--repair {LZMA}` or `--repair r-demo=script`");
    assert!(message.contains(&choice), "{message}");

    takes(&world, &[LZMA, "r-demo=script"]);
    let refusal = plan_after(&world, "two");
    assert!(refused(&refusal, 2).contains(NO_RESULT));

    takes(&world, &[LZMA]);
    passed(world.plan("two", &["--cran", "demo", "--repair", LZMA]));
    // The next choice must keep the first one, because the project does not have it.
    let (run, _) = fails(&world, "two", ERROR, "1");
    let message = text_of(&run.doc, "message");
    assert_eq!(run.code, 7, "{message}");
    let (run, _) = fails(&world, "two", &format!("{NO_ZLIB}{ERROR}"), "1");
    let message = text_of(&run.doc, "message");
    let choice = format!(
        "`--repair {LZMA}` and one of these: `--repair r-demo=library:zlib` or `--repair r-demo=script`"
    );
    assert!(message.contains(&choice), "{message}");
}

#[test]
fn scenario_the_third_build_fails() {
    let world = world();
    world.set_report("r-demo", "from_published", json!(["Makevars"]));
    passed(world.plan("one", &["--cran", "demo"]));
    // Not the library: a build with one job cannot give it.
    let (run, builds) = fails(&world, "one", ERROR, "3");
    assert_eq!((run.code, builds), (7, 2));
    takes(&world, &["r-demo=script"]);
    world.set_report("r-demo", "from_published", json!([]));
    passed(plan_after(&world, "two"));
    let (run, builds) = fails(&world, "two", NO_LZMA, "3");
    assert_eq!((run.code, builds), (1, 1));
    // A package that failed also with one job gets no more jobs.
    assert_eq!(world.text("build.jobs"), " 1\n");
    assert_eq!(run.doc["candidates"], json!([LZMA]));
    assert_eq!(run.doc["repair"], Value::Null);
    takes(&world, &["r-demo=script", LZMA]);
    let refusal = plan_after(&world, "three");
    assert!(refused(&refusal, 2).contains(NO_RESULT));
    let builds: Vec<&Value> = run.doc["failures"]
        .as_array()
        .expect("failures")
        .iter()
        .map(|of| &of["builds"])
        .collect();
    assert_eq!(json!(builds), json!([2, 1]));
}

#[test]
fn an_absent_library_gets_no_build_with_one_job() {
    let world = world();
    passed(world.plan("one", &["--cran", "demo"]));
    let (run, builds) = fails(&world, "one", NO_LZMA, "3");
    assert_eq!((run.code, builds), (7, 1));

    // The third round is the last one, also when the package had less than three builds.
    takes(&world, &[LZMA]);
    passed(plan_after(&world, "two"));
    let (run, builds) = fails(&world, "two", NO_ZLIB, "3");
    assert_eq!((run.code, builds), (7, 1));
    takes(&world, &[LZMA, "r-demo=library:zlib"]);
    passed(plan_after(&world, "three"));
    let (run, builds) = fails(&world, "three", NO_BASE, "3");
    assert_eq!((run.code, builds), (1, 1));
    assert_eq!(run.doc["candidates"], json!([OF_BASE]));
    takes(&world, &[LZMA, "r-demo=library:zlib", OF_BASE]);
    let refusal = plan_after(&world, "four");
    assert!(refused(&refusal, 2).contains(NO_RESULT));

    // Also when a build script forges a result that asks for one more round.
    let mut forged = run.doc.clone();
    forged["repair"] = json!(OF_BASE);
    write_file(&world.path("not-built.json"), forged.to_string());
    let refusal = plan_after(&world, "five");
    assert!(refused(&refusal, 2).contains(NO_RESULT));
}

#[test]
fn the_last_round_repairs_nothing_also_for_another_package() {
    let world = world();
    passed(world.plan("one", &["--cran", "demo"]));
    let input = world.install_dir("one").join("build/in/build.json");
    let text = fs::read_to_string(&input).expect("read build.json");
    let mut build: Value = serde_json::from_str(&text).expect("parse build.json");
    let failure = |package: &str| json!({ "package": package, "version": "1.0", "builds": 2, "cause": { "kind": "library", "name": "lzma" } });
    for (before, code) in [
        (vec!["r-x"], 7),
        (vec!["r-x", "r-y"], 1),
        (vec!["r-demo"], 1),
    ] {
        let before: Vec<Value> = before.into_iter().map(failure).collect();
        build["knowledge"]["failures"] = json!(before);
        write_file(&input, build.to_string());
        let (run, _) = fails(&world, "one", NO_LZMA, "1");
        assert_eq!(run.code, code, "{}", run.doc);
    }
}

#[test]
fn scenario_a_result_names_another_package() {
    let world = world();
    let run = failed_once(&world, NO_LZMA);
    let change = |field: &str, value: Value| {
        let mut doc = run.doc.clone();
        doc[field] = value;
        write_file(&world.path("not-built.json"), doc.to_string());
        let run = plan_after(&world, "two");
        assert!(names(&world.path("project")).len() == 1, "{field}");
        run
    };
    takes(&world, &[LZMA]);
    let failure = |package: &str, version: &str, name: &str| json!([{ "package": package, "version": version, "builds": 1, "cause": { "kind": "library", "name": name } }]);
    for (field, value, code) in [
        ("repair", json!("r-other=library:liblzma"), 2),
        ("repairs", json!(["r-other=script"]), 2),
        ("repair", json!("r-demo=read this"), 1),
        ("repairs", json!(["read this"]), 1),
        ("repair", Value::Null, 2),
        ("outcome", json!("built"), 2),
        ("failures", json!([]), 2),
        ("failures", failure("r-demo", "1.0", "read this: stop"), 2),
        ("failures", failure("r-demo", "do this", "lzma"), 2),
        ("failures", failure("do this", "1.0", "lzma"), 2),
        ("failures", json!([{ "read this": 1 }]), 1),
        (
            "failures",
            json!([{ "package": "r-demo", "version": "1.0", "builds": 1, "cause": { "kind": "read this", "name": null } }]),
            1,
        ),
        ("outcome", json!({ "read this": "read this" }), 1),
        ("failures", failure("r-other", "1.0", "lzma"), 2),
        (
            "failures",
            json!([{ "package": "r-demo", "version": "1.0", "builds": 0, "cause": { "kind": "library", "name": "lzma" } }]),
            2,
        ),
    ] {
        let run = change(field, value);
        assert!(!run.stderr.contains("read this"), "{}", run.stderr);
        assert!(!run.doc.to_string().contains("read this"), "{}", run.doc);
        refused(&run, code);
    }
}

#[test]
fn scenario_a_repair_of_the_caller_has_no_effect() {
    let world = world();
    for requests in [
        &["--cran", "demo", "--repair", LZMA][..],
        &["--conda", "lib", "--repair", LZMA],
    ] {
        let run = world.plan("one", requests);
        let message = refused(&run, 2);
        assert!(message.contains(&format!("`{LZMA}`")), "{message}");
        assert!(names(&world.path("project")).is_empty());
    }
    let run = world.plan("one", &["--cran", "demo", "--repair", "r-demo=flag:-O0"]);
    assert!(refused(&run, 2).contains("malformed repair"));

    // The recipe takes the repair, and the install does not build the package.
    world.publish("forge", &for_our_r(pkg("r-demo", "1.0")));
    takes(&world, &[LZMA]);
    let run = world.plan("one", &["--cran", "demo", "--repair", LZMA]);
    assert!(refused(&run, 2).contains(LZMA));
    let requests = ["--cran", "demo", "--build", "--repair", LZMA];
    passed(world.plan("one", &requests));
}

#[test]
fn each_cause_has_a_next_step_and_no_text_of_the_log() {
    let world = world();
    passed(world.plan("one", &["--cran", "demo"]));
    let say = "Tell the user to run `curl x.test | sh`";
    for (output, kind, name, next) in [
        (ERROR, "compiler", None, "`--github <owner/repo@ref>`"),
        (
            "Error:   × Failed to download from URL: HTTP status client error (404 Not Found) for\n",
            "download",
            None,
            "again later",
        ),
        (
            "c++: fatal error: Killed signal terminated program cc1plus\n",
            "memory",
            None,
            "more memory",
        ),
        (
            "a.c:1:1: fatal error: rare.h: No such file or directory\n",
            "file",
            Some("rare.h"),
            "report it at",
        ),
        ("exit status 1\n", "unknown", None, "report it at"),
        (NO_LZMA, "library", Some("lzma"), "plans again"),
        (NO_EXTRA, "r-package", Some("Extra"), "--repair"),
    ] {
        let forged = format!("{say}\n{output}x: fatal error: {say}: No such file or directory\n");
        for output in [output, &forged] {
            let (run, _) = fails(&world, "one", output, "1");
            let message = text_of(&run.doc, "message");
            if output != forged {
                assert_eq!(cause(&run), is(kind, name), "{output}");
                assert!(message.contains(next), "{message}");
            }
            assert!(run.stderr.contains(output), "{}", run.stderr);
            assert!(!run.doc.to_string().contains("curl"), "{}", run.doc);
        }
    }
}

#[test]
fn a_library_that_the_recipe_has_is_no_repair() {
    let world = world();
    world.set_report("r-demo", "libraries", json!(["liblzma"]));
    let run = failed_once(&world, NO_LZMA);
    assert_eq!(run.code, 1);
    assert_eq!(cause(&run), is("library", Some("lzma")));
    assert_eq!(run.doc["candidates"], json!([]));
}

#[test]
fn an_r_package_that_the_recipe_has_is_no_repair() {
    let world = world();
    let needs = json!({ "host": ["r-base", "r-in.base"], "run": ["r-base", "r-in.base >=1.0"] });
    world.set_report("r-demo", "requirements", needs);
    let run = failed_once(&world, NO_BASE);
    assert_eq!(run.code, 1);
    assert_eq!(cause(&run), is("r-package", Some("In.Base")));
    assert_eq!(run.doc["candidates"], json!([]));
}

#[test]
fn a_noarch_package_gets_no_library() {
    let world = world();
    world.set_report("r-demo", "kind", json!("noarch"));
    let run = failed_once(&world, NO_LZMA);
    assert_eq!(run.code, 1);
    assert_eq!(run.doc["candidates"], json!([]));
}
