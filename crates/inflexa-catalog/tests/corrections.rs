//! The rules of `corrections.toml` (openspec spec `dag-ci-r2-publish`), through the command that
//! `packages.yml` runs. `catalog_integration.rs` runs it on the files of the repository.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

const PATCHES: &str = "crates/inflexa-r-recipes/src/sysreqs";

/// `r-aligned` and `r-second` compile the code of `r-headers`. `r-caller` only imports it.
fn write_catalog(dir: &Path) {
    fs::create_dir_all(dir.join(PATCHES)).expect("mkdir");
    let row = |name: &str, version: &str, field: &str| {
        serde_json::json!({
            "name": name, "version": version, "published": null, field: ["Headers"],
            "source": {"cran": {"sha256": "a".repeat(64)}}
        })
    };
    let mut headers = row("Headers", "1.4-2", "imports");
    headers["imports"] = serde_json::json!([]);
    let lock = serde_json::json!({
        "bioconductor": "3.24",
        "packages": [
            row("aligned", "1.0", "linking_to"),
            row("caller", "1.0", "imports"),
            headers,
            row("second", "1.0", "linking_to"),
        ]
    });
    fs::write(dir.join("r-lock.json"), lock.to_string()).expect("r-lock.json");
}

fn write_recipe(dir: &Path, name: &str, build: &str) {
    let recipe = dir.join("python-recipes").join(name);
    fs::create_dir_all(&recipe).expect("mkdir");
    let text = format!("package:\n  name: {name}\n  version: \"2.0\"\n{build}");
    fs::write(recipe.join("recipe.yaml"), text).expect("recipe.yaml");
}

/// Run the command in `dir` on `rows`. The result is its error.
fn check(dir: &Path, rows: &str) -> Option<String> {
    check_with(dir, rows, &[])
}

fn check_with(dir: &Path, rows: &str, args: &[&str]) -> Option<String> {
    fs::write(dir.join("corrections.toml"), rows).expect("corrections.toml");
    let run = Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"))
        .arg("check-corrections")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run check-corrections");
    let error = String::from_utf8_lossy(&run.stderr).into_owned();
    (!run.status.success()).then_some(error)
}

/// `expected` is a part of the error, or `ok`.
fn expect(case: &str, result: Option<String>, expected: &str) {
    match result {
        None => assert_eq!(expected, "ok", "{case}"),
        Some(error) => assert!(
            expected != "ok" && error.contains(expected),
            "{case}: {error}"
        ),
    }
}

fn row(package: &str, version: &str, build: u64, more: &str) -> String {
    format!(
        "[[correction]]\npackage = \"{package}\"\nversion = \"{version}\"\nbuild = {build}\nreason = \"A defect\"\n{more}\n"
    )
}

