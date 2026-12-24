//! Runs the shell of the jobs of `packages.yml` on stubs of the programs that it starts.
#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;
use yaml_serde::Value;

const BUILD_STUB: &str = r#"#!/usr/bin/env bash
set -euo pipefail
echo " $* " > "${RUNNER_TEMP}/build-args"
while [[ $# -gt 0 ]]; do
  if [[ "$1" == "--output-dir" ]]; then out="$2"; fi
  shift
done
for subdir in noarch linux-64 linux-aarch64; do
  mkdir -p "${out}/${subdir}"
  echo a > "${out}/${subdir}/a.conda"
done
echo '{}' > "${out}/noarch/repodata.json"
for name in manifest manifest-noarch manifest-linux-64 manifest-reconciled; do
  echo a > "${out}/${name}.sha256"
done
echo '[]' > "${out}/build-failures.json"
"#;

// The options of `sha256sum` are not the same on macOS and Linux.
const SHA256SUM_STUB: &str = r#"#!/bin/sh
if [ "$1" = "--check" ]; then exec cat > /dev/null; fi
echo digest
"#;

struct Sandbox {
    root: TempDir,
    workflow: Value,
}

struct StepRun {
    code: Option<i32>,
    outputs: String,
    text: String,
}

impl Sandbox {
    fn new() -> Self {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/packages.yml");
        let text = fs::read_to_string(path).expect("read packages.yml");
        let sandbox = Self {
            root: TempDir::new().expect("tempdir"),
            workflow: yaml_serde::from_str(&text).expect("packages.yml is YAML"),
        };
        for bin in ["inflexa-pkg", "inflexa-catalog"] {
            sandbox.script(&format!("temp/bin/{bin}"), "#!/bin/sh\necho branch\n");
        }
        sandbox.script("path/sha256sum", SHA256SUM_STUB);
        fs::create_dir_all(sandbox.temp("noarch-handoff/noarch")).expect("noarch handoff");
        sandbox
    }

    fn temp(&self, rel: &str) -> PathBuf {
        self.root.path().join("temp").join(rel)
    }

    fn script(&self, rel: &str, text: &str) {
        let path = self.root.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("script directory");
        fs::write(&path, text).expect("write stub");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod stub");
    }

    fn steps(&self, job: &str) -> &Vec<Value> {
        let steps = self.workflow["jobs"][job]["steps"].as_sequence();
        steps.unwrap_or_else(|| panic!("steps of {job}"))
    }

    fn run(&self, job: &str, name: &str, env: &[(&str, &str)]) -> StepRun {
        let mut steps = self.steps(job).iter();
        let step = steps
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("{job} has no step `{name}`"));
        let outputs = self.temp("outputs");
        fs::write(&outputs, "").expect("empty outputs");
        let path = std::env::var("PATH").expect("PATH");
        let out = Command::new("bash")
            .args(["-e", "-c", step["run"].as_str().expect("run")])
            .current_dir(self.root.path())
            .env_clear()
            .env(
                "PATH",
                format!("{}/path:{path}", self.root.path().display()),
            )
            .env("RUNNER_TEMP", self.temp(""))
            .env("GITHUB_WORKSPACE", self.root.path())
            .env("GITHUB_OUTPUT", &outputs)
            .env("GITHUB_STEP_SUMMARY", self.temp("summary"))
            .env("GITHUB_REF", "refs/heads/branch")
            .env("INFLEXA_BUILDER_CACHE", self.temp("cache"))
            .env("INFLEXA_PKG_SHA256", "digest")
            .env("INFLEXA_CATALOG_SHA256", "digest")
            .env("NOARCH_MANIFEST_SHA256", "digest")
            .env("CHANNEL_URL", "https://packages.inflexa.dev")
            .envs(env.iter().copied())
            .output()
            .expect("run bash");
        StepRun {
            code: out.status.code(),
            outputs: fs::read_to_string(&outputs).expect("outputs"),
            text: String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned(),
        }
    }
}

#[test]
fn a_failed_package_gate_keeps_the_packages_of_a_dry_run_and_stops_a_run_that_publishes() {
    for (job, build_step, artifact) in [
        (
            "build-amd64",
            "Build noarch + linux-64 DAG and run offline runtime package gate",
            "art-noarch/noarch/a.conda",
        ),
        (
            "build-arm64",
            "Verify noarch handoff, build linux-aarch64 DAG, and run offline runtime gate",
            "art-linux-aarch64/linux-aarch64/a.conda",
        ),
    ] {
        for (mode, has_noarch, gate_code, step_code, gate_failed) in [
            ("dry-run", "true", 0, 0, Some("gate_failed=false\n")),
            ("dry-run", "false", 0, 0, Some("gate_failed=false\n")),
            ("dry-run", "true", 1, 0, Some("gate_failed=true\n")),
            ("test-prefix", "true", 0, 0, Some("gate_failed=false\n")),
            ("test-prefix", "true", 1, 1, None),
            ("production", "true", 0, 0, Some("gate_failed=false\n")),
            ("production", "true", 1, 1, None),
        ] {
            let case = format!("{job}, {mode}, noarch {has_noarch}, gate {gate_code}");
            let sandbox = Sandbox::new();
            sandbox.script("scripts/dag-ci/build.sh", BUILD_STUB);
            let gate = format!("#!/bin/sh\nexit {gate_code}\n");
            sandbox.script("scripts/dag-ci/gate.sh", &gate);
            let env = [("PUBLISH_MODE", mode), ("HAS_NOARCH", has_noarch)];
            let run = sandbox.run(job, build_step, &env);
            assert_eq!(run.code, Some(step_code), "{case}: {}", run.text);
            let args = fs::read_to_string(sandbox.temp("build-args")).expect("build arguments");
            let handoff = format!("{}/noarch-handoff", sandbox.temp("").display());
            for arg in [
                format!(" --noarch-channel {handoff} "),
                format!(" --noarch-manifest digest:{handoff}/manifest-noarch.sha256 "),
            ] {
                let expected = job == "build-arm64" && has_noarch == "true";
                assert_eq!(args.contains(&arg), expected, "{case}: {args}");
            }
            match gate_failed {
                Some(line) => assert!(run.outputs.contains(line), "{case}: {}", run.outputs),
                None => assert_eq!(run.outputs, "", "{case}"),
            }
            assert_eq!(
                sandbox.temp(artifact).exists(),
                gate_failed.is_some(),
                "{case}"
            );
        }

        let sandbox = Sandbox::new();
        let gate_step = "Fail on a failed package gate";
        let last = sandbox.steps(job).last().expect("last step");
        assert_eq!(last["name"].as_str(), Some(gate_step), "{job}");
        let condition = Some("steps.build.outputs.gate_failed == 'true'");
        assert_eq!(last["if"].as_str(), condition, "{job}");
        assert_eq!(sandbox.run(job, gate_step, &[]).code, Some(1), "{job}");
    }
}

#[test]
fn each_catalog_gate_reads_the_builds_of_its_platform_only() {
    let sandbox = Sandbox::new();
    for (arch, platform, digest, needs) in [
        ("amd64", "linux-64", "linux_64", &["build-amd64"][..]),
        (
            "arm64",
            "linux-aarch64",
            "linux_aarch64",
            &["build-amd64", "build-arm64", "build-arm64-now"],
        ),
    ] {
        let binaries = format!("build-inflexa-pkg-{arch}");
        let output = |job: &str, name: &str| format!("${{{{ needs.{job}.outputs.{name} }}}}");
        let manifest = format!("{digest}_manifest_sha256");
        let builds: Vec<String> = needs
            .iter()
            .filter(|job| job.starts_with(&format!("build-{arch}")))
            .map(|job| format!("needs.{job}.outputs.{manifest}"))
            .collect();
        let job = &sandbox.workflow["jobs"][format!("catalog-gate-{arch}").as_str()];
        let env: BTreeMap<String, String> =
            yaml_serde::from_value(job["env"].clone()).expect("env");
        let expected = [
            ("PLATFORM", platform.to_string()),
            ("CHANNEL_URL", output("plan", "channel_url")),
            ("INFLEXA_PKG_SHA256", output(&binaries, "sha256")),
            (
                "INFLEXA_CATALOG_SHA256",
                output(&binaries, "catalog_sha256"),
            ),
            (
                "NOARCH_MANIFEST_SHA256",
                output("build-amd64", "noarch_manifest_sha256"),
            ),
            (
                "ARCH_MANIFEST_SHA256",
                format!("${{{{ {} }}}}", builds.join(" || ")),
            ),
        ]
        .map(|(name, value)| (name.to_string(), value));
        assert_eq!(env, BTreeMap::from(expected), "{arch}");
        let mut expected: Vec<&str> = vec!["plan"];
        expected.extend(needs);
        expected.push(&binaries);
        let needs: Vec<String> = yaml_serde::from_value(job["needs"].clone()).expect("needs");
        assert_eq!(needs, expected, "{arch}");
    }
}

#[test]
fn build_arm64_gets_the_failures_of_amd64_when_a_later_upload_fails() {
    let sandbox = Sandbox::new();
    let uploads: Vec<&str> = sandbox
        .steps("build-amd64")
        .iter()
        .filter(|step| {
            let uses = step["uses"].as_str();
            uses.is_some_and(|uses| uses.starts_with("actions/upload-artifact@"))
        })
        .map(|step| step["with"]["name"].as_str().expect("artifact name"))
        .collect();
    assert_eq!(
        uploads,
        [
            "build-failures-linux-64",
            "packages-noarch",
            "packages-linux-64"
        ]
    );
}

/// A value of the expressions of GitHub Actions.
#[derive(Clone, Debug, PartialEq)]
enum Term {
    /// GitHub drops an empty output of a job, thus its value is null and not an empty string.
    Null,
    Bool(bool),
    Text(String),
}

impl Term {
    fn holds(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Text(value) => !value.is_empty(),
        }
    }

    /// GitHub compares two strings as strings, and a null with a string as numbers. Thus null is equal
    /// to `'0'`.
    fn equals(&self, other: &Self) -> bool {
        let number = |term: &Self| match term {
            Self::Null => Some(0.0),
            Self::Text(text) if text.trim().is_empty() => Some(0.0),
            Self::Text(text) => text.trim().parse::<f64>().ok(),
            Self::Bool(_) => panic!("no `if` compares a boolean"),
        };
        match (self, other) {
            (Self::Text(left), Self::Text(right)) => left == right,
            _ => number(self).is_some_and(|left| number(other) == Some(left)),
        }
    }
}

