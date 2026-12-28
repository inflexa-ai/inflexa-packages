//! Runs `scripts/dag-ci/promote.sh` on a channel in a folder, and reads `promote.yml`.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use inflexa_catalog::dag_common::sha256_bytes;
use serde_json::json;
use tempfile::TempDir;
use yaml_serde::Value;

/// The first one is a correction of the second one.
const PACKAGES: [&str; 5] = [
    "linux-64/r-b-1.0-h1_1.conda",
    "linux-64/r-b-1.0-h1_0.conda",
    "linux-64/r-b-1.0.1-h1_0.conda",
    "linux-aarch64/r-b-1.0-h2_0.conda",
    "noarch/r-a.b-2.0_1-r46h3_0.conda",
];
const SOURCES: [&str; 3] = ["r-a.b-2.0_1", "r-b-1.0", "r-b-1.0.1"];

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    sha256_bytes(bytes.as_ref())
}

/// The bytes of a package, and the ones of its source.
fn package(archive: &str) -> String {
    format!("package {archive}")
}

fn source(name: &str) -> String {
    format!("source of {name}")
}

struct Channel {
    root: TempDir,
}

impl Channel {
    /// `tested` has all packages, and `empty` has none.
    fn new() -> Self {
        let channel = Self {
            root: TempDir::new().expect("tempdir"),
        };
        channel.publish("tested", &PACKAGES, package);
        channel.publish("empty", &[], package);
        channel
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.root.path().join(rel)
    }

    fn publish(&self, prefix: &str, archives: &[&str], bytes: fn(&str) -> String) {
        for subdir in ["noarch", "linux-64", "linux-aarch64"] {
            let dir = self.path(prefix).join(subdir);
            fs::create_dir_all(&dir).expect("subdir");
            let mut records = serde_json::Map::new();
            for archive in archives {
                let Some(file) = archive.strip_prefix(&format!("{subdir}/")) else {
                    continue;
                };
                let stem = file.strip_suffix(".conda").expect("stem");
                let (package, build) = stem.rsplit_once('-').expect("build");
                let (name, version) = package.rsplit_once('-').expect("version");
                fs::write(dir.join(file), bytes(archive)).expect("package");
                fs::write(dir.join(format!("{stem}.source.tar.gz")), source(package))
                    .expect("source");
                let record = json!({"name": name, "version": version, "build": build, "build_number": 0,
                    "subdir": subdir, "depends": [], "sha256": sha256(bytes(archive))});
                records.insert(file.to_string(), record);
            }
            let index =
                json!({"info": {"subdir": subdir}, "packages": {}, "packages.conda": records});
            fs::write(dir.join("repodata.json"), index.to_string()).expect("index");
        }
    }

    /// The sha256 of the two manifests of `tested`.
    fn digests() -> [String; 2] {
        let digest = |mut files: Vec<(String, String)>| {
            files.sort();
            let lines = files
                .iter()
                .map(|(path, bytes)| format!("{}  {path}\n", sha256(bytes)));
            sha256(lines.collect::<String>())
        };
        let source = |s: &str| (format!("{s}.source.tar.gz"), source(s));
        [
            digest(PACKAGES.map(|p| (p.to_string(), package(p))).to_vec()),
            digest(SOURCES.map(source).to_vec()),
        ]
    }

