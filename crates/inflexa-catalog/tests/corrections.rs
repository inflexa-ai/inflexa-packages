//! The rules of `corrections.toml` (openspec spec `dag-ci-r2-publish`), through the command that
//! `packages.yml` runs. `catalog_integration.rs` runs it on the files of the repository.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

/// `r-aligned` and `r-second` compile the code of `r-headers`. `r-caller` only imports it.
fn write_catalog(dir: &Path) {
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
    fs::write(dir.join("corrections.toml"), rows).expect("corrections.toml");
    let run = Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"))
        .arg("check-corrections")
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