/// Evaluates only what the `if` lines of `packages.yml` use. Each other operator, function, or name
/// fails the test.
struct Expression<'a> {
    tokens: Vec<String>,
    next: usize,
    lookup: &'a dyn Fn(&str) -> Term,
}

impl<'a> Expression<'a> {
    fn eval(text: &str, lookup: &'a dyn Fn(&str) -> Term) -> Term {
        let mut expression = Self {
            tokens: Self::tokens(text),
            next: 0,
            lookup,
        };
        let value = expression.any();
        assert_eq!(expression.next, expression.tokens.len(), "{text}");
        value
    }

    fn tokens(text: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut rest = text.trim_start();
        while let Some(first) = rest.chars().next() {
            let name = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
            let len = if first == '\'' {
                rest[1..].find('\'').expect("end of a string") + 2
            } else if first.is_ascii_alphabetic() {
                let end = rest.find(|c| !name(c)).unwrap_or(rest.len());
                end + if rest[end..].starts_with("()") { 2 } else { 0 }
            } else if ["==", "!=", "&&", "||"]
                .iter()
                .any(|op| rest.starts_with(op))
            {
                2
            } else {
                assert!(
                    "!()".contains(first),
                    "unknown operator in `{text}`: {rest}"
                );
                1
            };
            tokens.push(rest[..len].to_string());
            rest = rest[len..].trim_start();
        }
        tokens
    }

