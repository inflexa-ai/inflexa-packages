//! The rules of `takedowns.toml` (openspec spec `dag-ci-r2-publish`), through the commands that the
//! workflows and `take-down.sh` run. `catalog_integration.rs` runs the check on the files of the
//! repository, and `scripts/dag-ci/test.sh` deletes files from a real store.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use inflexa_catalog::dag_common::sha256_bytes;
use serde_json::json;
use tempfile::TempDir;
use yaml_serde::Value;

const ROWS: &str = r#"
[[takedown]]
package = "r-closed"
reason = "Its terms"
files = ["noarch/r-closed-1.0-h1_0.conda"]

[[takedown]]
package = "r-user"
reason = "It needs r-closed"
files = ["linux-aarch64/r-user-2.0-h1_0.conda", "linux-64/r-user-2.0-h1_0.conda"]
"#;

fn run(dir: &Path, args: &[&str]) -> Result<String, String> {
    let run = Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run inflexa-catalog");
    if run.status.success() {
        Ok(String::from_utf8(run.stdout).expect("UTF-8"))
    } else {
        Err(String::from_utf8_lossy(&run.stderr).into_owned())
    }
}

#[track_caller]
fn refused(result: Result<String, String>, expected: &str) {
    let error = result.expect_err(expected);
    assert!(error.contains(expected), "{expected:?} is not in: {error}");
}

fn write_index(subdir: &Path, index: &serde_json::Value) {
    fs::create_dir_all(subdir).expect("mkdir");
    let bytes = zstd::encode_all(index.to_string().as_bytes(), 0).expect("zstd");
    fs::write(subdir.join("repodata.json.zst"), bytes).expect("index");
}

fn write_catalog(dir: &Path, r_package: &str, python_package: &str, conda_package: &str) {
    let r_lock = json!({"bioconductor": "3.24", "packages": [{
        "name": r_package, "version": "1.0", "published": null, "imports": [],
        "source": {"cran": {"sha256": "a".repeat(64)}}
    }]});
    fs::write(dir.join("r-lock.json"), r_lock.to_string()).expect("r-lock.json");
    let recipes = dir.join("python-recipes");
    if recipes.exists() {
        fs::remove_dir_all(&recipes).expect("clean");
    }
    let recipe = recipes.join(python_package);
    fs::create_dir_all(&recipe).expect("mkdir");
    let text = format!("package:\n  name: {python_package}\n  version: \"2.0\"\n");
    fs::write(recipe.join("recipe.yaml"), text).expect("recipe.yaml");
    let url =
        format!("https://conda.anaconda.org/conda-forge/noarch/{conda_package}-1.0-h1_0.conda");
    let sha256 = "b".repeat(64);
    let lock = format!(
        "version: 6\nenvironments:\n  default:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:\n      - conda: {url}\npackages:\n- conda: {url}\n  sha256: {sha256}\n  md5: {}\n  depends: []\n  size: 1\n  timestamp: 1700000000000\n",
        "c".repeat(32)
    );
    fs::write(dir.join("pixi.lock"), lock).expect("pixi.lock");
}

/// Scenario: "The catalog has a package that is taken down".
#[test]
fn no_part_of_the_catalog_has_a_package_of_a_row() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    write_catalog(dir, "open", "tool", "other");
    run(dir, &["check-takedowns"]).expect("a catalog without the packages");
    for (r, python, conda, expected) in [
        (
            "Closed",
            "tool",
            "other",
            "r-closed: r-lock.json has it (Its terms)",
        ),
        (
            "open",
            "r-user",
            "other",
            "r-user: python-recipes/ has it (It needs r-closed)",
        ),
        (
            "open",
            "tool",
            "r-closed",
            "r-closed: pixi.lock has it (Its terms)",
        ),
    ] {
        write_catalog(dir, r, python, conda);
        refused(run(dir, &["check-takedowns"]), expected);
    }
}

