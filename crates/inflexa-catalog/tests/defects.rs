use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;

use rattler_package_streaming::seek::stream_conda_content;
use serde_json::{Value, json};
use tempfile::TempDir;

const SUBDIRS: [&str; 3] = ["noarch", "linux-64", "linux-aarch64"];

/// `builds` has the subdir, the version, and the build number of each `r-demo`.
fn write_index(dir: &Path, builds: &[(&str, &str, u64)], removed: &[(&str, &str)]) {
    for subdir in SUBDIRS {
        let of_subdir = builds.iter().filter(|(of, ..)| *of == subdir);
        let records: serde_json::Map<String, Value> = of_subdir
            .map(|(_, version, number)| {
                let build = format!("h{number}_{number}");
                let record = json!({
                    "name": "r-demo", "version": version, "build": build,
                    "build_number": number, "subdir": subdir, "depends": [],
                });
                (format!("r-demo-{version}-{build}.conda"), record)
            })
            .collect();
        let files = removed.iter().filter(|(of, _)| *of == subdir);
        let index = json!({
            "info": { "subdir": subdir }, "packages": {}, "packages.conda": records,
            "removed": files.map(|(_, file)| file).collect::<Vec<_>>(), "repodata_version": 2,
        });
        fs::create_dir_all(dir.join(subdir)).expect("create subdir");
        fs::write(dir.join(subdir).join("repodata.json"), index.to_string()).expect("index");
    }
}

/// The files that the patch of `rattler-index` removes, by subdir.
fn patch(path: &Path) -> BTreeMap<String, Value> {
    let mut archive = stream_conda_content(File::open(path).expect("patch")).expect("content");
    let entries = archive.entries().expect("entries");
    entries
        .map(|entry| {
            let mut entry = entry.expect("entry");
            assert!(entry.header().entry_type().is_file());
            let name = entry.path().expect("path").display().to_string();
            let mut text = String::new();
            entry.read_to_string(&mut text).expect("UTF-8");
            let mut doc: Value = serde_json::from_str(&text).expect("JSON");
            let subdir = name.strip_suffix("/patch_instructions.json");
            (subdir.expect(&name).to_string(), doc["remove"].take())
        })
        .collect()
}

#[test]
fn a_row_marks_each_older_build_where_the_channel_has_the_correction() {
    let row = |more: &str| {
        format!(
            "[[correction]]\npackage = \"r-demo\"\nversion = \"1.0\"\nbuild = 2\nreason = \"It stops\"\n{more}\n"
        )
    };
    let defective = row("defective = true");
    let old = ("linux-64", "r-gone-1.0-h0_0.conda");
    let first = "r-demo-1.0-h0_0.conda";
    let second = "r-demo-1.0-h1_1.conda";
    let x64 = |numbers: &[u64]| -> Vec<(&'static str, &'static str, u64)> {
        numbers.iter().map(|of| ("linux-64", "1.0", *of)).collect()
    };
    type Case<'a> = (
        &'a str,
        String,
        Vec<(&'a str, &'a str, u64)>,
        Vec<(&'a str, &'a str)>,
        // The new marks, and the complete patch.
        Vec<(&'a str, &'a str)>,
        Value,
    );
    let cases: Vec<Case<'_>> = vec![
        (
            "the correction is there",
            defective.clone(),
            [x64(&[0, 1, 2]), vec![("linux-aarch64", "1.0", 0)]].concat(),
            vec![],
            vec![("linux-64", first), ("linux-64", second)],
            json!({ "linux-64": [first, second] }),
        ),
        (
            "the correction is not there",
            defective.clone(),
            x64(&[0, 1]),
            vec![],
            vec![],
            Value::Null,
        ),
        (
            "the correction is noarch now",
            defective.clone(),
            [
                x64(&[0]),
                vec![("linux-aarch64", "1.0", 0), ("noarch", "1.0", 2)],
            ]
            .concat(),
            vec![],
            vec![("linux-64", first), ("linux-aarch64", first)],
            json!({ "linux-64": [first], "linux-aarch64": [first] }),
        ),
        (
            "the correction is compiled now",
            defective.clone(),
            [
                x64(&[2]),
                vec![("linux-aarch64", "1.0", 2), ("noarch", "1.0", 0)],
            ]
            .concat(),
            vec![],
            vec![("noarch", first)],
            json!({ "noarch": [first] }),
        ),
        (
            "the compiled correction has one platform only",
            defective.clone(),
            [x64(&[2]), vec![("noarch", "1.0", 0)]].concat(),
            vec![],
            vec![],
            Value::Null,
        ),
        (
            "a row without the mark",
            row(""),
            x64(&[0, 2]),
            vec![],
            vec![],
            Value::Null,
        ),
        (
            "another version",
            defective.clone(),
            vec![("linux-64", "0.9", 0), ("linux-64", "1.0", 2)],
            vec![],
            vec![],
            Value::Null,
        ),
        // rattler-index 0.34.12 leaves the record of a marked file in the index.
        (
            "each mark is there already",
            defective.clone(),
            x64(&[0, 2]),
            vec![("linux-64", first), old],
            vec![],
            json!({ "linux-64": [first, old.1] }),
        ),
        (
            "an old mark without a row stays",
            defective,
            x64(&[1, 3]),
            vec![old, ("noarch", "r-old-1.0-h0_0.conda")],
            vec![("linux-64", second)],
            json!({ "linux-64": [second, old.1], "noarch": ["r-old-1.0-h0_0.conda"] }),
        ),
    ];
    for (case, rows, builds, removed, marked, expected) in cases {
        let tmp = TempDir::new().expect("tempdir");
        let index = tmp.path().join("index");
        write_index(&index, &builds, &removed);
        let corrections = tmp.path().join("corrections.toml");
        fs::write(&corrections, rows).expect("corrections.toml");
        let out = tmp.path().join("marks");
        let run = Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"))
            .arg("mark-defects")
            .args(["--index-dir".as_ref(), index.as_os_str()])
            .args(["--corrections".as_ref(), corrections.as_os_str()])
            .args(["--out".as_ref(), out.as_os_str()])
            .output()
            .expect("run mark-defects");
        assert!(run.status.success(), "{case}: {run:?}");
        assert_eq!(out.exists(), !expected.is_null(), "{case}");
        if expected.is_null() {
            continue;
        }
        assert_eq!(
            json!(patch(&out.join("noarch/patches/inflexa.conda"))),
            expected,
            "{case}"
        );
        let mut texts = 0;
        for subdir in SUBDIRS.iter().filter(|of| out.join(of).exists()) {
            let files = fs::read_dir(out.join(subdir)).expect("texts");
            texts += files
                .filter(|file| file.as_ref().expect("file").path().is_file())
                .count();
        }
        assert_eq!(texts, marked.len(), "{case}");
        for (subdir, file) in marked {
            let text = file.replace(".conda", ".defective.txt");
            let text = fs::read_to_string(out.join(subdir).join(text)).expect(case);
            assert_eq!(text, "It stops\n", "{case}");
        }
    }
}
