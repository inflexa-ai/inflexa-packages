//! `--exceptions` of `elf-audit` and `load-check`, through the command line.
#![cfg(unix)]

#[expect(dead_code, reason = "these tests need only `write_file`")]
mod common;
mod elf_fixture;
mod json;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::write_file;
use elf_fixture::x86_64_elf;
use goblin::elf::header;
use inflexa_pkg::error::{EXIT_ERROR, EXIT_OK, EXIT_USAGE, PkgError};
use inflexa_pkg::exceptions::read_exceptions;
use inflexa_pkg::load_check::{LoadCheckRequest, run_load_check};
use serde_json::{Value, json};
use tempfile::TempDir;

const CONDA_FORGE: &str = "https://conda.anaconda.org/conda-forge";
const UNRESOLVED: &str =
    "unresolved DT_NEEDED `libgone.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)";
const SITE_PACKAGES: &str = "lib/python3.12/site-packages";
const TRACEBACK: &str = "Traceback (most recent call last):
  File \"conf.py\", line 70, in <module>
    import sphinx
ModuleNotFoundError: No module named 'sphinx'";

struct Env {
    _tmp: TempDir,
    prefix: PathBuf,
    rows: PathBuf,
}

fn conda_record(prefix: &Path, name: &str, channel: &str, files: &[&str]) {
    let paths: Vec<Value> = files
        .iter()
        .map(|file| json!({ "_path": file, "path_type": "hardlink" }))
        .collect();
    let record = json!({
        "name": name, "version": "1.0", "build": "0", "build_number": 0, "subdir": "linux-64",
        "fn": format!("{name}-1.0-0.conda"),
        "url": format!("{channel}/linux-64/{name}-1.0-0.conda"),
        "files": [],
        "paths_data": { "paths_version": 1, "paths": paths },
    });
    write_file(
        &prefix.join(format!("conda-meta/{name}-1.0-0.json")),
        record.to_string(),
    );
}

fn write_zone(prefix: &Path, first_line: &str) {
    executable(
        &prefix.join("bin/zone"),
        &format!("#!/bin/sh\necho '{first_line}' >&2\necho '  what(): no zone' >&2\nkill -6 $$\n"),
    );
}