/// Scenario: "A row that is not correct".
#[test]
fn a_row_names_the_files_of_its_package_only() {
    let tmp = TempDir::new().expect("tempdir");
    let one = ROWS.split("\n\n").next().expect("one row");
    let archive = "noarch/r-closed-1.0-h1_0.conda";
    for (rows, expected) in [
        (
            one.replace("Its terms", " "),
            "r-closed: the reason is empty",
        ),
        (
            one.replace(&format!("\"{archive}\""), ""),
            "r-closed: it has no file",
        ),
        (format!("{one}\n{one}"), "r-closed: it has two rows"),
        (
            one.replace("r-closed\"", "R Closed\""),
            "it is not a conda name",
        ),
        (
            one.replace("/r-closed-", "/r-other-"),
            "is not a file of this package",
        ),
        (
            one.replace("noarch/", "candidate/"),
            "is not a file of this package",
        ),
        (
            one.replace("noarch/", "candidate/noarch/"),
            "unsafe archive filename",
        ),
        (one.replace("noarch/", ""), "unsafe archive filename"),
        (
            one.replace(".conda", ".source.tar.gz"),
            "does not end with .conda",
        ),
        (one.replace("reason", "why"), "unknown field `why`"),
    ] {
        fs::write(tmp.path().join("takedowns.toml"), &rows).expect("rows");
        refused(run(tmp.path(), &["takedown-files"]), expected);
    }
}

/// Scenario: "A publication has a package that is taken down". The promotion runs the same script.
#[test]
fn a_publication_with_an_archive_of_a_row_is_refused() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    for (archive, expected) in [
        ("r-open-1.0-h1_0.conda", None),
        // Another version, and the closest name.
        (
            "r-closed-9.0-h9_0.conda",
            Some("r-closed: the publication has noarch/r-closed-9.0-h9_0.conda (Its terms)"),
        ),
        ("r-closed-more-1.0-h1_0.conda", None),
    ] {
        let packages = dir.join(archive).join("packages");
        fs::create_dir_all(packages.join("noarch")).expect("mkdir");
        fs::write(packages.join("noarch").join(archive), "bytes").expect("archive");
        let manifest = format!("{}  noarch/{archive}\n", sha256_bytes(b"bytes"));
        let path = dir.join(archive).join("manifest.sha256");
        fs::write(&path, &manifest).expect("manifest");
        let spec = format!("{}:{}", sha256_bytes(manifest.as_bytes()), path.display());
        let packages = packages.to_str().expect("UTF-8").to_string();
        let args = [
            "verify-manifest",
            "--packages-dir",
            &packages,
            "--manifest",
            &spec,
            "--takedowns",
            "takedowns.toml",
        ];
        match expected {
            Some(expected) => refused(run(dir, &args), expected),
            None => drop(run(dir, &args).expect(archive)),
        }
    }
}

/// The archives go before the sources, and the text is the same in each run, because its SHA-256 is
/// the approval.
#[test]
fn the_files_of_a_target_are_the_archives_and_then_their_sources() {
    let tmp = TempDir::new().expect("tempdir");
    fs::write(tmp.path().join("takedowns.toml"), ROWS).expect("rows");
    let files = "\
linux-64/r-user-2.0-h1_0.conda
linux-aarch64/r-user-2.0-h1_0.conda
noarch/r-closed-1.0-h1_0.conda
linux-64/r-user-2.0-h1_0.source.tar.gz
linux-aarch64/r-user-2.0-h1_0.source.tar.gz
noarch/r-closed-1.0-h1_0.source.tar.gz
";
    assert_eq!(run(tmp.path(), &["takedown-files"]).as_deref(), Ok(files));
    let below: String = files.lines().map(|f| format!("a/b/{f}\n")).collect();
    assert_eq!(
        run(tmp.path(), &["takedown-files", "--prefix", "a/b"]),
        Ok(below)
    );
    refused(
        run(tmp.path(), &["takedown-files", "--prefix", "../a"]),
        "prefix",
    );
}

