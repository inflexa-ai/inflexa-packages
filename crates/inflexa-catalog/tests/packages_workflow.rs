//! Runs the shell of the jobs of `packages.yml` on stubs of the programs that it starts.
#![cfg(unix)]

use std::collections::BTreeMap;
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
            &["build-amd64", "build-arm64"],
        ),
    ] {
        let binaries = format!("build-inflexa-pkg-{arch}");
        let output = |job: &str, name: &str| format!("${{{{ needs.{job}.outputs.{name} }}}}");
        let build = format!("build-{arch}");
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
                output(&build, &format!("{digest}_manifest_sha256")),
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
