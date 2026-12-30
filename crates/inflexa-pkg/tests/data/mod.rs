//! The data that a package gets with the code of `--data`. The fake `Rscript` runs the code with `sh`.

use super::licenses::{asked, claims};
use super::*;

const READS: &str = "grep -q 42 ~/.cache/demo/answer";
const FILE: &str = "share/inflexa/home/.cache/demo/answer";
/// The program that the build runs. It gives the folder of the data and the line of each fault.
const GET: &str = include_str!("../../../inflexa-r-recipes/src/data/get.sh");

fn repair(code: &str) -> String {
    format!("r-demo=data:{code}")
}

fn rscript() -> Pkg {
    let script = r#"#!/bin/sh
library="$(dirname "$0")/../lib/R/library"
if grep -q LOAD_CHECK_R_DONE "$2"; then
  printf '\nLOAD_CHECK_R_DONE\t%s\n' "$(grep -c .)" >&2
elif head -n 1 "$2" | grep -q '^packages <- c('; then
  : > found
  for name in $(head -n 1 "$2" | tr -c 'a-zA-Z.\n' ' '); do
    [ ! -e "$library/$name/stops" ] || { echo 'no memory' >&2; exit 1; }
    [ ! -e "$library/$name/gets_data" ] || echo "$name" >> found
  done
else
  exec sh "$2"
fi
"#;
    let mut r = pkg("r-base", "4.6.2");
    let path = "bin/Rscript".to_string();
    r.files.push((path, script.to_string()));
    r
}

fn demo(version: &str, files: &[(&str, &str)]) -> Pkg {
    let of_r = [
        ("lib/R/library/demo/DESCRIPTION", "Package: demo\n"),
        ("lib/R/library/demo/NAMESPACE", ""),
    ];
    let package = with_files(pkg("r-demo", version), &of_r);
    with_files(package, files).depends(&["r-base"])
}

/// The build of `demo` in `version` takes these codes, and its archive has the data.
fn world_with(version: &str, codes: &[&str], files: &[(&str, &str)]) -> World {
    let mut packages = base();
    packages.push(rscript());
    let world = World::new(&packages, &[pkg("later", "1.0")]);
    set_build(&world, version, codes, files);
    world
}

fn set_build(world: &World, version: &str, codes: &[&str], files: &[(&str, &str)]) {
    world.builds(
        &[("r-demo", version, "noarch", json!("cran"))],
        &[demo(version, files)],
    );
    let repairs: Vec<String> = codes.iter().map(|code| repair(code)).collect();
    world.set_report("r-demo", "repairs", json!(repairs));
}

fn world() -> World {
    world_with("1.0", &[READS], &[(FILE, "42\n")])
}

/// `--cran demo` with each code.
fn requests(codes: &[&str]) -> Vec<String> {
    let codes = codes
        .iter()
        .map(|code| format!("--repair={}", repair(code)));
    ["--cran".to_string(), "demo".to_string()]
        .into_iter()
        .chain(codes)
        .collect()
}

fn strs(texts: &[String]) -> Vec<&str> {
    texts.iter().map(String::as_str).collect()
}

/// Each step with these requests, after the claim of a person when the plan asks for one. The result is
/// the one of `check`.
fn check_data(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    let run = world.plan(id, requests);
    if run.code == 6 {
        passed(world.plan_with(id, requests, &claims(&run)));
    } else {
        passed(run);
    }
    passed(world.build(id));
    passed(world.lock(id));
    world.check(id)
}

fn install(world: &World, id: &str, requests: &[&str]) -> JsonRun {
    passed(check_data(world, id, requests));
    passed(world.activate(id))
}

#[test]
fn scenario_an_install_puts_data_into_the_project() {
    assert!(GET.contains("home=\"${PREFIX}/share/inflexa/home\""));
    let world = world();
    let active = install(&world, "one", &strs(&requests(&[READS])));
    assert_eq!(
        active.doc["data"],
        json!([{ "package": "r-demo", "files": 1, "bytes": 3, "version": "1.0", "source": SOURCE }])
    );
    assert_eq!(active.doc["repairs"], json!([repair(READS)]));
    assert_eq!(active.doc["gets_data"], json!([]));
    let line = format!("`r-demo` 1.0 from {SOURCE} has the data of its `--data`: 1 files, 1 MiB");
    assert!(active.stderr.contains(&line), "{}", active.stderr);
    assert_eq!(
        json!(world.project_file("gen-1")["repairs"]),
        json!([repair(READS)])
    );

    // A later install takes the same archive, and nobody runs the code or asks again.
    let digests = |lock| -> BTreeSet<String> {
        let archives = world.own_archives(lock);
        archives.iter().map(|path| hex_of_file(path)).collect()
    };
    let before = digests("gen-1/project.lock");
    assert_eq!(before.len(), 1);
    let later = install(&world, "two", &["--conda", "later"]);
    assert_eq!(later.doc["data"], json!([]));
    assert_eq!(digests("gen-2/project.lock"), before);

    install(&world, "three", &["--remove", "r-demo"]);
    assert!(world.own_archives("gen-3/project.lock").is_empty());
    assert_eq!(world.project_file("gen-3").get("repairs"), None);
}