    fn take(&mut self, token: &str) -> bool {
        let found = self.tokens.get(self.next).is_some_and(|next| next == token);
        self.next += usize::from(found);
        found
    }

    fn any(&mut self) -> Term {
        let mut left = self.all();
        while self.take("||") {
            let right = self.all();
            left = if left.holds() { left } else { right };
        }
        left
    }

    fn all(&mut self) -> Term {
        let mut left = self.equal();
        while self.take("&&") {
            let right = self.equal();
            left = if left.holds() { right } else { left };
        }
        left
    }

    fn equal(&mut self) -> Term {
        let left = self.term();
        for (operator, expected) in [("==", true), ("!=", false)] {
            if self.take(operator) {
                let right = self.term();
                return Term::Bool(left.equals(&right) == expected);
            }
        }
        left
    }

    fn term(&mut self) -> Term {
        if self.take("!") {
            return Term::Bool(!self.term().holds());
        }
        if self.take("(") {
            let value = self.any();
            assert!(self.take(")"), "no `)`: {:?}", self.tokens);
            return value;
        }
        let token = self.tokens.get(self.next).expect("a term").clone();
        self.next += 1;
        match token.strip_prefix('\'') {
            Some(text) => Term::Text(text.trim_end_matches('\'').to_string()),
            None => (self.lookup)(&token),
        }
    }
}

