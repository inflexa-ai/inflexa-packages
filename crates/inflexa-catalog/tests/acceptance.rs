//! Runs `scripts/acceptance/` on fake library tests and on a stub of `docker`.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

/// Fails each container. The results are the ones of a base with a broken library. `STUB_CODE=0` gives
/// the results of a good base.
const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
if [[ "${STUB_CODE}" == 0 && " $* " == *" /acceptance/run-tests.py "* ]]; then
  echo '[{"name": "late", "language": "Python", "status": "WAITS", "version": "", "passed": 0, "seconds": 1, "detail": ""}]'
  exit 0
fi
case " $* " in
  " version "*) echo amd64; exit 0 ;;
  *" pixi lock "*)
    while [[ $# -gt 0 ]]; do
      if [[ "$1" == *:/work ]]; then cp "${1%:/work}/pixi.toml" "${STUB_OUT}/pixi.toml"; fi
      shift
    done
    [[ "${STUB_CODE}" == 0 ]] || echo 'No candidates were found for r-absent ==1.0' >&2
    ;;
  *" /acceptance/run-tests.py "*)
    echo '[{"name": "good", "language": "R", "status": "PASS", "version": "1.0", "passed": 3, "seconds": 1, "detail": ""},
      {"name": "broken", "language": "R", "status": "FAIL", "version": "2.0", "passed": 1, "seconds": 1, "detail": "FAIL a | b [link](http://x) `code`"}]' ;;
  *" load-check "*) echo '{"outcome": "failed", "failures": [{"package": "r-unloadable"}]}' ;;
esac
exit "${STUB_CODE}"
"#;

/// Stands in for `scripts/project-install/test.sh` and keeps its arguments.
const CASES_STUB: &str = r#"#!/usr/bin/env bash
echo "$*" >> "${STUB_OUT}/cases"
printf 'refused\t97\t3\n' >> "$6"
"#;

fn scripts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/acceptance")
}

struct Run {
    root: TempDir,
    output: Output,
}

impl Run {
    fn new(base: bool) -> Self {
        Self::start(&scripts(), base, 1, "")
    }

    /// `before` goes in front of the stub of `docker`.
    fn start(scripts: &Path, base: bool, stub_code: i32, before: &str) -> Self {
        let root = TempDir::new().expect("tempdir");
        let bin = root.path().join("bin");
        fs::create_dir_all(&bin).expect("bin");
        let meta = root.path().join("base/base-env/conda-meta");
        fs::create_dir_all(&meta).expect("conda-meta");
        let numpy = r#"{"name": "numpy", "version": "1.0"}"#;
        fs::write(meta.join("numpy-1.0-0.json"), numpy).expect("numpy");
        fs::create_dir_all(root.path().join("base/pkg-cache")).expect("pkg-cache");
        fs::write(root.path().join("base/base.lock"), "").expect("base.lock");
        executable(
            &bin.join("docker"),
            &format!("#!/usr/bin/env bash\n{before}\n{DOCKER_STUB}"),
        );
        let path = std::env::var("PATH").expect("PATH");
        let mut command = Command::new("bash");
        command
            .arg(scripts.join("run.sh"))
            .args(["--channel", "https://channel.example", "--out"])
            .arg(root.path().join("out"))
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("STUB_CODE", stub_code.to_string())
            .env("STUB_OUT", root.path());
        if base {
            command.arg("--base").arg(root.path().join("base"));
        }
        let output = command.output().expect("run.sh");
        Self { root, output }
    }