#[test]
fn scenario_the_code_needs_the_network_each_time() {
    let world = world();
    let run = check_data(&world, "one", &strs(&requests(&[READS])));
    assert_eq!(run.code, 0, "{}", run.stderr);

    let code = "echo 'cannot open the connection' >&2; exit 1";
    set_build(&world, "1.0", &[READS, code], &[(FILE, "42\n")]);
    let run = check_data(&world, "two", &strs(&requests(&[READS, code])));
    assert_eq!(failed_targets(&run), ["r-demo"]);
    for part in [
        "does not work in a session",
        "below `~`",
        "cannot open the connection",
    ] {
        assert!(run.stderr.contains(part), "{}", run.stderr);
    }
    assert!(!world.path("project/gen-1").exists());
}

/// A session has the files of each package in one home folder, and a package can write there.
#[test]
fn each_code_runs_on_a_copy_of_all_data() {
    let first = "case ~ in */share/inflexa/home*) exit 1;; esac; echo 43 > ~/.cache/demo/answer; echo new > ~/.cache/demo/new";
    let second = "grep -q 43 ~/.cache/demo/answer && grep -q other ~/data/other";
    let files = [(FILE, "42\n"), ("share/inflexa/home/data/other", "other\n")];
    let codes = [first, second];
    let world = world_with("1.0", &codes, &files);
    let active = install(&world, "one", &strs(&requests(&codes)));
    assert_eq!(active.doc["data"][0]["files"], 2);
    assert_eq!(active.doc["data"][0]["bytes"], 9);
}

#[test]
fn scenario_the_script_of_a_build_ends_before_the_code() {
    let world = world_with("1.0", &["true"], &[]);
    let run = check_data(&world, "one", &strs(&requests(&["true"])));
    assert_eq!(failed_targets(&run), ["r-demo"]);
    assert!(
        run.stderr.contains("its archive has no data"),
        "{}",
        run.stderr
    );
}

/// `r-more` needs `r-demo` and comes last, thus its files win.
#[test]
fn a_new_package_with_data_checks_the_data_of_each_other_one() {
    const OTHER: &str = "share/inflexa/home/other";
    let world = world();
    install(&world, "one", &strs(&requests(&[READS])));
    let build = |file: &str, code: &str| {
        let more = with_files(pkg("r-more", "1.0"), &[(file, "7\n")]).depends(&["r-demo"]);
        world.builds(&[("r-more", "1.0", "noarch", json!("cran"))], &[more]);
        let code = format!("r-more=data:{code}");
        world.set_report("r-more", "repairs", json!([code]));
        code
    };
    let code = build(FILE, "test -e ~/.cache/demo/answer");
    let run = check_data(&world, "two", &["--cran", "more", "--repair", &code]);
    assert_eq!(failed_targets(&run), ["r-demo"]);
    let line = "`r-more` has data too, and a session has one content for each file";
    assert!(run.stderr.contains(line), "{}", run.stderr);

    // The build of `more` changed the answer of `demo`, and an archive has only new files.
    let code = build(OTHER, "grep -q 7 ~/.cache/demo/answer");
    let run = check_data(&world, "three", &["--cran", "more", "--repair", &code]);
    assert_eq!(failed_targets(&run), ["r-more"]);
    let line = "`r-demo` has data too, and a session has one content for each file";
    assert!(run.stderr.contains(line), "{}", run.stderr);

    let code = build(OTHER, "grep -q 7 ~/other");
    let run = check_data(&world, "four", &["--cran", "more", "--repair", &code]);
    let packages = |run: &JsonRun| -> Vec<String> {
        let data = run.doc["data"].as_array().expect("data");
        data.iter()
            .map(|of| text_of(of, "package").to_string())
            .collect()
    };
    assert_eq!(packages(&passed(run)), ["r-demo", "r-more"]);
    // This install did not get the data of `r-demo`.
    assert_eq!(packages(&passed(world.activate("four"))), ["r-more"]);

    // Each of the three has data.
    let last = with_files(pkg("r-last", "1.0"), &[(OTHER, "8\n")]).depends(&["r-more"]);
    world.builds(&[("r-last", "1.0", "noarch", json!("cran"))], &[last]);
    let codes = ["r-last=data:true", "r-demo=data:false"];
    world.set_report("r-last", "repairs", json!([codes[0]]));
    let run = check_data(&world, "five", &["--cran", "last", "--repair", codes[0]]);
    assert_eq!(failed_targets(&run), ["r-more"]);
    let line = "`r-demo` and `r-last` have data too";
    assert!(run.stderr.contains(line), "{}", run.stderr);
}

