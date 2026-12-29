//! The rules of `base-licenses.toml` (openspec spec `catalog-licenses`), through `check-licenses`. The step in
//! `ci.yml` runs it on the files of the repository.

use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use serde_json::json;
use tempfile::TempDir;

/// The packages of a lock: environment, platform, name, and license.
type CondaPackage<'a> = (&'a str, &'a str, &'a str, Option<&'a str>);

const CLEAR: &str = "open_names = []\n";
const LINK: &str = "https://github.com/x/demo/blob/v1.0/LICENSE";

struct Catalog(TempDir);

impl Catalog {
    fn new(conda: &[CondaPackage<'_>], wheel_urls: &[&str]) -> Self {
        let dir = TempDir::new().expect("tempdir");
        let mut lock = "version: 6\nenvironments:\n".to_string();
        let mut packages = "packages:\n".to_string();
        for env in ["default", "tools"] {
            write!(lock, "  {env}:\n    channels:\n    - url: https://conda.anaconda.org/conda-forge/\n    indexes:\n    - https://pypi.org/simple\n    packages:\n").expect("write");
            for platform in ["linux-64", "linux-aarch64"] {
                writeln!(lock, "      {platform}:").expect("write");
                for (_, subdir, name, license) in conda
                    .iter()
                    .filter(|(of, subdir, ..)| *of == env && *subdir == platform)
                {
                    let url = format!(
                        "https://conda.anaconda.org/conda-forge/{subdir}/{name}-1.0-h1_0.conda"
                    );
                    writeln!(lock, "      - conda: {url}").expect("write");
                    write!(
                        packages,
                        "- conda: {url}\n  sha256: {}\n  depends: []\n",
                        "b".repeat(64)
                    )
                    .expect("write");
                    if let Some(license) = license {
                        writeln!(packages, "  license: {license}").expect("write");
                    }
                }
                if (env, platform) == ("default", "linux-64") {
                    for url in wheel_urls {
                        writeln!(lock, "      - pypi: {url}").expect("write");
                        write!(
                            packages,
                            "- pypi: {url}\n  name: wheel\n  version: '1.0'\n  sha256: {}\n",
                            "a".repeat(64)
                        )
                        .expect("write");
                    }
                }
            }
        }
        fs::write(dir.path().join("pixi.lock"), lock + &packages).expect("pixi.lock");
        let r_lock = json!({"bioconductor": "3.24", "packages": [{
            "name": "New.Pkg", "version": "1.0-2", "published": null, "imports": [],
            "source": {"cran": {"sha256": "a".repeat(64)}}
        }]});
        fs::write(dir.path().join("r-lock.json"), r_lock.to_string()).expect("r-lock.json");
        let catalog = Self(dir);
        catalog.write_recipe("MIT");
        catalog
    }

    /// The recipe of the package of `r-lock.json`, which the lock of the base does not have yet.
    fn write_recipe(&self, license: &str) {
        let dir = self.0.path().join("python-recipes/r-new.pkg");
        fs::create_dir_all(&dir).expect("mkdir");
        let text = format!(
            "package:\n  name: r-new.pkg\n  version: \"1.0_2\"\nabout:\n  license: {license}\n"
        );
        fs::write(dir.join("recipe.yaml"), text).expect("recipe.yaml");
    }

    fn check(&self, licenses: &str) -> Result<String, String> {
        check(self.0.path(), licenses)
    }
}

fn check(dir: &Path, licenses: &str) -> Result<String, String> {
    fs::write(dir.join("base-licenses.toml"), licenses).expect("base-licenses.toml");
    let run = Command::new(env!("CARGO_BIN_EXE_inflexa-catalog"))
        .arg("check-licenses")
        .current_dir(dir)
        .output()
        .expect("run inflexa-catalog");
    if run.status.success() {
        Ok(String::from_utf8(run.stdout).expect("UTF-8"))
    } else {
        Err(String::from_utf8_lossy(&run.stderr).into_owned())
    }
}

/// The lines of the problems.
#[track_caller]
fn problems(result: Result<String, String>) -> Vec<String> {
    let error = result.expect_err("a refusal");
    let mut lines = error.lines();
    assert_eq!(lines.next(), Some("validation failed:"), "{error}");
    lines
        .map(|line| line.trim_start_matches("  - ").to_string())
        .collect()
}

/// A row without an archive.
fn row(ecosystem: &str, name: &str, version: &str, license: &str) -> String {
    format!(
        "[[reviewed]]\necosystem = {ecosystem:?}\nname = {name:?}\nversion = {version:?}\nlicense = {license:?}\nlink = {LINK:?}\nreason = \"read\"\n"
    )
}

/// `sha256` of a row, with an archive for each digit.
fn archives(digits: &[&str]) -> String {
    let digests: Vec<String> = digits.iter().map(|digit| digit.repeat(64)).collect();
    format!("sha256 = {digests:?}\n")
}

#[test]
fn an_open_license_passes_and_another_one_does_not() {
    for (license, passes) in [
        ("MIT", true),
        ("MIT or ISC", true),
        ("MIT OR LicenseRef-x", true),
        ("GPL-3.0-only WITH GCC-exception-3.1", true),
        ("MIT AND LicenseRef-x", false),
        ("MIT AND CC-BY-NC-4.0", false),
        ("MIT WITH AdditionRef-x", false),
        ("GPL-2.0-only WITH freertos-exception-2.0", false),
        ("CC-BY-NC-4.0", false),
        ("Free for academic use", false),
    ] {
        let catalog = Catalog::new(&[("default", "linux-64", "demo", Some(license))], &[]);
        let result = catalog.check(CLEAR);
        if passes {
            assert_eq!(
                result.as_deref(),
                Ok("licenses valid: 2 archives and recipes\n"),
                "{license}"
            );
        } else {
            assert_eq!(
                problems(result),
                [format!(
                    "conda demo 1.0 states {license:?}, which is not a known open license, and it has no row for this version and license. `sha256` of its archives: {:?}",
                    "b".repeat(64)
                )]
            );
        }
    }
}

#[test]
fn one_run_names_each_package_of_each_environment_and_platform() {
    let catalog = Catalog::new(
        &[
            ("default", "linux-64", "one", None),
            ("default", "linux-aarch64", "two", Some("UNKNOWN")),
            ("tools", "linux-64", "three", Some("Closed")),
            ("tools", "linux-aarch64", "four", Some("Closed")),
        ],
        &[],
    );
    let found = problems(catalog.check(CLEAR));
    let starts = [
        "conda four 1.0 states \"Closed\"",
        "conda one 1.0 states no license",
        "conda three 1.0 states \"Closed\"",
        "conda two 1.0 states no license",
    ];
    assert_eq!(found.len(), starts.len(), "{found:#?}");
    for (line, start) in found.iter().zip(starts) {
        assert!(line.starts_with(start), "{line}");
    }
}

#[test]
fn a_row_clears_one_version_with_one_license() {
    let catalog = Catalog::new(&[("default", "linux-64", "demo", Some("Closed"))], &[]);
    let with = |rows: &str| catalog.check(&format!("{CLEAR}{rows}"));
    let reviewed = row("conda", "demo", "1.0", "Closed") + &archives(&["b"]);
    assert!(with(&reviewed).is_ok());
    for other in [
        row("conda", "demo", "1.1", "Closed"),
        row("conda", "demo", "1.0", "Closed 2"),
        row("pypi", "demo", "1.0", "Closed"),
    ] {
        let found = problems(with(&other));
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with("conda demo 1.0 states \"Closed\""),
            "{found:#?}"
        );
        assert!(found[1].starts_with("the row of demo "), "{found:#?}");
    }
    for bad in [
        reviewed.replace("\"read\"", "\" \""),
        reviewed.replace(LINK, ""),
        reviewed.replace(LINK, "https://"),
        reviewed.replace(LINK, "https://github.com/x/demo/blob/main/LICENSE"),
        reviewed.replace(LINK, "https://github.com/x/demo/blob/v1.0-dev/LICENSE"),
        reviewed.replace(LINK, "https://github.com/x/demo/blob/v1.0/"),
        reviewed.replace(LINK, "https://x.test/v1.0/LICENSE"),
    ] {
        assert_eq!(
            problems(with(&bad)),
            [
                "the row of `demo` in \"base-licenses.toml\" needs a reason, and a link to a file on GitHub or GitLab, of a commit or of a tag such as `v1.0`"
            ],
            "{bad}"
        );
    }
    let commit = format!("https://github.com/x/demo/blob/{}/LICENSE", "a1".repeat(20));
    assert!(with(&reviewed.replace(LINK, &commit)).is_ok());
}