/// Scenarios: "A row that does not fit the catalog" and "A package that others compile into their code".
#[test]
fn each_row_fits_the_catalog() {
    let tmp = TempDir::new().expect("tempdir");
    write_catalog(tmp.path());
    write_recipe(tmp.path(), "tool", "build:\n  number: 0\n");
    let caller = row("r-caller", "1.0", 1, "");
    let headers = row("r-headers", "1.4-2", 1, "");
    let aligned = row("r-aligned", "1.0", 1, "");
    let one = row("r-headers", "1.4-2", 1, "dependents = [\"r-aligned\"]");
    for (case, rows, expected) in [
        ("no row", String::new(), "ok"),
        ("a row", caller.clone(), "ok"),
        (
            "an unknown package",
            row("r-other", "1.0", 1, ""),
            "r-other: the catalog does not have this package",
        ),
        (
            "a stale version",
            row("r-caller", "0.9", 1, ""),
            "r-caller: the row is for 0.9, and the catalog has 1.0. Delete the row, and the name in `dependents`",
        ),
        (
            "two rows",
            format!("{caller}{caller}"),
            "r-caller: it has two rows",
        ),
        (
            "the number of a first build",
            row("r-caller", "1.0", 0, ""),
            "r-caller: the first correction has the build number 1",
        ),
        (
            "an empty reason",
            caller.replace("A defect", " "),
            "r-caller: the reason is empty",
        ),
        (
            "no reason",
            caller.replace("reason", "#"),
            "missing field `reason`",
        ),
        (
            "an unknown field",
            row("r-caller", "1.0", 1, "defect = true"),
            "unknown field `defect`",
        ),
        (
            "a mark",
            row("r-caller", "1.0", 1, "defective = true"),
            "ok",
        ),
        (
            "a reason with a line break",
            caller.replace("A defect", "A defect\\nand more"),
            "r-caller: the reason must be one line of at most 500 characters",
        ),
        (
            "a reason with a line separator",
            caller.replace("A defect", "A defect\u{2028}and more"),
            "r-caller: the reason must be one line of at most 500 characters",
        ),
        (
            "a reason that changes the direction of the text",
            caller.replace("A defect", "A \u{202e}defect"),
            "r-caller: the reason must be one line of at most 500 characters",
        ),
        (
            "the longest reason",
            row("r-caller", "1.0", 1, "").replace("A defect", &"a".repeat(500)),
            "ok",
        ),
        (
            "a long reason",
            caller.replace("A defect", &"a".repeat(501)),
            "r-caller: the reason must be one line of at most 500 characters",
        ),
        (
            "a malformed version",
            row("r-caller", "1..0!", 1, ""),
            "corrections.toml: r-caller: \"1..0!\" is not a conda version",
        ),
        (
            "nothing about the dependents",
            headers.clone(),
            "r-headers: these packages compile its code (LinkingTo): r-aligned, r-second. Name in",
        ),
        // The row of `r-aligned` can be from an earlier correction.
        (
            "a row for a dependent",
            format!("{headers}{aligned}"),
            "(LinkingTo): r-aligned, r-second. Name in",
        ),
        (
            "no dependent builds again",
            row("r-headers", "1.4_2", 1, "dependents = []"),
            "ok",
        ),
        ("a dependent builds again", format!("{one}{aligned}"), "ok"),
        (
            "a dependent without a row",
            one.clone(),
            "r-headers: r-aligned builds again, and has no row",
        ),
        (
            "a name that is no dependent",
            format!(
                "{}{caller}",
                row("r-headers", "1.4-2", 1, "dependents = [\"r-caller\"]")
            ),
            "r-headers: r-caller does not compile its code (LinkingTo)",
        ),
    ] {
        expect(case, check(tmp.path(), &rows), expected);
    }
}

/// Scenario: "A Python recipe and its row have different numbers".
#[test]
fn a_python_recipe_has_the_number_of_its_row() {
    let tmp = TempDir::new().expect("tempdir");
    write_catalog(tmp.path());
    let correction = row("tool", "2.0", 1, "");
    for (build, rows, expected) in [
        ("build:\n  number: 1\n", correction.as_str(), "ok"),
        ("build:\n  noarch: python\n", "", "ok"),
        ("", "", "ok"),
        (
            "build:\n  number: 0\n",
            &correction,
            "tool: its recipe has the build number 0, and corrections.toml gives 1",
        ),
        (
            "",
            &correction,
            "tool: its recipe has the build number 0, and corrections.toml gives 1",
        ),
        (
            "build:\n  number: 1\n",
            "",
            "tool: its recipe has the build number 1, and corrections.toml gives 0",
        ),
        (
            "build:\n  number: one\n",
            "",
            "has a build number that is not a whole number",
        ),
    ] {
        write_recipe(tmp.path(), "tool", build);
        let case = format!("{build:?} {rows:?}");
        expect(&case, check(tmp.path(), rows), expected);
    }
}

/// A repository with the R packages of `write_catalog`, a patch for `caller`, and the recipe `tool`.
fn write_repository(dir: &Path) {
    write_catalog(dir);
    write_recipe(dir, "tool", "build:\n  number: 0\n");
    change_row(dir, "second", |row| {
        row["source"] =
            serde_json::json!({"github": {"repo": "a/second", "commit": "a".repeat(40)}});
    });
    fs::write(dir.join(PATCHES).join("caller.patch"), "first").expect("caller.patch");
    fs::write(dir.join(PATCHES).join("rules.json"), "first").expect("rules.json");
}