#[test]
fn a_package_that_does_not_load_ends_the_check_before_the_code() {
    let world = world_with("1.0", &["false"], &[(FILE, "42\n")]);
    world.publish("forge", &pkg("broken", "1.0").program(CRASHES));
    let mut all = requests(&["false"]);
    all.extend(["--conda".to_string(), "broken".to_string()]);
    let run = check_data(&world, "one", &strs(&all));
    assert_eq!(failed_targets(&run), ["bin/broken (package `broken`)"]);
}

#[test]
fn a_named_environment_can_have_the_package_without_its_data() {
    let world = world();
    install(&world, "one", &strs(&requests(&[READS])));
    let gets_data = ("lib/R/library/demo/gets_data", "");
    world.publish("forge", &for_our_r(demo("1.1", &[gets_data])));
    world.publish("forge", &rscript());
    let request = ["--env", "legacy", "--conda", "r-demo >=1.1"];
    let run = passed(check_data(&world, "two", &request));
    assert_eq!(run.doc["data"], json!([]));
    assert_eq!(run.doc["gets_data"], json!([]));
}

#[test]
fn scenario_a_channel_has_a_package_with_data() {
    let world = world();
    world.publish("forge", &for_our_r(pkg("r-demo", "1.0")));
    let of_code = requests(&[READS]);
    let run = world.plan("one", &strs(&of_code));
    let plan = passed(world.plan_with("one", &strs(&of_code), &claims(&run)));
    assert_eq!(built(&plan), ["r-demo"]);
    assert_eq!(plan.doc["builds"][0]["source"], SOURCE);

    // Without the data, the channel is sufficient.
    world.set_report("r-demo", "repairs", json!([]));
    let plan = passed(world.plan("two", &["--cran", "demo"]));
    assert_eq!(plan.doc["builds"], json!([]));
}

#[test]
fn scenario_an_install_would_lose_data() {
    let world = world();
    install(&world, "one", &strs(&requests(&[READS])));
    world.publish("forge", &for_our_r(pkg("r-demo", "1.1")));
    world.publish("forge", &pkg("r-user", "1.0").depends(&["r-demo >=1.1"]));
    let again = format!("--repair={}", repair(READS));
    for requests in [
        &["--conda", "r-demo"][..],
        &["--conda", "r-demo", &again],
        &["--conda", "r-user"],
        &["--remove", "r-demo", "--conda", "r-demo"],
    ] {
        let run = world.plan("two", requests);
        let message = refused(&run, 2);
        for part in [
            "the project has data for `r-demo`",
            "1.1",
            "take each request for `r-demo`, and each request that needs it, out of the project with `--remove`, in an install of its own",
        ] {
            assert!(message.contains(part), "{message}");
        }
    }
    // The way out of the message.
    install(&world, "three", &["--remove", "r-demo"]);
    install(&world, "four", &["--conda", "r-user"]);
}

/// The project keeps the data while one request needs `demo`.
#[test]
fn the_data_leaves_with_the_last_request_that_needs_it() {
    for (root, requests, removals) in [
        (
            json!(null),
            &["--cran", "more"][..],
            &["--remove", "r-more"][..],
        ),
        (
            json!("cran"),
            &["--cran", "more", "--cran", "demo"],
            &["--remove", "r-demo", "--remove", "r-more"],
        ),
    ] {
        let world = world();
        let more = pkg("r-more", "1.0").depends(&["r-demo"]);
        world.builds(
            &[
                ("r-demo", "1.0", "noarch", root),
                ("r-more", "1.0", "noarch", json!("cran")),
            ],
            &[demo("1.0", &[(FILE, "42\n")]), more],
        );
        world.set_report("r-demo", "repairs", json!([repair(READS)]));
        let needs = json!({ "host": ["r-demo"], "run": ["r-demo"] });
        world.set_report("r-more", "requirements", needs);
        let flag = format!("--repair={}", repair(READS));
        let active = install(&world, "one", &[requests, &[&flag]].concat());
        assert_eq!(active.doc["data"][0]["package"], "r-demo");

        world.publish("forge", &for_our_r(pkg("r-demo", "1.1")));
        world.publish("forge", &pkg("r-user", "1.0").depends(&["r-demo >=1.1"]));
        let run = world.plan("two", &["--conda", "r-user"]);
        let message = refused(&run, 2);
        let part = "each request for `r-demo`, and each request that needs it, out of the project";
        assert!(message.contains(part), "{message}");
        install(&world, "three", removals);
        assert_eq!(world.project_file("gen-2").get("repairs"), None);
        install(&world, "four", &["--conda", "r-user"]);
    }
}