#[test]
fn a_new_build_with_the_same_version_and_license_needs_a_review_of_its_text() {
    let reviewed = |digits: &[&str]| {
        format!(
            "{CLEAR}{}{}",
            row("conda", "demo", "1.0", "Closed"),
            archives(digits)
        )
    };
    let catalog = Catalog::new(&[("default", "linux-64", "demo", Some("Closed"))], &[]);
    assert!(catalog.check(&reviewed(&["b"])).is_ok());

    let unread = format!(
        "conda demo 1.0 states \"Closed\", which is not a known open license, and its row does not have these archives. Read the license text in each one before you add it to `sha256`: {:?}",
        "b".repeat(64)
    );
    let gone = format!(
        "the row of demo 1.0 has the archive {:?}, and `pixi.lock` does not",
        "c".repeat(64)
    );
    assert_eq!(
        problems(catalog.check(&reviewed(&[]))),
        std::slice::from_ref(&unread)
    );
    assert_eq!(
        problems(catalog.check(&reviewed(&["c"]))),
        [unread, gone.clone()]
    );
    assert_eq!(problems(catalog.check(&reviewed(&["b", "c"]))), [gone]);

    let lock = catalog.0.path().join("pixi.lock");
    let text = fs::read_to_string(&lock).expect("pixi.lock");
    let unpinned = text.replace(&format!("sha256: {}", "b".repeat(64)), "depends_on: []");
    assert_ne!(text, unpinned);
    fs::write(&lock, unpinned).expect("pixi.lock");
    let error = catalog.check(&reviewed(&["b"])).expect_err("no digest");
    assert!(
        error.contains("the lock has no SHA-256 for `demo-1.0-h1_0.conda`"),
        "{error}"
    );
}