fn executable(path: &Path, text: &str) {
    write_file(path, text);
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

// A prefix with one failure of each kind: a conda library, a library of a wheel, a program, and a
// Python module.
fn env() -> Env {
    let tmp = TempDir::new().expect("tempdir");
    let root = fs::canonicalize(tmp.path()).expect("canonical tempdir");
    let prefix = root.join("env");
    let broken = x86_64_elf(header::ET_DYN, &["libgone.so.1"], &[]);
    write_file(&prefix.join("lib/libplugin.so"), &broken);
    conda_record(&prefix, "plugin", CONDA_FORGE, &["lib/libplugin.so"]);
    let sp = prefix.join(SITE_PACKAGES);
    write_file(&sp.join("nv_wheel/lib,nv.so"), &broken);
    write_file(&prefix.join("bin/nv-tool"), &broken);
    write_file(&sp.join("docs/conf.py"), "");
    write_file(
        &sp.join("nv_wheel-1.0.dist-info/RECORD"),
        "\"nv_wheel/lib,nv.so\",sha256=x,1\n../../../bin/nv-tool,,\ndocs/conf.py,,\n",
    );
    write_zone(&prefix, "start");
    conda_record(&prefix, "orc", CONDA_FORGE, &["bin/zone"]);
    executable(
        &prefix.join("bin/python"),
        &format!(
            "#!/bin/sh\ncase \"$4\" in docs.conf) cat >&2 <<'E'\n{TRACEBACK}\nE\nexit 1;; esac\n"
        ),
    );
    Env {
        _tmp: tmp,
        rows: root.join("rows.toml"),
        prefix,
    }
}

impl Env {
    fn row(&self, check: &str, package: &str, file: &str, failure: &str) -> Value {
        json!({
            "check": check, "platform": "linux-64", "prefix": self.prefix, "package": package,
            "file": file, "failure": failure, "reason": "Tested.",
        })
    }

    fn elf_rows(&self) -> Vec<Value> {
        let nv = format!("{SITE_PACKAGES}/nv_wheel/lib,nv.so");
        vec![
            self.row("elf-audit", "plugin", "lib/libplugin.so", UNRESOLVED),
            self.row("elf-audit", "nv-wheel", &nv, UNRESOLVED),
            self.row("elf-audit", "nv-wheel", "bin/nv-tool", UNRESOLVED),
        ]
    }

    fn load_rows(&self) -> Vec<Value> {
        let conf = format!("{SITE_PACKAGES}/docs/conf.py");
        vec![
            self.row(
                "load-check",
                "orc",
                "bin/zone",
                "terminated by signal 6: start\n  what(): no zone\n",
            ),
            self.row(
                "load-check",
                "nv-wheel",
                &conf,
                "exited with status 1: Traceback (most recent call last):\n  File \"conf.py\"\nModuleNotFoundError: No module named 'sphinx'",
            ),
        ]
    }

    fn run(&self, check: &str, rows: &[Value]) -> json::JsonRun {
        let text = toml::to_string(&json!({ "exception": rows })).expect("rows as TOML");
        write_file(&self.rows, text);
        self.run_with_file(check)
    }

    fn run_with_file(&self, check: &str) -> json::JsonRun {
        let args: [OsString; 4] = [
            "--prefix".into(),
            self.prefix.clone().into(),
            "--exceptions".into(),
            self.rows.clone().into(),
        ];
        json::run_json(check, args.iter().map(OsString::as_os_str))
    }
}

fn failures(run: &json::JsonRun) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    run.doc["failures"]
        .as_array()
        .map(|failures| {
            failures
                .iter()
                .map(|failure| {
                    let target = if failure["file"].is_null() {
                        &failure["target"]
                    } else {
                        &failure["file"]
                    };
                    (text(target), text(&failure["detail"]))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn edited(row: &Value, field: &str, value: &str) -> Value {
    let mut row = row.clone();
    row[field] = json!(value);
    row
}

#[test]
fn scenario_a_row_for_each_failure_passes_the_two_checks_with_one_file() {
    let env = env();
    let rows = [env.elf_rows(), env.load_rows()].concat();
    for (check, count) in [("elf-audit", 3), ("load-check", 2)] {
        let run = env.run(check, &rows);
        assert_eq!(run.code, i32::from(EXIT_OK), "{check}: {}", run.doc);
        assert_eq!(run.doc["outcome"], "passed", "{}", run.doc);
        let accepted = run.doc["prefixes"][0]["accepted"].as_array();
        assert_eq!(accepted.map(Vec::len), Some(count), "{}", run.doc);
        assert!(
            run.stderr
                .contains(&format!(", accepted failures: {count})")),
            "{}",
            run.stderr
        );
    }
}

#[test]
fn scenario_a_copy_of_the_detail_is_the_failure_of_a_row() {
    let env = env();
    let details: Vec<(String, String)> = failures(&env.run("load-check", &[]));
    assert_eq!(details.len(), 2, "{details:?}");
    let rows: Vec<Value> = env
        .load_rows()
        .iter()
        .map(|row| {
            let name = if row["package"] == "orc" {
                "zone"
            } else {
                "docs.conf"
            };
            let (_, detail) = details
                .iter()
                .find(|(target, _)| target.contains(name))
                .expect("a failure for each row");
            assert!(detail.contains("\n      | "), "{detail}");
            edited(row, "failure", detail)
        })
        .collect();
    let run = env.run("load-check", &rows);
    assert_eq!(run.doc["outcome"], "passed", "{}", run.doc);
}

// The text of a program that prints more than `load-check` keeps, with one line in the middle.
fn long_output(line: &str) -> String {
    let filler = |bytes: usize| format!("head -c {bytes} /dev/zero | tr '\\0' x >&2\n");
    format!(
        "#!/bin/sh\n{}echo >&2\necho '{line}' >&2\n{}kill -6 $$\n",
        filler(70_000),
        filler(140_000)
    )
}

#[test]
fn scenario_a_row_does_not_cover_the_same_output_with_another_library() {
    let env = env();
    let zone = env.prefix.join("bin/zone");
    let python = env.prefix.join("bin/python");
    let stop = |output: &str, end: &str| format!("#!/bin/sh\ncat >&2 <<'E'\n{output}\nE\n{end}\n");
    let import = |output: &str| stop(output, "exit 1");
    let traceback =
        "Traceback (most recent call last):\n  File \"a.py\", line 1, in <module>\n    import x";
    type Output<'a> = &'a dyn Fn(&str) -> String;
    let cases: [(&str, &Path, usize, Output<'_>); 5] = [
        ("a program", &zone, 0, &|library| {
            stop(
                &format!("error while loading shared libraries: {library}"),
                "kill -6 $$",
            )
        }),
        ("a long output", &zone, 0, &|library| {
            long_output(&format!(
                "x: error while loading shared libraries: {library}"
            ))
        }),
        ("an indented traceback", &zone, 0, &|library| {
            let text = format!("{traceback}\nImportError: {library}").replace('\n', "\n    ");
            stop(&format!("    {text}"), "kill -6 $$")
        }),
        (
            "an indented traceback of a module",
            &python,
            1,
            &|library| {
                let text = format!("{traceback}\nImportError: {library}").replace('\n', "\n    ");
                import(&format!("    {text}"))
            },
        ),
        ("a syntax error", &python, 1, &|library| {
            import(&format!(
                "{traceback}\n  File \"/x/{library}.py\", line 7\n    def (:\n        ^\nSyntaxError: invalid syntax"
            ))
        }),
    ];
    for (name, path, row, output) in cases {
        let row = &env.load_rows()[row];
        let target = if path == zone {
            "bin/zone"
        } else {
            "docs.conf"
        };
        let failure_of = |rows: &[Value]| {
            let mut found = failures(&env.run("load-check", rows));
            found.retain(|(found, _)| found.starts_with(target));
            found
        };
        executable(path, &output("liba.so.1"));
        let found = failure_of(&[]);
        assert_eq!(found.len(), 1, "{name}: {found:?}");
        let rows = [edited(row, "failure", &found[0].1)];
        assert_eq!(failure_of(&rows), [], "{name}: a copy of the detail");
        executable(path, &output("libssl.so.3"));
        assert_eq!(failure_of(&rows).len(), 2, "{name}: another library");
    }
}

#[tokio::test]
async fn scenario_a_loader_error_before_the_time_limit_is_a_changed_failure() {
    let env = env();
    let failure = "process timed out after 2s";
    let rows = [env.row("load-check", "orc", "bin/zone", failure)];
    write_file(
        &env.rows,
        toml::to_string(&json!({ "exception": rows })).expect("rows as TOML"),
    );
    executable(&env.prefix.join("bin/python"), "#!/bin/sh\nexit 0\n");
    let loader_error = "error while loading shared libraries: libssl.so.3: cannot open";
    for (line, stream, passes) in [
        ("cmd?", 1, true),
        (loader_error, 1, false),
        (loader_error, 2, false),
    ] {
        executable(
            &env.prefix.join("bin/zone"),
            &format!("#!/bin/sh\necho '{line}' >&{stream}\nexec sleep 60\n"),
        );
        let mut request =
            LoadCheckRequest::new(vec![env.prefix.clone()], None, 48, Some(1)).expect("request");
        request.cli_timeout = Duration::from_secs(2);
        request.exceptions = read_exceptions(&env.rows).expect("the row is valid");
        let result = run_load_check(request).await;
        assert_eq!(result.is_ok(), passes, "stream {stream}: {line}");
        if let Err(err) = result {
            let text = err.to_string();
            assert!(text.contains(&format!("{failure}: {line}")), "{text}");
        }
    }
}

#[tokio::test]
async fn scenario_a_row_for_the_time_limit_does_not_need_its_failure() {
    let env = env();
    executable(&env.prefix.join("bin/python"), "#!/bin/sh\nexit 0\n");
    let limit = "process timed out after 2s";
    let module_limit = "process timed out after 3s";
    let crash = "terminated by signal 6";
    let zone = |failure| Some(env.row("load-check", "orc", "bin/zone", failure));
    let conf = format!("{SITE_PACKAGES}/docs/conf.py");
    let module = |failure| Some(env.row("load-check", "nv-wheel", &conf, failure));
    for (row, program, expected) in [
        (zone(limit), "exit 0", None),
        (zone(limit), "kill -6 $$", Some(crash)),
        (zone(crash), "exit 0", Some("has no failure `terminated by")),
        (
            zone(module_limit),
            "exit 0",
            Some("has no failure `process"),
        ),
        (module(module_limit), "exit 0", None),
        (module(limit), "exit 0", Some("has no failure `process")),
        (None, "exec sleep 60", Some(limit)),
    ] {
        executable(
            &env.prefix.join("bin/zone"),
            &format!("#!/bin/sh\n{program}\n"),
        );
        let rows = Vec::from_iter(&row);
        write_file(
            &env.rows,
            toml::to_string(&json!({ "exception": rows })).expect("rows as TOML"),
        );
        let mut request =
            LoadCheckRequest::new(vec![env.prefix.clone()], None, 48, Some(1)).expect("request");
        request.cli_timeout = Duration::from_secs(2);
        request.module_timeout = Duration::from_secs(3);
        request.exceptions = read_exceptions(&env.rows).expect("the row is valid");
        let found = match run_load_check(request).await {
            Ok(report) => {
                assert_eq!(report.prefixes[0].accepted, [], "{row:?}, {program}");
                Vec::new()
            }
            Err(PkgError::LoadCheck(failed)) => failed.failures,
            Err(err) => panic!("{row:?}, {program}: {err}"),
        };
        let details: Vec<&str> = found.iter().map(|f| f.detail.as_str()).collect();
        assert_eq!(
            details.len(),
            usize::from(expected.is_some()),
            "{row:?}, {program}: {details:?}"
        );
        assert!(
            details.iter().zip(expected).all(|(d, e)| d.contains(e)),
            "{row:?}, {program}: {details:?}"
        );
    }
}

#[test]
fn scenario_a_new_line_in_the_output_is_a_changed_failure() {
    let env = env();
    for library in ["liba.so.1", "libssl.so.3"] {
        write_zone(
            &env.prefix,
            &format!("error while loading shared libraries: {library}"),
        );
        let found = failures(&env.run("load-check", &env.load_rows()));
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found
                .iter()
                .all(|(target, _)| target.starts_with("bin/zone")),
            "{found:?}"
        );
        assert!(
            found.iter().any(|(_, detail)| detail.contains(library)),
            "{found:?}"
        );
    }
}

#[test]
fn scenario_a_failure_without_a_row_and_a_row_without_a_failure_stop_the_check() {
    let env = env();
    for (check, rows) in [
        ("elf-audit", env.elf_rows()),
        ("load-check", env.load_rows()),
    ] {
        let run = env.run(check, &rows[1..]);
        assert_eq!(run.code, i32::from(EXIT_ERROR), "{}", run.doc);
        assert_eq!(failures(&run).len(), 1, "{}", run.doc);

        // The failure changed: the row does not cover it, and the row itself has no failure.
        let changed = edited(&rows[0], "failure", "terminated by signal 11: x");
        let run = env.run(check, &[&[changed], &rows[1..]].concat());
        assert_eq!(run.code, i32::from(EXIT_ERROR), "{}", run.doc);
        let found = failures(&run);
        assert_eq!(found.len(), 2, "{}", run.doc);
        assert_eq!(found[0].0, found[1].0, "{}", run.doc);
        assert!(
            found.iter().any(|(_, detail)| detail.contains(
                "has no failure `terminated by signal 11: x`: correct or delete the row"
            )),
            "{}",
            run.doc
        );
    }
}

#[test]
fn scenario_a_row_for_another_platform_or_prefix_or_an_absent_package_covers_nothing() {
    let env = env();
    let rows = env.elf_rows();
    for (field, value) in [
        ("platform", "linux-aarch64"),
        ("prefix", "/opt/other"),
        ("package", "absent"),
    ] {
        let run = env.run(
            "elf-audit",
            &[&[edited(&rows[0], field, value)], &rows[1..]].concat(),
        );
        assert_eq!(run.code, i32::from(EXIT_ERROR), "{field}: {}", run.doc);
        assert_eq!(
            failures(&run),
            [("lib/libplugin.so".to_string(), UNRESOLVED.to_string())],
            "{field}"
        );
    }

    // No record of this prefix names its platform, and no row is for its package.
    let noarch = json!({
        "name": "data", "version": "1.0", "build": "0", "build_number": 0, "subdir": "noarch",
        "fn": "data-1.0-0.conda", "url": format!("{CONDA_FORGE}/noarch/data-1.0-0.conda"),
        "files": [], "paths_data": { "paths_version": 1, "paths": [] },
    });
    let prefix = env.prefix.with_file_name("noarch");
    write_file(
        &prefix.join("conda-meta/data-1.0-0.json"),
        noarch.to_string(),
    );
    let other = Env { prefix, ..env };
    for check in ["elf-audit", "load-check"] {
        let rows = [other.elf_rows(), other.load_rows()].concat();
        let run = other.run(check, &rows);
        assert_eq!(run.doc["outcome"], "passed", "{check}: {}", run.doc);
    }
    let run = other.run("elf-audit", &[other.row("elf-audit", "data", "x.so", "f")]);
    let [(file, detail)] = &failures(&run)[..] else {
        panic!("{}", run.doc);
    };
    assert_eq!(file, "x.so");
    assert!(
        detail.contains("no conda record names the platform of the prefix"),
        "{detail}"
    );
}

#[test]
fn scenario_an_unreadable_record_is_a_failure_beside_the_other_failures() {
    let env = env();
    write_file(&env.prefix.join("conda-meta/bad-1.0-0.json"), "{");
    for (check, rows) in [
        ("elf-audit", env.elf_rows()),
        ("load-check", env.load_rows()),
    ] {
        let run = env.run(check, &rows[1..]);
        assert_eq!(run.code, i32::from(EXIT_ERROR), "{}", run.doc);
        let found = failures(&run);
        assert_eq!(found.len(), 2, "{check}: {found:?}");
        assert!(
            found
                .iter()
                .any(|(target, detail)| target == "conda-meta/bad-1.0-0.json"
                    && detail.starts_with("parse conda PrefixRecord")),
            "{check}: {found:?}"
        );
    }
}

#[test]
fn scenario_a_row_never_covers_a_package_that_we_build_or_a_file_of_another_package() {
    let env = env();
    let rows = env.elf_rows();
    let refused = |run: &json::JsonRun, why: &str| {
        assert_eq!(run.code, i32::from(EXIT_ERROR), "{}", run.doc);
        let found = failures(run);
        assert_eq!(found.len(), 2, "{}", run.doc);
        assert!(found.iter().any(|(_, detail)| detail == UNRESOLVED));
        assert!(
            found.iter().any(|(_, detail)| detail.contains(why)),
            "{}",
            run.doc
        );
    };

    let wrong_owner = edited(&rows[0], "package", "orc");
    refused(
        &env.run("elf-audit", &[&[wrong_owner], &rows[1..]].concat()),
        "the package does not have this file",
    );
    // Our conda package has the files of the wheel.
    let nv = format!("{SITE_PACKAGES}/nv_wheel/lib,nv.so");
    conda_record(&env.prefix, "nv", "https://packages.inflexa.dev", &[&nv]);
    refused(
        &env.run("elf-audit", &rows),
        "we build the package of this file (`",
    );
    conda_record(&env.prefix, "nv", CONDA_FORGE, &[]);
    let mirror = format!("{CONDA_FORGE}-mirror");
    for channel in [
        "https://packages.inflexa.dev",
        "file:///local-channel",
        &mirror,
    ] {
        conda_record(&env.prefix, "plugin", channel, &["lib/libplugin.so"]);
        refused(
            &env.run("elf-audit", &rows),
            "we build the package of this file (`",
        );
    }

    // Python can import `docs.conf` from a file that the row does not name.
    let docs = env.prefix.join(SITE_PACKAGES).join("docs");
    let refused_beside = |rows: &[Value], other: &str| {
        write_file(&docs.join(other), "");
        let found = failures(&env.run("load-check", rows));
        assert_eq!(found.len(), 2, "{other}: {found:?}");
        let why = format!("`docs.conf` is also the module of `{SITE_PACKAGES}/docs/{other}`");
        assert!(
            found
                .iter()
                .any(|(target, detail)| target == "docs.conf" && detail.contains(&why)),
            "{other}: {found:?}"
        );
        fs::remove_file(docs.join(other)).expect("remove the other file");
    };
    let rows = env.load_rows();
    refused_beside(&rows, "conf/__init__.py");
    refused_beside(&rows, "conf.abi3.so");
    // Now the row names the package, and the module `docs/conf.py` is beside its directory.
    write_file(&docs.join("conf/__init__.py"), "");
    let init = format!("{SITE_PACKAGES}/docs/conf/__init__.py");
    write_file(
        &env.prefix
            .join(SITE_PACKAGES)
            .join("nv_wheel-1.0.dist-info/RECORD"),
        "docs/conf/__init__.py,,\n",
    );
    refused_beside(
        &[rows[0].clone(), edited(&rows[1], "file", &init)],
        "conf.py",
    );
}

#[test]
fn scenario_an_invalid_exceptions_file_is_an_error_before_the_result() {
    let env = env();
    let rows = env.load_rows();
    let invalid = |rows: &[Value], message: &str| {
        let run = env.run("load-check", rows);
        assert_eq!(run.code, i32::from(EXIT_USAGE), "{}", run.doc);
        assert_eq!(run.doc["outcome"], "error", "{}", run.doc);
        assert!(run.stderr.contains(message), "{message}: {}", run.stderr);
    };
    invalid(
        &[rows[0].clone(), rows[0].clone()],
        "the same failure has two rows",
    );
    invalid(&[edited(&rows[0], "reason", " ")], "the reason is empty");
    invalid(&[edited(&rows[0], "failure", "\n")], "the failure or");
    invalid(
        &[edited(&rows[0], "prefix", "opt/env")],
        "the prefix is not an absolute path",
    );
    let text = format!("{SITE_PACKAGES}/docs/conf.rst");
    invalid(&[edited(&rows[1], "file", &text)], "a Python module");
    invalid(
        &[edited(&rows[0], "file", "../x")],
        "not a path in the prefix",
    );
    invalid(
        &[edited(&rows[0], "file", "lib/libz.so.1")],
        "a program in `bin/`",
    );
    invalid(&[edited(&rows[0], "platform", "win-64")], "not supported");
    invalid(
        &[edited(&rows[0], "files", "bin/*")],
        "unknown field `files`",
    );

    fs::remove_file(&env.rows).expect("remove the rows");
    let run = env.run_with_file("load-check");
    assert_eq!(run.code, i32::from(EXIT_ERROR), "{}", run.doc);
    assert_eq!(run.doc["outcome"], "error", "{}", run.doc);
    assert_eq!(run.doc["error"]["class"], "io", "{}", run.doc);
    assert!(run.stderr.contains("rows.toml"), "{}", run.stderr);
}
