//! A `--pypi` request that PyPI cannot give comes from conda, when conda has the same project.

mod bioconda;

use super::*;

const REPOSITORY: &str = "https://github.com/demo/demo";

/// The digest of a source archive of the index.
fn source(project: &str, version: &str) -> String {
    hex(&compute_bytes_digest::<Sha256>(
        format!("{project} {version}").as_bytes(),
    ))
}

struct Index {
    routes: Routes,
    address: String,
}

impl Index {
    fn new() -> Self {
        let routes = Routes::default();
        let address = serve(&routes);
        Self { routes, address }
    }

    fn put(&self, path: &str, body: impl Into<Vec<u8>>) {
        let mut routes = self.routes.lock().expect("routes");
        routes.insert(path.to_string(), body.into());
    }

    /// A project with only the source archives of `versions`, and its address.
    fn sources(&self, project: &str, versions: &[&str], home: &str) {
        let files = versions.iter().map(|version| {
            let name = format!("{project}-{version}.tar.gz");
            json!({
                "filename": name,
                "url": format!("/files/{name}"),
                "hashes": { "sha256": source(project, version) },
            })
        });
        let files: Vec<Value> = files.collect();
        let list = json!({ "meta": { "api-version": "1.1" }, "name": project, "files": files });
        self.put(&format!("/simple/{project}/"), list.to_string());
        self.facts(project, versions, home);
    }

    fn facts(&self, project: &str, versions: &[&str], home: &str) {
        let releases: BTreeMap<&str, Value> = versions
            .iter()
            .map(|version| {
                let digests = json!({ "sha256": source(project, version) });
                (*version, json!([{ "digests": digests }]))
            })
            .collect();
        let facts = json!({
            "info": {
                "name": project,
                "version": versions.last(),
                "home_page": "",
                "download_url": null,
                "project_urls": { "Homepage": home },
            },
            "releases": releases,
        });
        self.put(&format!("/pypi/{project}/json"), facts.to_string());
    }
}

/// The base has Python, and conda has the packages of `forge`.
fn world(index: &Index, base: &[Pkg], forge: &[Pkg]) -> World {
    let world = World::new(&[&[python()][..], base].concat(), forge);
    world.write_config(&format!(
        "pypi_indexes = [\"http://{}/simple\"]",
        index.address
    ));
    world
}

/// A Python package of conda, with the digest of its source and the address of its metadata.
fn python_package(name: &str, version: &str, source: &str, home: &str) -> Pkg {
    let mut package = pkg(name, version).depends(&["python"]).pypi_name(name);
    let module = name.replace('-', "_");
    package.files.extend([
        (
            format!("lib/python3.12/site-packages/{module}/__init__.py"),
            String::new(),
        ),
        (
            format!("lib/python3.12/site-packages/{module}-{version}.dist-info/METADATA"),
            format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\nHome-page: {home}\n"),
        ),
    ]);
    package.recipe = Some(format!("source:\n  sha256: {source}\n"));
    package
}

/// The same project as `project` of the index, by its source archive.
fn same(project: &str, version: &str) -> Pkg {
    let digest = source(project, version);
    python_package(project, version, &digest, "https://conda.test")
}

/// The conflict is the one of a PyPI request for `name`, and the project is as before.
fn refuses(world: &World, requests: &[&str], name: &str) -> Value {
    let before = snapshot(&world.path("project"));
    let run = world.plan("no", requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let conflict = &run.doc["conflict"];
    assert_eq!(conflict["root"]["ecosystem"], "pypi", "{conflict}");
    let chain = conflict["chain"].as_array().expect("chain");
    let chain: Vec<&str> = chain.iter().map(|of| text_of(of, "name")).collect();
    assert_eq!(chain, [name], "{conflict}");
    assert_eq!(snapshot(&world.path("project")), before);
    conflict.clone()
}

/// The reason of a conflict says why the package of conda does not take the place.
fn says(conflict: &Value, why: &str) {
    says_why(conflict, why);
    assert_eq!(conflict["hint"], Value::Null, "{conflict}");
}

/// `says` with the hint that the install permits the drops and the moves of `--conda <request>`.
fn says_with_hint(conflict: &Value, why: &str, request: &str, section: &str) {
    says_why(conflict, why);
    let hint = format!(
        "the conda package `demo` gives `demo`: request `{request}` in `{section}`, not from PyPI"
    );
    assert_eq!(text_of(conflict, "hint"), hint, "{conflict}");
}

fn says_why(conflict: &Value, why: &str) {
    let reason = text_of(conflict, "reason");
    let last = reason.lines().last().expect("a reason");
    assert!(
        last.contains("of conda does not take its place") && last.contains(why),
        "{reason}"
    );
}

fn is_from_conda(world: &World, project: &str) -> bool {
    is_from_conda_in(world, "gen-1", project)
}

fn is_from_conda_in(world: &World, generation: &str, project: &str) -> bool {
    let file = world.project_file(generation);
    let has = |section: &str| {
        file.get(section)
            .is_some_and(|of| of.get(project).is_some())
    };
    assert_ne!(has("dependencies"), has("pypi-dependencies"), "{file}");
    has("dependencies")
}

#[test]
fn scenario_a_package_with_no_wheel() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    let plan = passed(world.plan("one", &["--pypi", "Demo"]));
    let sha256 = &plan.doc["from_conda"][0]["sha256"];
    let expected = json!([{
        "request": "demo",
        "environment": "default",
        "platform": PLATFORM,
        "name": "demo",
        "version": "1.0",
        "conda_version": "1.0",
        "channel": world.url("forge"),
        "newest": "2.0",
        "python": "3.12.16",
        "sha256": sha256,
    }]);
    assert_eq!(plan.doc["from_conda"], expected);
    assert_eq!(plan.doc["requests"][0]["section"], "conda");
    passed(world.build("one"));
    // `plan` downloaded the archive, and no other step does it again.
    let archive = world.path("forge/noarch/demo-1.0-0.conda");
    assert_eq!(*sha256, json!(hex_of_file(&archive)));
    fs::rename(&archive, world.path("tmp/demo.conda")).expect("move archive");
    passed(world.lock("one"));
    passed(world.check("one"));
    let active = passed(world.activate("one"));
    assert_eq!(active.doc["from_conda"], expected);
    let line = format!(
        "`--pypi demo`: no permitted version solves with the wheels of PyPI on {PLATFORM}, thus `default` has `demo` 1.0 of {}; the newest version of PyPI is 2.0\n",
        world.url("forge")
    );
    for run in [&plan, &active] {
        assert!(run.stderr.contains(&line), "{}", run.stderr);
    }
    assert!(is_from_conda(&world, "demo"));
}

#[test]
fn scenario_a_dependency_has_no_wheel() {
    let index = Index::new();
    publish_wheels(&index.routes, "demo", &["1.0"], &["part"]);
    index.facts("demo", &["1.0"], REPOSITORY);
    index.sources("part", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    world.install("one", &["--pypi", "demo"]);
    assert!(is_from_conda(&world, "demo"));
}

#[test]
fn scenario_two_packages_with_no_wheel_in_one_install() {
    let index = Index::new();
    for name in ["one", "two"] {
        index.sources(name, &["1.0"], REPOSITORY);
    }
    let world = world(&index, &[], &[same("one", "1.0"), same("two", "1.0")]);
    let plan = passed(world.plan("one", &["--pypi", "one", "--pypi", "two"]));
    let taken = plan.doc["from_conda"].as_array().expect("from_conda");
    let taken: Vec<&str> = taken.iter().map(|of| text_of(of, "name")).collect();
    assert_eq!(taken, ["one", "two"]);
}

#[test]
fn scenario_one_of_two_packages_has_no_proof() {
    let index = Index::new();
    for name in ["one", "two", "gone"] {
        index.sources(name, &["1.0"], REPOSITORY);
    }
    let other = python_package("two", "1.0", &source("other", "1.0"), "https://two.test");
    let world = world(&index, &[], &[same("one", "1.0"), other]);
    let conflict = refuses(&world, &["--pypi", "one", "--pypi", "two"], "two");
    says(&conflict, "nothing proves that the two are one project");
    let conflict = refuses(&world, &["--pypi", "gone", "--pypi", "one"], "gone");
    says(&conflict, "no `gone` of conda solves in `default`");
    refuses(
        &world,
        &["--pypi", "one", "--pypi", "zzz-absent"],
        "zzz-absent",
    );
}

#[test]
fn scenario_conda_has_no_such_package() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let mut demo = same("demo", "1.0");
    demo.depends.push("absent".to_string());
    for (forge, environment) in [(vec![], "default"), (vec![demo], "x")] {
        let world = world(&index, &[], &forge);
        let environment_of = if environment == "x" {
            &["--env", "x"][..]
        } else {
            &[]
        };
        let requests = [environment_of, &["--pypi", "demo"]].concat();
        let why = format!("no `demo` of conda solves in `{environment}`");
        let conflict = refuses(&world, &requests, "demo");
        says(&conflict, &why);
        // The last line has the reason of conda.
        says(&conflict, "candidates were found");
    }
}

/// The base gives `demo` with a conda package of another name, and `plan` does not try this name.
#[test]
fn scenario_the_base_gives_the_package_under_another_name() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let of_conda = |version| {
        let mut package = same("demo", version);
        package.name = "python-demo".to_string();
        package
    };
    let world = world(&index, &[of_conda("1.1")], &[of_conda("1.0")]);
    let conflict = refuses(&world, &["--pypi", "demo==1.0"], "demo");
    let hint = conflict["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("request `python-demo ==1.0` in `[dependencies]`"),
        "{conflict}"
    );
    passed(world.plan("one", &["--conda", "python-demo ==1.0"]));
}

