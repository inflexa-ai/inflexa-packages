//! The packages of our channel in `pixi.toml` (openspec spec `catalog-manifest`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use inflexa_catalog::channel_packages::write_channel_packages;
use inflexa_catalog::lock::R2_CHANNEL_URL;
use inflexa_pkg::lockfile::{read_lockfile, require_env_records};
use rattler_conda_types::Subdir;
use tempfile::TempDir;

const CHANNEL: &str = "https://channel.example/test";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn keys(table: &toml::Value) -> Vec<&str> {
    table
        .as_table()
        .expect("a table")
        .keys()
        .map(String::as_str)
        .collect()
}

/// Scenario: The manifest has each package that we build.
#[test]
fn the_manifest_has_each_package_of_the_repository_from_the_channel() {
    let root = root();
    let tmp = TempDir::new().expect("tempdir");
    let manifest = tmp.path().join("pixi.toml");
    let own_text = "# A comment of a person.\n[workspace]\nname = \"demo\"\nchannels = [\"conda-forge\"]\n\n[environments]\ndefault = { features = [\"inflexa\"] }\n";
    fs::write(&manifest, own_text).expect("write");
    let write = |channel: &str| {
        let (lock, recipes) = (root.join("r-lock.json"), root.join("python-recipes"));
        let count = write_channel_packages(&manifest, &lock, &recipes, channel).expect("write");
        (count, fs::read_to_string(&manifest).expect("read"))
    };

    write("https://channel.example/old");
    let (count, text) = write(CHANNEL);

    assert_eq!(write(CHANNEL), (count, text.clone()), "the same bytes");
    assert!(text.starts_with(own_text), "{}", &text[..300]);
    assert!(!text.contains("/old"));
    let doc: toml::Value = toml::from_str(&text).expect("TOML");
    let feature = &doc["feature"]["inflexa"];
    assert_eq!(
        feature["channels"],
        toml::Value::from(vec![CHANNEL, "conda-forge"])
    );
    let lock = fs::read_to_string(root.join("r-lock.json")).expect("r-lock.json");
    let lock: serde_json::Value = serde_json::from_str(&lock).expect("JSON");
    let r_packages = lock["packages"].as_array().expect("packages");
    let recipes: Vec<_> = fs::read_dir(root.join("python-recipes"))
        .expect("recipes")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name")
        })
        .collect();
    let dependencies = &feature["dependencies"];
    assert_eq!(keys(dependencies).len(), r_packages.len() + recipes.len());
    assert_eq!(count, r_packages.len() + recipes.len());
    for package in r_packages {
        let name = package["name"].as_str().expect("name").to_lowercase();
        let version = package["version"].as_str().expect("version");
        let row = &dependencies[&format!("r-{name}")];
        let version = format!("=={}", version.replace('-', "_"));
        assert_eq!(row["version"].as_str(), Some(&*version), "{name}");
        assert_eq!(row["channel"].as_str(), Some(CHANNEL), "{name}");
    }

    for name in &recipes {
        let recipe = root.join("python-recipes").join(name).join("recipe.yaml");
        let recipe: yaml_serde::Value =
            yaml_serde::from_str(&fs::read_to_string(recipe).expect("read")).expect("YAML");
        let version = recipe["package"]["version"].as_str().expect("version");
        let row = &dependencies[name];
        let version = format!("=={version}");
        assert_eq!(row["version"].as_str(), Some(&*version), "{name}");
        assert_eq!(row["channel"].as_str(), Some(CHANNEL), "{name}");
    }

    let mapping = &doc["workspace"]["conda-pypi-map"][CHANNEL]["mapping"];
    let mut expected = recipes.clone();
    expected.sort();
    assert_eq!(keys(mapping), expected);
    assert_eq!(mapping["sorted_nearest"].as_str(), Some("sorted-nearest"));
}

