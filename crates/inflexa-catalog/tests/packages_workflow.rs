//! Runs the shell of the jobs of `packages.yml` and `images.yml` on stubs of the programs that it starts.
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
        Self::of("packages.yml")
    }

    fn of(workflow: &str) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/workflows")
            .join(workflow);
        let text = fs::read_to_string(path).expect("read the workflow");
        let sandbox = Self {
            root: TempDir::new().expect("tempdir"),
            workflow: yaml_serde::from_str(&text).expect("the workflow is YAML"),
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
        self.run_in(self.root.path(), job, name, env)
    }

    fn run_in(&self, dir: &Path, job: &str, name: &str, env: &[(&str, &str)]) -> StepRun {
        let mut steps = self.steps(job).iter();
        let step = steps
            .find(|step| step["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("{job} has no step `{name}`"));
        let outputs = self.temp("outputs");
        fs::write(&outputs, "").expect("empty outputs");
        let path = std::env::var("PATH").expect("PATH");
        let out = Command::new("bash")
            .args(["-e", "-c", step["run"].as_str().expect("run")])
            .current_dir(dir)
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
            let env = [
                ("PUBLISH_MODE", mode),
                ("HAS_NOARCH", has_noarch),
                ("NOARCH_MANIFEST_SHA256", "digest"),
            ];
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
        let mut expected = BTreeMap::from(expected);
        for (name, field) in [("PASSED_RECORD", "record"), ("PASSED_RUN", "run")] {
            let field = format!(
                "needs.passed-gates.outputs.{}_{field}",
                platform.replace('-', "_")
            );
            let value = format!("needs.passed-gates.result == 'success' && {field} || ''");
            expected.insert(name.to_string(), format!("${{{{ {value} }}}}"));
            // A failure of the job after its last command leaves the outputs.
            for (result, given) in [("success", "x"), ("failure", ""), ("cancelled", "")] {
                let lookup = |token: &str| {
                    let found = if token == field { "x" } else { result };
                    Term::Text(found.to_string())
                };
                let value = Expression::eval(&value, &lookup);
                assert_eq!(value, Term::Text(given.to_string()), "{name} {result}");
            }
        }
        assert_eq!(env, expected, "{arch}");
        let mut expected: Vec<&str> = vec!["plan"];
        expected.extend(needs);
        expected.push(&binaries);
        expected.push("passed-gates");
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
        let holds = Expression::eval(condition, &|token| self.lookup(token, &needs, results));
        if !holds.holds() || (implicit_success && !succeeded) {
            return "skipped".to_string();
        }
        let fixed = self.results.iter().find(|(job, _)| *job == name);
        fixed.map_or("success", |(_, result)| *result).to_string()
    }

    fn lookup(&self, token: &str, needs: &[String], results: &BTreeMap<String, String>) -> Term {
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
        assert_eq!(results["publish-dry-run"], "skipped");
        assert_eq!(results["publish"], "success", "arm64_waits {arm64_waits}");
        for job in ["smoke-live", "acceptance"] {
            assert_eq!(results[job], "success", "arm64_waits {arm64_waits}: {job}");
        }

        for job in [
            "plan",
            "build-inflexa-pkg-amd64",
            "build-inflexa-pkg-arm64",
            "sources",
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
                    for job in ["publish", "smoke-live", "acceptance"] {
                        assert_eq!(results[job], "skipped", "{case}: {job}");
                    }
                }
            }
        }

        for (failed, later) in [("publish", "smoke-live"), ("smoke-live", "acceptance")] {
            let results = Dispatch {
                arm64_waits,
                results: &[(failed, "failure")],
                ..PUBLISHES
            }
            .results(&workflow);
            assert_eq!(
                results[later], "skipped",
                "arm64_waits {arm64_waits}: {later}"
            );
        }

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
            for job in ["publish", "smoke-live", "acceptance"] {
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
        for job in [
            "catalog-gate-amd64",
            "catalog-gate-arm64",
            "publish-dry-run",
        ] {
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
        for job in [
            "build-arm64",
            "catalog-gate-amd64",
            "catalog-gate-arm64",
            "publish-dry-run",
        ] {
            assert_eq!(results[job], "skipped", "arm64_waits {arm64_waits}: {job}");
        }
    }
}

#[test]
fn a_failed_download_of_the_sources_stops_the_publication_and_no_build() {
    let workflow = Sandbox::new().workflow;
    for mode in ["dry-run", "production"] {
        for (arm64_waits, arm64) in [("false", "build-arm64-now"), ("true", "build-arm64")] {
            let results = Dispatch {
                mode,
                arm64_waits,
                results: &[("sources", "failure")],
                ..PUBLISHES
            }
            .results(&workflow);
            for (job, expected) in [
                ("build-amd64", "success"),
                (arm64, "success"),
                ("catalog-gate-amd64", "success"),
                ("catalog-gate-arm64", "success"),
                ("publish", "skipped"),
                ("publish-dry-run", "skipped"),
            ] {
                assert_eq!(
                    results[job], expected,
                    "{mode}, arm64_waits {arm64_waits}: {job}"
                );
            }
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
        let env_of_job = &sandbox.workflow["jobs"][job]["env"];
        let waits = job == "build-arm64";
        let expected = if waits {
            "${{ needs.build-amd64.outputs.has_noarch }}"
        } else {
            ""
        };
        assert_eq!(env_of_job["HAS_NOARCH"].as_str(), Some(expected), "{case}");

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
        let mut env = vec![("PUBLISH_MODE", "production"), ("HAS_NOARCH", has_noarch)];
        assert_eq!(!env_of_job["NOARCH_MANIFEST_SHA256"].is_null(), waits);
        if waits {
            env.push(("NOARCH_MANIFEST_SHA256", "digest"));
        }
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
            let name = name.as_str().expect("name of a job");
            let in_pull_request = ["test", "project-install"].contains(&name);
            let save_if = in_pull_request.then_some("${{ github.event_name != 'pull_request' }}");
            assert_eq!(step["with"]["save-if"].as_str(), save_if, "{name}");
            let build = steps
                .iter()
                .filter_map(|step| step["run"].as_str())
                .flat_map(str::lines)
                .find(|line| line.trim().starts_with("cargo build"))
                .expect("cargo build");
            // The architecture is a part of the key. The cache has only the dependencies, thus a level
            // of our own crates does not change it.
            let build = build
                .split_whitespace()
                .take_while(|arg| *arg != "--target" && !arg.starts_with("${level"));
            let mut build: Vec<&str> = build.filter(|arg| *arg != "-p").collect();
            // `inflexa-r-recipes` depends on the two other packages, thus the cache is the same with them.
            if build.contains(&"inflexa-r-recipes") {
                build.retain(|arg| !["inflexa-pkg", "inflexa-catalog"].contains(arg));
            }
            builds.entry(key).or_default().insert(build);
            jobs.push((name, key));
        }
    }
    for (key, builds) in builds {
        assert_eq!(builds.len(), 1, "{key}: {builds:?}");
    }
    let paths: Vec<String> =
        yaml_serde::from_value(sandbox.workflow["on"]["push"]["paths"].clone()).expect("paths");
    for file in ["Cargo.toml", "Cargo.lock"] {
        assert!(paths.iter().any(|path| path == file), "{file}");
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

/// The arguments of `cargo` in the install suite for an event.
fn build_of_the_suite(event: &str) -> String {
    let sandbox = Sandbox::new();
    let call = sandbox.temp("cargo-args");
    sandbox.script("path/docker", "#!/bin/sh\nexit 0\n");
    let cargo = format!("#!/bin/sh\necho \"$*\" >'{}'\n", call.display());
    sandbox.script("path/cargo", &cargo);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let step = "Build inflexa-pkg and inflexa-r-recipes, and pull the image";
    let env = [("GITHUB_EVENT_NAME", event)];
    let run = sandbox.run_in(&root, "project-install", step, &env);
    assert_eq!(run.code, Some(0), "{event}: {}", run.text);
    fs::read_to_string(call).expect("the call of cargo")
}

/// The step of the two images, and the arguments of each `docker`. `docker` and the tests of the
/// publication end with the given codes.
fn build_of_the_images(event: &str, docker: i32, tests: i32) -> (StepRun, Vec<String>) {
    let sandbox = Sandbox::of("images.yml");
    let calls = sandbox.temp("docker-args");
    let text = format!(
        "#!/bin/sh\necho \"$*\" >>'{}'\nexit {docker}\n",
        calls.display()
    );
    sandbox.script("path/docker", &text);
    let text = format!("#!/bin/sh\necho 'FAIL: a case'\nexit {tests}\n");
    sandbox.script("images/test-publish.sh", &text);
    let step = "Build the two images, with the tests of the publication beside them";
    let env = [("GITHUB_EVENT_NAME", event), ("ARCH", "amd64")];
    let run = sandbox.run("build", step, &env);
    let calls = fs::read_to_string(calls).expect("the calls of docker");
    (run, calls.lines().map(str::to_string).collect())
}

#[test]
fn a_failed_build_and_a_failed_test_of_the_publication_fail_the_step_of_the_images() {
    let (run, builds) = build_of_the_images("push", 5, 0);
    assert_eq!(run.code, Some(5), "{}", run.text);
    assert_eq!(builds.len(), 1, "{builds:?}");

    let (run, _) = build_of_the_images("push", 0, 7);
    assert_eq!(run.code, Some(1), "{}", run.text);
    for line in ["FAIL: a case\n", "FAIL: images/test-publish.sh\n"] {
        assert!(run.text.contains(line), "{}", run.text);
    }
}

/// Only the install suite and the images of a pull request have another level. No other event, no other
/// workflow, and no release profile has one.
#[test]
fn only_a_pull_request_has_another_level_than_the_release() {
    let level = ["inflexa-pkg", "inflexa-catalog", "inflexa-r-recipes"]
        .map(|of| format!(" --config profile.release.package.{of}.opt-level=1"));
    for (event, expected) in [
        ("pull_request", level.concat()),
        ("push", String::new()),
        ("workflow_dispatch", String::new()),
    ] {
        let build = "build --locked --release -p inflexa-pkg -p inflexa-r-recipes";
        let expected = format!("{build}{expected}\n");
        assert_eq!(build_of_the_suite(event), expected, "{event}");

        let (run, builds) = build_of_the_images(event, 0, 0);
        assert_eq!(run.code, Some(0), "{event}: {}", run.text);
        let level = match event {
            "pull_request" => "--build-arg CARGO_PROFILE_RELEASE_OPT_LEVEL=0 ",
            _ => "",
        };
        let images = ["provisioner", "runtime"];
        assert_eq!(builds.len(), images.len(), "{event}: {builds:?}");
        for (image, build) in images.iter().zip(&builds) {
            let start = format!(
                "build --file images/Dockerfile --target {image} --tag inflexa-{image}:ci-amd64 {level}--iidfile "
            );
            assert!(build.starts_with(&start), "{event}: {build}");
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let levels = |text: &str| {
        let text = text.to_lowercase().replace('_', "-");
        text.matches("opt-level").count()
    };
    let read = |path: &Path| fs::read_to_string(path).expect("read a file of the repository");
    for entry in fs::read_dir(root.join(".github/workflows")).expect("workflows") {
        let path = entry.expect("workflow").path();
        let expected = match path.file_name().and_then(|name| name.to_str()) {
            Some("packages.yml") => level.len(),
            Some("images.yml") => 1,
            _ => 0,
        };
        assert_eq!(levels(&read(&path)), expected, "{}", path.display());
    }
    let dockerfile = read(&root.join("images/Dockerfile"));
    assert_eq!(levels(&dockerfile), 1);
    let default = "ARG CARGO_PROFILE_RELEASE_OPT_LEVEL=3";
    assert!(dockerfile.lines().any(|line| line == default));
    let manifest = read(&root.join("Cargo.toml"));
    let profiles = manifest.split("\n[profile.").skip(1);
    for profile in profiles.filter(|profile| !profile.starts_with("dev")) {
        assert_eq!(levels(profile), 0, "{profile}");
    }
}

/// The cases that the install suite selects. The suite stops after them, at the stub of `docker`.
fn cases_of_the_suite(sandbox: &Sandbox, part: &str) -> Vec<String> {
    sandbox.script("path/docker", "#!/bin/sh\nexit 1\n");
    let path = std::env::var("PATH").expect("PATH");
    let out = Command::new("bash")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/project-install/test.sh"))
        .args([
            "--inflexa-pkg-bin",
            "/bin/sh",
            "--inflexa-r-recipes-bin",
            "/bin/sh",
        ])
        .args(["--part", part])
        .env(
            "PATH",
            format!("{}/path:{path}", sandbox.root.path().display()),
        )
        .output()
        .expect("run the install suite");
    let text = String::from_utf8_lossy(&out.stdout);
    let cases = text.lines().find_map(|line| line.strip_prefix("cases: "));
    let cases = cases.unwrap_or_else(|| panic!("{part}: {out:?}"));
    cases.split(' ').map(str::to_string).collect()
}

#[test]
fn the_parts_of_the_install_suite_have_each_case_one_time_on_each_architecture() {
    let sandbox = Sandbox::new();
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/project-install/test.sh");
    let text = fs::read_to_string(suite).expect("read the install suite");
    // The first ones need the base catalog (`--base`), and the others are the check of the suite.
    let not_listed = [
        "sf",
        "seedmatchr",
        "numpy",
        "scanpy",
        "drop",
        "passes",
        "fails_by_command",
        "fails_by_text",
    ];
    let mut expected: Vec<String> = text
        .lines()
        .filter_map(|line| line.strip_prefix("case_")?.split_once("() {"))
        .map(|(name, _)| name.to_string())
        .filter(|name| !not_listed.contains(&name.as_str()))
        .collect();
    expected.sort();
    let job = &sandbox.workflow["jobs"]["project-install"];
    let mut commands = sandbox.steps("project-install").iter();
    let command = commands.find_map(|step| {
        step["run"]
            .as_str()
            .filter(|run| run.contains("project-install/test.sh"))
    });
    let command = command.expect("the step of the suite");
    assert!(command.contains(" --part ${{ matrix.part }} "), "{command}");
    let include = job["strategy"]["matrix"]["include"].as_sequence();
    let mut of_arch: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for entry in include.expect("the matrix") {
        let (arch, part) = (entry["arch"].as_str(), entry["part"].as_str());
        of_arch
            .entry(arch.expect("arch"))
            .or_default()
            .extend(cases_of_the_suite(&sandbox, part.expect("part")));
    }
    assert_eq!(
        of_arch.keys().copied().collect::<Vec<_>>(),
        ["amd64", "arm64"]
    );
    for (arch, mut cases) in of_arch {
        cases.sort();
        assert_eq!(cases, expected, "{arch}");
    }
}

/// Run the step that plans, with a `dag-plan` that writes `plan` into `plan.json`.
fn run_plan(sandbox: &Sandbox, plan: &str, mode: &str, prefix: &str) -> StepRun {
    sandbox.script("path/cargo", "#!/bin/sh\nexit 0\n");
    let log = "#!/bin/sh\necho \"$*\" >> \"${RUNNER_TEMP}/commands\"\n";
    sandbox.script("python-recipes/cell2location/recipe.yaml", "");
    let recipes = format!("{log}mkdir \"${{RUNNER_TEMP}}/recipes\"\n");
    sandbox.script("target/release/inflexa-r-recipes", &recipes);
    let catalog = format!(
        r#"{log}[ "$1" = "dag-plan" ] || exit 0
ls "${{RUNNER_TEMP}}/recipes" > "${{RUNNER_TEMP}}/planned"
mkdir -p "${{RUNNER_TEMP}}/plan"
printf '%s' '{plan}' > "${{RUNNER_TEMP}}/plan/plan.json"
"#
    );
    sandbox.script("target/release/inflexa-catalog", &catalog);
    let env = [("PUBLISH_MODE", mode), ("TEST_PREFIX", prefix)];
    let step = "Validate dispatch parameters and plan absent DAG";
    sandbox.run("plan", step, &env)
}

#[test]
fn the_plan_tells_if_arm64_waits_and_counts_the_packages_of_the_lock() {
    for (plan, arm64_waits, planned_locked) in [
        (
            r#"{"counts": {"noarch": 0}, "planned_locked_archives": []}"#,
            "false",
            "0",
        ),
        (
            r#"{"counts": {"noarch": 1}, "planned_locked_archives": [{}, {}]}"#,
            "true",
            "2",
        ),
        // A `plan.json` without the number.
        (
            r#"{"counts": {}, "planned_locked_archives": []}"#,
            "true",
            "0",
        ),
    ] {
        let sandbox = Sandbox::new();
        let run = run_plan(&sandbox, plan, "dry-run", "");
        assert_eq!(run.code, Some(0), "{plan}: {}", run.text);
        for (name, value) in [
            ("arm64_waits", arm64_waits),
            ("planned_locked", planned_locked),
        ] {
            let line = format!("\n{name}={value}\n");
            assert!(run.outputs.contains(&line), "{plan}: {}", run.outputs);
            let output = sandbox.workflow["jobs"]["plan"]["outputs"][name].as_str();
            let expected = format!("${{{{ steps.plan.outputs.{name} }}}}");
            assert_eq!(output, Some(expected.as_str()));
        }
    }
}

#[test]
fn the_plan_step_gives_one_channel_and_one_lock_to_the_two_commands() {
    for (mode, prefix, channel) in [
        ("dry-run", "", "https://packages.inflexa.dev"),
        ("dry-run", "ci/x", "https://packages.inflexa.dev/ci/x"),
        ("test-prefix", "ci/x", "https://packages.inflexa.dev/ci/x"),
        ("production", "", "https://packages.inflexa.dev"),
    ] {
        let sandbox = Sandbox::new();
        let plan = r#"{"counts": {"noarch": 0}, "planned_locked_archives": []}"#;
        let run = run_plan(&sandbox, plan, mode, prefix);
        assert_eq!(run.code, Some(0), "{mode} {prefix}: {}", run.text);
        let commands = fs::read_to_string(sandbox.temp("commands")).expect("commands");
        let temp = sandbox.temp("").display().to_string();
        let generate = format!(
            "generate --sources r-sources.toml --lock r-lock.json --channel {channel} --corrections corrections.toml --out {temp}/recipes"
        );
        let dag_plan = format!(
            "dag-plan --recipes-dir {temp}/recipes --channel {channel} --lock pixi.lock --r-lock r-lock.json --out-dir {temp}/plan"
        );
        let commands: Vec<&str> = commands.lines().collect();
        let at = |command: &str| {
            let found = commands.iter().position(|line| *line == command);
            found.unwrap_or_else(|| panic!("{mode} {prefix}: {command}\n{commands:#?}"))
        };
        for check in ["check-corrections", "check-takedowns"] {
            assert!(at(check) < at(&generate), "{mode} {prefix}: {commands:#?}");
        }
        let licenses = format!("check-licenses --recipes-dir {temp}/recipes");
        let order = [at(&generate), at(&licenses), at(&dag_plan)];
        assert!(order.is_sorted(), "{mode} {prefix}: {commands:#?}");
        let planned = fs::read_to_string(sandbox.temp("planned")).expect("planned");
        assert!(
            planned.lines().any(|name| name == "cell2location"),
            "{planned}"
        );
    }
}

#[test]
fn a_plan_without_the_list_of_the_locked_packages_stops_the_run() {
    let message = "plan.json has no planned_locked_archives";
    for (plan, code, text) in [
        (r#"{"counts": {"noarch": 0}}"#, 5, message),
        (r#"{"planned_locked_archives": null}"#, 5, message),
        ("", 4, ""),
    ] {
        let run = run_plan(&Sandbox::new(), plan, "dry-run", "");
        assert_eq!(run.code, Some(code), "{plan}: {}", run.text);
        assert!(run.text.contains(text), "{plan}: {}", run.text);
        assert_eq!(run.outputs, "", "{plan}");
    }
}

/// A `gh` that answers from the files of `temp/api`. A run or a list without a file is an error of the API.
const GH_STUB: &str = r#"#!/bin/sh
echo "$2" >> "${RUNNER_TEMP}/api-calls"
case "$2" in
  *artifacts\?name=*)
    name="${2#*name=}"
    sed "s/@NAME@/${name%%&*}/g" "${RUNNER_TEMP}/api/artifacts"
    ;;
  */actions/runs/*) cat "${RUNNER_TEMP}/api/run-${2##*/}" ;;
  *) exit 1 ;;
esac
"#;

const X64_BINARIES: &str = "1111111111111111111111111111111111111111111111111111111111111111 2222222222222222222222222222222222222222222222222222222222222222";
const ARM64_BINARIES: &str = "3333333333333333333333333333333333333333333333333333333333333333 4444444444444444444444444444444444444444444444444444444444444444";

const FIND_RECORDS: &str = "Make the key of the inputs and look for its record";

/// A checkout with one file of each kind, and a GitHub API without records.
struct Records<'a> {
    sandbox: Sandbox,
    planned_locked: &'a str,
    binaries: [&'a str; 2],
}

impl Records<'_> {
    fn new() -> Self {
        let records = Self {
            sandbox: Sandbox::new(),
            planned_locked: "0",
            binaries: [X64_BINARIES, ARM64_BINARIES],
        };
        records.sandbox.script("path/gh", GH_STUB);
        // The digest in the key must be a real one.
        let sha256sum = "#!/bin/sh\nexec openssl dgst -sha256 -r\n";
        records.sandbox.script("path/sha256sum", sha256sum);
        fs::create_dir_all(records.sandbox.temp("api")).expect("api");
        records.api("artifacts", r#"{"artifacts": []}"#);
        records.git(&["init", "--quiet", "--initial-branch=main"]);
        for file in [
            "pixi.lock",
            "check-exceptions.toml",
            "scripts/dag-ci/gate.sh",
            "scripts/dag-ci/common.sh",
            "images/Dockerfile",
            ".github/workflows/packages.yml",
            "r-sources.toml",
            "r-lock.json",
            "crates/inflexa-pkg/src/main.rs",
            "openspec/specs/a/spec.md",
            "README.md",
        ] {
            records.write(file, "first");
        }
        records.commit();
        records
    }

    fn api(&self, name: &str, text: &str) {
        fs::write(self.sandbox.temp("api").join(name), text).expect("write api answer");
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.sandbox.root.path().join("repo").join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, text).expect("write file");
    }

    fn git(&self, args: &[&str]) -> String {
        let repo = self.sandbox.root.path().join("repo");
        fs::create_dir_all(&repo).expect("repo");
        let out = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(repo)
            .output()
            .expect("run git");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {error}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(&self) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "--message=a"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn outputs(&self) -> BTreeMap<String, String> {
        let run = self.run();
        assert_eq!(run.code, Some(0), "{}", run.text);
        run.outputs
            .lines()
            .map(|line| line.split_once('=').expect("an output"))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn run(&self) -> StepRun {
        let env = [
            ("GITHUB_REPOSITORY", "owner/repo"),
            ("PLANNED_LOCKED", self.planned_locked),
            ("LINUX_64_BINARIES", self.binaries[0]),
            ("LINUX_AARCH64_BINARIES", self.binaries[1]),
        ];
        let repo = self.sandbox.root.path().join("repo");
        let sandbox = &self.sandbox;
        sandbox.run_in(&repo, "passed-gates", FIND_RECORDS, &env)
    }
}

fn answer(id: u32, event: &str, path: &str, head_sha: &str) -> String {
    format!(
        r#"{{"event": "{event}", "path": "{path}", "head_branch": "main", "head_sha": "{head_sha}", "html_url": "https://example.com/{id}"}}"#
    )
}

const WORKFLOW: &str = ".github/workflows/packages.yml";

#[test]
fn a_changed_input_of_the_catalog_gate_changes_its_key() {
    let changed_binaries = [
        X64_BINARIES.replace('1', "a"),
        X64_BINARIES.replace('2', "a"),
    ];
    let mut records = Records::new();
    let first = records.outputs();
    for platform in ["linux_64", "linux_aarch64"] {
        let name = platform.replace("linux_", "linux-");
        let record = &first[&format!("{platform}_record")];
        let key = record.strip_prefix(&format!("catalog-gate-passed-{name}-"));
        let key = key.unwrap_or_else(|| panic!("name of the record: {record}"));
        assert!(
            key.len() == 64 && key.chars().all(|c| c.is_ascii_hexdigit()),
            "{record}"
        );
        assert_eq!(first[&format!("{platform}_run")], "");
    }

    for file in [
        "r-sources.toml",
        "r-lock.json",
        "openspec/specs/a/spec.md",
        "README.md",
    ] {
        records.write(file, "second");
        records.commit();
        assert_eq!(records.outputs(), first, "{file}");
    }

    let mut seen = BTreeSet::from([first["linux_64_record"].clone()]);
    for file in [
        "pixi.lock",
        "check-exceptions.toml",
        "scripts/dag-ci/gate.sh",
        "scripts/dag-ci/common.sh",
        "images/Dockerfile",
        ".github/workflows/packages.yml",
        "crates/inflexa-pkg/src/main.rs",
        "a/new/file",
    ] {
        records.write(file, "second");
        records.commit();
        let record = records.outputs()["linux_64_record"].clone();
        assert!(seen.insert(record), "{file}");
    }

    let before = records.outputs();
    for binaries in &changed_binaries {
        records.binaries[0] = binaries;
        let after = records.outputs();
        assert!(seen.insert(after["linux_64_record"].clone()), "{binaries}");
        let arm64 = "linux_aarch64_record";
        assert_eq!(after[arm64], before[arm64], "{binaries}");
    }
}

#[test]
fn only_a_dispatch_of_this_workflow_in_the_history_of_the_commit_counts_as_a_pass() {
    let records = Records::new();
    let earlier = records.git(&["rev-parse", "HEAD"]);
    records.git(&["switch", "--quiet", "--create", "other"]);
    let other = records.commit();
    records.git(&["switch", "--quiet", "main"]);
    records.write("r-lock.json", "second");
    let head = records.commit();
    let absent = "0123456789012345678901234567890123456789";

    let runs = |expected: &str, case: &str| {
        let outputs = records.outputs();
        assert_eq!(outputs["linux_64_run"], expected, "{case}");
        assert_eq!(outputs["linux_aarch64_run"], expected, "{case}");
        assert_ne!(outputs["linux_64_record"], "", "{case}");
    };
    let row = |name: &str, expired: bool, id: u32| {
        format!(r#"{{"name": "{name}", "expired": {expired}, "workflow_run": {{"id": {id}}}}}"#)
    };
    let list = |rows: &[String]| {
        let rows = rows.join(",");
        records.api("artifacts", &format!(r#"{{"artifacts": [{rows}]}}"#));
    };
    list(&[row("@NAME@", false, 7)]);
    for (case, event, path, sha, counts) in [
        (
            "an earlier commit",
            "workflow_dispatch",
            WORKFLOW,
            earlier.as_str(),
            true,
        ),
        (
            "the same commit",
            "workflow_dispatch",
            WORKFLOW,
            &head,
            true,
        ),
        // A dispatch of a tag with the name `main` also has `main` as its branch.
        (
            "a commit outside the history",
            "workflow_dispatch",
            WORKFLOW,
            &other,
            false,
        ),
        (
            "a commit that does not exist here",
            "workflow_dispatch",
            WORKFLOW,
            absent,
            false,
        ),
        ("a pull request", "pull_request", WORKFLOW, &head, false),
        ("a push", "push", WORKFLOW, &head, false),
        (
            "a different workflow",
            "workflow_dispatch",
            ".github/workflows/ci.yml",
            &head,
            false,
        ),
    ] {
        records.api("run-7", &answer(7, event, path, sha));
        runs(if counts { "https://example.com/7" } else { "" }, case);
    }

    records.api("run-7", &answer(7, "workflow_dispatch", WORKFLOW, &head));
    list(&[row("@NAME@", true, 7)]);
    runs("", "an expired record");
    list(&[row("catalog-gate-passed-linux-64-0", false, 7)]);
    runs("", "a record with a different key");

    // A record that does not count does not hide one that counts.
    records.api("run-7", &answer(7, "pull_request", WORKFLOW, &head));
    records.api("run-8", &answer(8, "workflow_dispatch", WORKFLOW, &head));
    list(&[row("@NAME@", false, 7), row("@NAME@", false, 8)]);
    runs("https://example.com/8", "a second record");

    fs::remove_file(records.sandbox.temp("api/run-8")).expect("remove run");
    runs("", "the API refuses the run");
    fs::remove_file(records.sandbox.temp("api/artifacts")).expect("remove artifacts");
    runs("", "the API refuses the list");
}

/// A commit and its revert can come to `main` together. The first one is then in the history of each later
/// commit, and its workflow can write a record with any name.
#[test]
fn a_run_with_other_input_files_does_not_count_as_a_pass() {
    let records = Records::new();
    let record =
        r#"{"artifacts": [{"name": "@NAME@", "expired": false, "workflow_run": {"id": 7}}]}"#;
    records.api("artifacts", record);
    for file in [
        WORKFLOW,
        "scripts/dag-ci/gate.sh",
        "crates/inflexa-pkg/src/main.rs",
    ] {
        records.write(file, "forged");
        let forged = records.commit();
        records.write(file, "first");
        records.commit();
        records.api("run-7", &answer(7, "workflow_dispatch", WORKFLOW, &forged));
        let outputs = records.outputs();
        assert_eq!(outputs["linux_64_run"], "", "{file}");
        assert_eq!(outputs["linux_aarch64_run"], "", "{file}");
    }
}

#[test]
fn a_key_that_fails_leaves_no_output() {
    let mut records = Records::new();
    let one_digest = &ARM64_BINARIES[..64];
    for binaries in ["", " ", "a b", one_digest] {
        records.binaries = [X64_BINARIES, binaries];
        let run = records.run();
        assert_eq!(run.code, Some(1), "{binaries:?}: {}", run.text);
        assert!(run.text.contains("digest"), "{binaries:?}: {}", run.text);
        assert_eq!(run.outputs, "", "{binaries:?}");
    }

    // The key of the second platform fails.
    records.binaries = [X64_BINARIES, ARM64_BINARIES];
    let sha256sum = r#"#!/bin/sh
[ -e "${RUNNER_TEMP}/second" ] && exit 3
touch "${RUNNER_TEMP}/second"
exec openssl dgst -sha256 -r
"#;
    records.sandbox.script("path/sha256sum", sha256sum);
    let run = records.run();
    assert_eq!(run.code, Some(3), "{}", run.text);
    assert_eq!(run.outputs, "");
}

/// GitHub gives an empty string for a name that does not exist, thus a wrong name shows no error.
#[test]
fn passed_gates_connects_each_platform_to_its_own_values() {
    let sandbox = Sandbox::new();
    let job = &sandbox.workflow["jobs"]["passed-gates"];
    let step = sandbox
        .steps("passed-gates")
        .iter()
        .find(|step| step["name"].as_str() == Some(FIND_RECORDS))
        .expect("the step of the search");
    assert_eq!(step["id"].as_str(), Some("records"));
    // Without the history, no earlier commit is an ancestor, and each gate runs in full.
    let checkout = &sandbox.steps("passed-gates")[0];
    assert_eq!(checkout["with"]["fetch-depth"].as_u64(), Some(0));
    let env: BTreeMap<String, String> = yaml_serde::from_value(step["env"].clone()).expect("env");
    let binaries = |job: &str| {
        format!(
            "${{{{ needs.{job}.outputs.sha256 }}}} ${{{{ needs.{job}.outputs.catalog_sha256 }}}}"
        )
    };
    let expected = [
        ("GH_TOKEN", "${{ github.token }}".to_string()),
        (
            "PLANNED_LOCKED",
            "${{ needs.plan.outputs.planned_locked }}".to_string(),
        ),
        ("LINUX_64_BINARIES", binaries("build-inflexa-pkg-amd64")),
        (
            "LINUX_AARCH64_BINARIES",
            binaries("build-inflexa-pkg-arm64"),
        ),
    ];
    let expected = expected.map(|(name, value)| (name.to_string(), value));
    assert_eq!(env, BTreeMap::from(expected));

    let outputs: BTreeMap<String, String> =
        yaml_serde::from_value(job["outputs"].clone()).expect("outputs");
    let names: BTreeSet<String> = Records::new().outputs().into_keys().collect();
    assert_eq!(names, outputs.keys().cloned().collect());
    for (name, value) in outputs {
        assert_eq!(value, format!("${{{{ steps.records.outputs.{name} }}}}"));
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
fn the_build_step_writes_each_output_of_its_job() {
    let sandbox = Sandbox::new();
    let jobs = &sandbox.workflow["jobs"];
    assert_eq!(
        jobs["build-arm64"]["outputs"],
        jobs["build-arm64-now"]["outputs"]
    );
    for job in ["build-amd64", "build-arm64"] {
        let step = sandbox
            .steps(job)
            .iter()
            .find(|step| step["id"].as_str() == Some("build"))
            .expect("the build step");
        let script = step["run"].as_str().expect("run");
        for (name, value) in jobs[job]["outputs"].as_mapping().expect("outputs") {
            let name = name.as_str().expect("name of an output");
            let expected = format!("${{{{ steps.build.outputs.{name} }}}}");
            assert_eq!(value.as_str(), Some(expected.as_str()), "{job}");
            assert!(script.contains(&format!("\"{name}=")), "{job}: {name}");
        }
    }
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

#[test]
fn a_lock_with_a_package_of_the_run_has_no_record() {
    for planned_locked in ["1", ""] {
        let mut records = Records::new();
        records.planned_locked = planned_locked;
        assert_eq!(records.outputs(), BTreeMap::new(), "{planned_locked:?}");
        let calls = records.sandbox.temp("api-calls");
        assert!(!calls.exists(), "{planned_locked:?}");
    }
}

#[test]
fn a_catalog_gate_omits_its_checks_only_for_a_run_that_passed() {
    const GATE: &str = "Run offline real-catalog gate (materialize, <=10% share, check-links, elf-audit, ldd, load-check)";
    const RECORD: &str = "Record the pass";
    const NAME_RUN: &str = "Name the run that passed with the same inputs";
    let sandbox = Sandbox::new();
    for job in ["catalog-gate-amd64", "catalog-gate-arm64"] {
        // `passed-gates` failed, no earlier pass, an earlier pass.
        for (record, passed_run) in [("", ""), ("a", ""), ("a", "https://example.com/7")] {
            for gate_passed in [true, false] {
                let case = format!("{job}, {record:?}, {passed_run:?}, gate {gate_passed}");
                let lookup = |token: &str| match token {
                    "always()" => Term::Bool(true),
                    "env.PASSED_RUN" => Term::Text(passed_run.to_string()),
                    "env.PASSED_RECORD" => Term::Text(record.to_string()),
                    _ => panic!("unknown name: {token}"),
                };
                let mut failed = false;
                let mut ran = Vec::new();
                for step in sandbox.steps(job) {
                    let condition = step["if"].as_str().unwrap_or("always()");
                    let implicit_success = !step["if"].is_null() && !condition.contains("always()");
                    let after_failure = failed && (implicit_success || step["if"].is_null());
                    if after_failure || !Expression::eval(condition, &lookup).holds() {
                        continue;
                    }
                    let name = step["name"].as_str().or(step["uses"].as_str());
                    let name = name.expect("name of a step");
                    failed |= name == GATE && !gate_passed;
                    ran.push(name);
                }
                if passed_run.is_empty() {
                    assert!(ran.contains(&GATE), "{case}: {ran:?}");
                    let records = gate_passed && !record.is_empty();
                    assert_eq!(ran.contains(&RECORD), records, "{case}: {ran:?}");
                } else {
                    assert_eq!(ran, [NAME_RUN], "{case}");
                }
            }
        }
        // GitHub sees a failed step with `continue-on-error` as a success, and then the record follows.
        assert!(sandbox.workflow["jobs"][job]["continue-on-error"].is_null());
        for step in sandbox.steps(job) {
            let continues = !step["continue-on-error"].is_null();
            assert_eq!(continues, step["name"].as_str() == Some(RECORD), "{job}");
        }
        let last = sandbox.steps(job).last().expect("last step");
        assert_eq!(last["name"].as_str(), Some(RECORD), "{job}");
        assert_eq!(last["with"]["retention-days"].as_u64(), Some(30), "{job}");
        let name = last["with"]["name"].as_str();
        assert_eq!(name, Some("${{ env.PASSED_RECORD }}"), "{job}");

        let run = "https://example.com/7";
        let env = [("PLATFORM", "linux-64"), ("PASSED_RUN", run)];
        assert_eq!(sandbox.run(job, NAME_RUN, &env).code, Some(0), "{job}");
        let summary = fs::read_to_string(sandbox.temp("summary")).expect("summary");
        assert!(summary.contains(run), "{job}: {summary}");
    }
}

#[test]
fn the_catalog_gates_run_when_the_search_for_records_fails() {
    let workflow = Sandbox::new().workflow;
    for result in ["failure", "cancelled", "skipped"] {
        let results = Dispatch {
            results: &[("passed-gates", result)],
            ..PUBLISHES
        }
        .results(&workflow);
        for job in ["catalog-gate-amd64", "catalog-gate-arm64", "publish"] {
            assert_eq!(results[job], "success", "passed-gates {result}: {job}");
        }
    }
}

#[test]
fn only_the_search_for_records_can_read_the_runs() {
    let workflow = Sandbox::new().workflow;
    for (name, job) in workflow["jobs"].as_mapping().expect("jobs") {
        let permissions: Option<BTreeMap<String, String>> =
            yaml_serde::from_value(job["permissions"].clone()).expect("permissions");
        let expected = (name.as_str() == Some("passed-gates")).then(|| {
            BTreeMap::from([("contents", "read"), ("actions", "read")])
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect()
        });
        assert_eq!(permissions, expected, "{name:?}");
    }
}

/// Scenario: A dry run of the publication writes nothing.
#[test]
fn a_dry_run_runs_the_script_of_the_publication_without_a_secret() {
    let sandbox = Sandbox::new();
    let dry_run = &sandbox.workflow["jobs"]["publish-dry-run"];
    assert!(dry_run["environment"].is_null());
    let text = yaml_serde::to_string(dry_run).expect("text of the job");
    assert!(!text.contains("secrets."), "{text}");

    let publish_step = "Verify manifests & publish write-once archives to R2";
    let dry_run_step = "Verify manifests & print each object of the publication";
    let script = |job: &str, name: &str| {
        let mut steps = sandbox.steps(job).iter();
        let step = steps.find(|step| step["name"].as_str() == Some(name));
        step.unwrap_or_else(|| panic!("{job} has no step `{name}`"))["run"].clone()
    };
    assert_eq!(
        script("publish", publish_step),
        script("publish-dry-run", dry_run_step)
    );

    sandbox.script(
        "scripts/dag-ci/publish.sh",
        r#"#!/usr/bin/env bash
echo " $* " > "${RUNNER_TEMP}/publish-args"
while [[ $# -gt 0 ]]; do
  if [[ "$1" == "--effective-manifest-out" ]]; then echo a > "$2"; fi
  # The artifact of a run without packages has no folder `sources`, because an upload drops an empty one.
  if [[ "$1" == "--sources-dir" && ! -d "$2" ]]; then exit 1; fi
  shift
done
"#,
    );
    for (prefix, expected) in [("", None), ("ci/x", Some(" --prefix ci/x "))] {
        let env = [
            ("PUBLISH_MODE", "dry-run"),
            ("TEST_PREFIX", prefix),
            ("NOARCH_MANIFEST_SHA256", "digest"),
            ("X64_MANIFEST_SHA256", "digest"),
            ("ARM64_MANIFEST_SHA256", "digest"),
            ("AMD64_RECONCILED_SHA256", "digest"),
            ("ARM64_RECONCILED_SHA256", "digest"),
            ("SOURCES_MANIFEST_SHA256", "sources-digest"),
        ];
        let run = sandbox.run("publish-dry-run", dry_run_step, &env);
        assert_eq!(run.code, Some(0), "{}", run.text);
        let args = fs::read_to_string(sandbox.temp("publish-args")).expect("publish arguments");
        let sources = format!("{}/stage/sources-art", sandbox.temp("").display());
        for arg in [
            " --publish-mode dry-run ".to_string(),
            format!(" --sources-dir {sources}/sources "),
            format!(" --sources-manifest sources-digest:{sources}/manifest-sources.sha256 "),
        ] {
            assert!(args.contains(&arg), "{arg}: {args}");
        }
        assert_eq!(args.contains(" --prefix "), expected.is_some(), "{args}");
        assert!(expected.is_none_or(|arg| args.contains(arg)), "{args}");
    }
}