fn change_row(dir: &Path, name: &str, change: impl FnOnce(&mut serde_json::Value)) {
    let path = dir.join("r-lock.json");
    let text = fs::read_to_string(&path).expect("r-lock.json");
    let mut lock: serde_json::Value = serde_json::from_str(&text).expect("a lock");
    let rows = lock["packages"].as_array_mut().expect("packages");
    let row = rows.iter_mut().find(|row| row["name"] == name);
    change(row.expect("a row"));
    fs::write(&path, lock.to_string()).expect("r-lock.json");
}

/// Scenarios: "A changed recipe with the same number", "A changed recipe with a higher number", and
/// "A new version".
#[test]
fn a_changed_recipe_has_a_higher_number() {
    type Change = fn(&Path);
    let caller = |build| row("r-caller", "1.0", build, "");
    let tool = |build| row("tool", "2.0", build, "");
    let stays = |name: &str, version: &str, old: u64, now: u64| {
        format!(
            "{name}: its recipe changed, and the version is {version} as before. The build number must be higher than {old}, and it is {now}"
        )
    };
    let patch: Change = |dir| {
        fs::write(dir.join(PATCHES).join("caller.patch"), "second").expect("caller.patch");
    };
    let no_patch: Change = |dir| {
        fs::remove_file(dir.join(PATCHES).join("caller.patch")).expect("caller.patch");
    };
    let source: Change = |dir| {
        change_row(dir, "caller", |row| {
            row["source"]["cran"]["sha256"] = "b".repeat(64).into();
        });
    };
    let published: Change = |dir| {
        change_row(dir, "caller", |row| {
            row["published"] = serde_json::json!({
                "url": "https://conda.anaconda.org/conda-forge/linux-64/r-caller-1.0-r45_1.conda",
                "sha256": "c".repeat(64)
            });
        });
    };
    let dependency: Change = |dir| {
        change_row(dir, "caller", |row| row["imports"] = serde_json::json!([]));
    };
    let version: Change = |dir| {
        change_row(dir, "caller", |row| {
            row["version"] = "1.1".into();
            row["source"]["cran"]["sha256"] = "b".repeat(64).into();
        });
        fs::remove_file(dir.join(PATCHES).join("caller.patch")).expect("caller.patch");
    };
    let recipe_version: Change = |dir| {
        write_recipe(dir, "tool", "build:\n  script: x\n");
        let path = dir.join("python-recipes/tool/recipe.yaml");
        let text = fs::read_to_string(&path).expect("recipe.yaml");
        fs::write(&path, text.replace("2.0", "2.1")).expect("recipe.yaml");
    };
    let commit: Change = |dir| {
        change_row(dir, "second", |row| {
            row["source"]["github"]["commit"] = "b".repeat(40).into();
        });
    };
    let tag: Change = |dir| {
        change_row(dir, "second", |row| {
            row["source"]["github"]["tag"] = "v1.0".into()
        });
    };
    let recipe: Change = |dir| write_recipe(dir, "tool", "build:\n  number: 0\n  script: x\n");
    let recipe_1: Change = |dir| write_recipe(dir, "tool", "build:\n  number: 1\n  script: x\n");
    let file: Change = |dir| {
        fs::write(dir.join("python-recipes/tool/fix.patch"), "a fix").expect("fix.patch");
    };
    let folder: Change = |dir| {
        write_recipe(dir, "tool", "build:\n  number: 0\n  script: x\n");
        let recipes = dir.join("python-recipes");
        fs::rename(recipes.join("tool"), recipes.join("tool-2")).expect("rename");
    };
    let new_recipe: Change = |dir| write_recipe(dir, "other", "");
    let generator: Change = |dir| {
        let rules = "x".repeat(1024 * 1024 + 1);
        fs::write(dir.join(PATCHES).join("rules.json"), rules).expect("rules.json");
    };
    let stray: Change = |dir| {
        fs::write(dir.join(PATCHES).join("absent.patch"), "a fix").expect("absent.patch");
    };
    let nothing: Change = |_| {};
    let none = String::new;
    let ok = || "ok".to_string();
    for (case, change, base_rows, rows, expected) in [
        ("no change", nothing, none(), none(), ok()),
        ("a number with no change", nothing, none(), caller(1), ok()),
        (
            "a patch",
            patch,
            none(),
            none(),
            stays("r-caller", "1.0", 0, 0),
        ),
        ("a patch and a number", patch, none(), caller(1), ok()),
        (
            "a patch after a correction",
            patch,
            caller(1),
            caller(1),
            stays("r-caller", "1.0", 1, 1),
        ),
        ("a second correction", patch, caller(1), caller(2), ok()),
        (
            "a lower number",
            patch,
            caller(1),
            none(),
            stays("r-caller", "1.0", 1, 0),
        ),
        (
            "no patch",
            no_patch,
            none(),
            none(),
            stays("r-caller", "1.0", 0, 0),
        ),
        (
            "a source",
            source,
            none(),
            none(),
            stays("r-caller", "1.0", 0, 0),
        ),
        (
            "a published recipe",
            published,
            none(),
            none(),
            stays("r-caller", "1.0", 0, 0),
        ),
        ("a dependency", dependency, none(), none(), ok()),
        ("a new version", version, caller(1), none(), ok()),
        ("a new version of a recipe", recipe_version, tool(1), none(), ok()),
        (
            "a commit",
            commit,
            none(),
            none(),
            "r-second: its recipe changed, and the version is 1.0 as before. The build number must be higher than 0, and it is 0 (\"Correct a public package\" in README.md). Its source changed too. If the package is public, it needs a new version".to_string(),
        ),
        ("a tag", tag, none(), none(), ok()),
        (
            "a recipe",
            recipe,
            none(),
            none(),
            stays("tool", "2.0", 0, 0),
        ),
        ("a recipe and a number", recipe_1, none(), tool(1), ok()),
        ("a file", file, none(), none(), stays("tool", "2.0", 0, 0)),
        (
            "a folder",
            folder,
            none(),
            none(),
            stays("tool", "2.0", 0, 0),
        ),
        ("a new recipe", new_recipe, none(), none(), ok()),
        ("a rule of the generator", generator, none(), none(), ok()),
        (
            "a patch for no package",
            stray,
            none(),
            none(),
            "there is a patch for r-absent, and r-lock.json does not have this package".to_string(),
        ),
    ] {
        let tmp = TempDir::new().expect("tempdir");
        let (base, head) = (tmp.path().join("base"), tmp.path().join("head"));
        for dir in [&base, &head] {
            write_repository(dir);
        }
        fs::write(base.join("corrections.toml"), base_rows).expect("corrections.toml");
        change(&head);
        expect(
            case,
            check_with(&head, &rows, &["--base", "../base"]),
            &expected,
        );
    }
}