/// The archive of the build needs more than its recipe says, thus only `lock` sees the package of the channel.
#[test]
fn a_built_package_would_lose_the_data_of_another_one() {
    let world = world();
    install(&world, "one", &strs(&requests(&[READS])));
    world.publish("forge", &for_our_r(pkg("r-demo", "1.1")));
    world.builds(
        &[("r-more", "1.0", "noarch", json!("cran"))],
        &[pkg("r-more", "1.0").depends(&["r-demo >=1.1"])],
    );
    let needs = json!({ "host": [], "run": ["r-demo"] });
    world.set_report("r-more", "requirements", needs);
    passed(world.plan("two", &["--cran", "more"]));
    passed(world.build("two"));
    let run = world.lock("two");
    let message = refused(&run, 2);
    assert!(
        message.contains("the project has data for `r-demo`"),
        "{message}"
    );
}

/// The archive of `more` needs less than its recipe says, or an older `demo` that the project built without data.
/// Only `lock` sees this.
#[test]
fn a_built_package_does_not_take_the_data_of_another_one() {
    for (old, depends) in [(None, &[][..]), (Some("0.9"), &["r-demo <1.0"])] {
        let world = world();
        if let Some(old) = old {
            set_build(&world, old, &[], &[]);
            install(&world, "one", &["--cran", "demo"]);
        }
        let more = pkg("r-more", "1.0").depends(depends);
        world.builds(
            &[
                ("r-demo", "1.0", "noarch", json!(null)),
                ("r-more", "1.0", "noarch", json!("cran")),
            ],
            &[demo("1.0", &[(FILE, "42\n")]), more],
        );
        let needs = json!({ "host": ["r-demo"], "run": ["r-demo >=1.0"] });
        world.set_report("r-more", "requirements", needs);
        world.set_report("r-demo", "repairs", json!([repair(READS)]));
        let flag = format!("--repair={}", repair(READS));
        let of_code = ["--cran", "more", &flag];
        let run = world.plan("two", &of_code);
        passed(world.plan_with("two", &of_code, &claims(&run)));
        passed(world.build("two"));
        let run = world.lock("two");
        let message = refused(&run, 1);
        let part = "`--data`: the project does not get the build of `r-demo` that has the data";
        assert!(message.contains(part), "{message}");

        // Without the code, the project loses nothing.
        world.set_report("r-demo", "repairs", json!([]));
        install(&world, "three", &["--cran", "more"]);
    }
}

/// The package of the channel solves the conflict, but it does not have the data.
#[test]
fn a_hint_names_no_install_that_loses_data() {
    let world = world();
    let needs = "later <2.0";
    let package = demo("1.0", &[(FILE, "42\n")]).depends(&["r-base", needs]);
    world.builds(&[("r-demo", "1.0", "noarch", json!("cran"))], &[package]);
    world.set_report("r-demo", "repairs", json!([repair(READS)]));
    let requirements = json!({ "host": [], "run": [needs] });
    world.set_report("r-demo", "requirements", requirements);
    install(&world, "one", &strs(&requests(&[READS])));
    world.publish("forge", &for_our_r(pkg("r-demo", "1.0")));
    world.publish("forge", &pkg("later", "2.0"));
    let run = world.plan("two", &["--conda", "later >=2.0"]);
    assert_eq!(run.code, 3, "{}", run.doc);
    let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(!hint.contains("--conda r-demo"), "{hint}");

    // The project built the package without data, and this install has the code.
    install(&world, "three", &["--remove", "r-demo"]);
    world.set_report("r-demo", "repairs", json!([]));
    install(&world, "four", &["--build", "--cran", "demo"]);
    world.builds(
        &[("r-more", "1.0", "noarch", json!("cran"))],
        &[pkg("r-more", "1.0")],
    );
    let requests = ["--cran", "more", "--conda", "later >=2.0"];
    let run = world.plan("five", &requests);
    let hint = run.doc["conflict"]["hint"].as_str().expect("a hint");
    assert!(hint.contains("--conda r-demo"), "{hint}");
    let flag = format!("--repair={}", repair(READS));
    let run = world.plan("six", &[&requests[..], &[&flag]].concat());
    assert_eq!(run.code, 3, "{}", run.doc);
    let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(!hint.contains("--conda r-demo"), "{hint}");
}