/// `demo` of conda excludes another request, thus conda cannot give it either.
#[test]
fn scenario_the_conda_package_excludes_another_request() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "lib", &["1.0", "2.0"], &[]);
    let mut demo = same("demo", "1.0");
    demo.depends.push("lib <2".to_string());
    let lib = pkg("lib", "1.0").depends(&["python"]).pypi_name("lib");
    // The packages that are not the cause come before and after `demo`.
    for name in ["aaa", "one"] {
        index.sources(name, &["1.0"], REPOSITORY);
    }
    let forge = [demo, lib, same("aaa", "1.0"), same("one", "1.0")];
    let world = world(&index, &[], &forge);
    let requests = ["--pypi", "demo", "--pypi", "lib>=2"];
    says(&refuses(&world, &requests, "demo"), "`lib >=2`");
    let others = ["--pypi", "one", "--pypi", "aaa"];
    let conflict = refuses(&world, &[&requests[..], &others].concat(), "demo");
    says(&conflict, "`lib >=2`");
    // The next cause shows only after `demo` left.
    let gone = ["--pypi", "zzz-absent"];
    refuses(&world, &[&requests[..], &gone].concat(), "zzz-absent");
}

/// The order of the names does not decide which package is the cause.
#[test]
fn each_package_of_conda_can_be_the_cause() {
    let names = ["aaa", "demo", "one"];
    for cause in names {
        let index = Index::new();
        publish_wheels(&index.routes, "lib", &["1.0", "2.0"], &[]);
        let lib = pkg("lib", "1.0").depends(&["python"]).pypi_name("lib");
        let mut forge = vec![lib];
        for name in names {
            index.sources(name, &["1.0"], REPOSITORY);
            let mut package = same(name, "1.0");
            if name == cause {
                package.depends.push("lib <2".to_string());
            }
            forge.push(package);
        }
        let world = world(&index, &[], &forge);
        let requests = ["--pypi", "lib>=2"].into_iter();
        let requests = requests.chain(names.iter().flat_map(|name| ["--pypi", name]));
        let requests: Vec<&str> = requests.collect();
        says(&refuses(&world, &requests, cause), "it excludes `lib >=2`");
    }
}

#[test]
fn scenario_two_other_requests_exclude_each_other() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "lib", &["1.0", "2.0"], &[]);
    publish_wheels(&index.routes, "old", &["1.0"], &["lib<2"]);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    let requests = ["--pypi", "demo", "--pypi", "old", "--pypi", "lib>=2"];
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let chain = run.doc["conflict"]["chain"].as_array().expect("chain");
    let chain: Vec<&str> = chain.iter().map(|of| text_of(of, "name")).collect();
    assert_eq!(chain, ["lib", "old"]);
}

/// The archive that `plan` proved goes into the generation, or `lock` stops.
#[test]
fn scenario_the_channel_changes_between_plan_and_lock() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    let plan = passed(world.plan("one", &["--pypi", "demo"]));
    passed(world.build("one"));
    world.publish("forge", &same("demo", "1.0").build("1"));
    let run = world.lock("one");
    let message = refused(&run, 1);
    assert!(message.contains("`demo`"), "{message}");
    let proven = text_of(&plan.doc["from_conda"][0], "sha256");
    assert!(message.contains(proven), "{message}");
}

/// The archive stays the proven one, and its new dependency excludes a package of the base.
#[test]
fn lock_stops_when_the_conda_package_now_needs_a_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    let mut demo = same("demo", "1.0");
    demo.depends.push("part".to_string());
    let part = pkg("part", "1.0");
    let world = world(&index, &base, &[demo, part.clone(), pkg("lib", "1.0")]);
    passed(world.plan("one", &["--pypi", "demo"]));
    passed(world.build("one"));
    world.withdraw("forge", &part);
    world.publish("forge", &pkg("part", "2.0").depends(&["lib <2"]));
    let run = world.lock("one");
    let message = refused(&run, 1);
    assert!(
        message.contains("the new lock drops a package of the base, `core`"),
        "{message}"
    );
}

#[test]
fn a_drop_in_another_environment_does_not_count() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    world.set_base(&[python()], &[pkg("lib", "2.0"), core]);
    let part = pkg("part", "1.0");
    for package in [
        &pkg("lib", "1.0"),
        &part,
        &pkg("tool", "1.0").depends(&["part"]),
    ] {
        world.publish("tools", package);
    }
    passed(world.plan("one", &["--pypi", "demo", "--tool", "tool"]));
    passed(world.build("one"));
    world.withdraw("tools", &part);
    world.publish("tools", &pkg("part", "2.0").depends(&["lib <2"]));
    let lock = passed(world.lock("one"));
    assert_eq!(dropped(&lock), ["core"]);
    passed(world.plan("two", &["--pypi", "demo", "--tool", "tool"]));
}

/// A new release of a dependency moves Python, and PyPI gave its answer for the Python of `plan`.
#[test]
fn scenario_python_changes_between_plan_and_lock() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let mut demo = same("demo", "1.0");
    demo.depends.push("part".to_string());
    let part = pkg("part", "1.0");
    let world = world(&index, &[], &[demo, part.clone(), python_3_11()]);
    passed(world.plan("one", &["--pypi", "demo"]));
    passed(world.build("one"));
    world.withdraw("forge", &part);
    world.publish("forge", &pkg("part", "2.0").depends(&["python 3.11.*"]));
    let run = world.lock("one");
    let message = refused(&run, 1);
    for text in ["`demo`", "3.12.16", "3.11"] {
        assert!(message.contains(text), "{message}");
    }
}

fn python_3_11() -> Pkg {
    let mut python = python();
    python.version = "3.11.9".to_string();
    python
}

/// The conflict of an earlier package of conda that breaks a rule of its PyPI request.
fn outdated(run: &JsonRun, environment: &str, words: &[&str]) {
    outdated_of(run, "demo", environment, words);
}

fn outdated_of(run: &JsonRun, name: &str, environment: &str, words: &[&str]) {
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let conflict = &run.doc["conflict"];
    assert_eq!(conflict["root"]["ecosystem"], "conda", "{conflict}");
    assert_eq!(conflict["root"]["environment"], environment, "{conflict}");
    let chain = conflict["chain"].as_array().expect("chain");
    let chain: Vec<&str> = chain.iter().map(|of| text_of(of, "name")).collect();
    assert_eq!(chain, [name], "{conflict}");
    let reason = text_of(conflict, "reason");
    for word in words {
        assert!(reason.contains(word), "{reason}");
    }
}

/// conda permits 1.0.post1 for `>1.0`, and PEP 440 does not.
#[test]
fn scenario_a_later_request_forces_a_version_that_the_limit_excludes() {
    for (environment, name) in [(&[][..], "default"), (&["--env", "x"], "x")] {
        let index = Index::new();
        index.sources("demo", &["1.0", "1.1"], REPOSITORY);
        let tiny = pkg("tiny", "1.0").depends(&["demo <1.1"]);
        let forge = [same("demo", "1.1"), same("demo", "1.0.post1"), tiny];
        let world = world(&index, &[], &forge);
        world.install("one", &[environment, &["--pypi", "demo>1.0"]].concat());
        let before = snapshot(&world.path("project"));
        let requests = [environment, &["--conda", "tiny"]].concat();
        let run = world.plan("no", &requests);
        outdated(&run, name, &["1.0.post1", "`--pypi demo>1.0`"]);
        assert_eq!(snapshot(&world.path("project")), before);
        let hint = text_of(&run.doc["conflict"], "hint");
        assert!(
            hint.contains("add `--remove conda:demo` to the install"),
            "{hint}"
        );
        let with_hint = [&requests[..], &["--remove", "conda:demo"]].concat();
        world.install("two", &with_hint);
        let text = world.text("project/gen-2/project.toml");
        assert!(!text.contains("demo"), "{text}");
    }
}

/// The install does not solve without the earlier package either.
#[test]
fn a_removal_that_is_not_sufficient_is_no_hint() {
    let index = Index::new();
    for name in ["demo", "two"] {
        index.sources(name, &["1.0", "1.1"], REPOSITORY);
    }
    index.sources("other", &["1.0"], REPOSITORY);
    let other = python_package("other", "1.0", &source("demo", "1.0"), "");
    let forge = [
        same("demo", "1.1"),
        same("demo", "1.0.post1"),
        same("two", "1.0.post1"),
        other,
        pkg("tiny", "1.0").depends(&["demo <1.1"]),
    ];
    let world = world(&index, &[], &forge);
    world.install("one", &["--pypi", "demo>1.0"]);
    let run = world.plan("no", &["--conda", "tiny", "--pypi", "other"]);
    outdated(&run, "default", &["1.0.post1"]);
    assert_eq!(run.doc["conflict"]["hint"], Value::Null, "{}", run.doc);
    // The new request comes before the one of an earlier install.
    let requests = ["--conda", "tiny", "--pypi", "two>1.0"];
    says(&refuses(&world, &requests, "two"), "1.0.post1");
}

/// The search for the hint proves `demo` a second time, and its archive is the one of the project.
#[test]
fn a_second_proof_keeps_the_archive_of_the_project() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    index.sources("two", &["1.0", "1.1"], REPOSITORY);
    let other = python_package("two", "1.1", &source("other", "1.1"), "https://two.test");
    let tiny = pkg("tiny", "1.0").depends(&["two >=1.1"]);
    let world = world(
        &index,
        &[],
        &[same("demo", "1.0"), same("two", "1.0"), tiny],
    );
    world.install("one", &["--pypi", "demo", "--pypi", "two"]);
    world.publish("forge", &other);
    let before = snapshot(&world.path("project"));
    let run = world.plan("two", &["--pypi", "demo", "--conda", "tiny"]);
    outdated_of(
        &run,
        "two",
        "default",
        &["nothing proves that the two are one project"],
    );
    let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("add `--remove conda:two`"), "{}", run.doc);
    assert_eq!(snapshot(&world.path("project")), before);
}