/// The base can have a fault that the pull request repairs.
#[test]
fn a_patch_for_no_package_can_go_away() {
    let tmp = TempDir::new().expect("tempdir");
    let (base, head) = (tmp.path().join("base"), tmp.path().join("head"));
    for dir in [&base, &head] {
        write_repository(dir);
    }
    fs::write(base.join("corrections.toml"), "").expect("corrections.toml");
    fs::write(base.join(PATCHES).join("absent.patch"), "a fix").expect("absent.patch");
    let case = "a patch for no package on the base";
    expect(case, check_with(&head, "", &["--base", "../base"]), "ok");
}

/// `HEAD^1` is the base only in a checkout of the merge commit with its parents.
#[test]
fn ci_compares_each_pull_request_with_its_base() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/ci.yml");
    let workflow = fs::read_to_string(path).expect("ci.yml");
    for part in [
        "fetch-depth: 2",
        "git worktree add --detach \"${RUNNER_TEMP}/base\" 'HEAD^1'",
        "check-corrections --base \"${RUNNER_TEMP}/base\"",
    ] {
        assert!(workflow.contains(part), "ci.yml has no {part}");
    }
}

/// One run names each package, thus a person corrects them together.
#[test]
fn a_run_names_each_changed_recipe() {
    let tmp = TempDir::new().expect("tempdir");
    let (base, head) = (tmp.path().join("base"), tmp.path().join("head"));
    for dir in [&base, &head] {
        write_repository(dir);
    }
    fs::write(base.join("corrections.toml"), "").expect("corrections.toml");
    fs::remove_file(head.join(PATCHES).join("caller.patch")).expect("caller.patch");
    write_recipe(&head, "tool", "");
    let error = check_with(&head, "", &["--base", "../base"]).expect("an error");
    for name in ["r-caller: its recipe changed", "tool: its recipe changed"] {
        assert!(error.contains(name), "{error}");
    }
}