#[test]
#[should_panic(expected = "unknown operator")]
fn an_unknown_operator_fails_the_evaluation() {
    Expression::eval("needs.plan.outputs.noarch > 0", &|_| {
        Term::Text(String::new())
    });
}

/// One run of the workflow. Each job that runs succeeds, but not the jobs of `results`.
struct Dispatch<'a> {
    event: &'a str,
    git_ref: &'a str,
    mode: &'a str,
    /// Empty: the plan gives no answer.
    arm64_waits: &'a str,
    results: &'a [(&'a str, &'a str)],
    /// The jobs without success whose build step completed, thus their outputs are set.
    outputs_set: &'a [&'a str],
}

const PUBLISHES: Dispatch = Dispatch {
    event: "workflow_dispatch",
    git_ref: "refs/heads/main",
    mode: "production",
    arm64_waits: "false",
    results: &[],
    outputs_set: &[],
};

impl Dispatch<'_> {
    /// The result of each job, as GitHub decides it from `needs` and `if`.
    fn results(&self, workflow: &Value) -> BTreeMap<String, String> {
        let jobs = workflow["jobs"].as_mapping().expect("jobs");
        let mut results = BTreeMap::new();
        while results.len() < jobs.len() {
            let before = results.len();
            for (name, job) in jobs {
                let name = name.as_str().expect("name of a job");
                let ready = needs(job).iter().all(|need| results.contains_key(need));
                if ready && !results.contains_key(name) {
                    let result = self.result(workflow, name, &results);
                    results.insert(name.to_string(), result);
                }
            }
            assert!(results.len() > before, "`needs` has a cycle");
        }
        results
    }

    fn result(&self, workflow: &Value, name: &str, results: &BTreeMap<String, String>) -> String {
        let job = &workflow["jobs"][name];
        let condition = job["if"].as_str().unwrap_or("!cancelled()");
        let condition = condition
            .trim_start_matches("${{")
            .trim_end_matches("}}")
            .trim();
        let needs = needs(job);
        // An `if` without a status function has an implicit `success()`, which looks at each ancestor.
        let implicit_success = !condition.contains("cancelled()");
        let succeeded = ancestors(workflow, name)
            .iter()
            .all(|job| results[job] == "success");
        let holds = Expression::eval(condition, &|token| {
            self.lookup(workflow, token, &needs, results)
        });
        if !holds.holds() || (implicit_success && !succeeded) {
            return "skipped".to_string();
        }
        let fixed = self.results.iter().find(|(job, _)| *job == name);
        fixed.map_or("success", |(_, result)| *result).to_string()
    }

    fn lookup(
        &self,
        workflow: &Value,
        token: &str,
        needs: &[String],
        results: &BTreeMap<String, String>,
    ) -> Term {
        let text = match token {
            "cancelled()" => return Term::Bool(false),
            "github.event_name" => self.event,
            "github.ref" => self.git_ref,
            "inputs.publish_mode" => self.mode,
            _ => {
                let parts: Vec<&str> = token.split('.').collect();
                let ["needs", job, field @ ..] = &parts[..] else {
                    panic!("unknown name: {token}");
                };
                let job = *job;
                assert!(needs.iter().any(|need| need == job), "no `needs`: {token}");
                if let ["outputs", output] = field {
                    let outputs = &workflow["jobs"][job]["outputs"];
                    assert!(outputs[*output].is_string(), "no output: {token}");
                }
                let complete = results[job] == "success" || self.outputs_set.contains(&job);
                match (job, field) {
                    (_, ["result"]) => results[job].as_str(),
                    (_, ["outputs", _]) if !complete => return Term::Null,
                    ("plan", ["outputs", "arm64_waits"]) if self.arm64_waits.is_empty() => {
                        return Term::Null;
                    }
                    ("plan", ["outputs", "arm64_waits"]) => self.arm64_waits,
                    ("plan", ["outputs", "has_work"]) => "true",
                    ("changes", ["outputs", "project_install"]) => "true",
                    (_, ["outputs", _]) => "set",
                    _ => panic!("unknown name: {token}"),
                }
            }
        };
        Term::Text(text.to_string())
    }
}