/// Scenario: "A file in the other format of conda".
#[test]
fn a_row_names_an_archive_in_each_format() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    let rows = ROWS.replace(
        r#""noarch/r-closed-1.0-h1_0.conda""#,
        r#""noarch/r-closed-1.0-h1_0.conda", "noarch/r-closed-1.0-h1_0.tar.bz2", "noarch/r-closed-0.9-h1_0.tar.bz2""#,
    );
    fs::write(dir.join("takedowns.toml"), rows).expect("rows");
    let files = "\
linux-64/r-user-2.0-h1_0.conda
linux-aarch64/r-user-2.0-h1_0.conda
noarch/r-closed-0.9-h1_0.tar.bz2
noarch/r-closed-1.0-h1_0.conda
noarch/r-closed-1.0-h1_0.tar.bz2
linux-64/r-user-2.0-h1_0.source.tar.gz
linux-aarch64/r-user-2.0-h1_0.source.tar.gz
noarch/r-closed-0.9-h1_0.source.tar.gz
noarch/r-closed-1.0-h1_0.source.tar.gz
";
    assert_eq!(run(dir, &["takedown-files"]).as_deref(), Ok(files));
    let mut keys: Vec<&str> = files.lines().collect();
    keys.sort_unstable();
    fs::write(dir.join("keys"), files).expect("keys");
    assert_eq!(
        run(dir, &["takedown-search", "--bucket-keys", "keys"]),
        Ok(format!("{}\n", keys.join("\n")))
    );
}

/// Scenarios: "A test prefix that nobody named" and "The bucket has a file that is not in the list".
#[test]
fn the_search_finds_each_file_below_each_prefix() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    let search = |keys: &[&str]| {
        fs::write(dir.join("keys"), keys.join("\n")).expect("keys");
        run(dir, &["takedown-search", "--bucket-keys", "keys"])
    };
    let others = [
        "README.txt",
        "noarch/repodata.json",
        "noarch/r-closed-more-1.0-h1_0.conda",
        "old/noarch/r-open-1.0-h1_0.source.tar.gz",
    ];
    assert_eq!(search(&others).as_deref(), Ok(""));
    let found = [
        "candidate/linux-64/r-user-2.0-h1_0.conda",
        "noarch/r-closed-1.0-h1_0.conda",
        "old/a/noarch/r-closed-1.0-h1_0.source.tar.gz",
    ];
    let keys: Vec<&str> = others.iter().chain(&found).copied().collect();
    assert_eq!(search(&keys), Ok(format!("{}\n", found.join("\n"))));
    let unnamed = [
        "old/noarch/r-closed-1.0-h2_1.conda",
        "old/noarch/r-closed-0.9-h1_0.source.tar.gz",
        "old/linux-64/r-closed-1.0-h1_0.conda",
        "old/noarch/r-closed-1.0-h1_0.tar.bz2",
        "r-closed-1.0-h1_0.conda",
    ];
    let keys: Vec<&str> = found.iter().chain(&unnamed).copied().collect();
    refused(
        search(&keys),
        &format!("takedowns.toml does not name: {}\n", unnamed.join(", ")),
    );
}

/// Scenario: "Another package needs the package".
#[test]
fn a_package_that_needs_one_of_a_row_stops_the_run() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    let index = |name: &str, dependency: &str| {
        let file = format!("{name}-2.0-h1_0.conda");
        let record = json!({"name": name, "version": "2.0", "build": "h1_0", "build_number": 0,
            "subdir": "linux-64", "depends": ["r-base >=4.6", dependency], "size": 1,
            "sha256": "a".repeat(64), "md5": "b".repeat(32)});
        let text = json!({"info": {"subdir": "linux-64"}, "packages": {}, "packages.conda": {file: record}});
        write_index(&dir.join("index/linux-64"), &text);
        fs::write(dir.join("keys"), "").expect("keys");
        let args = ["--index-dir", "index", "--bucket-keys", "keys"];
        run(dir, &[&["takedown-files"], &args[..]].concat())
    };
    index("r-user", "r-closed >=1.0").expect("a package of a row can need another one");
    index("r-other", "r-closed-more").expect("another package");
    for dependency in [
        "r-closed",
        "r-closed >=1.0",
        "r-closed==1.0",
        "R-Closed >=1.0",
        "conda-forge::r-closed",
    ] {
        refused(
            index("r-other", dependency),
            "r-closed: linux-64/r-other-2.0-h1_0.conda needs it, and has no row",
        );
    }
    refused(
        index("r-other", "r$closed >=1.0"),
        "linux-64/r-other-2.0-h1_0.conda needs \"r$closed >=1.0\"",
    );
}