/// An install in `default` cannot remove the package of another environment.
#[test]
fn the_hint_names_the_environment_of_the_earlier_package() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let forge = [same("demo", "1.1"), pkg("tiny", "1.0")];
    let world = world(&index, &[], &forge);
    world.install("one", &["--env", "x", "--pypi", "demo>1.0"]);
    let core = pkg("core", "1.0").depends(&["demo <1.1"]);
    world.set_base(&[python(), same("demo", "1.0.post1"), core], &[]);
    let run = world.plan("no", &["--conda", "tiny"]);
    outdated(&run, "x", &["1.0.post1"]);
    let hint = text_of(&run.doc["conflict"], "hint");
    assert!(
        hint.contains("first run an install with `--env x --remove conda:demo`"),
        "{hint}"
    );
    world.install("two", &["--env", "x", "--remove", "conda:demo"]);
    world.install("three", &["--conda", "tiny"]);
}

/// The channel changes after the `plan` of a later install.
#[test]
fn lock_stops_when_an_earlier_package_has_another_archive() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let tiny = pkg("tiny", "1.0").depends(&["part"]);
    let part = pkg("part", "1.0");
    let forge = [
        same("demo", "1.1"),
        same("demo", "1.0.post1"),
        tiny,
        part.clone(),
    ];
    let world = world(&index, &[], &forge);
    world.install("one", &["--pypi", "demo>1.0"]);
    passed(world.plan("two", &["--conda", "tiny"]));
    passed(world.build("two"));
    world.withdraw("forge", &part);
    world.publish("forge", &pkg("part", "2.0").depends(&["demo <1.1"]));
    let run = world.lock("two");
    let message = refused(&run, 1);
    assert!(
        message.contains("`demo`")
            && message.contains("another archive or another Python in `default`"),
        "{message}"
    );
}

#[test]
fn scenario_a_later_install_drops_a_package_of_the_base() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    let mut demo = same("demo", "1.0");
    demo.depends.push("part".to_string());
    let forge = [
        demo,
        pkg("part", "1.0").depends(&["mid >=2"]),
        pkg("part", "2.0").depends(&["lib <2"]),
        pkg("lib", "1.0"),
        pkg("mid", "1.0"),
        pkg("mid", "2.0"),
        pkg("tiny", "1.0").depends(&["mid <2"]),
        pkg("old", "1.0").depends(&["lib <2"]),
    ];
    let world = world(&index, &base, &forge);
    world.install("one", &["--pypi", "demo"]);
    passed(world.plan("other", &["--conda", "old"]));
    passed(world.plan("two", &["--conda", "tiny"]));
    passed(world.build("two"));
    let lock = passed(world.lock("two"));
    assert_eq!(dropped(&lock), ["core"]);
}

fn dropped(lock: &JsonRun) -> Vec<&str> {
    let dropped = lock.doc["dropped"].as_array().expect("dropped");
    dropped.iter().map(|of| text_of(of, "name")).collect()
}

/// A new base drops a package because of an earlier package in two environments.
#[test]
fn a_new_base_stops_no_later_install_with_a_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let demo = same("demo", "1.0").depends(&["python", "lib <2"]);
    let forge = [demo, pkg("tiny", "1.0")];
    let world = world(&index, &[pkg("lib", "1.0")], &forge);
    world.install("one", &["--pypi", "demo"]);
    world.install("two", &["--env", "x", "--pypi", "demo"]);
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    world.set_base(&[python(), pkg("lib", "2.0"), core], &[]);
    world.install("three", &["--conda", "tiny"]);
    world.install("four", &["--env", "x", "--remove", "conda:demo"]);
    world.install("five", &["--remove", "conda:demo"]);
}

#[test]
fn a_wheel_of_the_base_counts_as_a_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "core", &["1.0"], &["lib>=2"]);
    let lib = |version| pkg("lib", version).depends(&["python"]).pypi_name("lib");
    let forge = [
        same("demo", "1.0"),
        lib("1.0"),
        pkg("mid", "1.0").build("1").depends(&["lib <2"]),
        pkg("old", "1.0").depends(&["mid 1.0 1"]),
    ];
    let world = world(&index, &[lib("2.0"), pkg("mid", "1.0")], &forge);
    world.add_base_wheel(&index.address, "core", &["lib>=2"]);
    let conflict = refuses(&world, &["--pypi", "demo", "--conda", "old"], "demo");
    let why = "drops a package of the base, `core`";
    says(&conflict, why);
    world.install("one", &["--conda", "old"]);
    world.install("two", &["--pypi", "demo"]);
}

/// The wheel `other` needs `demo`, thus it has no solution without `demo`.
#[test]
fn a_request_that_needs_the_package_hides_no_drop() {
    for has_other in [true, false] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        index.facts("other", &["1.0"], REPOSITORY);
        publish_wheels(&index.routes, "other", &["1.0"], &["demo"]);
        let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
        let mut forge = vec![
            same("demo", "1.0").depends(&["python", "lib <2"]),
            pkg("lib", "1.0"),
        ];
        if has_other {
            forge.push(same("other", "1.0").depends(&["python", "demo"]));
        }
        let world = world(&index, &base, &forge);
        let conflict = refuses(&world, &["--pypi", "demo", "--pypi", "other"], "demo");
        let why = "drops a package of the base, `core`";
        says(&conflict, why);
        passed(world.plan("one", &["--conda", "demo", "--pypi", "other"]));
    }
}

#[test]
fn a_request_that_needs_the_package_does_not_hide_another_python() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "other", &["1.0"], &["demo"]);
    let forge = [
        same("demo", "1.0").depends(&["python 3.11.*"]),
        same("other", "1.0").depends(&["python", "demo"]),
        python_3_11(),
    ];
    let world = world(&index, &[], &forge);
    let conflict = refuses(&world, &["--pypi", "demo", "--pypi", "other"], "demo");
    says(&conflict, "it needs another Python than 3.12.16");
}

/// `old` made the drop in an earlier install.
#[test]
fn an_earlier_drop_stops_no_request_that_needs_the_package() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "other", &["1.0"], &["demo"]);
    let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    let old = pkg("old", "1.0").depends(&["lib <2"]);
    let world = world(
        &index,
        &base,
        &[same("demo", "1.0"), pkg("lib", "1.0"), old],
    );
    world.install("one", &["--conda", "old"]);
    passed(world.plan("two", &["--pypi", "demo", "--pypi", "other"]));
    // The removal of `old` brings `core` back.
    passed(world.plan("three", &["--pypi", "demo", "--remove", "conda:old"]));
}

/// `demo` of conda moves Python, and then PyPI has no wheel of `late` either.
#[test]
fn a_request_that_the_new_python_stops_is_not_the_cause() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "late", &["1.0"], &[]);
    let list = index.routes.lock().expect("routes")["/simple/late/"].clone();
    let mut list: Value = serde_json::from_slice(&list).expect("JSON");
    list["files"][0]["requires-python"] = ">=3.12".into();
    index.put("/simple/late/", list.to_string());
    let demo = same("demo", "1.0").depends(&["python 3.11.*"]);
    let world = world(&index, &[], &[demo, python_3_11()]);
    passed(world.plan("one", &["--pypi", "late"]));
    for late in ["late", "late[more]"] {
        let conflict = refuses(&world, &["--pypi", "demo", "--pypi", late], "demo");
        says(&conflict, "it needs another Python than 3.12.16");
    }
}

/// The project before the new requests has the archive of another project too, but no generation has it.
#[test]
fn a_removal_needs_a_proof_of_another_archive() {
    for environment_of in [&[][..], &["--env", "x"]] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let other = python_package("demo", "1.0", &source("other", "1.0"), "https://two.test");
        let mut old = same("demo", "1.0").depends(&["python 3.11.*"]);
        for (path, _) in &mut old.files {
            *path = path.replace("python3.12", "python3.11");
        }
        let forge = [
            old,
            other.build("1").depends(&["python 3.12.*"]),
            python_3_11(),
        ];
        let world = world(&index, &[], &forge);
        let install = |id: &str, requests: &[&str]| {
            world.install(id, &[environment_of, requests].concat());
        };
        install("one", &["--conda", "python 3.11.*"]);
        install("two", &["--pypi", "demo"]);
        let requests = [environment_of, &["--remove", "conda:python"]].concat();
        let environment = environment_of.last().copied().unwrap_or("default");
        let words = ["nothing proves that the two are one project"];
        outdated(&world.plan("three", &requests), environment, &words);
    }
}

/// A removal in one environment stops because of the other one.
#[test]
fn a_package_that_two_environments_cannot_keep_has_no_hint() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let forge = [same("demo", "1.1"), pkg("tiny", "1.0")];
    let world = world(&index, &[], &forge);
    world.install("one", &["--pypi", "demo>1.0"]);
    world.install("two", &["--env", "x", "--pypi", "demo>1.0"]);
    let core = pkg("core", "1.0").depends(&["demo <1.1"]);
    world.set_base(&[python(), same("demo", "1.0.post1"), core], &[]);
    let run = world.plan("three", &["--conda", "tiny"]);
    outdated(&run, "default", &["1.0.post1"]);
    assert_eq!(run.doc["conflict"]["hint"], Value::Null, "{}", run.doc);
}

/// `app` and the package of conda make the drop together, and `plan` says it before the build.
#[test]
fn plan_finds_a_drop_that_two_requests_make_together() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    let forge = [
        same("demo", "1.0").depends(&["python", "part <2"]),
        pkg("part", "1.0").constrains(&["lib <2"]),
        pkg("part", "2.0"),
        pkg("lib", "1.0"),
        pkg("app", "1.0").depends(&["lib"]),
    ];
    let world = world(&index, &[pkg("lib", "2.0"), core], &forge);
    let conflict = refuses(&world, &["--pypi", "demo", "--conda", "app"], "demo");
    let why = "takes `demo` from conda and drops a package of the base, `core`";
    says(&conflict, why);
    passed(world.plan("one", &["--conda", "demo", "--conda", "app"]));
}