#[test]
fn an_open_name_clears_and_a_name_or_a_row_without_use_does_not_stay() {
    let catalog = Catalog::new(&[("default", "linux-64", "demo", Some("BSD License"))], &[]);
    let names = "open_names = [\"BSD License\"]\n";
    assert!(catalog.check(names).is_ok());
    assert_eq!(
        problems(catalog.check("open_names = [\"BSD License\", \"GPL\"]\n")),
        ["no package states the open name \"GPL\""]
    );
    // SPDX decides about each text that it can read.
    for license in [
        "CC-BY-NC-4.0",
        "MIT AND CC-BY-NC-4.0",
        "MIT WITH AdditionRef-x",
    ] {
        let catalog = Catalog::new(&[("default", "linux-64", "demo", Some(license))], &[]);
        let found = problems(catalog.check(&format!("open_names = [{license:?}]\n")));
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(&format!("conda demo 1.0 states {license:?}")),
            "{found:#?}"
        );
    }
    assert_eq!(
        problems(catalog.check(&format!(
            "{names}{}",
            row("conda", "demo", "1.0", "BSD License")
        ))),
        ["the row of demo 1.0 clears no package"]
    );
}

#[test]
fn a_new_package_of_our_channel_needs_a_clearance_before_the_base_has_it() {
    let catalog = Catalog::new(&[], &[]);
    catalog.write_recipe("LicenseRef-New.Pkg");
    let found = problems(catalog.check(CLEAR));
    assert_eq!(
        found,
        [
            "conda r-new.pkg 1.0_2 states \"LicenseRef-New.Pkg\", which is not a known open license, and it has no row for this version and license. A recipe has no archive yet: write the row without `sha256`, and add the digests in the change that brings the package into `pixi.lock`"
        ]
    );
    let reviewed = format!(
        "{CLEAR}{}",
        row("conda", "r-new.pkg", "1.0_2", "LicenseRef-New.Pkg")
    );
    assert!(catalog.check(&reviewed).is_ok());
    for unreadable in ["${{ license }}", "[MIT, LicenseRef-x]"] {
        catalog.write_recipe(unreadable);
        let error = catalog.check(&reviewed).expect_err(unreadable);
        assert!(
            error.contains("has a license that is not a plain text"),
            "{error}"
        );
    }
    catalog.write_recipe("MIT");
    assert_eq!(
        problems(catalog.check(&reviewed)),
        ["the row of r-new.pkg 1.0_2 clears no package"]
    );
    // On a pull request, `r-lock.json` has the package, and no recipe exists. The base can have an
    // older version.
    for conda in [
        &[][..],
        &[("default", "linux-64", "r-new.pkg", Some("MIT"))],
    ] {
        let catalog = Catalog::new(conda, &[]);
        fs::remove_file(
            catalog
                .0
                .path()
                .join("python-recipes/r-new.pkg/recipe.yaml"),
        )
        .expect("remove");
        assert!(catalog.check(&reviewed).is_ok(), "{conda:?}");
        let found = catalog.check(CLEAR).expect("nothing to refuse");
        assert!(
            found.starts_with("not checked: r-new.pkg 1.0_2 is only in \"r-lock.json\""),
            "{found}"
        );
    }
    // A wheel with the same name and version is another package.
    let metadata_says_mit = Arc::new(AtomicBool::new(true));
    let says_mit = Arc::clone(&metadata_says_mit);
    let url = serve_each(move |_| {
        let license = if says_mit.load(Ordering::SeqCst) {
            "MIT"
        } else {
            "Closed"
        };
        let metadata =
            format!("Metadata-Version: 2.4\nName: r-wheel\nVersion: 1.0\nLicense: {license}\n");
        ("200 OK", metadata)
    });
    let catalog = Catalog::new(&[], &[&url]);
    for (file, from, to) in [
        ("pixi.lock", "name: wheel", "name: r-wheel"),
        ("r-lock.json", "New.Pkg", "wheel"),
        ("r-lock.json", "1.0-2", "1.0"),
    ] {
        let path = catalog.0.path().join(file);
        let text = fs::read_to_string(&path).expect(file);
        assert!(text.contains(from), "{text}");
        fs::write(&path, text.replace(from, to)).expect(file);
    }
    let found = catalog.check(CLEAR).expect("an open license");
    assert!(found.contains("not checked: r-wheel 1.0 "), "{found}");
    metadata_says_mit.store(false, Ordering::SeqCst);
    let of_wheel = row("pypi", "r-wheel", "1.0", "Closed") + &archives(&["a"]);
    let found = catalog.check(&format!("{CLEAR}{of_wheel}")).expect("a row");
    assert!(found.contains("not checked: r-wheel 1.0 "), "{found}");
}