/// Scenario: "The bucket has an archive that the index does not name".
#[test]
fn an_archive_without_an_index_entry_stops_the_run() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    let index = |keys: &[&str]| {
        fs::write(dir.join("keys"), keys.join("\n")).expect("keys");
        fs::create_dir_all(dir.join("index")).expect("mkdir");
        let args = ["--index-dir", "index", "--bucket-keys", "keys"];
        run(
            dir,
            &[&["takedown-files", "--prefix", "a"], &args[..]].concat(),
        )
    };
    let late = "a/linux-64/r-late-1.0-h1_0.conda";
    index(&[late]).expect("a target without an index gets no index run");
    let record = json!({"name": "r-open", "version": "1.0", "build": "h1_0", "build_number": 0,
        "subdir": "noarch", "depends": [], "size": 1, "sha256": "a".repeat(64), "md5": "b".repeat(32)});
    let packages = json!({"r-open-1.0-h1_0.conda": record});
    let text = json!({"info": {"subdir": "noarch"}, "packages": {}, "packages.conda": packages});
    write_index(&dir.join("index/noarch"), &text);
    let others = [
        "a/noarch/r-open-1.0-h1_0.conda",
        "a/noarch/r-closed-1.0-h1_0.conda",
        "a/noarch/r-late-1.0-h1_0.source.tar.gz",
        "a/noarch/repodata.json",
        "noarch/r-late-1.0-h1_0.conda",
        "a/b/noarch/r-late-1.0-h1_0.conda",
    ];
    index(&others).expect("the index run makes nothing public");
    refused(
        index(&[&others[..], &[late, "a/noarch/r-late-1.0-h1_0.tar.bz2"]].concat()),
        "makes them public: a/linux-64/r-late-1.0-h1_0.conda, a/noarch/r-late-1.0-h1_0.tar.bz2.",
    );
}

/// Scenario: "The index after a deletion".
#[test]
fn the_index_loses_the_packages_of_the_rows_and_no_other() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    let write = |side: &str, records: &[(&str, char)]| {
        let packages: serde_json::Map<String, serde_json::Value> = records
            .iter()
            .map(|(name, digit)| {
                let record = json!({"name": name, "version": "1.0", "build": "h1_0",
                    "build_number": 0, "subdir": "noarch", "depends": [], "size": 1,
                    "sha256": digit.to_string().repeat(64), "md5": "b".repeat(32)});
                (format!("{name}-1.0-h1_0.conda"), record)
            })
            .collect();
        let text =
            json!({"info": {"subdir": "noarch"}, "packages": {}, "packages.conda": packages});
        let noarch = dir.join(side).join("noarch");
        write_index(&noarch, &text);
    };
    write(
        "before",
        &[("r-closed", '1'), ("r-open", '2'), ("r-more", '3')],
    );
    for (after, changed) in [
        (&[("r-open", '2'), ("r-more", '3')][..], ""),
        (&[("r-open", '2')], "r-more"),
        (&[("r-open", '2'), ("r-more", '4')], "r-more"),
        (&[("r-open", '2'), ("r-more", '3'), ("r-new", '5')], "r-new"),
        (
            &[("r-closed", '1'), ("r-open", '2'), ("r-more", '3')],
            "r-closed",
        ),
    ] {
        write("after", after);
        let args = ["takedown-compare", "--before", "before", "--after", "after"];
        if changed.is_empty() {
            let text = "the index has the other 2 packages, with the same bytes\n";
            assert_eq!(run(dir, &args).as_deref(), Ok(text));
        } else {
            let text =
                format!("other changes than the take-down: noarch/{changed}-1.0-h1_0.conda\n");
            refused(run(dir, &args), &text);
        }
    }
}

