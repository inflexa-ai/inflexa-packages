//! The stop of an install at a license that is not clear, and the claims of a person.

mod left_out;

use super::*;

const TERMS: &str = "Only for research.\n";

/// The packages of a stop: `<ecosystem> <name> <version> <reason>`.
pub(super) fn asked(run: &JsonRun) -> Vec<String> {
    assert_eq!(run.code, 6, "{}\n{}", run.doc, run.stderr);
    assert_eq!(run.doc["outcome"], "needs-attestation");
    let packages = run.doc["packages"].as_array().expect("packages").iter();
    let packages = packages.map(|of| {
        let text = text_of(of, "text");
        let digest = hex(&compute_bytes_digest::<Sha256>(text));
        assert_eq!(text_of(of, "license_sha256"), digest);
        assert!(run.stderr.contains(&digest), "{}", run.stderr);
        ["ecosystem", "name", "version", "reason"]
            .map(|field| text_of(of, field))
            .join(" ")
    });
    packages.collect()
}

/// A claim for each package of a stop.
pub(super) fn claims(run: &JsonRun) -> Vec<Value> {
    let packages = run.doc["packages"].as_array().expect("packages").iter();
    let claims = packages.map(|of| {
        json!({
            "ecosystem": of["ecosystem"], "name": of["name"], "license_sha256": of["license_sha256"],
            "claim": "organization", "person": "user-17", "date": "2026-12-29",
        })
    });
    claims.collect()
}

impl World {
    fn attest(&self, claims: &[Value]) -> [String; 2] {
        let path = self.path("attestations.json");
        write_file(
            &path,
            json!({ "schema": 1, "attestations": claims }).to_string(),
        );
        ["--attestations".to_string(), path.display().to_string()]
    }

    pub(super) fn plan_with(&self, id: &str, requests: &[&str], claims: &[Value]) -> JsonRun {
        let claims = self.attest(claims);
        let claims = claims.iter().map(String::as_str);
        self.plan(
            id,
            &requests.iter().copied().chain(claims).collect::<Vec<_>>(),
        )
    }

    /// The names of the packages in the claims of a generation.
    fn attested(&self, generation: &str) -> Vec<String> {
        let text = self.text(&format!("project/{generation}/attestations.json"));
        let document: Value = serde_json::from_str(&text).expect("JSON");
        let claims = document["attestations"].as_array().expect("claims").iter();
        claims.map(|of| text_of(of, "name").to_string()).collect()
    }
}