fn needs(job: &Value) -> Vec<String> {
    let needs = &job["needs"];
    if let Some(name) = needs.as_str() {
        return vec![name.to_string()];
    }
    let names: Option<Vec<String>> = yaml_serde::from_value(needs.clone()).expect("needs");
    names.unwrap_or_default()
}

fn ancestors(workflow: &Value, name: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut stack = needs(&workflow["jobs"][name]);
    while let Some(job) = stack.pop() {
        stack.extend(needs(&workflow["jobs"][job.as_str()]));
        found.insert(job);
    }
    found
}

#[test]
fn linux_aarch64_waits_for_linux_64_only_when_the_plan_has_a_new_noarch_package() {
    let workflow = Sandbox::new().workflow;
    // Without an answer, the build waits.
    for (arm64_waits, runs, skipped) in [
        ("false", "build-arm64-now", "build-arm64"),
        ("true", "build-arm64", "build-arm64-now"),
        ("", "build-arm64", "build-arm64-now"),
    ] {
        let results = Dispatch {
            arm64_waits,
            ..PUBLISHES
        }
        .results(&workflow);
        assert_eq!(results[runs], "success", "arm64_waits {arm64_waits:?}");
        assert_eq!(results[skipped], "skipped", "arm64_waits {arm64_waits:?}");
    }
    assert!(ancestors(&workflow, "build-arm64").contains("build-amd64"));
    assert!(!ancestors(&workflow, "build-arm64-now").contains("build-amd64"));
}