/// The channel gives the name to another project after the first install.
#[test]
fn another_archive_of_an_earlier_package_needs_a_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let other = python_package("demo", "1.1", &source("other", "1.1"), "https://two.test");
    let tiny = pkg("tiny", "1.0").depends(&["demo >=1.1"]);
    for (newer, code) in [(same("demo", "1.1"), 0), (other, 3)] {
        let world = world(&index, &[], &[same("demo", "1.0"), tiny.clone()]);
        world.install("one", &["--pypi", "demo"]);
        world.publish("forge", &newer);
        let run = world.plan("two", &["--conda", "tiny"]);
        if code == 0 {
            passed(run);
            continue;
        }
        let words = ["nothing proves that the two are one project"];
        outdated(&run, "default", &words);
        let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
        assert!(hint.contains("add `--remove conda:demo`"), "{}", run.doc);
        passed(world.plan("three", &["--conda", "tiny", "--remove", "conda:demo"]));
    }
}

/// The new base refuses another old request too, thus the removal alone does not solve.
#[test]
fn a_hint_of_a_removal_counts_the_solve_of_the_removals() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let old = |version| pkg("old", version);
    let forge = [
        same("demo", "1.1"),
        same("demo", "1.0.post1"),
        old("1.0").depends(&["lib <2"]),
        old("2.0").depends(&["demo <1.1"]),
    ];
    let world = world(&index, &[pkg("lib", "1.0")], &forge);
    world.install("one", &["--pypi", "demo>1.0", "--conda", "old <2"]);
    world.withdraw("forge", &pkg("lib", "1.0"));
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    world.set_base(&[python(), pkg("lib", "2.0"), core], &[]);
    let run = world.plan("no", &["--conda", "old >=2"]);
    outdated(&run, "default", &["1.0.post1"]);
    assert_eq!(run.doc["conflict"]["hint"], Value::Null, "{}", run.doc);
}

/// The package that moves Python is the cause, and not the first one.
#[test]
fn the_package_that_moves_python_is_the_one_that_stops() {
    let index = Index::new();
    for name in ["aaa", "demo", "zzz"] {
        index.sources(name, &["1.0"], REPOSITORY);
    }
    let demo = same("demo", "1.0").depends(&["python 3.11.*"]);
    let forge = [same("aaa", "1.0"), demo, same("zzz", "1.0"), python_3_11()];
    let world = world(&index, &[], &forge);
    let requests = ["--pypi", "aaa", "--pypi", "demo", "--pypi", "zzz"];
    let conflict = refuses(&world, &requests, "demo");
    says(&conflict, "it needs another Python than 3.12.16");
}

#[test]
fn the_facts_of_another_project_give_no_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    index.facts("demo", &["1.0"], REPOSITORY);
    let facts = json!({
        "info": { "name": "other", "version": "1.0" },
        "releases": { "1.0": [{ "digests": { "sha256": source("demo", "1.0") } }] },
    });
    index.put("/pypi/demo/json", facts.to_string());
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "the facts of another project");
}

/// The Python of the environment does not find a package in these folders.
#[test]
fn metadata_outside_of_the_environment_gives_no_proof() {
    for folder in ["share/app/lib/python3.12/", "lib/python3.11/", "lib/"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let mut demo = same("demo", "1.0");
        for (path, _) in &mut demo.files {
            *path = path.replace("lib/python3.12/", folder);
        }
        let world = world(&index, &[], &[demo]);
        let conflict = refuses(&world, &["--pypi", "demo"], "demo");
        says(&conflict, "nothing proves that the two are one project");
    }
}

/// A request of a person can move Python, and the result of `lock` names the move.
#[test]
fn scenario_a_person_moves_python_later() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[of_each_python("demo"), python_3_11()]);
    world.install("one", &["--pypi", "demo"]);
    passed(world.plan("two", &["--conda", "python 3.11.*"]));
    passed(world.build("two"));
    let lock = passed(world.lock("two"));
    let moved = lock.doc["moved"].as_array().expect("moved");
    let names: Vec<&str> = moved.iter().map(|of| text_of(of, "name")).collect();
    assert_eq!(names, ["python"]);
}

/// `same` 1.0 as a noarch package.
fn of_each_python(project: &str) -> Pkg {
    let mut package = same(project, "1.0");
    for (path, _) in &mut package.files {
        *path = path.replace("lib/python3.12/", "");
    }
    package
}

/// `demo` has no limit for Python, and its files are only for the one of the first install.
#[test]
fn a_move_of_python_needs_a_new_proof_of_a_package_for_one_python() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let part = pkg("part", "1.0");
    let tiny = pkg("tiny", "1.0").depends(&["part"]);
    let forge = [same("demo", "1.0"), tiny, part.clone(), python_3_11()];
    let world = world(&index, &[], &forge);
    world.install("one", &["--pypi", "demo"]);
    let run = world.plan("no", &["--conda", "python 3.11.*"]);
    outdated(&run, "default", &["nothing proves"]);
    // `lock` finds the same move.
    passed(world.plan("two", &["--conda", "tiny"]));
    passed(world.build("two"));
    world.withdraw("forge", &part);
    world.publish("forge", &pkg("part", "2.0").depends(&["python 3.11.*"]));
    let run = world.lock("two");
    let message = refused(&run, 1);
    assert!(message.contains("another Python in `default`"), "{message}");
}

/// Nothing can prove an archive with two indexes, and the one of the base needs no proof.
#[test]
fn an_archive_of_the_base_needs_no_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let forge = [same("demo", "1.0"), pkg("tiny", "1.0")];
    let world = world(&index, &[], &forge);
    world.install("one", &["--pypi", "demo"]);
    let core = pkg("core", "1.0").depends(&["demo >=1.1"]);
    world.set_base(&[python(), same("demo", "1.1"), core], &[]);
    world.write_config(&format!(
        "pypi_indexes = [\"http://{0}/simple\", \"http://{0}/second\"]",
        index.address
    ));
    world.install("two", &["--conda", "tiny"]);
}

/// The new base has the name for a library, and `core` needs it.
#[test]
fn a_library_of_a_new_base_does_not_take_the_place_of_an_earlier_package() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0"), pkg("tiny", "1.0")]);
    world.install("one", &["--pypi", "demo"]);
    let core = pkg("core", "1.0").depends(&["demo >=1.1"]);
    world.set_base(&[python(), pkg("demo", "1.1"), core], &[]);
    let run = world.plan("no", &["--conda", "tiny"]);
    outdated(&run, "default", &["nothing proves that it is this project"]);
    let hint = text_of(&run.doc["conflict"], "hint");
    assert!(hint.contains("--remove conda:demo"), "{hint}");
    world.install("two", &["--remove", "conda:demo", "--conda", "tiny"]);
}

/// Only `aaa` makes the drop, and no solve looks for the cause.
#[test]
fn a_drop_names_each_package_of_conda() {
    let index = Index::new();
    for name in ["aaa", "zzz"] {
        index.sources(name, &["1.0", "2.0"], REPOSITORY);
    }
    let base = [
        pkg("lib", "2.0"),
        pkg("core", "1.0").depends(&["lib >=2"]),
        same("aaa", "2.0"),
        same("zzz", "2.0"),
    ];
    let forge = [
        same("aaa", "1.0").depends(&["python", "lib <2"]),
        same("zzz", "1.0"),
        pkg("lib", "1.0"),
    ];
    let world = world(&index, &base, &forge);
    let requests = ["--pypi", "aaa<2", "--pypi", "zzz<2"];
    let why = "takes `aaa`, `zzz` from conda and drops";
    says(&refuses(&world, &requests, "zzz"), why);
    // The proof of an earlier install does not take the drop of `aaa` away from the new `--pypi zzz`.
    world.install("one", &["--pypi", "zzz<2"]);
    says(&refuses(&world, &requests, "zzz"), why);
    let with_conda = world.plan("no", &["--conda", "aaa <2", "--pypi", "zzz<2"]);
    assert_eq!(with_conda.code, 3, "{}", with_conda.doc);
}

/// `aaa` excludes `lib`, and without it `yyy` moves Python.
#[test]
fn the_search_for_the_cause_keeps_the_reason_of_another_stop() {
    let index = Index::new();
    for name in ["aaa", "yyy", "zzz"] {
        index.sources(name, &["1.0"], REPOSITORY);
    }
    publish_wheels(&index.routes, "lib", &["1.0", "2.0"], &[]);
    let forge = [
        same("aaa", "1.0").depends(&["python", "lib <2"]),
        same("yyy", "1.0").depends(&["python 3.11.*"]),
        pkg("lib", "1.0").depends(&["python"]).pypi_name("lib"),
        python_3_11(),
    ];
    let world = world(&index, &[], &forge);
    let requests = [
        "--pypi", "aaa", "--pypi", "lib>=2", "--pypi", "yyy", "--pypi", "zzz",
    ];
    let conflict = refuses(&world, &requests, "yyy");
    says(&conflict, "it needs another Python than 3.12.16");
}

/// An earlier install dropped the conda package `core`, and `demo` drops the wheel with this name.
#[test]
fn a_wheel_and_a_conda_package_with_one_name_are_two_drops() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "core", &["1.0"], &["part>=2"]);
    let part = |version| pkg("part", version).depends(&["python"]).pypi_name("part");
    let base = [
        pkg("lib", "2.0"),
        pkg("core", "1.0").depends(&["lib >=2"]),
        part("2.0"),
    ];
    let forge = [
        pkg("lib", "1.0"),
        pkg("old", "1.0").depends(&["lib <2"]),
        part("1.0"),
        same("demo", "1.0").depends(&["python", "part <2"]),
    ];
    let world = world(&index, &base, &forge);
    world.add_base_wheel(&index.address, "core", &["part>=2"]);
    world.install("one", &["--conda", "old"]);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    let why = "drops a package of the base, `core`";
    says(&conflict, why);
}