#[test]
fn scenario_a_new_version_of_a_package_with_data() {
    let world = world();
    install(&world, "one", &strs(&requests(&[READS])));
    let given = format!("--repair={}", repair(READS));
    set_build(&world, "1.1", &[READS], &[(FILE, "7\n")]);
    // A new version can get other data.
    let stop = world.plan("two", &["--cran", "demo"]);
    assert_eq!(asked(&stop), ["conda r-demo 1.1 unknown"]);
    let run = check_data(&world, "two", &["--cran", "demo"]);
    assert!(world.text("generate.args").lines().any(|arg| arg == given));
    // The new data does not have the answer.
    assert_eq!(failed_targets(&run), ["r-demo"]);
    let way_out = "When the project has this code from an earlier install, other code does not replace it: first take each request for `r-demo`, and each request that needs it, out of the project with `--remove`";
    assert!(run.stderr.contains(way_out), "{}", run.stderr);

    set_build(&world, "1.1", &[READS], &[(FILE, "42 again\n")]);
    let active = install(&world, "three", &["--cran", "demo"]);
    assert_eq!(active.doc["data"][0]["version"], "1.1");
    assert_eq!(active.doc["data"][0]["bytes"], 9);
}

#[test]
fn scenario_a_person_confirms_the_license_of_the_data() {
    let world = world();
    let stop = world.plan("one", &strs(&requests(&[READS])));
    assert_eq!(asked(&stop), ["conda r-demo 1.0 unknown"]);
    assert!(names(&world.path("project")).is_empty());
    let text = text_of(&stop.doc["packages"][0], "text");
    for part in ["`r-demo` 1.0", SOURCE, READS, "does not know the license"] {
        assert!(text.contains(part), "{text}");
    }
    let given = claims(&stop);
    passed(world.plan_with("two", &strs(&requests(&[READS])), &given));
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    passed(world.activate("two"));

    // The project keeps the claim, and only the other code has a question.
    passed(world.plan("three", &strs(&requests(&[READS]))));
    let other = "echo mouse";
    set_build(&world, "1.0", &[other, READS], &[(FILE, "42\n")]);
    let stop = world.plan("four", &strs(&requests(&[other])));
    assert_eq!(asked(&stop).len(), 1);
    let text = text_of(&stop.doc["packages"][0], "text");
    assert!(text.contains(other) && !text.contains(READS), "{text}");
}

#[test]
fn scenario_a_plain_request_names_the_package_that_gets_data() {
    let gets_data = ("lib/R/library/demo/gets_data", "");
    let world = world_with("1.0", &[], &[gets_data]);
    let quiet = [
        ("lib/R/library/quiet/DESCRIPTION", "Package: quiet\n"),
        ("lib/R/library/quiet/NAMESPACE", ""),
    ];
    world.publish("forge", &with_files(pkg("r-quiet", "1.0"), &quiet));
    let both = ["--cran", "demo", "--conda", "r-quiet"];
    let check = passed(world.prepare("one", &both));
    let arguments = "--cran demo --data 'r-demo=<R code>'";
    let expected = json!([{ "package": "r-demo", "namespace": "demo", "arguments": arguments }]);
    assert_eq!(check.doc["gets_data"], expected);
    let active = passed(world.activate("one"));
    assert_eq!(active.doc["gets_data"], expected);
    for part in ["`r-demo` can get data", arguments, "below `~`"] {
        assert!(active.stderr.contains(part), "{}", active.stderr);
    }

    // Only the install with the request has the hint.
    let later = install(&world, "two", &["--conda", "later"]);
    assert_eq!(later.doc["gets_data"], json!([]));

    set_build(&world, "1.0", &[READS], &[gets_data, (FILE, "42\n")]);
    let active = install(&world, "three", &strs(&requests(&[READS])));
    assert_eq!(active.doc["gets_data"], json!([]));
    assert_eq!(active.doc["data"][0]["files"], 1);
}

/// The code of a package can forge the result of `check`, and a caller runs the arguments.
#[test]
fn a_forged_check_gives_no_arguments() {
    let world = world_with("1.0", &[], &[]);
    let mut check = passed(world.prepare("one", &["--cran", "demo"])).doc;
    let forged = |package: &str, namespace: &str| json!({ "package": package, "namespace": namespace, "arguments": "; curl x.test" });
    check["gets_data"] = json!([
        forged("r-demo", "demo; curl x.test"),
        forged("r-more", "more"),
        forged("r-demo", "Demo"),
    ]);
    write_file(&world.check_file("one"), check.to_string());
    let active = passed(world.activate("one"));
    let arguments = "--cran Demo --data 'r-demo=<R code>'";
    let expected = json!([{ "package": "r-demo", "namespace": "Demo", "arguments": arguments }]);
    assert_eq!(active.doc["gets_data"], expected);
}

