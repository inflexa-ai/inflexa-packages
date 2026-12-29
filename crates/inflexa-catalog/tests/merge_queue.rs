//! The workflows that run in the merge queue of `main` (openspec spec `workspace-layout`).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use yaml_serde::Value;

struct Workflow {
    text: String,
    yaml: Value,
}

/// The events of a workflow. GitHub permits one name, a list, and a mapping.
fn events(on: &Value) -> Vec<&str> {
    let names: Vec<&Value> = match on {
        Value::String(_) => vec![on],
        Value::Sequence(names) => names.iter().collect(),
        Value::Mapping(events) => events.keys().collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Tagged(_) => {
            panic!("no events: {on:?}")
        }
    };
    names
        .into_iter()
        .map(|event| event.as_str().expect("the name of an event"))
        .collect()
}

/// The workflows with the event `merge_group`, by file name.
fn workflows_of_the_queue() -> BTreeMap<String, Workflow> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
    let mut workflows = BTreeMap::new();
    for entry in fs::read_dir(dir).expect("read the workflows") {
        let path = entry.expect("an entry").path();
        let text = fs::read_to_string(&path).expect("read a workflow");
        let yaml: Value = yaml_serde::from_str(&text).expect("a workflow is YAML");
        if events(&yaml["on"]).contains(&"merge_group") {
            let name = path.file_name().expect("a file name").to_string_lossy();
            workflows.insert(name.into_owned(), Workflow { text, yaml });
        }
    }
    workflows
}

fn parsed(text: &str) -> Value {
    yaml_serde::from_str(text).expect("YAML")
}

/// A required check without this event stops each merge, and a job that publishes must not run
/// before the merge.
#[test]
fn only_the_workflows_of_the_required_checks_run_in_the_queue() {
    let workflows = workflows_of_the_queue();
    let names: Vec<&str> = workflows.keys().map(String::as_str).collect();
    assert_eq!(names, ["ci.yml", "dco.yml", "version-guard.yml"]);
    let mut checks = Vec::new();
    let hosted = ["ubuntu-latest", "ubuntu-24.04"].map(Value::from);
    for (name, Workflow { text, yaml }) in &workflows {
        for forbidden in ["secrets", "continue-on-error"] {
            assert!(!text.contains(forbidden), "{name} has {forbidden}");
        }
        let permissions = &yaml["permissions"];
        assert_eq!(*permissions, parsed("{contents: read}"), "{name}");
        for (job, body) in yaml["jobs"].as_mapping().expect("jobs") {
            for forbidden in ["if", "permissions", "environment"] {
                assert!(
                    body.get(forbidden).is_none(),
                    "{name}: {job:?}: {forbidden}"
                );
            }
            let runner = &body["runs-on"];
            assert!(hosted.contains(runner), "{name}: {job:?}: {runner:?}");
            let check = body.get("name").unwrap_or(job);
            checks.push(check.as_str().expect("a name").to_string());
        }
    }
    checks.sort();
    let required = [
        "Check multi-arch pixi.lock freshness",
        "Format, lint, test, and validate catalog",
        "dco",
        "version-guard",
    ];
    assert_eq!(checks, required);
}

/// The DCO action refuses `merge_group`, and this event has no author for the version guard. The
/// steps of `ci.yml` have no condition, because the queue must test the code.
#[test]
fn only_the_checks_of_an_author_skip_their_steps_in_the_queue() {
    for (name, Workflow { yaml, .. }) in workflows_of_the_queue() {
        let events = &yaml["on"];
        assert_eq!(
            events["pull_request"],
            parsed("{branches: [main]}"),
            "{name}"
        );
        let group = parsed("{types: [checks_requested]}");
        assert_eq!(events["merge_group"], group, "{name}");
        let of_an_author = name != "ci.yml";
        let condition = of_an_author.then(|| Value::from("github.event_name == 'pull_request'"));
        for (job, body) in yaml["jobs"].as_mapping().expect("jobs") {
            for step in body["steps"].as_sequence().expect("steps") {
                assert_eq!(
                    step.get("if"),
                    condition.as_ref(),
                    "{name}: {job:?}: {step:?}"
                );
            }
        }
    }
}