/// Gives the metadata of a wheel, after `refusals` answers with 503. The result has the URL of the wheel and
/// the count of the requests.
fn serve(fields: &str, refusals: usize) -> (String, Arc<AtomicUsize>) {
    let body = format!("Metadata-Version: 2.4\nName: wheel\nVersion: 1.0\n{fields}");
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    let url = serve_each(move |_| match count.fetch_add(1, Ordering::SeqCst) {
        at if at < refusals => ("503 Service Unavailable", String::new()),
        _ => ("200 OK", body.clone()),
    });
    (url, requests)
}

/// The URL of a wheel on a server that gives the status and the body of `answer` to the first line of each
/// request.
fn serve_each(answer: impl Fn(&str) -> (&'static str, String) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.expect("connection");
            let mut request = BufReader::new(&socket).lines().map_while(Result::ok);
            let line = request.next().expect("a request");
            assert!(request.any(|line| line.is_empty()), "a complete request");
            let (status, body) = answer(&line);
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .expect("answer");
        }
    });
    format!("http://{address}/wheel-1.0-py3-none-any.whl")
}

#[test]
fn each_license_that_a_wheel_states_must_be_open() {
    const MIT: &str = "Classifier: License :: OSI Approved :: MIT License\n";
    let text = |title: &str| {
        format!(
            "License: {title}\n        \n        Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files.\n{MIT}"
        )
    };
    for (fields, refusal) in [
        (format!("License-Expression: MIT\n{MIT}"), None),
        (
            "License-Expression: MIT\nLicense: Closed\n".to_string(),
            Some("\"MIT; Closed\""),
        ),
        (
            "License-Expression: MIT\nClassifier: License :: Free For Educational Use\n"
                .to_string(),
            Some("\"MIT; Free For Educational Use\""),
        ),
        (MIT.to_string(), None),
        (
            format!("License: Free for non-commercial use\n{MIT}"),
            Some("\"MIT; Free for non-commercial use\""),
        ),
        (
            format!("License: MIT\n{MIT}Classifier: License :: Free For Educational Use\n"),
            Some("\"MIT; Free For Educational Use; MIT\""),
        ),
        (
            text("Copyright (c) 2026 Someone"),
            Some("\"MIT; Copyright (c) 2026 Someone\""),
        ),
        (
            format!("License: {}ISC\n", "MIT AND BSD-3-Clause AND ".repeat(6)),
            None,
        ),
        (
            text("The Closed License"),
            Some("\"MIT; The Closed License\""),
        ),
        ("License: UNKNOWN\n".to_string(), Some("no license")),
    ] {
        let (url, _) = serve(&fields, 0);
        let result = Catalog::new(&[], &[&url]).check(CLEAR);
        match refusal {
            None => assert!(result.is_ok(), "{fields}{result:?}"),
            Some(stated) => {
                let found = problems(result);
                assert!(
                    found[0].starts_with(&format!("pypi wheel 1.0 states {stated}")),
                    "{found:#?}"
                );
            }
        }
    }
}