/// The new base refuses the old request, and the new `--pypi` request replaces it. The request of a person
/// stays until a removal names it.
#[test]
fn a_pypi_request_replaces_a_conda_request_that_the_new_base_refuses() {
    for (flag, first, code) in [("--pypi", "demo<2", 0), ("--conda", "demo <2", 3)] {
        let index = Index::new();
        index.sources("demo", &["1.0", "2.0"], REPOSITORY);
        let demo = same("demo", "1.0").depends(&["python", "lib <2"]);
        let old = pkg("old", "1.0").depends(&["lib <2"]);
        let world = world(&index, &[pkg("lib", "1.0")], &[demo, old]);
        world.install("one", &[flag, first, "--conda", "old"]);
        let core = pkg("core", "1.0").depends(&["lib >=2"]);
        world.set_base(&[python(), pkg("lib", "2.0"), core], &[]);
        world.withdraw("forge", &pkg("lib", "1.0"));
        world.publish("forge", &same("demo", "2.0"));
        let requests = ["--remove", "old", "--pypi", "demo>=2"];
        let run = world.plan("no", &requests);
        assert_eq!(run.code, code, "{}\n{}", run.doc, run.stderr);
        assert_eq!(run.doc["conflict"]["hint"], Value::Null, "{}", run.doc);
        let with_removal = [&requests[..], &["--remove", "conda:demo"]].concat();
        passed(world.plan("two", &with_removal));
    }
}

/// With the new base, two old requests exclude each other.
#[test]
fn a_removal_names_the_conda_request_that_a_pypi_request_replaces() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let demo = same("demo", "1.0").depends(&["python", "one"]);
    let keep = pkg("keep", "1.0").depends(&["two"]);
    let of_base = [pkg("one", "1.0"), pkg("two", "1.0")];
    let world = world(&index, &of_base, &[demo, keep, pkg("old", "1.0")]);
    let first = ["--pypi", "demo<2", "--conda", "keep", "--conda", "old"];
    world.install("one", &first);
    world.set_base(&[python()], &[]);
    for package in of_base {
        world.withdraw("forge", &package);
        let of_lib = if package.name == "one" {
            "lib 1.*"
        } else {
            "lib 2.*"
        };
        world.publish("forge", &package.build("1").depends(&[of_lib]));
    }
    for package in [pkg("lib", "1.0"), pkg("lib", "2.0"), same("demo", "2.0")] {
        world.publish("forge", &package);
    }
    let requests = ["--remove", "old", "--pypi", "demo>=2"];
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = run.doc["conflict"]["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("add `--remove conda:demo` to the install"),
        "{}",
        run.doc
    );
    let with_hint = [&requests[..], &["--remove", "conda:demo"]].concat();
    passed(world.plan("two", &with_hint));
}

/// The new base refuses `app` 1.0 beside `demo`, and the wheel does not replace the request of the person.
#[test]
fn a_removal_does_not_name_the_conda_request_of_a_person_for_a_pypi_request() {
    let index = Index::new();
    publish_wheels(&index.routes, "demo", &["1.0"], &[]);
    let forge = [
        same("demo", "1.0")
            .depends(&["python", "lib >=2"])
            .pypi_name("demo"),
        pkg("app", "1.0").depends(&["lib <3"]),
        pkg("app", "2.0").depends(&["lib >=3"]),
        pkg("gone", "1.0"),
        pkg("lib", "1.0"),
    ];
    let world = world(&index, &[pkg("lib", "2.0")], &forge);
    let first = ["--conda", "app <2", "--conda", "demo", "--conda", "gone"];
    world.install("one", &first);
    world.set_base(&[python()], &[]);
    world.withdraw("forge", &pkg("lib", "2.0"));
    world.publish("forge", &pkg("lib", "3.0"));
    let requests = ["--remove", "gone", "--conda", "app >=2", "--pypi", "demo"];
    let run = world.plan("no", &requests);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    let hint = text_of(&run.doc["conflict"], "hint");
    assert!(
        hint.contains("add `--remove conda:app` to the install"),
        "{hint}"
    );
}

#[test]
fn scenario_a_named_environment() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    world.install("one", &["--env", "x", "--pypi", "demo"]);
    assert_eq!(
        requests_in(&world, "gen-1", &["envs", "x", "dependencies"]),
        ["demo"]
    );
    let default = world.locked("gen-1/project.lock", "default");
    assert!(!default.contains(&"demo 1.0".to_string()), "{default:?}");
}

#[test]
fn scenario_another_project_with_the_same_name() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let other = python_package(
        "demo",
        "1.0",
        &source("other", "1.0"),
        "https://github.com/other/demo",
    );
    let world = world(&index, &[], &[other]);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "nothing proves that the two are one project");
}

/// Each spelling of one repository is the same address.
#[test]
fn scenario_the_address_is_the_proof() {
    for home in [
        REPOSITORY,
        "http://www.GitHub.com/Demo/demo.git",
        "https://github.com/demo/demo/tree/main/python#readme",
    ] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let demo = python_package("demo", "1.1", &source("other", "1.0"), home);
        let world = world(&index, &[], &[demo]);
        let plan = passed(world.plan("one", &["--pypi", "demo"]));
        assert_eq!(plan.doc["from_conda"][0]["version"], "1.1", "{home}");
    }
}

#[test]
fn scenario_the_address_of_an_index_is_no_proof() {
    for home in [
        "https://pypi.python.org/pypi/demo",
        "https://pypi.org/project/demo",
        "http://packages.python.org/demo",
        "https://pythonhosted.org/demo",
        "https://github.com/demo",
        "https://github.com/sponsors/demo",
        "https://github.com/orgs/demo",
        "https://gitlab.com/groups/demo",
        "https://gitlab.com/groups/demo/sub",
        "https://github.com/pypa/sampleproject",
        "https://opensource.org/licenses/MIT",
        "https://numfocus.org/donate",
        "https://example.com",
        "https://libraries.io/pypi/demo",
        "https://pypi.io/project/demo",
        "https://matrix.to/#/#demo:matrix.org",
        "https://demo",
        "INDEX",
        "UNKNOWN",
        "",
    ] {
        let index = Index::new();
        // The index of the configuration.
        let home = &home.replace("INDEX", &format!("http://{}/simple/demo", index.address));
        index.sources("demo", &["1.0"], home);
        let demo = python_package("demo", "1.0", &source("other", "1.0"), home);
        let world = world(&index, &[], &[demo]);
        refuses(&world, &["--pypi", "demo"], "demo");
    }
}

/// The two addresses, and whether they are one.
#[test]
fn an_address_is_a_repository_or_a_host_with_the_name() {
    for (of_pypi, of_conda, is_same) in [
        (
            "https://gitlab.com/group/sub/demo",
            "https://gitlab.com/group/sub/demo/-/tree/main",
            true,
        ),
        (
            "https://gitlab.com/group/sub/demo",
            "https://gitlab.com/group/sub/other",
            false,
        ),
        ("https://demo.org/start", "http://www.demo.org", true),
        (
            "https://demo.readthedocs.io",
            "https://demo.readthedocs.io/en/latest",
            true,
        ),
        ("https://demo.org", "https://demo.net", false),
    ] {
        let index = Index::new();
        index.sources("demo", &["1.0"], of_pypi);
        let demo = python_package("demo", "1.0", &source("other", "1.0"), of_conda);
        let world = world(&index, &[], &[demo]);
        let run = world.plan("one", &["--pypi", "demo"]);
        assert_eq!(
            run.code,
            if is_same { 0 } else { 3 },
            "{of_pypi} {of_conda}"
        );
    }
}

/// Many projects can have one address for money or a chat.
#[test]
fn only_a_home_page_or_a_repository_is_an_address() {
    for (label, is_proof) in [
        ("Source Code", true),
        ("repository", true),
        ("Homepage", true),
        ("Funding", false),
        ("Documentation", false),
    ] {
        let index = Index::new();
        index.sources("demo", &["1.0"], "");
        let path = "/pypi/demo/json";
        let mut facts: Value =
            serde_json::from_slice(&index.routes.lock().expect("routes")[path]).expect("facts");
        facts["info"]["project_urls"] = json!({ label: REPOSITORY });
        index.put(path, facts.to_string());
        let mut demo = python_package("demo", "1.0", &source("other", "1.0"), "");
        let (_, metadata) = demo.files.last_mut().expect("metadata");
        *metadata = metadata.replace(
            "Home-page: ",
            &format!("Project-URL: {label}, {REPOSITORY}"),
        );
        let world = world(&index, &[], &[demo]);
        let run = world.plan("one", &["--pypi", "demo"]);
        assert_eq!(run.code, if is_proof { 0 } else { 3 }, "{label}");
    }
}

#[test]
fn each_form_of_the_metadata_counts() {
    for path in [
        "lib/python3.12/site-packages/demo-1.0-py3.12.egg-info/PKG-INFO",
        "lib/python3.12/site-packages/demo-1.0-py3.12.egg-info",
        "site-packages/demo-1.0.dist-info/METADATA",
    ] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let mut demo = same("demo", "1.0");
        demo.files.last_mut().expect("metadata").0 = path.to_string();
        let world = world(&index, &[], &[demo]);
        passed(world.plan("one", &["--pypi", "demo"]));
    }
}

/// The metadata of a package inside of another one does not count.
#[test]
fn scenario_the_conda_archive_has_the_metadata_of_another_python_package() {
    for folder in ["", "demo/_vendor/"] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let mut demo = same("demo", "1.0");
        let (path, metadata) = demo.files.pop().expect("metadata");
        let (path, metadata) = if folder.is_empty() {
            (path, metadata.replace("Name: demo", "Name: other"))
        } else {
            let vendored = format!("site-packages/{folder}");
            (path.replace("site-packages/", &vendored), metadata)
        };
        demo.files.push((path, metadata));
        let world = world(&index, &[], &[demo]);
        refuses(&world, &["--pypi", "demo"], "demo");
    }
}

#[test]
fn scenario_pypi_has_a_wheel_that_conflicts_with_the_base() {
    let index = Index::new();
    publish_wheels(&index.routes, "demo", &["1.0"], &["lib<2"]);
    index.facts("demo", &["1.0"], REPOSITORY);
    publish_wheels(&index.routes, "lib", &["1.0"], &[]);
    let lib = pkg("lib", "2.0").depends(&["python"]).pypi_name("lib");
    // `core` is no Python package, thus no wheel replaces `lib`.
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    let world = world(&index, &[lib, core], &[same("demo", "1.0")]);
    let run = world.plan("no", &["--pypi", "demo"]);
    assert_eq!(run.code, 3, "{}\n{}", run.doc, run.stderr);
    assert_eq!(run.doc["conflict"]["root"]["ecosystem"], "pypi");
}

