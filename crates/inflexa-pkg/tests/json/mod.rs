//! Runs `inflexa-pkg <subcommand> --json` and validates the result against the schema that
//! `inflexa-pkg <subcommand> --json-schema` prints.

use std::ffi::OsStr;
use std::process::Command;

use serde_json::Value;

pub struct JsonRun {
    pub code: i32,
    pub doc: Value,
    pub stderr: String,
}

pub fn run_json<I, S>(subcommand: &str, args: I) -> JsonRun
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_json_in(subcommand, args, |_| {})
}

/// `set_up` changes the environment of the command.
pub fn run_json_in<I, S>(subcommand: &str, args: I, set_up: impl FnOnce(&mut Command)) -> JsonRun
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"));
    command.args(subcommand.split(' ')).arg("--json").args(args);
    set_up(&mut command);
    let out = command.output().expect("run inflexa-pkg --json");
    let stdout = String::from_utf8(out.stdout).expect("stdout is UTF-8");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stdout.ends_with('\n') && stdout.matches('\n').count() == 1,
        "stdout must hold one JSON document and one newline, got: {stdout:?}\nstderr: {stderr}"
    );
    let doc: Value = serde_json::from_str(&stdout).expect("stdout parses as JSON");
    assert_eq!(doc["schema"], 1, "result: {doc}");
    assert_valid(subcommand, &doc);
    JsonRun {
        code: out.status.code().expect("exit code"),
        doc,
        stderr,
    }
}

pub fn assert_valid(subcommand: &str, doc: &Value) {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let out = Command::new(bin)
        .args(subcommand.split(' '))
        .arg("--json-schema")
        .output()
        .expect("run inflexa-pkg --json-schema");
    assert_eq!(out.status.code(), Some(0), "--json-schema must exit 0");
    let schema: Value = serde_json::from_slice(&out.stdout).expect("schema parses as JSON");
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    let errors: Vec<String> = validator
        .iter_errors(doc)
        .map(|err| format!("{} at {}", err, err.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{subcommand} result does not validate: {errors:?}\nresult: {doc}"
    );
}