    fn read(&self, rel: &str) -> String {
        let text = fs::read_to_string(self.root.path().join(rel));
        text.unwrap_or_else(|err| panic!("{rel}: {err}: {:?}", self.output))
    }
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).expect("write");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[test]
fn a_failed_part_does_not_hide_the_later_parts() {
    let run = Run::new(true);
    assert_eq!(run.output.status.code(), Some(1), "{:?}", run.output);
    let summary = run.read("out/summary.md");
    assert!(
        summary.starts_with("# Acceptance of https://channel.example: FAILED\n"),
        "{summary}"
    );
    for part in [
        "the channel has each R package of the lock",
        "library tests",
        "load check",
        "install: packages",
        "install: seedmatchr",
        "install: sf",
        "install: numpy",
        "install: scanpy",
        "install: drop",
    ] {
        assert!(
            // Code 2 is a call that `test.sh` or `project-install.sh` refuses.
            summary.contains(&format!("| {part} | **FAILED** (exit 1) |")),
            "{part}: {summary}"
        );
    }
    assert!(
        summary.contains(
            "| broken | R | `2.0` | FAIL | 1 | 1 | `FAIL a   b [link](http://x)  code ` |"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("| good | R | `1.0` | PASS | 3 | 1 |  |"),
        "{summary}"
    );
    assert!(summary.contains("r-unloadable"), "{summary}");
}

#[test]
fn a_channel_that_does_not_solve_fails_the_run_with_a_summary() {
    let run = Run::new(false);
    assert_eq!(run.output.status.code(), Some(1), "{:?}", run.output);
    let summary = run.read("out/summary.md");
    assert!(
        summary.contains(
            "| each R package of the lock installs from the channel | **FAILED** (exit 1) |"
        ),
        "{summary}"
    );
    assert!(summary.contains("r-absent ==1.0"), "{summary}");
    assert!(!summary.contains("library tests"), "{summary}");
}

/// The header names the libraries that no test saw.
#[test]
fn a_run_that_passes_names_the_libraries_that_wait() {
    let copy = TempDir::new().expect("tempdir");
    let from = scripts().join("../..");
    for file in [
        "acceptance/run.sh",
        "project-install/images.sh",
        "dag-ci/common.sh",
    ] {
        let to = copy.path().join("scripts").join(file);
        fs::create_dir_all(to.parent().expect("folder")).expect("folder");
        fs::copy(from.join("scripts").join(file), to).expect("copy");
    }
    let scripts = copy.path().join("scripts");
    executable(&scripts.join("acceptance/base.sh"), "#!/bin/sh\n");
    executable(&scripts.join("project-install/test.sh"), CASES_STUB);
    let run = Run::start(&scripts.join("acceptance"), true, 0, "");
    assert_eq!(run.output.status.code(), Some(0), "{:?}", run.output);
    let summary = run.read("out/summary.md");
    assert!(
        summary.starts_with(
            "# Acceptance of https://channel.example: passed, and 1 libraries wait for the base catalog image\n"
        ),
        "{summary}"
    );
    assert!(
        summary.contains("| refused | 97 | 3 | 2 s: **missed** |"),
        "{summary}"
    );
    let cases = summary.matches("| install: ").count();
    assert!(cases > 0, "{summary}");
    assert_eq!(run.read("cases").lines().count(), cases);
}

#[test]
fn an_interrupted_run_does_not_say_that_it_passed() {
    let run = Run::start(
        &scripts(),
        true,
        1,
        r#"[[ " $* " != *" /acceptance/run-tests.py "* ]] || { kill -TERM "${PPID}"; exit 0; }"#,
    );
    assert!(!run.output.status.success(), "{:?}", run.output);
    let summary = run.read("out/summary.md");
    assert!(
        summary.starts_with("# Acceptance of https://channel.example: FAILED\n"),
        "{summary}"
    );
}

#[test]
fn a_wrong_argument_starts_no_part() {
    let root = TempDir::new().expect("tempdir");
    let used = root.path().join("used");
    fs::create_dir_all(used.join("base")).expect("used");
    let empty = root.path().join("empty");
    let used = used.to_str().expect("UTF-8");
    let empty = empty.to_str().expect("UTF-8");
    for (args, text) in [
        (
            vec!["--channel", "https://x", "--out", used],
            "is not empty",
        ),
        (
            vec!["--channel", "https://x", "--out", empty, "--base", used],
            "has no `base-env/`",
        ),
        (
            vec!["--channel", "https://x\"]", "--out", empty],
            "is not the URL of a channel",
        ),
    ] {
        let output = Command::new("bash")
            .arg(scripts().join("run.sh"))
            .args(&args)
            .output()
            .expect("run.sh");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains(text), "{args:?}: {message}");
    }
}