/// The base gives `part`, which has no wheel, and the packages that exclude `demo`.
#[test]
fn a_dependency_of_the_base_with_no_wheel_makes_no_absence() {
    for (excluded, is_absent) in [
        (&["part", "lib<2"][..], false),
        (&["part", "lib<2", "more<2"], false),
        (&["part", "gone", "lib<2", "more<2"], true),
    ] {
        let index = Index::new();
        publish_wheels(&index.routes, "demo", &["1.0"], excluded);
        index.facts("demo", &["1.0"], REPOSITORY);
        for name in ["lib", "more"] {
            publish_wheels(&index.routes, name, &["1.0"], &[]);
        }
        for name in ["part", "gone"] {
            index.sources(name, &["1.0"], REPOSITORY);
        }
        let of_python =
            |name: &str, version| pkg(name, version).depends(&["python"]).pypi_name(name);
        let base = [
            of_python("lib", "2.0"),
            of_python("more", "2.0"),
            of_python("part", "1.0"),
            pkg("core", "1.0").depends(&["lib >=2", "more >=2"]),
        ];
        let world = world(&index, &base, &[same("demo", "1.0")]);
        let run = world.plan("one", &["--pypi", "demo"]);
        assert_eq!(
            run.code,
            if is_absent { 0 } else { 3 },
            "{excluded:?} {}",
            run.doc
        );
        if !is_absent {
            let reason = text_of(&run.doc["conflict"], "reason");
            assert!(!reason.contains("does not take its place"), "{reason}");
        }
    }
}

#[test]
fn scenario_the_conda_package_needs_a_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let base = [
        pkg("lib", "2.0"),
        pkg("core", "1.0").depends(&["lib >=2"]),
        same("demo", "2.0"),
    ];
    let mut demo = same("demo", "1.0");
    demo.depends.push("lib <2".to_string());
    let world = world(&index, &base, &[demo, pkg("lib", "1.0")]);
    // A person can select the drop.
    for (id, environment, section) in [
        ("one", &[][..], "[dependencies]"),
        ("two", &["--env", "x"], "[envs.x.dependencies]"),
    ] {
        let request = [environment, &["--pypi", "demo<2"]].concat();
        let conflict = refuses(&world, &request, "demo");
        let why = "drops a package of the base";
        says_with_hint(&conflict, why, "demo <2", section);
        passed(world.plan(id, &[environment, &["--conda", "demo <2"]].concat()));
    }
}

/// The name in conda is the one of another project.
#[test]
fn a_package_with_no_proof_that_needs_a_drop_has_no_hint() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    let mut other = python_package("demo", "1.0", &source("other", "1.0"), "https://two.test");
    other.depends.push("lib <2".to_string());
    let world = world(&index, &base, &[other, pkg("lib", "1.0")]);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "drops a package of the base");
}

/// The base has the conda package, thus this repository selected it for the project.
#[test]
fn a_package_that_the_base_gives_has_a_hint_without_a_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let of = |version| {
        let sha256 = source("other", version);
        python_package("demo", version, &sha256, "https://two.test").pypi_name("demo")
    };
    for (depends, why) in [
        (None, "nothing proves that the two are one project"),
        (Some("demo >=2"), "drops a package of the base, `core`"),
    ] {
        let core = pkg("core", "1.0").depends(depends.as_slice());
        let world = world(&index, &[of("2.0"), core], &[of("1.0")]);
        let conflict = refuses(&world, &["--pypi", "demo<2"], "demo");
        says_with_hint(&conflict, why, "demo <2", "[dependencies]");
        world.install("one", &["--conda", "demo <2"]);
    }
}

/// `demo` of the base is a library, and no Python package.
#[test]
fn a_package_of_the_base_that_is_another_project_does_not_take_the_place() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[pkg("demo", "1.0")], &[]);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(
        &conflict,
        "the base has a package with this name, and nothing proves",
    );
}

/// A conda request does not replace the earlier request, thus the install with it is not the solve that proves it.
#[test]
fn an_earlier_request_for_the_package_takes_the_hint_away() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    publish_wheels(&index.routes, "demo", &["3.0"], &[]);
    let lib = |version| pkg("lib", version);
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    for of in [demo_base, |version: &str| {
        same("demo", version).pypi_name("demo")
    }] {
        let old = of("1.0").depends(&["python", "lib <2"]);
        let request = format!("{} <2", old.name);
        let base = [of("2.0"), core.clone(), lib("2.0")];
        let world = world(&index, &base, &[old, lib("1.0")]);
        for (id, environment) in [("one", &[][..]), ("two", &["--env", "x"])] {
            world.install(id, &[environment, &["--pypi", "demo>=3"]].concat());
            let conflict = refuses(
                &world,
                &[environment, &["--pypi", "demo<2"]].concat(),
                "demo",
            );
            assert_eq!(conflict["hint"], Value::Null, "{conflict}");
            assert_eq!(
                world
                    .plan("no", &[environment, &["--conda", &request]].concat())
                    .code,
                3
            );
        }
    }
}

/// The earlier request took `demo` 3.0 from conda, which excludes `demo-base` 1.0.
#[test]
fn an_earlier_request_from_conda_takes_the_hint_for_another_name_away() {
    let index = Index::new();
    index.sources("demo", &["1.0", "3.0"], REPOSITORY);
    let user = pkg("user", "1.0").depends(&["demo-base >=2"]);
    let forge = [
        demo_base("1.0"),
        same("demo", "1.0").depends(&["python", "demo-base ==1.0"]),
        same("demo", "3.0").depends(&["python", "demo-base >=2"]),
    ];
    let world = world(&index, &[demo_base("2.0"), user], &forge);
    world.install("one", &["--pypi", "demo>=3"]);
    let conflict = refuses(&world, &["--pypi", "demo==1.0"], "demo");
    says(&conflict, "drops a package of the base, `user`");
    assert_eq!(world.plan("no", &["--conda", "demo-base ==1.0"]).code, 3);
}

/// Conda has no `demo`, thus no solution shows the archives. Only another new package takes the hint away.
#[test]
fn a_stop_with_no_solution_keeps_the_hint_for_another_name() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    index.sources("aaa", &["1.0"], REPOSITORY);
    index.sources("part", &["1.0"], REPOSITORY);
    let user = pkg("user", "1.0").depends(&["demo-base >=2"]);
    let forge = [demo_base("1.0"), same("aaa", "1.0"), same("part", "1.0")];
    let world = world(&index, &[demo_base("2.0"), user], &forge);
    world.install("one", &["--pypi", "part"]);
    let conflict = refuses(&world, &["--pypi", "demo==1.0"], "demo");
    says_why(&conflict, "no `demo` of conda solves");
    let hint = text_of(&conflict, "hint");
    assert!(hint.contains("request `demo-base ==1.0` in"), "{hint}");
    passed(world.plan("hint", &["--conda", "demo-base ==1.0"]));
    let conflict = refuses(&world, &["--pypi", "aaa", "--pypi", "demo==1.0"], "demo");
    says(&conflict, "no `demo` of conda solves");
}

/// The conflict of an old request is no stop of the fallback.
#[test]
fn an_old_request_that_a_new_base_refuses_keeps_its_hint() {
    let index = Index::new();
    publish_wheels(&index.routes, "demo", &["3.0"], &[]);
    let forge = [demo_base("3.0"), pkg("tiny", "1.0")];
    let world = world(&index, &[], &forge);
    world.install("one", &["--pypi", "demo>=3"]);
    let user = pkg("user", "1.0").depends(&["demo-base >=2"]);
    world.set_base(&[python(), demo_base("2.0"), user], &[]);
    let conflict = refuses(&world, &["--conda", "tiny"], "demo");
    let hint = text_of(&conflict, "hint");
    assert!(hint.contains("request `demo-base >=3` in"), "{hint}");
}

/// The hint of the solver has the same conditions when the version breaks the limit.
#[test]
fn a_version_over_the_limit_has_no_hint_that_another_package_stops() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.0.5"], REPOSITORY);
    index.sources("aaa", &["1.0"], REPOSITORY);
    index.sources("part", &["1.0"], REPOSITORY);
    let user = pkg("user", "1.0").depends(&["demo-base >=2"]);
    let base = [demo_base("2.0"), user];
    let request = "demo>1.0,<1.1";
    let forge = [
        demo_base("1.0.5").depends(&["python", "part >=2"]),
        same("demo", "1.0.post1").depends(&["python", "part >=2"]),
        same("aaa", "1.0"),
        same("part", "1.0"),
    ];
    let world = world(&index, &base, &forge);
    world.install("one", &["--pypi", "part"]);
    let other = python_package("part", "2.0", &source("other", "2.0"), "https://two.test");
    world.publish("forge", &other);
    says(&refuses(&world, &["--pypi", request], "demo"), "1.0.post1");
    let run = world.plan("no", &["--conda", "demo-base >1.0,<1.1"]);
    outdated_of(&run, "part", "default", &["nothing proves"]);
    let two = ["--remove", "conda:part", "--pypi", "aaa", "--pypi", request];
    says(&refuses(&world, &two, "demo"), "1.0.post1");
}

/// The project `demo` under another conda name.
fn demo_base(version: &str) -> Pkg {
    let mut package = same("demo", version).pypi_name("demo");
    package.name = "demo-base".to_string();
    package
}