#[test]
fn no_builder_starts_before_the_plan_and_the_pre_check_pass() {
    let workflow = Sandbox::new().workflow;
    for job in ["plan", "precheck"] {
        for result in ["failure", "cancelled", "skipped"] {
            for arm64_waits in ["false", "true"] {
                let results = Dispatch {
                    arm64_waits,
                    results: &[(job, result)],
                    ..PUBLISHES
                }
                .results(&workflow);
                for (name, job_of_builder) in workflow["jobs"].as_mapping().expect("jobs") {
                    let name = name.as_str().expect("name of a job");
                    if job_of_builder["runs-on"].is_sequence() {
                        assert_eq!(results[name], "skipped", "{job} {result}: {name}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_publication_needs_the_success_of_each_job() {
    let workflow = Sandbox::new().workflow;
    for (arm64_waits, arm64) in [("false", "build-arm64-now"), ("true", "build-arm64")] {
        let results = Dispatch {
            arm64_waits,
            ..PUBLISHES
        }
        .results(&workflow);
        assert_eq!(results["publish"], "success", "arm64_waits {arm64_waits}");
        assert_eq!(
            results["smoke-live"], "success",
            "arm64_waits {arm64_waits}"
        );

        for job in [
            "plan",
            "build-inflexa-pkg-amd64",
            "build-inflexa-pkg-arm64",
            "precheck",
            "build-amd64",
            arm64,
            "catalog-gate-amd64",
            "catalog-gate-arm64",
        ] {
            for result in ["failure", "cancelled", "skipped"] {
                for outputs_set in [&[][..], &[job]] {
                    let results = Dispatch {
                        arm64_waits,
                        results: &[(job, result)],
                        outputs_set,
                        ..PUBLISHES
                    }
                    .results(&workflow);
                    let case = format!("arm64_waits {arm64_waits}, {job} {result}");
                    assert_eq!(results["publish"], "skipped", "{case}");
                    assert_eq!(results["smoke-live"], "skipped", "{case}");
                }
            }
        }

        let results = Dispatch {
            arm64_waits,
            results: &[("publish", "failure")],
            ..PUBLISHES
        }
        .results(&workflow);
        assert_eq!(
            results["smoke-live"], "skipped",
            "arm64_waits {arm64_waits}"
        );

        for (mode, git_ref) in [
            ("dry-run", "refs/heads/main"),
            ("production", "refs/heads/branch"),
            ("test-prefix", "refs/heads/branch"),
        ] {
            let results = Dispatch {
                arm64_waits,
                mode,
                git_ref,
                ..PUBLISHES
            }
            .results(&workflow);
            for job in ["publish", "smoke-live"] {
                assert_eq!(results[job], "skipped", "{mode} on {git_ref}: {job}");
            }
        }
    }
}

#[test]
fn the_later_jobs_of_a_dry_run_run_after_a_failed_recipe() {
    let workflow = Sandbox::new().workflow;
    for (arm64_waits, arm64) in [("false", "build-arm64-now"), ("true", "build-arm64")] {
        let results = Dispatch {
            mode: "dry-run",
            arm64_waits,
            results: &[("build-amd64", "failure"), (arm64, "failure")],
            outputs_set: &["build-amd64", arm64],
            ..PUBLISHES
        }
        .results(&workflow);
        for job in ["catalog-gate-amd64", "catalog-gate-arm64"] {
            assert_eq!(results[job], "success", "arm64_waits {arm64_waits}: {job}");
        }

        // The build step of build-amd64 did not complete, thus the packages that a gate reads do not exist.
        let results = Dispatch {
            mode: "dry-run",
            arm64_waits,
            results: &[("build-amd64", "failure")],
            ..PUBLISHES
        }
        .results(&workflow);
        for job in ["build-arm64", "catalog-gate-amd64", "catalog-gate-arm64"] {
            assert_eq!(results[job], "skipped", "arm64_waits {arm64_waits}: {job}");
        }
    }
}

#[test]
fn a_pull_request_and_a_push_run_only_the_tests() {
    let tests = ["test", "changes", "project-install"];
    let workflow = Sandbox::new().workflow;
    for event in ["pull_request", "push"] {
        for arm64_waits in ["", "false"] {
            let results = Dispatch {
                event,
                arm64_waits,
                ..PUBLISHES
            }
            .results(&workflow);
            for (job, result) in results {
                let is_test = tests.contains(&job.as_str());
                let expected = if is_test { "success" } else { "skipped" };
                assert_eq!(result, expected, "{event}: {job}");
            }
        }
    }
}

#[test]
fn only_the_arm64_build_that_waits_reads_the_artifacts_of_build_amd64() {
    let of_amd64 = ["packages-noarch", "build-failures-linux-64"];
    let build_step = "Verify noarch handoff, build linux-aarch64 DAG, and run offline runtime gate";
    for (job, has_noarch) in [
        ("build-arm64", "true"),
        ("build-arm64", "false"),
        ("build-arm64-now", ""),
    ] {
        let case = format!("{job}, noarch {has_noarch:?}");
        let sandbox = Sandbox::new();
        let env = &sandbox.workflow["jobs"][job]["env"];
        let waits = job == "build-arm64";
        let expected = if waits {
            "${{ needs.build-amd64.outputs.has_noarch }}"
        } else {
            ""
        };
        assert_eq!(env["HAS_NOARCH"].as_str(), Some(expected), "{case}");

        let lookup = |token: &str| {
            assert_eq!(token, "env.HAS_NOARCH", "{case}");
            Term::Text(has_noarch.to_string())
        };
        let downloads: Vec<&str> = sandbox
            .steps(job)
            .iter()
            .filter(|step| {
                let uses = step["uses"].as_str().unwrap_or_default();
                uses.starts_with("actions/download-artifact@")
                    && step["if"]
                        .as_str()
                        .is_none_or(|condition| Expression::eval(condition, &lookup).holds())
            })
            .map(|step| step["with"]["name"].as_str().expect("artifact name"))
            .collect();
        for artifact in of_amd64 {
            assert_eq!(downloads.contains(&artifact), waits, "{case}: {artifact}");
        }

        sandbox.script("scripts/dag-ci/build.sh", BUILD_STUB);
        sandbox.script("scripts/dag-ci/gate.sh", "#!/bin/sh\nexit 0\n");
        let env = [("PUBLISH_MODE", "production"), ("HAS_NOARCH", has_noarch)];
        let run = sandbox.run(job, build_step, &env);
        assert_eq!(run.code, Some(0), "{case}: {}", run.text);
        let args = fs::read_to_string(sandbox.temp("build-args")).expect("build arguments");
        let failures = format!(
            " --upstream-failures {}/amd64-failures/build-failures-linux-64.json ",
            sandbox.temp("").display()
        );
        assert_eq!(args.contains(&failures), waits, "{case}: {args}");
        assert_eq!(
            args.contains("--upstream-failures"),
            waits,
            "{case}: {args}"
        );
        let handoff = has_noarch == "true";
        assert_eq!(args.contains("--noarch-channel"), handoff, "{case}: {args}");
    }
}

#[test]
fn the_jobs_of_one_rust_cache_build_the_same_packages() {
    let sandbox = Sandbox::new();
    let mut builds: BTreeMap<&str, BTreeSet<Vec<&str>>> = BTreeMap::new();
    let mut jobs = Vec::new();
    for (name, job) in sandbox.workflow["jobs"].as_mapping().expect("jobs") {
        let Some(steps) = job["steps"].as_sequence() else {
            continue;
        };
        for step in steps {
            let uses = step["uses"].as_str().unwrap_or_default();
            if !uses.starts_with("Swatinem/rust-cache@") {
                continue;
            }
            let key = step["with"]["shared-key"].as_str().expect("shared-key");
            let build = steps
                .iter()
                .filter_map(|step| step["run"].as_str())
                .flat_map(str::lines)
                .find(|line| line.trim().starts_with("cargo build"))
                .expect("cargo build");
            // The architecture is a part of the key.
            let build = build
                .split_whitespace()
                .take_while(|arg| *arg != "--target");
            let mut build: Vec<&str> = build.filter(|arg| *arg != "-p").collect();
            // `inflexa-r-recipes` depends on the two other packages, thus the cache is the same with them.
            if build.contains(&"inflexa-r-recipes") {
                build.retain(|arg| !["inflexa-pkg", "inflexa-catalog"].contains(arg));
            }
            builds.entry(key).or_default().insert(build);
            jobs.push((name.as_str().expect("name of a job"), key));
        }
    }
    for (key, builds) in builds {
        assert_eq!(builds.len(), 1, "{key}: {builds:?}");
    }
    let expected = [
        ("test", "static-binaries"),
        ("project-install", "recipe-tools"),
        ("build-inflexa-pkg-amd64", "static-binaries"),
        ("build-inflexa-pkg-arm64", "static-binaries"),
        ("plan", "recipe-tools"),
    ];
    assert_eq!(jobs, expected);
}

#[test]
fn the_plan_tells_if_arm64_waits() {
    // The last `plan.json` does not have the number.
    for (counts, arm64_waits) in [
        (r#"{"noarch": 0}"#, "false"),
        (r#"{"noarch": 1}"#, "true"),
        ("{}", "true"),
    ] {
        let sandbox = Sandbox::new();
        sandbox.script("path/cargo", "#!/bin/sh\nexit 0\n");
        sandbox.script("target/release/inflexa-r-recipes", "#!/bin/sh\nexit 0\n");
        let catalog = format!(
            r#"#!/bin/sh
[ "$1" = "dag-plan" ] || exit 0
mkdir -p "${{RUNNER_TEMP}}/plan"
echo '{{"has_work": true, "counts": {counts}}}' > "${{RUNNER_TEMP}}/plan/plan.json"
"#
        );
        sandbox.script("target/release/inflexa-catalog", &catalog);
        let env = [("PUBLISH_MODE", "dry-run"), ("TEST_PREFIX", "")];
        let step = "Validate dispatch parameters and plan absent DAG";
        let run = sandbox.run("plan", step, &env);
        assert_eq!(run.code, Some(0), "{counts}: {}", run.text);
        let line = format!("\narm64_waits={arm64_waits}\n");
        assert!(run.outputs.contains(&line), "{counts}: {}", run.outputs);
        let output = sandbox.workflow["jobs"]["plan"]["outputs"]["arm64_waits"].as_str();
        assert_eq!(output, Some("${{ steps.plan.outputs.arm64_waits }}"));
    }
}

#[test]
fn each_value_of_a_needed_job_exists() {
    let workflow = Sandbox::new().workflow;
    let mut found = 0;
    for (name, job) in workflow["jobs"].as_mapping().expect("jobs") {
        let name = name.as_str().expect("name of a job");
        let needs = needs(job);
        let text = yaml_serde::to_string(job).expect("job as YAML");
        for value in text.split("needs.").skip(1) {
            let end = value.find(|c: char| !(c.is_ascii_alphanumeric() || "_-.".contains(c)));
            let parts: Vec<&str> = value[..end.unwrap_or(value.len())].split('.').collect();
            assert!(
                needs.iter().any(|need| need == parts[0]),
                "{name}: {parts:?}"
            );
            if let [needed, "outputs", output] = parts[..] {
                let outputs = &workflow["jobs"][needed]["outputs"];
                assert!(outputs[output].is_string(), "{name}: {parts:?}");
                found += 1;
            } else {
                assert_eq!(parts[1..], ["result"], "{name}: {parts:?}");
            }
        }
    }
    assert!(found > 0);
}

#[test]
fn the_publication_takes_the_manifests_of_the_arm64_build_that_ran() {
    let workflow = Sandbox::new().workflow;
    let steps = workflow["jobs"]["publish"]["steps"].as_sequence();
    let step = steps
        .expect("steps")
        .iter()
        .find(|step| step["id"].as_str() == Some("publish"))
        .expect("the step that publishes");
    for (name, output) in [
        ("ARM64_MANIFEST_SHA256", "linux_aarch64_manifest_sha256"),
        ("ARM64_RECONCILED_SHA256", "reconciled_manifest_sha256"),
    ] {
        let value = step["env"][name].as_str().expect("env of the step");
        let value = value.trim_start_matches("${{").trim_end_matches("}}");
        for ran in ["build-arm64", "build-arm64-now"] {
            let digest = Expression::eval(value, &|token| {
                if token == format!("needs.{ran}.outputs.{output}") {
                    Term::Text(ran.to_string())
                } else {
                    Term::Null
                }
            });
            assert_eq!(digest, Term::Text(ran.to_string()), "{name}");
        }
    }
}