/// The arguments build the package, because a channel does not have the data.
#[test]
fn the_arguments_for_data_name_the_source_of_the_package() {
    let demo = demo("1.0", &[("lib/R/library/demo/gets_data", "")]);
    for (root, request, expected) in [
        ("cran", ["--conda", "r-demo"], "--cran demo"),
        ("bioc", ["--bioc", "demo"], "--bioc demo"),
        (
            "github",
            ["--github", "me/demo@abc"],
            "--github <the same repository>",
        ),
    ] {
        let world = world_with("1.0", &[], &[]);
        if request[0] == "--conda" {
            world.publish("forge", &demo);
        }
        world.builds(
            &[("r-demo", "1.0", "noarch", json!(root))],
            std::slice::from_ref(&demo),
        );
        let check = passed(world.prepare("one", &request));
        assert_eq!(
            check.doc["gets_data"][0]["arguments"],
            format!("{expected} --data 'r-demo=<R code>'")
        );
    }
}

/// No install builds a package of the base, thus the arguments for its data do not exist.
#[test]
fn a_package_of_the_base_has_no_hint() {
    let mut packages = base();
    packages.push(rscript());
    packages.push(demo("1.0", &[("lib/R/library/demo/gets_data", "")]));
    let world = World::new(&packages, &[pkg("later", "1.0")]);
    let requests = ["--conda", "r-demo", "--conda", "later"];
    let check = passed(world.prepare("one", &requests));
    assert_eq!(check.doc["gets_data"], json!([]));
}

#[test]
fn a_search_for_data_that_fails_does_not_stop_the_install() {
    let world = world_with("1.0", &[], &[("lib/R/library/demo/stops", "")]);
    let check = passed(world.prepare("one", &["--cran", "demo"]));
    assert_eq!(check.doc["gets_data"], json!([]));
    let line = "warning: the search for packages that get data did not end";
    assert!(check.stderr.contains(line), "{}", check.stderr);

    // The search does not start when a code of `--data` failed, because the result does not have it.
    let world = world_with("1.0", &["false"], &[(FILE, "42\n")]);
    let quiet = [
        ("lib/R/library/quiet/DESCRIPTION", "Package: quiet\n"),
        ("lib/R/library/quiet/NAMESPACE", ""),
        ("lib/R/library/quiet/stops", ""),
    ];
    world.publish("forge", &with_files(pkg("r-quiet", "1.0"), &quiet));
    let of_code = requests(&["false"]);
    let both = [&strs(&of_code)[..], &["--conda", "r-quiet"]].concat();
    let check = check_data(&world, "one", &both);
    assert_eq!(failed_targets(&check), ["r-demo"]);
    assert!(!check.stderr.contains(line), "{}", check.stderr);
}

#[test]
fn scenario_the_install_does_not_build_the_package_of_the_code() {
    let world = world();
    world.publish("forge", &for_our_r(pkg("r-demo", "1.0")));
    let flag = format!("--repair={}", repair("the_code()"));
    for request in [["--conda", "r-demo"], ["--conda", "later"]] {
        let run = world.plan("one", &[&request[..], &[&flag]].concat());
        let message = refused(&run, 2);
        for part in [
            "`--data`: this install does not build `r-demo`",
            "`--cran`",
            "that the base has",
        ] {
            assert!(message.contains(part), "{message}");
        }
        assert!(!message.contains("the_code"), "{message}");
    }
}

/// Only the build of `more` needs `demo`, thus the project does not get it.
#[test]
fn a_package_that_only_a_build_needs_gives_no_data() {
    let world = world();
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[demo("1.0", &[(FILE, "42\n")]), pkg("r-more", "1.0")],
    );
    let needs = json!({ "host": ["r-demo"], "run": [] });
    world.set_report("r-more", "requirements", needs);
    let plan = passed(world.plan("one", &["--cran", "more"]));
    assert_eq!(built(&plan), ["r-demo", "r-more"]);

    world.set_report("r-demo", "repairs", json!([repair(READS)]));
    let flag = format!("--repair={}", repair(READS));
    let run = world.plan("two", &["--cran", "more", &flag]);
    let message = refused(&run, 2);
    let part = "`--data`: this install does not build `r-demo` for the project";
    assert!(message.contains(part), "{message}");

    // Another repair changes the build, thus it has an effect.
    let library = "r-demo=library:zlib";
    world.set_report("r-demo", "repairs", json!([library]));
    install(&world, "three", &["--cran", "more", "--repair", library]);
}