/// `packages_workflow.rs` evaluates when `packages.yml` calls it.
#[test]
fn the_workflow_has_no_trigger_of_a_pull_request_and_no_secret() {
    let text = fs::read_to_string(scripts().join("../../.github/workflows/acceptance.yml"));
    let text = text.expect("acceptance.yml");
    let workflow: yaml_serde::Value = yaml_serde::from_str(&text).expect("YAML");
    let triggers: Vec<&str> = workflow["on"]
        .as_mapping()
        .expect("on")
        .keys()
        .map(|key| key.as_str().expect("trigger"))
        .collect();
    assert_eq!(triggers, ["workflow_dispatch", "workflow_call"]);
    assert!(text.contains("permissions:\n  contents: read\n\njobs:"));
    assert!(!text.contains("secrets") && !text.contains("self-hosted"));
    for line in text.lines().filter(|line| line.contains("uses:")) {
        let (_, sha) = line.split_once('@').expect("a pinned action");
        let sha = sha.split(' ').next().expect("sha");
        assert!(
            sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "{line}"
        );
    }
    let job = &workflow["jobs"]["acceptance"];
    assert!(job["timeout-minutes"].is_number());
    assert_eq!(
        job["steps"][0]["with"]["persist-credentials"].as_bool(),
        Some(false)
    );
}

/// The images of a user install are the ones that the acceptance run proves.
#[test]
fn the_install_of_a_user_takes_the_pinned_images_that_the_suite_names() {
    let read = |rel: &str| fs::read_to_string(scripts().join("..").join(rel)).expect("script");
    let install = read("project-install.sh");
    let is_hex = |text: &str, len: usize| {
        text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let commits = ["PROVISIONER", "RUNTIME"].map(|image| {
        let name = image.to_lowercase();
        let default = format!("{name}_image=\"${{PROJECT_{image}_IMAGE}}\"");
        assert!(install.contains(&default), "{default}");
        let images = read("project-install/images.sh");
        let start = format!("readonly PROJECT_{image}_IMAGE=\"ghcr.io/inflexa-ai/{name}:");
        let pin = images
            .lines()
            .find_map(|line| line.strip_prefix(&start)?.strip_suffix('"'))
            .expect("pin");
        let (commit, digest) = pin.split_once("@sha256:").expect("digest");
        assert!(is_hex(commit, 40) && is_hex(digest, 64), "{pin}");
        commit.to_owned()
    });
    assert_eq!(commits[0], commits[1], "the two images are of one commit");
}

/// conda-forge has some of the packages too, and it must not hide an absent one.
#[test]
fn the_base_takes_each_r_package_of_the_lock_from_the_channel() {
    let manifest = Run::new(false).read("pixi.toml");
    let lock = fs::read_to_string(scripts().join("../../r-lock.json")).expect("r-lock.json");
    let lock: Value = serde_json::from_str(&lock).expect("JSON");
    let packages = lock["packages"].as_array().expect("packages");
    assert!(!packages.is_empty());
    let doc: toml::Value = toml::from_str(&manifest).expect("TOML");
    let feature = &doc["feature"]["inflexa"];
    assert_eq!(
        feature["channels"],
        toml::Value::from(vec!["https://channel.example", "conda-forge"])
    );
    let rows = feature["dependencies"].as_table().expect("dependencies");
    assert_eq!(rows.len(), packages.len());
    for package in packages {
        let name = package["name"].as_str().expect("name").to_lowercase();
        let version = package["version"].as_str().expect("version");
        let row = &rows[&format!("r-{name}")];
        let version = format!("=={}", version.replace('-', "_"));
        assert_eq!(row["version"].as_str(), Some(&*version), "{name}");
        assert_eq!(
            row["channel"].as_str(),
            Some("https://channel.example"),
            "{name}"
        );
    }
    assert!(!manifest.contains("packages.inflexa.dev"), "{manifest}");
    // `numpy` comes from conda. It makes pixi write the PyPI names of the conda packages.
    let pypi: Vec<_> = manifest.split("pypi-dependencies]\n").skip(1).collect();
    assert_eq!(pypi.len(), 1, "{manifest}");
    assert!(pypi[0].starts_with("numpy = \"*\"\n["), "{manifest}");
}

/// The channel can have a correction of a package that `pixi.lock` names, and pixi keeps a build of the lock.
#[test]
fn the_base_takes_no_archive_of_the_channel_from_the_lock() {
    let root = TempDir::new().expect("tempdir");
    executable(&root.path().join("docker"), DOCKER_STUB);
    let path = std::env::var("PATH").expect("PATH");
    let output = Command::new("bash")
        .arg(scripts().join("base.sh"))
        .args(["--channel", "https://packages.inflexa.dev", "--lock-only"])
        .arg("--out")
        .arg(root.path().join("base"))
        .env("PATH", format!("{}:{path}", root.path().display()))
        .env("STUB_CODE", "0")
        .env("STUB_OUT", root.path())
        .output()
        .expect("base.sh");
    assert!(output.status.success(), "{output:?}");
    let locked = fs::read_to_string(scripts().join("../../pixi.lock")).expect("pixi.lock");
    let used = fs::read_to_string(root.path().join("base/base.lock")).expect("base.lock");
    let ours = "      - conda: https://packages.inflexa.dev/";
    let of_others: Vec<&str> = locked.lines().filter(|l| !l.starts_with(ours)).collect();
    assert!(of_others.len() < locked.lines().count());
    assert_eq!(used.lines().collect::<Vec<_>>(), of_others);
}

/// The distribution `demo-installed` is there.
fn run_tests(tests: &[(&str, &str)], flags: &[&str]) -> (Option<i32>, BTreeMap<String, Value>) {
    let root = TempDir::new().expect("tempdir");
    let site = TempDir::new().expect("tempdir");
    let dist = site.path().join("demo_installed-1.0.dist-info");
    fs::create_dir(&dist).expect("dist-info");
    let metadata = "Metadata-Version: 2.1\nName: demo-installed\nVersion: 1.0\n";
    fs::write(dist.join("METADATA"), metadata).expect("METADATA");
    for (name, text) in tests {
        fs::write(root.path().join(name), text).expect("fake test");
    }
    let output = Command::new("python3")
        .arg(scripts().join("run-tests.py"))
        .arg("--tests")
        .arg(root.path())
        .args(flags)
        .env("PYTHONPATH", site.path())
        .output()
        .expect("run-tests.py");
    let rows: Vec<Value> =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|err| panic!("{err}: {output:?}"));
    let rows = rows.into_iter().map(|row| {
        let name = row["name"].as_str().expect("name").to_string();
        (name, row)
    });
    (output.status.code(), rows.collect())
}