    fn promote(&self, args: &[&str]) -> Output {
        let [packages, sources] = Self::digests();
        let out = self.path("out");
        if out.exists() {
            fs::remove_dir_all(&out).expect("old output");
        }
        // An absent file fails at once.
        let curl = self.path("bin/curl");
        fs::create_dir_all(self.path("bin")).expect("bin");
        fs::write(
            &curl,
            "#!/bin/sh\nPATH=\"${PATH#*:}\" exec curl \"$@\" --retry 0\n",
        )
        .expect("curl");
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).expect("chmod");
        let path = std::env::var("PATH").expect("PATH");
        // The last value of a flag wins.
        Command::new("bash")
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .arg(repo().join("scripts/dag-ci/promote.sh"))
            .args(["--from-prefix", "tested", "--prefix", "empty"])
            .args(["--manifest-sha256", &packages])
            .args(["--sources-manifest-sha256", &sources])
            .arg("--channel-root")
            .arg(format!(
                "file://{}",
                fs::canonicalize(self.root.path()).expect("root").display()
            ))
            .arg("--out")
            .arg(out)
            .args(["--inflexa-catalog", env!("CARGO_BIN_EXE_inflexa-catalog")])
            .args(args)
            .output()
            .expect("run promote.sh")
    }

    /// The refusal has each text of `expected`.
    fn refuses(&self, args: &[&str], expected: &[&str]) -> String {
        let output = self.promote(args);
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!output.status.success(), "{args:?}: {output:?}");
        for text in expected {
            assert!(error.contains(text), "{args:?} without {text:?}: {error}");
        }
        error
    }

    fn files(&self, rel: &str) -> BTreeMap<String, String> {
        let dir = self.path(rel);
        let mut files = BTreeMap::new();
        for entry in walkdir::WalkDir::new(&dir) {
            let entry = entry.expect("entry");
            if entry.file_type().is_file() {
                let path = entry.path().strip_prefix(&dir).expect("below the folder");
                let bytes = fs::read_to_string(entry.path()).expect("file");
                files.insert(path.display().to_string(), bytes);
            }
        }
        files
    }
}

