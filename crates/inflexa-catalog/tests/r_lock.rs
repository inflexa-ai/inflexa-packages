//! The one decision that `r-lock.json` agrees with `r-sources.toml`.

use std::path::Path;

use inflexa_catalog::r_lock::RLock;
use inflexa_catalog::r_sources::{RSources, validate_r_sources_str};
use serde_json::{Value, json};

const COMMIT: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";

fn sha256() -> String {
    "ab".repeat(32)
}

fn sources() -> RSources {
    validate_r_sources_str(&format!(
        "bioconductor = \"3.24\"\ncran = [\"root\"]\nbioc = [\"Bio\"]\n[[github]]\nrepo = \"owner/tool\"\ntag = \"v1.0\"\ncommit = \"{COMMIT}\"\n[[git]]\nname = \"DEP\"\nurl = \"https://git.bioconductor.org/packages/DEP\"\ncommit = \"{COMMIT}\"\n"
    ))
    .expect("valid sources")
}

/// A lock that agrees with `sources`.
fn lock() -> Value {
    json!({
        "bioconductor": "3.24",
        "packages": [
            { "name": "Bio", "version": "1.0.1", "published": null,
              "source": { "bioc": { "sha256": sha256() } }, "imports": ["methods"] },
            { "name": "DEP", "version": "1.0", "published": null,
              "source": { "git": { "name": "DEP", "url": "https://git.bioconductor.org/packages/DEP", "commit": COMMIT } } },
            { "name": "Rdep", "version": "1.5-10", "source": { "cran": { "sha256": sha256() } },
              "published": { "url": "https://conda.anaconda.org/conda-forge/linux-64/r-rdep-1.5_10-r46_0.conda", "sha256": sha256() } },
            { "name": "root", "version": "2.0", "published": null,
              "source": { "cran": { "sha256": sha256() } }, "imports": ["Rdep >=1.5.9"] },
            { "name": "tool", "version": "1.0", "published": null,
              "source": { "github": { "repo": "owner/tool", "tag": "v1.0", "commit": COMMIT } }, "linking_to": ["Rdep"] },
        ]
    })
}

fn row<'a>(lock: &'a mut Value, name: &str) -> &'a mut Value {
    lock["packages"]
        .as_array_mut()
        .expect("the rows")
        .iter_mut()
        .find(|row| row["name"] == name)
        .expect("the row")
}

fn read(lock: &Value) -> inflexa_catalog::Result<RLock> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("r-lock.json");
    std::fs::write(&path, lock.to_string()).expect("the lock");
    RLock::read(&path)
}

fn check(lock: &Value, sources: &RSources) -> String {
    match read(lock).and_then(|lock| lock.check(sources)) {
        Ok(()) => "ok".to_string(),
        Err(err) => err.to_string(),
    }
}

#[test]
fn a_lock_that_is_the_closure_agrees() {
    assert_eq!(check(&lock(), &sources()), "ok");
}

/// Spec: each scenario of "The check makes sure that the lock agrees with the
/// sources". Each case changes one thing of a lock that agrees.
#[test]
fn each_disagreement_is_refused_with_its_name() {
    type Change = fn(&mut Value);
    let cases: [(Change, &str); 13] = [
        (
            |lock| {
                lock["packages"]
                    .as_array_mut()
                    .expect("rows")
                    .retain(|row| row["name"] != "Bio")
            },
            "Bio has no row",
        ),
        (
            |lock| row(lock, "Bio")["source"] = json!({ "cran": { "sha256": sha256() } }),
            "Bio has a row from cran and is in another section",
        ),
        (
            |lock| {
                row(lock, "root")["source"] = json!({ "data/annotation": { "sha256": sha256() } })
            },
            "root has a row from bioc and is in another section",
        ),
        (
            |lock| row(lock, "tool")["source"]["github"]["commit"] = json!("b".repeat(40)),
            "tool has a row from owner/tool@bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb, which is no [[github]] entry",
        ),
        (
            |lock| row(lock, "tool")["source"]["github"]["tag"] = json!("v2.0"),
            "the [[github]] entry owner/tool@a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1 has no row",
        ),
        (
            |lock| {
                lock["packages"]
                    .as_array_mut()
                    .expect("rows")
                    .retain(|row| row["name"] != "DEP")
            },
            "the [[git]] entry DEP has no row",
        ),
        (
            |lock| row(lock, "DEP")["name"] = json!("other"),
            "other has a row from https://git.bioconductor.org/packages/DEP@a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1, which is no [[git]] entry",
        ),
        (
            |lock| {
                lock["packages"]
                    .as_array_mut()
                    .expect("rows")
                    .retain(|row| row["name"] != "Rdep")
            },
            "Rdep has no row, and root needs it",
        ),
        (
            |lock| {
                row(lock, "root")["imports"] = json!([]);
                row(lock, "tool")["linking_to"] = json!([]);
            },
            "nothing needs the row of Rdep",
        ),
        (
            |lock| row(lock, "Rdep")["version"] = json!("1.5-8"),
            "root needs Rdep >=1.5.9, and the row of Rdep has 1.5-8",
        ),
        (
            |lock| {
                let mut copy = row(lock, "Rdep").clone();
                copy["name"] = json!("rdep");
                lock["packages"].as_array_mut().expect("rows").push(copy);
            },
            "rdep has two rows",
        ),
        (
            |lock| lock["bioconductor"] = json!("3.23"),
            "the lock is for Bioconductor 3.23, and r-sources.toml names 3.24",
        ),
        (
            |lock| row(lock, "Rdep")["imports"] = json!(["Bio >>1"]),
            "Rdep needs Bio >>1",
        ),
    ];
    for (change, needle) in cases {
        let mut changed = lock();
        change(&mut changed);
        let err = check(&changed, &sources());
        assert!(err.contains(needle), "{needle:?} in: {err}");
    }
}