/// Scenario: "The list of the bucket is not complete". Each transfer ends without an error.
#[test]
fn only_a_complete_list_of_the_bucket_is_read() {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("takedowns.toml"), ROWS).expect("rows");
    for (name, text) in [
        ("rattler-index", "#!/bin/sh\nexit 1\n"),
        (
            "curl",
            "#!/bin/sh\n[ \"$1\" = -q ] || exit 2\nwhile [ \"$1\" != --output ]; do shift; done\nprintf '%s' \"$BODY\" > \"$2\"\nprintf 200\n",
        ),
    ] {
        fs::write(dir.join(name), text).expect("tool");
        fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o755)).expect("mode");
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/dag-ci/take-down.sh");
    let key = "<Contents><Key>noarch/r-closed-1.0-h1_0.conda</Key></Contents>";
    let list = |truncated: &str| format!("<ListBucketResult>{truncated}{key}</ListBucketResult>");
    let last = "<IsTruncated>false</IsTruncated>";
    for (body, expected) in [
        (list(last), None),
        (
            format!("<ListBucketResult>{last}{key}<Contents>"),
            Some("another answer than a complete list of the bucket"),
        ),
        (
            list(""),
            Some("the store did not tell if the list of the bucket is complete"),
        ),
        (
            list("<IsTruncated>true</IsTruncated>"),
            Some("the store gives no next page after the key"),
        ),
    ] {
        let run = Command::new("bash")
            .arg(&script)
            .arg("s3-local")
            .args(["--inflexa-catalog", env!("CARGO_BIN_EXE_inflexa-catalog")])
            .arg("--rattler-index")
            .arg(dir.join("rattler-index"))
            .arg("--takedowns")
            .arg(dir.join("takedowns.toml"))
            .env(
                "PATH",
                format!("{}:{}", dir.display(), std::env::var("PATH").expect("PATH")),
            )
            .env("BODY", &body)
            .env("S3_ENDPOINT_URL", "http://127.0.0.1:1")
            .env("R2_BUCKET", "bucket")
            .env("S3_ACCESS_KEY_ID", "key")
            .env("S3_SECRET_ACCESS_KEY", "secret")
            .output()
            .expect("run take-down.sh");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.success(), expected.is_none(), "{body}: {stderr}");
        assert!(stderr.contains(expected.unwrap_or("")), "{body}: {stderr}");
    }
}

/// Run `check-taken-down.sh` with these options, and with this shell text in place of `curl`. The text
/// has the URL in `$url` and the output file in `$out`. The result is the text of the errors.
fn check_taken_down(options: &[&str], curl: &str) -> (bool, String, String) {
    let tmp = TempDir::new().expect("tempdir");
    let dir = tmp.path();
    let takedowns = dir.join("takedowns.toml");
    fs::write(&takedowns, ROWS).expect("rows");
    let head =
        "#!/bin/sh\nfor url; do [ \"$last\" != --output ] || out=\"$url\"; last=\"$url\"; done\n";
    fs::write(dir.join("curl"), format!("{head}{curl}")).expect("curl");
    fs::set_permissions(dir.join("curl"), fs::Permissions::from_mode(0o755)).expect("mode");
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").expect("PATH"));
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/dag-ci");
    let run = Command::new("bash")
        .arg(script.join("check-taken-down.sh"))
        .args(["--inflexa-catalog", env!("CARGO_BIN_EXE_inflexa-catalog")])
        .arg("--takedowns")
        .arg(&takedowns)
        .args(options)
        .env("PATH", &path)
        .output()
        .expect("run check-taken-down.sh");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (run.status.success(), text(&run.stdout), text(&run.stderr))
}

