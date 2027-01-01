//! `scripts/test-workspace.sh` on a stub of Cargo.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// Starts two test programs through the runner that it gets, as Cargo does.
const CARGO: &str = r#"#!/usr/bin/env bash
set -euo pipefail
case " $* " in
  *" --no-run "*) ;;
  *" --test install "*)
    if [[ -n "${HANG:-}" ]]; then
      echo "test a ... FAILED"
      sleep 60 &
      echo "$!" >"${PROGRAMS}/pid.new"
      mv "${PROGRAMS}/pid.new" "${PROGRAMS}/pid"
      wait
    fi
    echo "the result of install"; exit "${INSTALL}" ;;
  *" --config "*)
    [[ -z "${HANG:-}" ]] || exec sleep 60
    runner="$(sed "s/.*runner = \['\(.*\)'\].*/\1/" <<<"$*")"
    for program in install-0123456789abcdef retry-0123456789abcdef install-log-0123456789abcdef; do
      "${runner}" "${PROGRAMS}/${program}" --quiet
    done
    exit "${OTHERS}" ;;
  *) echo "another command: $*" >&2; exit 99 ;;
esac
"#;

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/test-workspace.sh")
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).expect("write a stub");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod a stub");
}

fn command(dir: &TempDir) -> Command {
    executable(&dir.path().join("cargo"), CARGO);
    for name in ["install", "retry", "install-log"] {
        let program = format!("#!/bin/sh\necho \"started {name} $*\"\n");
        executable(
            &dir.path().join(format!("{name}-0123456789abcdef")),
            &program,
        );
    }
    let path = std::env::var("PATH").expect("PATH");
    let mut command = Command::new("bash");
    command
        .arg(script())
        .env("PATH", format!("{}:{path}", dir.path().display()))
        .env("PROGRAMS", dir.path());
    command
}

fn run(install: i32, others: i32) -> Output {
    let dir = TempDir::new().expect("tempdir");
    command(&dir)
        .env("INSTALL", install.to_string())
        .env("OTHERS", others.to_string())
        .output()
        .expect("run test-workspace.sh")
}

#[test]
fn each_test_program_runs_one_time() {
    let out = run(0, 0);
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let mut started: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("started ") || line.starts_with("the result"))
        .collect();
    started.sort_unstable();
    let expected = [
        "started install-log --quiet",
        "started retry --quiet",
        "the result of install",
    ];
    assert_eq!(started, expected, "{text}");
}

#[test]
fn a_failure_of_one_part_fails_the_tests() {
    for (install, others, code) in [(101, 0, 101), (0, 102, 102), (101, 102, 102)] {
        let out = run(install, others);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("the result of install"), "{text}");
        let text = String::from_utf8_lossy(&out.stderr);
        for (code, part) in [(install, "install.rs"), (others, "the other programs")] {
            let line = format!("FAIL: the tests of {part}\n");
            assert_eq!(text.contains(&line), code != 0, "{text}");
        }
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn signal(signal: &str, target: &str) -> bool {
    let out = Command::new("kill").args([signal, "--", target]).output();
    out.expect("run kill").status.success()
}

#[test]
fn ctrl_c_stops_the_two_parts_and_keeps_their_lines() {
    let dir = TempDir::new().expect("tempdir");
    let log = dir.path().join("log");
    // A terminal sends the signal to the process group.
    let mut script = command(&dir)
        .env("HANG", "1")
        .stdout(fs::File::create(&log).expect("make the log"))
        .process_group(0)
        .spawn()
        .expect("run test-workspace.sh");
    let pid = dir.path().join("pid");
    wait_until("`install` does not start", || pid.exists());
    let install = fs::read_to_string(&pid).expect("the process of `install`");
    assert!(signal("-INT", &format!("-{}", script.id())));
    let status = script.wait().expect("the end of test-workspace.sh");
    assert_eq!(status.signal(), Some(2), "{status:?}");
    let log = fs::read_to_string(&log).expect("read the log");
    assert!(log.contains("test a ... FAILED"), "{log}");
    wait_until("`install` goes on after Ctrl-C", || {
        !signal("-0", install.trim())
    });
}