/// Spec: "A malformed pin is refused" and "An unknown or absent field is
/// refused", before any other file is read.
#[test]
fn a_malformed_row_is_refused() {
    type Change = fn(&mut Value);
    let cases: [(Change, &str); 9] = [
        (
            |row| row["source"]["cran"]["sha256"] = json!("AB".repeat(32)),
            "is not 64 lowercase hexadecimal digits",
        ),
        (
            |row| {
                row["published"]["url"] = json!("https://example.test/conda-forge/linux-64/a.conda")
            },
            "`published` is not a .conda archive",
        ),
        (
            |row| {
                row.as_object_mut().expect("a row").remove("published");
            },
            "missing field `published`",
        ),
        (
            |row| row["url"] = json!("https://example.test"),
            "unknown field `url`",
        ),
        (
            |row| row["source"]["cran"]["url"] = json!("https://example.test"),
            "unknown field `url`",
        ),
        (
            |row| row["source"] = json!({ "https://example.test": { "sha256": sha256() } }),
            "unknown variant",
        ),
        (
            |row| row["version"] = json!("1.0/../x"),
            "is not an R version",
        ),
        (
            |row| row["name"] = json!("../x"),
            "is not a valid R package name",
        ),
        (
            |row| row["source"] = json!({ "git": { "name": "Rdep", "url": "https://example.test/x", "commit": COMMIT } }),
            "must use an https:// URL on an allowed git host",
        ),
    ];
    for (change, needle) in cases {
        let mut changed = lock();
        change(row(&mut changed, "Rdep"));
        let err = read(&changed).expect_err("a malformed row").to_string();
        assert!(err.contains(needle), "{needle:?} in: {err}");
    }
}

/// The writer and the reader agree, and each row has its line, so that git
/// merges the changes of different packages.
#[test]
fn a_written_lock_has_one_line_for_each_row_in_name_order() {
    let mut reversed = lock();
    reversed["packages"].as_array_mut().expect("rows").reverse();
    let text = read(&reversed).expect("reads").to_string();
    assert_eq!(text, read(&lock()).expect("reads").to_string());
    let names: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("{\"name\":\"")?.split('"').next())
        .collect();
    assert_eq!(names, ["Bio", "DEP", "Rdep", "root", "tool"]);
    let again: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(check(&again, &sources()), "ok");
}

/// Spec: "The committed files agree".
#[test]
fn the_committed_lock_is_the_closure_of_the_committed_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sources = inflexa_catalog::r_sources::validate_r_sources_file(&root.join("r-sources.toml"))
        .expect("r-sources.toml");
    let lock = RLock::read(&root.join("r-lock.json")).expect("r-lock.json");
    lock.check(&sources).expect("the two files agree");
    let text = std::fs::read_to_string(root.join("r-lock.json")).expect("r-lock.json");
    // Not `assert_eq!`: it prints the two files.
    assert!(
        lock.to_string() == text,
        "only `inflexa-r-recipes lock` writes r-lock.json"
    );
}