#[test]
fn scenario_an_install_asks_for_each_license_that_is_not_clear() {
    let limited = pkg("limited", "1.0").license(Some("LicenseRef-Vendor"), &[("LICENSE", TERMS)]);
    let mut packages = base();
    packages.push(python());
    let world = World::new(
        &packages,
        &[
            limited.clone(),
            pkg("open", "1.0").depends(&["limited"]),
            pkg("later", "1.0"),
        ],
    );
    world.publish(
        "tools",
        &pkg("tool", "1.0").license(Some("CC-BY-NC-4.0"), &[]),
    );
    world.publish("forge", &pkg("silent", "1.0").license(None, &[]));
    world.builds(
        &[("r-demo", "0.1", "noarch", json!("cran"))],
        &[pkg("r-demo", "0.1")],
    );
    let license =
        json!({ "stated": "GPL-3 + file TERMS", "files": [{ "name": "TERMS", "text": TERMS }] });
    world.set_report("r-demo", "license", license);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    let no_license = wheel_with("demo", "1.0", &[], "", TERMS);
    publish_files(&routes, "demo", vec![no_license]);

    let requests = [
        "--cran", "Demo", "--conda", "open", "--pypi", "demo", "--tool", "tool",
    ];
    let stop = world.plan("one", &requests);
    let all = [
        "conda limited 1.0 unknown",
        "conda r-demo 0.1 unknown",
        "conda tool 1.0 limited",
        "pypi demo 1.0 unknown",
    ];
    assert_eq!(asked(&stop), all);
    assert!(names(&world.path("project")).is_empty());
    for text in [
        "the install stopped, because a license is not clear",
        "`GPL-3 + file TERMS`",
        "An agent must never",
    ] {
        assert!(stop.stderr.contains(text), "{}", stop.stderr);
    }

    // Each other claim has no effect: a claim for another package, and one for another text.
    let all = claims(&stop);
    let mut wrong = all.clone();
    wrong[0]["name"] = json!("open");
    wrong[1]["license_sha256"] = json!(hex(&[7; 32]));
    let stop = world.plan_with("two", &requests, &wrong);
    assert_eq!(
        asked(&stop),
        ["conda limited 1.0 unknown", "conda r-demo 0.1 unknown"]
    );

    let mut given = all;
    given.push(wrong[0].clone());
    passed(world.plan_with("three", &requests, &given));
    // `lock` takes the archive that the check read.
    fs::remove_file(world.path("forge/noarch").join(limited.file_name())).expect("delete");
    passed(world.build("three"));
    passed(world.lock("three"));
    passed(world.check("three"));
    passed(world.activate("three"));
    // The project keeps each claim of a person, also the one that no package needs.
    let of_project = ["limited", "open", "r-demo", "tool", "demo"];
    assert_eq!(world.attested("gen-1"), of_project);

    // The project has these packages, thus the next install asks only for a new one.
    let stop = world.plan("four", &["--env", "side", "--conda", "silent"]);
    assert_eq!(asked(&stop), ["conda silent 1.0 not-stated"]);
    world.install("five", &["--conda", "later"]);
    assert_eq!(world.attested("gen-2"), of_project);
}

#[test]
fn scenario_an_open_license_does_not_stop_an_install() {
    let isc = spdx::license_id("ISC").expect("an id").text();
    let world = World::new(
        &base(),
        &[
            pkg("extra", "1.0").license(Some("GPL-3.0-or-later AND MIT"), &[("LICENSE", TERMS)]),
            pkg("by-file", "1.0").license(Some("LicenseRef-Own"), &[("LICENSE", isc)]),
        ],
    );
    let plan = passed(world.plan("one", &["--conda", "extra", "--conda", "by-file"]));
    let package = json!({ "ecosystem": "conda", "name": "by-file", "version": "1.0" });
    passed(world.build("one"));
    let lock = passed(world.lock("one"));
    passed(world.check("one"));
    let activate = passed(world.activate("one"));
    let named = "read the license of conda `by-file` 1.0: only its files or one of its fields say that it is open";
    for step in [plan, lock, activate] {
        assert_eq!(step.doc["open_not_stated"], json!([package]));
        assert!(step.stderr.contains(named), "{}", step.stderr);
    }
    assert_eq!(
        names(&world.path("project/gen-1")),
        ["custom-pkgs", "project.lock", "project.toml"]
    );
}

#[test]
fn an_archive_that_the_base_has_for_another_environment_does_not_ask() {
    let limited = pkg("limited", "1.0").license(None, &[("LICENSE", TERMS)]);
    let other = pkg("other", "1.0").license(None, &[("LICENSE", TERMS)]);
    let world = World::new(&base(), &[limited.clone(), other]);
    world.set_base(&base(), &[pkg("base-tool", "1.0"), limited]);
    let stop = world.plan("one", &["--conda", "limited", "--conda", "other"]);
    assert_eq!(asked(&stop), ["conda other 1.0 unknown"]);
}