const PASS: &str =
    "print('demo version: 1.2')\nprint('  ok  adds')\nprint('PASS: all demo smoke tests passed')\n";
const ABSENT: &str = "import sys\nprint(\"FAIL: package 'demo' is not installed\")\nsys.exit(1)\n";

#[test]
fn only_a_library_that_passes_its_test_does_not_fail_the_run() {
    let (code, rows) = run_tests(&[("good.py", PASS)], &[]);
    assert_eq!(code, Some(0));
    assert_eq!(rows["good"]["status"], "PASS");
    assert_eq!(rows["good"]["version"], "1.2");
    assert_eq!(rows["good"]["passed"], 1);

    let crash = "import os\nos.abort()\n";
    let failed =
        "import sys\nprint('  FAIL adds :: 3')\nprint('FAIL: 1 test(s) failed')\nsys.exit(1)\n";
    let late = "import sys\nprint('PASS: all demo smoke tests passed')\nsys.exit(3)\n";
    // The worker keeps the pipes of the test open.
    let slow = "import subprocess\nsubprocess.Popen(['sleep', '60']).wait()\n";
    for (text, status, detail) in [
        (ABSENT, "ABSENT", ""),
        (failed, "FAIL", "FAIL adds :: 3"),
        (crash, "ERROR", "exit -6"),
        (late, "ERROR", "exit 3"),
        ("", "ERROR", "exit 0"),
        (slow, "ERROR", "no result after 5 s"),
    ] {
        let tests = [("bad.py", text), ("good.py", PASS)];
        let (code, rows) = run_tests(&tests, &["--timeout", "5"]);
        assert_eq!(code, Some(1), "{status}: {rows:?}");
        assert_eq!(rows["bad"]["status"], status, "{rows:?}");
        let found = rows["bad"]["detail"].as_str().expect("detail");
        assert!(found.contains(detail), "{status}: {found}");
        assert_eq!(rows["good"]["status"], "PASS", "{status}");
    }
}

#[test]
fn an_absent_python_library_waits_only_for_a_base_without_pypi_packages() {
    let (code, rows) = run_tests(&[("absent.py", ABSENT)], &["--python-waits"]);
    assert_eq!(code, Some(0));
    assert_eq!(rows["absent"]["status"], "WAITS");

    let (code, rows) = run_tests(&[("demo-installed.py", ABSENT)], &["--python-waits"]);
    assert_eq!(code, Some(1));
    assert_eq!(rows["demo-installed"]["status"], "ERROR");
}