/// Scenario: The tested files go out.
#[test]
fn the_output_has_the_files_of_the_test_prefix() {
    let channel = Channel::new();
    let output = channel.promote(&[]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        channel.files("out/packages"),
        PACKAGES.map(|p| (p.to_string(), package(p))).into()
    );
    assert_eq!(
        channel.files("out/sources"),
        SOURCES
            .map(|s| (format!("{s}.source.tar.gz"), source(s)))
            .into()
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    for archive in PACKAGES {
        assert!(
            printed.contains(&format!("\nempty/{archive}\n")),
            "{printed}"
        );
    }
}

/// Scenario: The test prefix has other packages than the digest.
#[test]
fn a_wrong_digest_of_the_packages_stops_before_the_first_package() {
    let channel = Channel::new();
    let other = "0".repeat(64);
    channel.refuses(
        &["--manifest-sha256", &other],
        &[
            "error: the packages of file://",
            "/tested are not the expected ones",
            &format!("the sha256 {}, not {other}", Channel::digests()[0]),
        ],
    );
    assert_eq!(channel.files("out/packages"), BTreeMap::new());
    channel.refuses(&["--manifest-sha256", ""], &["the packages of"]);
}

/// Scenario: The index has an entry that is no package.
#[test]
fn an_index_with_an_entry_that_is_no_package_is_refused() {
    let sha = "0".repeat(64);
    for (group, file, sha) in [
        ("packages.conda", "../../../evil-1.0-0.conda", sha.as_str()),
        ("packages", "r-old-1.0-0.tar.bz2", &sha),
        ("packages.conda", "a\"\noutput = \"evil-1.0-0.conda", &sha),
        ("packages.conda", "r-a-1.0-0.conda", "null"),
    ] {
        let channel = Channel::new();
        let mut index = json!({"packages": {}, "packages.conda": {}});
        index[group][file] = json!({"sha256": sha});
        let path = channel.path("tested/linux-64/repodata.json");
        fs::write(path, index.to_string()).expect("index");
        channel.refuses(&[], &["/tested has these entries, which are no packages"]);
        assert_eq!(
            channel.files("out"),
            [("manifest.sha256".into(), String::new())].into()
        );
    }
    let channel = Channel::new();
    fs::remove_file(channel.path("tested/noarch/repodata.json")).expect("remove");
    let error = channel.refuses(&[], &["curl: (37)"]);
    assert!(!error.contains("are not the expected ones"), "{error}");
}

/// Scenario: A source has other bytes.
#[test]
fn a_source_with_other_bytes_is_refused() {
    let channel = Channel::new();
    let changed = channel.path("tested/noarch/r-a.b-2.0_1-r46h3_0.source.tar.gz");
    fs::write(changed, "other bytes").expect("source");
    channel.refuses(
        &[],
        &[
            "error: the sources of file://",
            "/tested are not the expected ones",
            &format!(", not {}", Channel::digests()[1]),
        ],
    );
    let found = fs::read(channel.path("out/manifest-sources.sha256")).expect("manifest");
    channel.refuses(&[], &[&format!("the sha256 {}, not", sha256(found))]);
}

/// Scenario: The two platforms have different sources for one version.
#[test]
fn two_different_sources_of_one_version_are_refused() {
    let channel = Channel::new();
    let other = "linux-aarch64/r-b-1.0-h2_0.source.tar.gz";
    fs::write(channel.path("tested").join(other), "other bytes").expect("source");
    channel.refuses(
        &[],
        &["has two different sources for one name and version", other],
    );
}

/// Scenario: A package is absent or has other bytes than the index.
#[test]
fn a_package_that_is_not_the_one_of_the_index_is_refused() {
    let channel = Channel::new();
    fs::write(channel.path("tested").join(PACKAGES[0]), "other bytes").expect("package");
    channel.refuses(
        &[],
        &[&format!("archive sha256 mismatch for {}", PACKAGES[0])],
    );

    for absent in [PACKAGES[0], "linux-64/r-b-1.0.1-h1_0.source.tar.gz"] {
        let channel = Channel::new();
        fs::remove_file(channel.path("tested").join(absent)).expect("remove");
        channel.refuses(&[], &["error: the download of file://", absent]);
    }
}

/// Scenario: The target has other bytes.
#[test]
fn a_target_with_other_bytes_is_refused() {
    let channel = Channel::new();
    // The empty prefix is production.
    for prefix in ["", "other"] {
        channel.publish(prefix, &PACKAGES[1..3], |archive| {
            format!("a new build of {archive}")
        });
        let root = fs::canonicalize(channel.path(prefix)).expect("root");
        channel.refuses(
            &["--prefix", prefix],
            &[
                &format!(
                    "file://{} has these packages with other bytes:\n",
                    root.display()
                ),
                &format!("  {}\n", PACKAGES[1]),
                &format!("  {}\n", PACKAGES[2]),
            ],
        );
    }
}

/// Scenarios: The next release, and a correction of a package that the target has.
#[test]
fn a_target_with_a_part_of_the_packages_gets_the_absent_ones() {
    let channel = Channel::new();
    for (prefix, root) in [("", ""), ("part", "part/")] {
        channel.publish(prefix, &PACKAGES[1..], package);
        let output = channel.promote(&["--prefix", prefix]);
        assert!(output.status.success(), "{output:?}");
        let printed = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = printed.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.contains("dry run"))
            .expect("dry run");
        assert_eq!(
            lines[start + 1..lines.len() - 1],
            [
                format!("{root}linux-64/r-b-1.0-h1_1.source.tar.gz"),
                format!("{root}README.txt"),
                format!("{root}linux-64/r-b-1.0-h1_1.conda"),
            ]
        );
    }
}

/// The production channel and a folder outside the channel are no test prefix.
#[test]
fn the_origin_and_the_target_are_valid_prefixes() {
    let channel = Channel::new();
    for flag in ["--from-prefix", "--prefix"] {
        for prefix in ["../tested", "noarch"] {
            channel.refuses(&[flag, prefix], &["prefix"]);
            assert!(!channel.path("out").exists(), "{flag} {prefix}");
        }
    }
    channel.refuses(&["--from-prefix", ""], &["test_prefix must not be empty"]);
}