/// Scenarios: "The cache still has a file" and "The data center that the job asks has no file".
#[test]
fn only_http_404_says_that_a_file_is_gone() {
    let url = "https://packages.inflexa.dev/a/noarch/r-closed-1.0-h1_0.conda";
    for (status, exit, expected) in [
        ("404", "0", ""),
        ("200", "0", " is still public"),
        ("206", "0", " is still public"),
        ("403", "0", " answers with HTTP 403"),
        ("404", "18", " answers with HTTP 000"),
    ] {
        let (passed, stdout, stderr) = check_taken_down(
            &["--prefix", "a"],
            &format!(
                "case \"$url\" in\n  *r-closed-1.0-h1_0.conda) printf {status}; exit {exit} ;;\nesac\nprintf 404\n"
            ),
        );
        assert!(stdout.lines().any(|line| line == url), "{stdout}");
        assert_eq!(passed, expected.is_empty(), "{stderr}");
        if !expected.is_empty() {
            let error = format!("error: {url}{expected}");
            assert!(stderr.lines().any(|line| line == error), "{stderr}");
        }
    }
}

/// Scenario: "The public address does not have the complete index".
#[test]
fn each_index_of_a_target_that_has_one_is_read() {
    let origin = "https://packages.inflexa.dev";
    let index = r#"{"info": {"subdir": "SUBDIR"}, "packages": {}, "packages.conda": {}}"#;
    let part = ["linux-64/repodata.json", "linux-64/repodata.json.zst"];
    let all = [
        "noarch/repodata.json",
        "noarch/repodata.json.zst",
        part[0],
        part[1],
        "linux-aarch64/repodata.json",
        "linux-aarch64/repodata.json.zst",
    ];
    let test_prefix: &[&str] = &["--prefix", "a"];
    for (options, root, absent, expected) in [
        (test_prefix, "/a", "none", &[][..]),
        (test_prefix, "/a", "*/noarch/repodata.json", &all[..1]),
        (test_prefix, "/a", "*/noarch/repodata.json.zst", &all[1..2]),
        (test_prefix, "/a", "*/linux-64/*", &part[..]),
        (test_prefix, "/a", "*", &[][..]),
        (&[], "", "none", &[][..]),
        (&[], "", "*", &all[..]),
    ] {
        let (passed, _, stderr) = check_taken_down(options, &answers(absent, index));
        let errors: Vec<&str> = stderr
            .lines()
            .filter(|line| line.contains(origin))
            .collect();
        let expected: Vec<String> = expected
            .iter()
            .map(|file| {
                format!("error: {origin}{root}/{file} answers with HTTP 404, but the target has an index")
            })
            .collect();
        assert_eq!(errors, expected, "{root} {absent}: {stderr}");
        assert_eq!(passed, expected.is_empty(), "{root} {absent}: {stderr}");
    }
    for no_index in [
        "",
        "{}",
        "<html>",
        &index.replace("SUBDIR", "linux-64"),
        &index.replace(r#""packages": {}"#, r#""packages": []"#),
        &format!("{index} and more"),
    ] {
        let (passed, _, stderr) = check_taken_down(test_prefix, &answers("none", no_index));
        assert!(!passed, "{no_index:?}: {stderr}");
        let error = format!("error: {origin}/a/noarch/repodata.json is not an index");
        assert!(
            stderr.lines().any(|line| line == error),
            "{no_index:?}: {stderr}"
        );
    }
}

/// Scenarios: "The public address does not have the complete index" and "The public address gives
/// an answer that is not an index".
#[test]
fn a_bad_index_hides_no_other_error() {
    let origin = "https://packages.inflexa.dev/a";
    let refused = "case \"$url\" in */noarch/repodata.json) printf 403; exit ;; esac\n";
    let curl = format!("{refused}{}", answers("*/linux-64/*", "no index"));
    let (passed, _, stderr) = check_taken_down(&["--prefix", "a"], &curl);
    assert!(!passed, "{stderr}");
    for error in [
        "noarch/repodata.json answers with HTTP 403",
        "noarch/repodata.json.zst is not an index",
        "linux-aarch64/repodata.json.zst is not an index",
        "linux-64/repodata.json answers with HTTP 404, but the target has an index",
        "linux-64/repodata.json.zst answers with HTTP 404, but the target has an index",
    ] {
        let error = format!("error: {origin}/{error}");
        assert!(
            stderr.lines().any(|line| line == error),
            "{error}: {stderr}"
        );
    }
}

/// Scenario: "The public address gives an answer that is not an index". The `zstd` of the test gives
/// 128 MiB, and writes a file when it could write all of them.
#[test]
fn the_decompression_of_an_index_stops_at_the_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let complete = tmp.path().join("complete");
    let zstd = format!(
        "#!/bin/sh\nhead -c 134217728 /dev/zero && touch {}\n",
        complete.display()
    );
    let install = format!(
        "printf %s '{zstd}' > \"${{0%/*}}/zstd\"; chmod +x \"${{0%/*}}/zstd\"\n{}",
        r#"case "$url" in
  *.zst) echo > "$out"; printf 200 ;;
  *) printf 404 ;;