#[test]
fn an_archive_that_its_channel_withdrew_does_not_ask() {
    let limited = |version| pkg("limited", version).license(None, &[("LICENSE", TERMS)]);
    let [of_base, of_project] = [limited("1.0"), limited("2.0")];
    let channel = [of_base.clone(), of_project.clone(), pkg("later", "1.0")];
    let world = World::new(std::slice::from_ref(&of_base), &channel);
    let requests = ["--conda", "limited >=2"];
    let claims = claims(&world.plan("one", &requests));
    passed(world.plan_with("two", &requests, &claims));
    passed(world.build("two"));
    passed(world.lock("two"));
    passed(world.check("two"));
    passed(world.activate("two"));
    world.withdraw("forge", &of_base);
    world.withdraw("forge", &of_project);
    world.install("three", &["--conda", "later"]);
    assert!(default_archives(&world, "gen-2").contains(&"limited-2.0-0.conda".to_string()));
    world.install("four", &["--remove", "limited"]);
    assert_eq!(default_archives(&world, "gen-3"), ["later-1.0-0.conda"]);
}

#[test]
fn a_wheel_decides_when_the_index_gives_no_metadata() {
    let mut packages = base();
    packages.push(python());
    let world = World::new(&packages, &[]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    let field = "License: Only for research\n";
    publish_wheels(&routes, "open", &["1.0"], &[]);
    for name in ["limited", "broken"] {
        publish_files(&routes, name, vec![wheel_with(name, "1.0", &[], field, "")]);
    }
    for name in ["open", "limited", "broken"] {
        let index = format!("/simple/{name}/");
        let mut routes = routes.lock().expect("routes");
        let metadata = format!("/files/{name}-1.0-py3-none-any.whl.metadata");
        routes.remove(&metadata);
        if name == "broken" {
            routes.insert(metadata, SERVER_ERROR.to_vec());
        }
        let text = String::from_utf8(routes[&index].clone()).expect("UTF-8");
        let mut project: Value = serde_json::from_str(&text).expect("JSON");
        let file = project["files"][0].as_object_mut().expect("a file");
        file.remove("core-metadata");
        routes.insert(index, project.to_string().into_bytes());
    }
    let requests = ["--pypi", "open", "--pypi", "limited", "--pypi", "broken"];
    let stop = world.plan("one", &requests);
    let all = ["pypi broken 1.0 limited", "pypi limited 1.0 limited"];
    assert_eq!(asked(&stop), all);
}

#[test]
fn scenario_a_dependency_that_only_the_built_archive_has_asks_one_time() {
    let isc = spdx::license_id("ISC").expect("an id").text();
    let world = World::new(
        &base(),
        &[
            pkg("late", "1.0").license(None, &[("LICENSE", TERMS)]),
            pkg("late-open", "1.0").license(None, &[("LICENSE", isc)]),
        ],
    );
    // `lock` has no license from the report for the archive. The one in the archive must not ask again.
    let built = pkg("r-demo", "0.1")
        .license(Some("LicenseRef-Vendor"), &[("LICENSE", TERMS)])
        .depends(&["late", "late-open"]);
    world.builds(&[("r-demo", "0.1", "noarch", json!("cran"))], &[built]);
    // The recipe does not name the two, as for a `run_exports`.
    let requirements = json!({ "host": [], "run": [] });
    world.set_report("r-demo", "requirements", requirements);
    let license =
        json!({ "stated": "file LICENSE", "files": [{ "name": "LICENSE", "text": isc }] });
    world.set_report("r-demo", "license", license);
    let requests = ["--cran", "Demo"];
    passed(world.plan("one", &requests));
    passed(world.build("one"));
    let stop = world.lock("one");
    assert!(
        stop.stderr.contains("Keep the claims of an earlier stop"),
        "{}",
        stop.stderr
    );
    assert_eq!(asked(&stop), ["conda late 1.0 unknown"]);

    passed(world.plan_with("two", &requests, &claims(&stop)));
    passed(world.build("two"));
    let lock = passed(world.lock("two"));
    passed(world.check("two"));
    let activate = passed(world.activate("two"));
    assert_eq!(world.attested("gen-1"), ["late"]);
    // `plan` has the license of a package of the build, and `lock` keeps what it found.
    let named = json!([
        { "ecosystem": "conda", "name": "late-open", "version": "1.0" },
        { "ecosystem": "conda", "name": "r-demo", "version": "0.1" },
    ]);
    for step in [lock, activate] {
        assert_eq!(step.doc["open_not_stated"], named);
    }
}

#[test]
fn a_wheel_with_the_name_of_a_build_is_named_one_time() {
    let mut packages = base();
    packages.push(python());
    let world = World::new(&packages, &[]);
    let build = ("r-demo", "0.1", "noarch", json!("cran"));
    world.builds(&[build], &[pkg("r-demo", "0.1")]);
    let routes = Routes::default();
    let address = serve(&routes);
    world.write_config(&format!("pypi_indexes = [\"http://{address}/simple\"]"));
    let isc = spdx::license_id("ISC").expect("an id").text();
    publish_files(
        &routes,
        "r-demo",
        vec![wheel_with("r-demo", "2.0", &[], "", isc)],
    );
    let plan = passed(world.plan("one", &["--cran", "Demo", "--pypi", "r-demo"]));
    passed(world.build("one"));
    let lock = passed(world.lock("one"));
    let package = json!({ "ecosystem": "pypi", "name": "r-demo", "version": "2.0" });
    for step in [plan, lock] {
        assert_eq!(step.doc["open_not_stated"], json!([package]));
    }
}

#[test]
fn a_package_of_two_environments_is_named_one_time() {
    let isc = spdx::license_id("ISC").expect("an id").text();
    let by_file = pkg("by-file", "1.0").license(None, &[("LICENSE", isc)]);
    let world = World::new(&base(), std::slice::from_ref(&by_file));
    // Another build of this version, which only `tools` can take.
    world.publish("tools", &by_file.build("1"));
    let requests = ["--conda", "by-file", "--tool", "by-file"];
    let plan = passed(world.plan("one", &requests));
    let package = json!({ "ecosystem": "conda", "name": "by-file", "version": "1.0" });
    assert_eq!(plan.doc["open_not_stated"], json!([package]));
}

#[test]
fn scenario_a_new_text_asks_again() {
    let limited = |version, terms| pkg("limited", version).license(None, &[("LICENSE", terms)]);
    let world = World::new(&base(), &[limited("1.0", TERMS)]);
    let requests = ["--conda", "limited"];
    let claims = claims(&world.plan("one", &requests));
    passed(world.plan_with("two", &requests, &claims));
    passed(world.build("two"));

    // The channel changes between `plan` and `lock`.
    let other = limited("2.0", "Never for research.\n");
    world.publish("forge", &other);
    assert_eq!(asked(&world.lock("two")), ["conda limited 2.0 unknown"]);
    assert!(!world.path("project/gen-1").exists());

    // A claim is for a text, and not for a version.
    world.withdraw("forge", &other);
    world.publish("forge", &limited("2.0", TERMS).build("1"));
    passed(world.plan_with("three", &requests, &claims));
    passed(world.build("three"));
    passed(world.lock("three"));
    passed(world.check("three"));
    passed(world.activate("three"));
    assert_eq!(
        world.locked("gen-1/project.lock", "default")[3],
        "limited 2.0"
    );
}

#[test]
fn scenario_an_invalid_file_of_claims_is_refused() {
    let world = World::new(&base(), &[pkg("extra", "1.0")]);
    let claim = json!({ "ecosystem": "conda", "name": "extra", "claim": "agent" });
    let run = world.plan_with("one", &["--conda", "extra"], &[claim]);
    assert!(
        refused(&run, 2).contains("unknown variant `agent`"),
        "{}",
        run.doc
    );
    let run = world.plan(
        "one",
        &["--conda", "extra", "--attestations", "/absent.json"],
    );
    assert!(refused(&run, 1).contains("/absent.json"), "{}", run.doc);
    assert!(names(&world.path("project")).is_empty());
}