/// Scenario: A Python requirement of a recipe is a wheel.
#[test]
fn a_run_constraint_of_a_recipe_is_a_pypi_dependency() {
    let tmp = TempDir::new().expect("tempdir");
    let recipe = |name: &str, constraints: &str| {
        let dir = tmp.path().join("recipes").join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        let text = format!(
            "package:\n  name: {name}\n  version: \"1.0\"\nrequirements:\n  run:\n    - python 3.12.*\n{constraints}"
        );
        fs::write(dir.join("recipe.yaml"), text).expect("write");
    };
    recipe("one", "  run_constraints:\n    - a >=1,<3\n    - b\n");
    recipe(
        "two",
        "  run_constraints:\n    - a >=2\n    - b >=4\n    - c\n",
    );
    recipe("three", "");
    let manifest = tmp.path().join("pixi.toml");
    fs::write(&manifest, "").expect("write");

    write_channel_packages(
        &manifest,
        &root().join("r-lock.json"),
        &tmp.path().join("recipes"),
        CHANNEL,
    )
    .expect("write");

    let text = fs::read_to_string(&manifest).expect("read");
    let doc: toml::Value = toml::from_str(&text).expect("TOML");
    let expected: toml::Value =
        toml::from_str("a = \"<3,>=1,>=2\"\nb = \">=4\"\nc = \"*\"\n").expect("TOML");
    assert_eq!(doc["feature"]["inflexa"]["pypi-dependencies"], expected);
}

/// Scenario: The lock has each package of the block from our channel, and no other package of it.
#[test]
fn the_lock_has_the_packages_of_the_block_from_our_channel_and_no_other() {
    let root = root();
    let text = fs::read_to_string(root.join("pixi.toml")).expect("pixi.toml");
    let doc: toml::Value = toml::from_str(&text).expect("TOML");
    assert_eq!(doc["pypi-options"]["no-build"].as_bool(), Some(true));
    let mapping = &doc["workspace"]["conda-pypi-map"][R2_CHANNEL_URL]["mapping"];
    let expected: BTreeMap<String, (String, Option<String>)> =
        doc["feature"]["inflexa"]["dependencies"]
            .as_table()
            .expect("dependencies")
            .iter()
            .map(|(name, row)| {
                assert_eq!(row["channel"].as_str(), Some(R2_CHANNEL_URL), "{name}");
                let version = row["version"].as_str().expect("version");
                let version = version.strip_prefix("==").expect("one version").to_string();
                let pypi = mapping
                    .get(name)
                    .map(|name| name.as_str().expect("name").to_string());
                (name.clone(), (version, pypi))
            })
            .collect();

    let lock = read_lockfile(&root.join("pixi.lock")).expect("pixi.lock");
    for platform in [Subdir::Linux64, Subdir::LinuxAarch64] {
        let records = require_env_records(&lock, "default", platform).expect("records");
        let mut ours = BTreeMap::new();
        for record in &records.conda {
            let package = &record.package_record;
            let name = package.name.as_normalized().to_string();
            if record
                .url
                .as_str()
                .starts_with(&format!("{R2_CHANNEL_URL}/"))
            {
                let mut names = package.purls.iter().flatten().map(|purl| purl.name());
                let pypi = names.next().map(String::from);
                assert_eq!(names.next(), None, "{name}");
                ours.insert(name, (package.version.to_string(), pypi));
            } else {
                assert!(name == "r-base" || !name.starts_with("r-"), "{name}");
            }
        }
        assert_eq!(ours, expected, "{platform}");
        for package in &records.pypi {
            let name = package.name().to_string();
            assert!(
                ours.values().all(|(_, pypi)| pypi.as_ref() != Some(&name)),
                "{name} is in the lock two times ({platform})"
            );
        }
    }
}