esac
"#
    );
    let (passed, _, stderr) = check_taken_down(&["--prefix", "a"], &install);
    assert!(!passed, "{stderr}");
    let error = "error: https://packages.inflexa.dev/a/noarch/repodata.json.zst is not an index";
    assert!(stderr.lines().any(|line| line == error), "{stderr}");
    assert!(!complete.exists(), "{stderr}");
}

/// The text of a `curl` that gives 404 for `absent` and for each package, and this text as each
/// index. `SUBDIR` in it is the subdir of the URL.
fn answers(absent: &str, index: &str) -> String {
    let rest = r#"subdir="${url%/*}"
index="$(printf %s "$index" | sed "s/SUBDIR/${subdir##*/}/")"
case "$url" in
  *repodata.json) printf %s "$index" > "$out"; printf 200 ;;
  *repodata.json.zst) printf %s "$index" | zstd -qc > "$out"; printf 200 ;;
  *) printf 404 ;;
esac
"#;
    format!("case \"$url\" in\n  {absent}) printf 404; exit ;;\nesac\nindex='{index}'\n{rest}")
}

/// Only the step that runs `take-down.sh r2` has the credentials. No input reaches a script as text.
#[test]
fn the_workflow_gives_the_credentials_to_the_deletion_only() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/take-down.yml");
    let text = fs::read_to_string(path).expect("take-down.yml");
    let workflow: Value = yaml_serde::from_str(&text).expect("YAML");
    let keys = |value: &Value| -> Vec<String> {
        let keys = value.as_mapping().expect("mapping").keys();
        keys.map(|key| key.as_str().expect("key").to_string())
            .collect()
    };
    assert_eq!(keys(&workflow["on"]), ["workflow_dispatch"]);
    assert_eq!(keys(&workflow["permissions"]), ["contents"]);
    assert_eq!(workflow["permissions"]["contents"].as_str(), Some("read"));
    let inputs = &workflow["on"]["workflow_dispatch"]["inputs"];
    assert_eq!(inputs["target"]["required"].as_bool(), Some(true));
    assert_eq!(inputs["files_sha256"]["default"].as_str(), Some(""));

    let jobs = &workflow["jobs"];
    assert_eq!(keys(jobs), ["build", "take-down", "public"]);
    let job = &jobs["take-down"];
    assert_eq!(job["if"].as_str(), Some("github.ref == 'refs/heads/main'"));
    assert_eq!(job["environment"].as_str(), Some("r2-publish"));
    let group = &job["concurrency"];
    assert_eq!(group["group"].as_str(), Some("packages-r2-publish"));
    assert_eq!(group["cancel-in-progress"].as_bool(), Some(false));
    assert_eq!(group["queue"].as_str(), Some("max"));
    assert!(jobs["public"]["environment"].is_null());

    let mut deletions = 0;
    for name in keys(jobs) {
        for step in jobs[&*name]["steps"].as_sequence().expect("steps") {
            let run = step["run"].as_str().unwrap_or_default();
            assert!(!run.contains("${{"), "{run}");
            let env = yaml_serde::to_string(&step["env"]).expect("text");
            let deletes = run.contains("scripts/dag-ci/take-down.sh r2");
            assert_eq!(
                env.matches("secrets.").count(),
                if deletes { 4 } else { 0 },
                "{run}"
            );
            deletions += usize::from(deletes);
        }
    }
    assert_eq!(deletions, 1);
    assert_eq!(text.matches("secrets.").count(), 4);
}
