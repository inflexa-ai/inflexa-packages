//! The live tests against CRAN and GitHub. CI does not run them. Run them with
//! `cargo test -p inflexa-r-recipes --test generate_live -- --ignored`.

use std::path::Path;
use std::process::Command;

fn parse(recipe: &str) -> serde_json::Value {
    serde_saphyr::from_str(recipe).expect("valid YAML")
}

const BIN: &str = env!("CARGO_BIN_EXE_inflexa-r-recipes");

fn recipe(out: &Path, conda_name: &str) -> String {
    let path = out.join(conda_name).join("recipe.yaml");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// `crayon` and `rlang` from the live CRAN index: a noarch recipe and an
/// architecture recipe, each with the sha256 of its archive. Both depend on
/// base packages only, so the closure is the two roots.
#[test]
#[ignore = "reaches CRAN"]
fn the_closure_of_crayon_and_rlang_comes_from_cran() {
    let out = tempfile::tempdir().expect("tempdir");
    let output = Command::new(BIN)
        .args(["generate", "--cran", "crayon", "--cran", "rlang"])
        .arg("--out")
        .arg(out.path())
        .output()
        .expect("the binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert_eq!(
        stdout.lines().count(),
        2,
        "the closure is the two roots: {stdout}"
    );
    assert!(
        stdout.contains("recipe r-crayon 1.5.3 (noarch)"),
        "{stdout}"
    );
    assert!(stdout.contains("recipe r-rlang 1.3.0 (arch)"), "{stdout}");

    let crayon = recipe(out.path(), "r-crayon");
    assert!(crayon.contains("  noarch: generic\n"), "{crayon}");
    assert_eq!(
        parse(&crayon)["source"][0]["url"][0],
        serde_json::json!("https://cran.r-project.org/src/contrib/crayon_1.5.3.tar.gz"),
        "{crayon}"
    );
    assert!(crayon.contains("  sha256: "), "{crayon}");
    assert!(
        crayon.contains("  host:\n  - r-base ==4.6.2\n  run:\n  - r-base ==4.6.2\n"),
        "{crayon}"
    );

    let rlang = recipe(out.path(), "r-rlang");
    assert!(!rlang.contains("noarch"), "{rlang}");
    assert!(
        rlang.contains(
            "  build:\n  - ${{ compiler('c') }}\n  - ${{ compiler('cxx') }}\n  - ${{ compiler('fortran') }}\n  - make\n"
        ),
        "{rlang}"
    );
    assert!(rlang.contains("  sha256: "), "{rlang}");
}

/// `cli` from the live GitHub API, by its tag: the production reader of the
/// `DESCRIPTION` and of the `src` entry, which no offline test serves. The
/// `DESCRIPTION` has no `NeedsCompilation`, so only the `src` directory makes
/// the recipe an architecture recipe with the fixed build set. Its
/// dependencies are base packages, so the closure is the root.
#[test]
#[ignore = "reaches GitHub"]
fn a_github_root_comes_from_the_contents_api() {
    let out = tempfile::tempdir().expect("tempdir");
    let output = Command::new(BIN)
        .args(["generate", "--github", "r-lib/cli@v3.6.4"])
        .arg("--out")
        .arg(out.path())
        .output()
        .expect("the binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(
        stdout.contains("resolved r-lib/cli@v3.6.4 -> 8a5b50ec813a2d31b59eb2ce08abad9a769ab1d2"),
        "{stdout}"
    );
    assert!(stdout.contains("recipe r-cli 3.6.4 (arch)"), "{stdout}");
    let cli = recipe(out.path(), "r-cli");
    assert!(
        cli.contains(
            "source:\n- git: https://github.com/r-lib/cli\n  rev: 8a5b50ec813a2d31b59eb2ce08abad9a769ab1d2\n"
        ),
        "{cli}"
    );
    assert!(
        cli.contains(
            "  build:\n  - ${{ compiler('c') }}\n  - ${{ compiler('cxx') }}\n  - ${{ compiler('fortran') }}\n  - make\n"
        ),
        "{cli}"
    );
    assert!(!cli.contains("noarch"), "{cli}");
}