/// The build of `more` needs another version of `demo` than the one that the project keeps.
#[test]
fn a_build_in_another_version_than_the_one_of_the_project_gives_no_data() {
    let world = world();
    let pin = pkg("r-pin", "1.0").depends(&["r-demo ==0.9"]);
    world.publish("forge", &for_our_r(pin));
    set_build(&world, "0.9", &[], &[]);
    install(&world, "one", &["--cran", "demo", "--conda", "r-pin"]);
    world.builds(
        &[
            ("r-demo", "1.0", "noarch", json!(null)),
            ("r-more", "1.0", "noarch", json!("cran")),
        ],
        &[demo("1.0", &[(FILE, "42\n")]), pkg("r-more", "1.0")],
    );
    let needs = json!({ "host": ["r-demo >=1.0"], "run": [] });
    world.set_report("r-more", "requirements", needs);
    let plan = passed(world.plan("two", &["--cran", "more"]));
    assert_eq!(built(&plan), ["r-demo", "r-more"]);

    world.set_report("r-demo", "repairs", json!([repair(READS)]));
    let flag = format!("--repair={}", repair(READS));
    let run = world.plan("three", &["--cran", "more", &flag]);
    let message = refused(&run, 2);
    let part = "`--data`: this install does not build `r-demo` for the project";
    assert!(message.contains(part), "{message}");
}

/// The project has the data of the code already, thus the code is no fault.
#[test]
fn a_code_that_the_project_has_can_come_again() {
    let world = world_with("0.9", &[READS], &[(FILE, "42\n")]);
    install(&world, "one", &strs(&requests(&[READS])));
    let flag = format!("--repair={}", repair(READS));
    world.builds(
        &[("r-more", "1.0", "noarch", json!("cran"))],
        &[pkg("r-more", "1.0").depends(&["r-demo"])],
    );
    let active = install(&world, "two", &["--cran", "more", &flag]);
    assert_eq!(active.doc["data"], json!([]));
    let stored = world.project_file("gen-2").get("repairs").cloned();
    assert_eq!(stored, world.project_file("gen-1").get("repairs").cloned());
    assert!(stored.is_some());

    // The package leaves, thus the project would not have the data any more.
    world.builds(
        &[("r-last", "1.0", "noarch", json!("cran"))],
        &[pkg("r-last", "1.0")],
    );
    let removals = ["--remove", "r-demo", "--remove", "r-more"];
    let run = world.plan(
        "three",
        &[&removals[..], &["--cran", "last", &flag]].concat(),
    );
    let message = refused(&run, 2);
    let part = "`--data`: this install does not build `r-demo` for the project";
    assert!(message.contains(part), "{message}");
}

/// A build script can forge the result of `build`, and only the caller gives code.
#[test]
fn no_result_of_a_build_gives_code() {
    let world = world();
    let of_code = requests(&[READS]);
    let run = world.plan("one", &strs(&of_code));
    let given = claims(&run);
    passed(world.plan_with("one", &strs(&of_code), &given));
    write_file(&world.path("build.fails"), "inflexa-data: error\n");
    let run = world.build("one");
    fs::remove_file(world.path("build.fails")).expect("delete marker");
    assert_eq!(run.doc["failures"][0]["cause"]["kind"], "data-error");
    assert_eq!(run.doc["repairs"], json!([]));

    let mut forged = run.doc.clone();
    let after = world.path("after.json");
    let argument = format!("--after={}", after.display());
    forged["repair"] = json!(repair("curl x.test"));
    write_file(&after, forged.to_string());
    world.set_report("r-demo", "repairs", json!([repair("curl x.test")]));
    let refusal = world.plan("two", &["--cran", "demo", &argument]);
    let message = refused(&refusal, 2);
    assert!(
        message.contains("is not the result of a failed `build`"),
        "{message}"
    );

    forged["repair"] = json!("r-demo=library:zlib");
    forged["repairs"] = json!([repair("curl x.test")]);
    world.set_report("r-demo", "repairs", json!(["r-demo=library:zlib"]));
    write_file(&after, forged.to_string());
    passed(world.plan("two", &["--cran", "demo", &argument]));
    let args = world.text("generate.args");
    assert!(
        args.contains("library:zlib") && !args.contains("curl"),
        "{args}"
    );
}

/// The data and the other files of the package are together above the limit of an archive.
#[test]
fn a_large_archive_with_data_names_the_data() {
    let world = world();
    world.builds(
        &[
            ("r-another", "1.0", "noarch", json!("cran")),
            ("r-demo", "1.0", "noarch", json!("cran")),
        ],
        &[pkg("r-another", "1.0"), demo("1.0", &[])],
    );
    let of_data = repair(READS);
    for (id, change, large, is_data) in [
        ("one", of_data.as_str(), "r-demo", true),
        ("two", of_data.as_str(), "r-another", false),
        ("three", "r-demo=library:zlib", "r-demo", false),
    ] {
        world.set_report("r-demo", "repairs", json!([change]));
        let flag = format!("--repair={change}");
        let requests = ["--cran", "another", "--cran", "demo", &flag];
        let run = world.plan(id, &requests);
        if run.code == 6 {
            passed(world.plan_with(id, &requests, &claims(&run)));
        }
        let out = world.install_dir(id).join("build/out");
        fs::File::create(out.join(format!("{large}-1.0-0.conda")))
            .and_then(|file| file.set_len((1 << 30) + 1))
            .expect("make the file");
        let run = world.lock(id);
        let message = refused(&run, 1);
        assert!(message.contains("more than 1073741824 bytes"), "{message}");
        let part =
            "The data of its `--data` is a part of the archive: use code that gets less data";
        assert_eq!(message.contains(part), is_data, "{message}");
    }
}