/// The base has the package as `demo-base`, and the solver proves the request for it.
#[test]
fn the_hint_for_another_name_of_the_base_stays_beside_a_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    let user = pkg("user", "1.0").depends(&["demo-base >=1.1"]);
    let forge = [
        demo_base("1.0"),
        same("demo", "1.0").depends(&["python", "demo-base ==1.0"]),
    ];
    let world = world(&index, &[demo_base("1.1"), user], &forge);
    let conflict = refuses(&world, &["--pypi", "demo==1.0"], "demo");
    says_why(&conflict, "drops a package of the base, `user`");
    let hint = text_of(&conflict, "hint");
    assert!(
        hint.contains("request `demo-base ==1.0` in `[dependencies]`"),
        "{hint}"
    );
    passed(world.plan("no", &["--conda", "demo-base ==1.0"]));
}

/// The install with the conda request stops too, because it takes another project for `part`.
#[test]
fn a_package_of_the_base_has_no_hint_beside_an_earlier_package_with_no_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    index.sources("part", &["1.0"], REPOSITORY);
    let of = |name: &str, version: &str| {
        python_package(name, version, &source("other", version), "https://two.test").pypi_name(name)
    };
    let demo = of("demo", "1.0").depends(&["python", "part >=2"]);
    let world = world(&index, &[of("demo", "2.0")], &[demo, same("part", "1.0")]);
    world.install("one", &["--pypi", "part"]);
    world.publish("forge", &of("part", "2.0"));
    let conflict = refuses(&world, &["--pypi", "demo<2"], "demo");
    says(&conflict, "nothing proves that the two are one project");
    outdated_of(
        &world.plan("no", &["--conda", "demo <2"]),
        "part",
        "default",
        &["nothing proves"],
    );
}

/// The solver does not run the rules of an install, thus the install with its hint stops too.
#[test]
fn two_packages_of_conda_have_no_hint_for_another_name() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    index.sources("aaa", &["1.0"], REPOSITORY);
    let user = pkg("user", "1.0").depends(&["demo-base >=1.1"]);
    let demo = same("demo", "1.0").depends(&["python", "demo-base ==1.0"]);
    let forge = [demo_base("1.0"), demo, same("aaa", "1.0")];
    let world = world(&index, &[demo_base("1.1"), user], &forge);
    let conflict = refuses(&world, &["--pypi", "aaa", "--pypi", "demo==1.0"], "demo");
    says(&conflict, "drops a package of the base, `user`");
    let as_hint = ["--pypi", "aaa", "--conda", "demo-base ==1.0"];
    refuses(&world, &as_hint, "aaa");
}

#[test]
fn an_earlier_package_with_no_proof_takes_the_hint_for_another_name_away() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.1"], REPOSITORY);
    index.sources("part", &["1.0"], REPOSITORY);
    let user = pkg("user", "1.0").depends(&["demo-base >=1.1"]);
    let demo = same("demo", "1.0").depends(&["python", "demo-base ==1.0"]);
    let forge = [
        demo_base("1.0").depends(&["python", "part >=2"]),
        demo,
        same("part", "1.0"),
    ];
    let world = world(&index, &[demo_base("1.1"), user], &forge);
    world.install("one", &["--pypi", "part"]);
    let other = python_package("part", "2.0", &source("other", "2.0"), "https://two.test");
    world.publish("forge", &other);
    let conflict = refuses(&world, &["--pypi", "demo==1.0"], "demo");
    says(&conflict, "drops a package of the base, `user`");
    let run = world.plan("no", &["--conda", "demo-base ==1.0"]);
    outdated_of(&run, "part", "default", &["nothing proves"]);
}

/// A new base has another archive of `part`, and this archive needs no proof.
#[test]
fn an_earlier_package_that_the_base_gives_takes_no_hint_away() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    index.sources("part", &["1.0", "2.0"], REPOSITORY);
    let demo = |version| same("demo", version);
    let forge = [
        demo("1.0").depends(&["python", "lib <2"]),
        same("part", "1.0"),
        pkg("lib", "1.0"),
    ];
    let world = world(&index, &[demo("2.0")], &forge);
    world.install("one", &["--pypi", "part"]);
    let core = pkg("core", "1.0").depends(&["lib >=2"]);
    let base = [
        python(),
        demo("2.0"),
        same("part", "2.0"),
        pkg("lib", "2.0"),
        core,
    ];
    world.set_base(&base, &[]);
    let conflict = refuses(&world, &["--pypi", "demo<2"], "demo");
    let why = "drops a package of the base, `core`";
    says_with_hint(&conflict, why, "demo <2", "[dependencies]");
    world.install("two", &["--conda", "demo <2"]);
}

/// `demo` is a library in the base, or in the version that solves. A conda request does not give the project.
#[test]
fn a_library_with_the_name_has_no_hint() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let other = python_package("demo", "1.0", &source("other", "1.0"), "https://two.test");
    for (of_base, of_conda, why) in [
        (pkg("demo", "2.0"), other, "nothing proves"),
        (
            same("demo", "2.0"),
            pkg("demo", "1.0"),
            "nothing proves that the two are one project",
        ),
    ] {
        let world = world(&index, &[of_base], &[of_conda]);
        let conflict = refuses(&world, &["--pypi", "demo<2"], "demo");
        says(&conflict, why);
        passed(world.plan("no", &["--conda", "demo <2"]));
    }
}

/// The person asks for the drop with a request of its own.
#[test]
fn scenario_another_request_makes_the_drop() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let base = [pkg("lib", "2.0"), pkg("core", "1.0").depends(&["lib >=2"])];
    let old = pkg("old", "1.0").depends(&["lib <2"]);
    let forge = [same("demo", "1.0"), pkg("lib", "1.0"), old];
    let world = world(&index, &base, &forge);
    let conflict = refuses(&world, &["--pypi", "demo", "--conda", "old"], "demo");
    let why = "drops a package of the base, `core`; if another request needs this";
    says(&conflict, why);
    passed(world.plan("no", &["--conda", "demo", "--conda", "old"]));
    world.install("one", &["--conda", "old"]);
    world.install("two", &["--pypi", "demo"]);
}

#[test]
fn scenario_the_conda_version_does_not_satisfy_the_request() {
    let index = Index::new();
    index.sources("demo", &["1.0", "1.0.post1"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0.post1")]);
    let conflict = refuses(&world, &["--pypi", "demo>1.0"], "demo");
    says(&conflict, "1.0.post1");
    passed(world.plan("one", &["--pypi", "demo>=1.0"]));
}

/// `==1.0.*` has a unit test, because a debug assertion in the report of uv stops this program.
#[test]
fn each_limit_of_pypi_reaches_conda() {
    for (request, limit) in [("demo===1.0", "==1.0"), ("demo!=2.0,<3", "!=2.0,<3")] {
        let index = Index::new();
        index.sources("demo", &["1.0", "2.0"], REPOSITORY);
        let world = world(&index, &[], &[same("demo", "1.0"), same("demo", "2.0")]);
        let plan = passed(world.plan("one", &["--pypi", request]));
        assert_eq!(plan.doc["from_conda"][0]["version"], "1.0", "{request}");
        let value = text_of(&plan.doc["requests"][0], "value");
        assert!(value.contains(limit), "{value}");
    }
}

/// PyPI said that it has no wheel for the Python that the environment had.
#[test]
fn a_conda_package_that_moves_python_does_not_take_the_place() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let mut demo = same("demo", "1.0").depends(&["python 3.11.*"]);
    for (path, _) in &mut demo.files {
        *path = path.replace("python3.12", "python3.11");
    }
    let world = world(&index, &[same("demo", "2.0")], &[demo, python_3_11()]);
    let conflict = refuses(&world, &["--pypi", "demo<2"], "demo");
    let why = "another Python than 3.12.16";
    says_with_hint(&conflict, why, "demo <2", "[dependencies]");
    passed(world.plan("one", &["--conda", "demo <2"]));
}

/// Each package needs one more solve.
#[test]
fn an_install_takes_ten_packages_from_conda() {
    let index = Index::new();
    let names: Vec<String> = (10..21).map(|of| format!("demo{of}")).collect();
    for name in &names {
        index.sources(name, &["1.0"], REPOSITORY);
    }
    let forge: Vec<Pkg> = names.iter().map(|name| same(name, "1.0")).collect();
    let world = world(&index, &[], &forge);
    let requests: Vec<&str> = names.iter().flat_map(|name| ["--pypi", name]).collect();
    let plan = passed(world.plan("one", &requests[..20]));
    assert_eq!(plan.doc["from_conda"].as_array().expect("list").len(), 10);
    let run = world.plan("two", &requests);
    assert_eq!(run.code, 3, "{}", run.doc);
    says(&run.doc["conflict"], "at most 10 packages from conda");
}

/// The hint of an install with a build of the project also counts the package of conda, and its proof.
#[test]
fn a_hint_for_a_built_package_stays() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    index.sources("other", &["1.0"], REPOSITORY);
    let other = python_package("other", "1.0", &source("demo", "1.0"), "");
    let forge = [
        pkg("r-lib", "1.0"),
        pkg("r-lib", "2.0"),
        same("demo", "1.0"),
        other,
    ];
    let world = world(&index, &r_base(), &forge);
    let needs = &["r-lib <2.0"][..];
    write_recipes(
        &world,
        &[recipe("r-dep", "1.0", Some("cran"), needs, needs)],
    );
    world.install("one", &["--build", "--cran", "dep"]);
    world.publish("forge", &for_our_r(pkg("r-dep", "1.0")));
    for (more, is_hint) in [
        (&[][..], true),
        (&["--pypi", "demo"], true),
        (&["--pypi", "other"], false),
    ] {
        let requests = [&["--conda", "r-lib >=2.0"][..], more].concat();
        let plan = world.plan("two", &requests);
        assert_eq!(plan.code, 3, "{}", plan.doc);
        let hint = plan.doc["conflict"]["hint"].as_str().unwrap_or_default();
        let has_hint = hint.contains("add `--conda r-dep` to");
        assert_eq!(has_hint, is_hint, "{more:?} {hint}");
    }
}

#[test]
fn scenario_a_request_with_extras() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    let conflict = refuses(&world, &["--pypi", "demo[more]"], "demo");
    says(&conflict, "extras");
}