/// Only the step that runs `publish.sh r2` has the credentials, and the suite examines the target.
#[test]
fn the_workflow_gives_the_credentials_to_the_publication_only() {
    let text = fs::read_to_string(repo().join(".github/workflows/promote.yml")).expect("workflow");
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
    for input in keys(inputs) {
        assert_eq!(inputs[&*input]["required"].as_bool(), Some(true), "{input}");
        assert!(inputs[&*input]["default"].is_null(), "{input}");
    }
    assert_eq!(keys(&workflow["jobs"]), ["build", "promote", "acceptance"]);
    assert!(!text.contains("self-hosted") && !text.contains("vars."));
    for line in text.lines().filter(|line| line.contains("uses: ")) {
        let pinned = line.split_once('@').is_some_and(|(_, sha)| {
            let sha = sha.split(' ').next().expect("sha");
            sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
        });
        assert!(
            pinned || line.ends_with("uses: ./.github/workflows/acceptance.yml"),
            "{line}"
        );
    }

    let jobs = &workflow["jobs"];
    let promote = &jobs["promote"];
    assert_eq!(
        promote["if"].as_str(),
        Some("github.ref == 'refs/heads/main'")
    );
    let steps = promote["steps"].as_sequence().expect("steps");
    let runs = |script: &str| -> usize {
        let position = steps
            .iter()
            .position(|step| step["run"].as_str().is_some_and(|run| run.contains(script)));
        position.unwrap_or_else(|| panic!("no step runs {script}"))
    };
    let publish = runs("scripts/dag-ci/publish.sh r2");
    assert!(runs("scripts/dag-ci/promote.sh") < publish);
    let smoke = runs("scripts/dag-ci/smoke-install.sh");
    assert!(publish < smoke && smoke < runs("scripts/dag-ci/channel-manifest.sh"));
    // `publish.sh` skips a package with other bytes that the index of `--channel` has.
    let publication = steps[publish]["run"].as_str().expect("run");
    assert!(!publication.contains("--channel"), "{publication}");
    let env = |step: usize, key: &str| steps[step]["env"][key].as_str();
    let prefix = Some("${{ needs.build.outputs.prefix }}");
    assert_eq!(env(runs("scripts/dag-ci/promote.sh"), "PREFIX"), prefix);
    assert_eq!(env(publish, "PREFIX"), prefix);
    assert_eq!(
        env(publish, "PUBLISH_MODE"),
        Some("${{ needs.build.outputs.publish_mode }}")
    );
    let channel_url = Some("${{ needs.build.outputs.channel_url }}");
    assert_eq!(env(smoke, "CHANNEL_URL"), channel_url);
    let compare = steps.len() - 1;
    assert_eq!(env(compare, "CHANNEL_URL"), channel_url);
    assert_eq!(keys(&steps[compare]), ["name", "env", "run"]);
    assert_eq!(
        steps[compare]["run"].as_str(),
        Some(concat!(
            "set -euo pipefail\nsleep 90\n",
            r#"bash scripts/dag-ci/channel-manifest.sh "${CHANNEL_URL}" | diff "${RUNNER_TEMP}/tested/manifest.sha256" -"#,
            "\n"
        ))
    );
    let secrets = |value: &Value| {
        yaml_serde::to_string(value)
            .expect("text")
            .matches("secrets")
            .count()
    };
    assert_eq!(secrets(&steps[publish]["env"]), 4);
    assert_eq!(secrets(&workflow), 4);
    // An input in the text of a step is shell code.
    for step in jobs["build"]["steps"]
        .as_sequence()
        .expect("steps")
        .iter()
        .chain(steps)
    {
        assert!(
            !step["run"].as_str().unwrap_or_default().contains("${{"),
            "{step:?}"
        );
    }
    assert_eq!(jobs["acceptance"]["needs"][1].as_str(), Some("promote"));
    assert_eq!(
        jobs["acceptance"]["with"]["channel"],
        steps[smoke]["env"]["CHANNEL_URL"]
    );
    let outputs = &jobs["build"]["outputs"];
    for (output, production, prefix) in [
        ("publish_mode", "'production'", "'test-prefix'"),
        (
            "channel_url",
            "'https://packages.inflexa.dev'",
            "format('https://packages.inflexa.dev/{0}', inputs.target)",
        ),
    ] {
        let expected =
            format!("${{{{ inputs.target == 'production' && {production} || {prefix} }}}}");
        assert_eq!(outputs[output].as_str(), Some(&*expected));
    }
    assert_eq!(
        outputs["prefix"].as_str(),
        Some("${{ inputs.target != 'production' && inputs.target || '' }}")
    );
}