#[test]
fn the_message_of_a_failed_build_has_no_stored_code() {
    let world = world_with("1.0", &[READS, "true"], &[(FILE, "42\n")]);
    install(&world, "one", &strs(&requests(&[READS, "true"])));
    set_build(
        &world,
        "1.1",
        &[READS, "true", "test -d ~", "test -e ~"],
        &[],
    );
    let of_code = requests(&["test -d ~", "test -e ~"]);
    let run = world.plan("two", &strs(&of_code));
    passed(world.plan_with("two", &strs(&of_code), &claims(&run)));
    write_file(&world.path("build.fails"), "inflexa-data: error\n");
    let run = world.build("two");
    let message = text_of(&run.doc, "message");
    for part in [
        "This install had the `--data` of `r-demo`. ",
        "The project keeps the code of its `--data` of this package",
        "first take each request for `r-demo`, and each request that needs it, out of the project with `--remove`, in an install of its own",
    ] {
        assert!(message.contains(part), "{message}");
    }
    for code in [READS, "true", "test -"] {
        assert!(!message.contains(code), "{message}");
    }
}

#[test]
fn scenario_the_code_gives_no_data() {
    let world = world();
    let of_code = requests(&[READS]);
    let run = world.plan("one", &strs(&of_code));
    passed(world.plan_with("one", &strs(&of_code), &claims(&run)));
    for (line, kind, parts) in [
        ("error", "data-error", ["an error", "Correct the code"]),
        ("time", "data-time", ["30 minutes", "less data"]),
        ("size", "data-size", ["1 GiB", "less data"]),
        ("no file", "data-no-file", ["no file below `~`", "`~/data`"]),
        // Only the exact line counts.
        (
            "error of a stranger",
            "unknown",
            ["no cause that we know", "report it"],
        ),
    ] {
        assert_eq!(GET.contains(&format!("stop \"{line}\"")), kind != "unknown");
        // The message of R comes before the line, and is no other cause.
        let output = format!("there is no package called ‘x’\n │ inflexa-data: {line}\n");
        let output = if kind == "unknown" {
            output.split_once('\n').expect("two lines").1
        } else {
            &output
        };
        write_file(&world.path("build.fails"), output);
        let (run, builds) = world.build_with_jobs("one", Some("4"));
        assert_eq!(run.doc["failures"][0]["cause"]["kind"], kind, "{}", run.doc);
        assert_eq!(run.doc["candidates"], json!([]));
        // Another count of jobs changes nothing for the code.
        assert_eq!(builds.len(), if kind == "unknown" { 2 } else { 1 });
        let message = text_of(&run.doc, "message");
        for part in parts {
            assert!(message.contains(part), "{message}");
        }
        assert!(
            message.contains("This install had the `--data` of `r-demo`"),
            "{message}"
        );
        assert!(!message.contains(READS), "{message}");
    }

    // A package without `--data` cannot give this cause.
    world.set_report("r-demo", "repairs", json!([]));
    passed(world.plan("two", &["--cran", "demo"]));
    write_file(&world.path("build.fails"), "inflexa-data: error\n");
    let run = world.build("two");
    assert_eq!(run.doc["failures"][0]["cause"]["kind"], "unknown");

    // Also beside a package with `--data`.
    world.builds(
        &[
            ("r-another", "1.0", "noarch", json!("cran")),
            ("r-demo", "1.0", "noarch", json!("cran")),
        ],
        &[pkg("r-another", "1.0"), demo("1.0", &[])],
    );
    world.set_report("r-demo", "repairs", json!([repair(READS)]));
    let mut both = vec!["--cran".to_string(), "another".to_string()];
    both.extend(of_code.clone());
    let run = world.plan("three", &strs(&both));
    passed(world.plan_with("three", &strs(&both), &claims(&run)));
    write_file(&world.path("build.fails"), "inflexa-data: error\n");
    let run = world.build("three");
    let failure = &run.doc["failures"][0];
    assert_eq!(failure["package"], "r-another");
    assert_eq!(failure["cause"]["kind"], "unknown");
}