#[test]
fn a_lost_answer_of_the_index_is_asked_again_and_is_never_a_license_problem() {
    let closed = "License-Expression: LicenseRef-x\n";
    let (url, requests) = serve("License-Expression: MIT\n", 1);
    assert!(Catalog::new(&[], &[&url]).check(CLEAR).is_ok());
    assert_eq!(requests.load(Ordering::SeqCst), 2);

    let (url, requests) = serve(closed, usize::MAX);
    let error = Catalog::new(&[], &[&url])
        .check(CLEAR)
        .expect_err("no answer");
    assert_eq!(requests.load(Ordering::SeqCst), 4);
    let start = format!("error: network error for {url}.metadata: ");
    assert!(error.contains(&start) && error.contains("503"), "{error}");
    assert!(!error.contains("license"), "{error}");
}

#[test]
fn a_wheel_without_metadata_in_its_index_is_not_a_wheel_without_a_license() {
    // The release states MIT, but nothing says what this file of it states.
    let url = serve_each(|line| {
        if line.contains(".whl.metadata") {
            return ("404 Not Found", String::new());
        }
        let release = json!({"info": {"name": "wheel", "version": "1.0", "license": "MIT"}});
        ("200 OK", release.to_string())
    });
    let origin = url.trim_end_matches("/wheel-1.0-py3-none-any.whl");
    let catalog = Catalog::new(&[], &[&url]);
    let lock = catalog.0.path().join("pixi.lock");
    let text = fs::read_to_string(&lock).expect("pixi.lock");
    fs::write(&lock, text.replace("https://pypi.org", origin)).expect("pixi.lock");
    let cleared = CLEAR.to_string() + &row("pypi", "wheel", "1.0", "") + &archives(&["a"]);
    for licenses in [CLEAR, &cleared] {
        assert_eq!(
            catalog.check(licenses).expect_err("no metadata").trim_end(),
            format!("error: network error for {url}: the index has no metadata of this file")
        );
    }
}