/// The conda request of the project has its own limit, and no other one replaces it.
#[test]
fn a_conda_request_for_the_same_name_stays() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0"), same("demo", "2.0")]);
    let requests = ["--conda", "demo ==1.0", "--pypi", "demo>=2"];
    let conflict = refuses(&world, &requests, "demo");
    says(&conflict, "`[dependencies]` has a request for `demo`");
}

#[test]
fn scenario_a_later_install_keeps_the_source() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0"), pkg("tiny", "1.0")]);
    world.install("one", &["--pypi", "demo"]);
    publish_wheels(&index.routes, "demo", &["2.0"], &[]);
    // The archive has its proof.
    index.put("/pypi/demo/json", SERVER_ERROR);
    world.install("two", &["--conda", "tiny"]);
    assert_eq!(
        names(&world.path("project/gen-2/custom-pkgs/default")),
        ["demo-1.0-0.conda", "tiny-1.0-0.conda"]
    );
    assert_eq!(
        requests_in(&world, "gen-2", &["dependencies"]),
        ["demo", "tiny"]
    );
    assert!(requests_in(&world, "gen-2", &["pypi-dependencies"]).is_empty());
}

/// An install that does not name the request again never changes its source.
#[test]
fn an_earlier_request_stays_with_pypi() {
    let index = Index::new();
    publish_wheels(&index.routes, "demo", &["1.0"], &[]);
    let world = world(&index, &[], &[same("demo", "1.0"), pkg("tiny", "1.0")]);
    world.install("one", &["--pypi", "demo"]);
    index.sources("demo", &["1.0"], REPOSITORY);
    let run = world.plan("two", &["--conda", "tiny"]);
    assert_eq!(run.doc["from_conda"].as_array().map_or(0, Vec::len), 0);
    let run = world.plan("three", &["--pypi", "demo"]);
    assert_eq!(passed(run).doc["requests"][0]["replaces"], "demo");
}

/// No person made the conda request, thus a new request for the same package replaces it.
#[test]
fn scenario_the_same_request_again() {
    for environment in [&[][..], &["--env", "x"]] {
        let index = Index::new();
        index.sources("demo", &["1.0"], REPOSITORY);
        let world = world(&index, &[], &[same("demo", "1.0")]);
        let section: &[&str] = if environment.is_empty() {
            &[]
        } else {
            &["envs", "x"]
        };
        let of = |generation: &str, name: &str| {
            requests_in(&world, generation, &[section, &[name]].concat())
        };
        let request = [environment, &["--pypi", "demo"]].concat();
        world.install("one", &request);
        let plan = passed(world.plan("two", &request));
        assert_eq!(plan.doc["from_conda"][0]["name"], "demo");
        assert_eq!(plan.doc["requests"][0]["replaces"], "demo");
        world.install("three", &request);
        assert_eq!(of("gen-2", "dependencies"), ["demo"]);
        assert!(of("gen-2", "pypi-dependencies").is_empty());
        world.install("four", &[environment, &["--remove", "demo"]].concat());
        let text = world.text("project/gen-3/project.toml");
        assert!(!text.contains("demo"), "{text}");
    }
}

#[test]
fn scenario_a_new_version_of_a_package_from_conda() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    world.install("one", &["--pypi", "demo"]);
    world.publish("forge", &same("demo", "2.0"));
    let plan = passed(world.plan("two", &["--pypi", "demo>=2"]));
    assert_eq!(plan.doc["from_conda"][0]["version"], "2.0");
    assert_eq!(plan.doc["requests"][0]["replaces"], "demo");
    // PyPI has a wheel now.
    publish_wheels(&index.routes, "demo", &["2.0"], &[]);
    let plan = passed(world.plan("three", &["--pypi", "demo>=2"]));
    assert_eq!(plan.doc["from_conda"], json!([]));
    assert_eq!(plan.doc["requests"][0]["replaces"], "demo");
    world.install("four", &["--pypi", "demo>=2"]);
    assert!(!is_from_conda_in(&world, "gen-2", "demo"));
}

#[test]
fn scenario_a_person_requests_the_conda_package() {
    let index = Index::new();
    index.sources("demo", &["1.0", "2.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0"), same("demo", "2.0")]);
    world.install("one", &["--pypi", "demo"]);
    world.install("two", &["--conda", "demo ==1.0"]);
    refuses(&world, &["--pypi", "demo>=2"], "demo");
    let requests = ["--remove", "demo", "--pypi", "demo>=2"];
    let plan = passed(world.plan("three", &requests));
    assert_eq!(plan.doc["requests"][0]["replaces"], "demo ==1.0");
}

/// The archive is in the active generation, and the channel does not have it any more.
#[test]
fn a_proof_takes_the_archive_of_the_active_generation() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    world.install("one", &["--pypi", "demo"]);
    fs::rename(
        world.path("forge/noarch/demo-1.0-0.conda"),
        world.path("tmp/demo.conda"),
    )
    .expect("move archive");
    world.install("two", &["--env", "x", "--pypi", "demo"]);
}

#[test]
fn scenario_the_index_does_not_answer() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    for answer in [SERVER_ERROR, NOT_IMPLEMENTED, REDIRECT] {
        index.put("/pypi/demo/json", answer);
        let run = world.plan("no", &["--pypi", "demo"]);
        refused(&run, 4);
        assert!(names(&world.path("project")).is_empty());
    }
}

#[test]
fn a_channel_that_does_not_give_the_archive_is_no_conflict() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let world = world(&index, &[], &[same("demo", "1.0")]);
    fs::remove_file(world.path("forge/noarch/demo-1.0-0.conda")).expect("remove archive");
    refused(&world.plan("no", &["--pypi", "demo"]), 1);
}

/// The answer and the recipe have more than the limit.
#[test]
fn facts_over_the_limit_give_no_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    let mut large = same("demo", "1.0");
    let recipe = large.recipe.take().expect("recipe");
    large.recipe = Some(recipe + &" ".repeat(17 << 20));
    let of_archive = world(&index, &[], &[large]);
    let conflict = refuses(&of_archive, &["--pypi", "demo"], "demo");
    says(&conflict, "16777216 bytes");

    let of_index = world(&index, &[], &[same("demo", "1.0")]);
    let path = "/pypi/demo/json";
    let mut facts = index.routes.lock().expect("routes")[path].clone();
    facts.extend(" ".repeat(33 << 20).bytes());
    index.put(path, facts);
    let conflict = refuses(&of_index, &["--pypi", "demo"], "demo");
    says(&conflict, "33554432 bytes");
}

/// Each turn of the search takes one package of the base away, and the search has a limit.
#[test]
fn a_search_for_a_wheel_ends() {
    for (count, is_absent) in [(12, true), (17, false)] {
        let index = Index::new();
        let names: Vec<String> = (10..10 + count).map(|of| format!("lib{of}")).collect();
        let mut requires = vec!["gone".to_string()];
        requires.extend(names.iter().map(|name| format!("{name}<2")));
        let requires: Vec<&str> = requires.iter().map(String::as_str).collect();
        publish_wheels(&index.routes, "demo", &["1.0"], &requires);
        index.facts("demo", &["1.0"], REPOSITORY);
        index.sources("gone", &["1.0"], REPOSITORY);
        let mut base = Vec::new();
        for name in &names {
            publish_wheels(&index.routes, name, &["1.0"], &[]);
            let lib = pkg(name, "2.0").depends(&["python"]).pypi_name(name);
            let bound = format!("{name} >=2");
            base.extend([lib, pkg(&format!("core-{name}"), "1.0").depends(&[&bound])]);
        }
        let world = world(&index, &base, &[same("demo", "1.0")]);
        let run = world.plan("one", &["--pypi", "demo"]);
        let code = if is_absent { 0 } else { 3 };
        assert_eq!(run.code, code, "{count} {}\n{}", run.doc, run.stderr);
        if !is_absent {
            let reason = text_of(&run.doc["conflict"], "reason");
            assert!(!reason.contains("does not take its place"), "{reason}");
        }
    }
}

/// An index with no facts about a project gives no proof.
#[test]
fn an_index_with_no_project_address_gives_no_proof() {
    let index = Index::new();
    index.sources("demo", &["1.0"], REPOSITORY);
    index
        .routes
        .lock()
        .expect("routes")
        .remove("/pypi/demo/json");
    let world = world(&index, &[], &[same("demo", "1.0")]);
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "no facts about the project `demo`");
    index.put("/pypi/demo/json", "no facts");
    let conflict = refuses(&world, &["--pypi", "demo"], "demo");
    says(&conflict, "no facts about the project `demo`");
    index.facts("demo", &["1.0"], REPOSITORY);
    world.write_config(&format!(
        "pypi_indexes = [\"http://{0}/simple\", \"http://{0}/second\"]",
        index.address
    ));
    refuses(&world, &["--pypi", "demo"], "demo");
}

#[test]
fn scenario_an_install_from_pypi_gets_an_old_version() {
    let index = Index::new();
    publish_wheels(&index.routes, "ship", &["1.0"], &[]);
    let world = world(&index, &[], &[]);
    world.install("one", &["--pypi", "ship"]);
    for (name, old, newest) in [("fish", "0.0.0a0", "0.5.0"), ("ship", "1.0", "2.0")] {
        let wheels = vec![wheel(name, old, &[]), wheel(name, newest, &["absent"])];
        publish_files(&index.routes, name, wheels);
    }
    let plan = passed(world.plan("two", &["--pypi", "fish"]));
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    let active = passed(world.activate("two"));
    let line = format!(
        "`fish` in `default` ({PLATFORM}) has the version 0.0.0a0, and PyPI has 0.5.0. The solve found no newer version that fits."
    );
    for run in [&plan, &active] {
        assert_eq!(run.stderr.lines().next(), Some(line.as_str()));
        // `ship` is a request of an earlier install.
        let older = run.doc["older"].as_array().expect("older");
        assert_eq!(older.len(), 1, "{older:?}");
    }
}