/// Scenario: The base and the provisioner image have the same R packages.
#[test]
fn the_build_of_the_base_stops_when_a_version_is_not_the_one_of_the_r_lock() {
    let root = root();
    let read = |rel: &str| fs::read_to_string(root.join(rel)).expect("read");
    let workflow: yaml_serde::Value =
        yaml_serde::from_str(&read(".github/workflows/base-catalog.yml")).expect("YAML");
    let job = &workflow["jobs"]["build"];
    assert_eq!(
        job["if"].as_str(),
        Some("github.event_name == 'schedule' || github.event_name == 'workflow_dispatch'")
    );
    let steps = job["steps"].as_sequence().expect("steps");
    let place = |name: &str| {
        let is_named = |step: &yaml_serde::Value| step["name"].as_str() == Some(name);
        steps.iter().position(is_named).expect("the step")
    };
    let compare = place("The base has the R packages of r-lock.json");
    assert!(compare < place("Build the image two times from the lockfile"));
    let script = steps[compare]["run"].as_str().expect("run");

    let tmp = TempDir::new().expect("tempdir");
    fs::copy(root.join("pixi.toml"), tmp.path().join("pixi.toml")).expect("copy");
    let run = |lock: &serde_json::Value| {
        fs::write(tmp.path().join("r-lock.json"), lock.to_string()).expect("write");
        let output = Command::new("bash")
            .args(["-c", script])
            .current_dir(tmp.path())
            .env("RUNNER_TEMP", tmp.path())
            .output()
            .expect("bash");
        let text = String::from_utf8(output.stdout).expect("UTF-8");
        (output.status.code(), text)
    };
    let manifest: toml::Value = toml::from_str(&read("pixi.toml")).expect("TOML");
    let mut packages: Vec<_> = manifest["feature"]["inflexa"]["dependencies"]
        .as_table()
        .expect("dependencies")
        .iter()
        .filter_map(|(name, row)| {
            let version = row["version"].as_str()?.strip_prefix("==")?;
            let name = name.strip_prefix("r-")?;
            Some(serde_json::json!({"name": name.to_uppercase(), "version": version}))
        })
        .collect();
    assert_eq!(
        run(&serde_json::json!({ "packages": packages })),
        (Some(0), String::new())
    );

    let last = packages.pop().expect("a package");
    let (code, text) = run(&serde_json::json!({ "packages": packages }));
    assert_eq!(code, Some(1));
    let name = last["name"].as_str().expect("name").to_lowercase();
    assert!(text.contains(&format!("> r-{name} ==")), "{text}");

    packages.push(serde_json::json!({"name": name, "version": "99.0-1"}));
    let (code, text) = run(&serde_json::json!({ "packages": packages }));
    assert_eq!(code, Some(1));
    assert!(text.contains(&format!("< r-{name} ==99.0_1")), "{text}");

    // Without a row on the two sides, nothing is compared.
    fs::write(tmp.path().join("pixi.toml"), "").expect("write");
    let (code, text) = run(&serde_json::json!({ "packages": [] }));
    assert_eq!((code, &*text), (Some(1), ""));
    // `jq` stops at a lock without a list.
    let (code, _) = run(&serde_json::json!({}));
    assert_eq!(code, Some(5));
}

#[test]
fn each_architecture_runs_the_two_parts_of_the_tests_of_the_base_catalog() {
    let text = fs::read_to_string(root().join(".github/workflows/base-catalog.yml")).expect("read");
    let workflow: yaml_serde::Value = yaml_serde::from_str(&text).expect("YAML");
    let job = &workflow["jobs"]["test"];
    let include = job["strategy"]["matrix"]["include"].as_sequence();
    let entries = include.expect("the matrix").iter();
    let mut parts: Vec<_> = entries
        .map(|entry| ["arch", "runner", "part"].map(|key| entry[key].as_str().expect("a text")))
        .collect();
    parts.sort_unstable();
    let expected = [
        ["amd64", "ubuntu-24.04", "pool"],
        ["amd64", "ubuntu-24.04", "rest"],
        ["arm64", "ubuntu-24.04-arm", "pool"],
        ["arm64", "ubuntu-24.04-arm", "rest"],
    ];
    assert_eq!(parts, expected);
    assert_eq!(job["runs-on"].as_str(), Some("${{ matrix.runner }}"));
    let condition = "github.event_name == 'pull_request' || github.event_name == 'push'";
    assert_eq!(job["if"].as_str(), Some(condition));
    assert!(job["continue-on-error"].is_null());
    let steps = job["steps"].as_sequence().expect("steps");
    for command in [
        "scripts/base-catalog/build.sh ",
        "scripts/base-catalog/check.sh ",
    ] {
        let mut runs = steps.iter().filter(|step| {
            let run = step["run"].as_str();
            run.is_some_and(|run| run.contains(command))
        });
        let (step, other) = (runs.next().expect(command), runs.next());
        assert!(other.is_none(), "{command}");
        assert_eq!(
            step["if"].as_str(),
            Some("matrix.part == 'rest'"),
            "{command}"
        );
        assert!(step["continue-on-error"].is_null(), "{command}");
    }
    let command =
        "scripts/base-catalog/host-run.sh scripts/base-catalog/test.sh ${{ matrix.part }}";
    let step = steps
        .iter()
        .find(|step| step["run"].as_str() == Some(command));
    let step = step.expect("the step of the tests");
    assert!(step["if"].is_null() && step["continue-on-error"].is_null());
}
