use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_inflexa-r-recipes");

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("the binary runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("an exit code")
}

#[test]
fn help_prints_the_exit_codes_and_exits_zero() {
    let output = run(&["--help"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("generate"), "{text}");
    assert!(text.contains("Exit codes:"), "{text}");
    assert!(text.contains("4  Network or channel fetch error"), "{text}");
}

#[test]
fn version_exits_zero() {
    let output = run(&["--version"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        format!("inflexa-r-recipes {}\n", env!("CARGO_PKG_VERSION"))
    );
}

/// Spec: "Usage errors exit with code 2".
#[test]
fn usage_errors_exit_with_code_2() {
    let output = run(&["generate", "--no-such-flag"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("--no-such-flag"),
        "{}",
        stderr(&output)
    );

    let output = run(&["generate", "--github", "not-a-repo"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains(
            "malformed --github \"not-a-repo\": use owner/repo[/subdir] or owner/repo[/subdir]@ref",
        ),
        "{}",
        stderr(&output)
    );

    let output = run(&["generate"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output)
            .contains("no roots: pass --sources with --lock, or --cran, --bioc, or --github"),
        "{}",
        stderr(&output)
    );

    let output = run(&[
        "generate",
        "--cran",
        "glue",
        "--channel",
        "ftp://example.test",
    ]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output)
            .contains("invalid --channel: the scheme \"ftp\" is not https, http, or file"),
        "{}",
        stderr(&output)
    );

    let output = run(&[
        "generate",
        "--cran",
        "glue",
        "--corrections",
        "no-such-corrections.toml",
    ]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("no-such-corrections.toml"),
        "{}",
        stderr(&output)
    );

    let output = run(&["generate", "--sources", "no-such-r-sources.toml"]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("no-such-r-sources.toml"),
        "{}",
        stderr(&output)
    );
}

/// Spec: "Usage errors exit with code 2": a file that fails `check-r-sources`.
#[test]
fn sources_that_fail_check_r_sources_exit_with_code_2() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("r-sources.toml");
    std::fs::write(
        &path,
        "bioconductor = \"3.24\"\ncran = [\"glue\", \"GLUE\"]\nbioc = []\n[[git]]\nname = \"dep\"\nurl = \"http://example.test/dep\"\ncommit = \"abc\"\n",
    )
    .expect("sources");
    let output = run(&["generate", "--sources", path.to_str().expect("UTF-8 path")]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    let text = stderr(&output);
    assert!(text.contains("validation failed"), "{text}");
    assert!(
        text.contains("duplicate R package \"GLUE\" in cran (conflicts with \"glue\" in cran)"),
        "{text}"
    );
    assert!(
        text.contains("git entry \"dep\" must use an https:// URL on an allowed git host"),
        "{text}"
    );
    assert!(
        text.contains("git entry \"dep\" commit \"abc\" must be a 40-character lowercase hex SHA"),
        "{text}"
    );

    std::fs::write(&path, "bioconductor = \"3.24\"\n").expect("sources");
    let output = run(&["generate", "--sources", path.to_str().expect("UTF-8 path")]);
    assert_eq!(code(&output), 2, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("missing field `cran`"),
        "{}",
        stderr(&output)
    );
}
