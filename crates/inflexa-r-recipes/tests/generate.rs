mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use common::{FakeFetch, INDEX_URLS, SEEDMATCHR_COMMIT};
use inflexa_catalog::dag_plan::{compute_plan, read_build_order, write_plan_outputs};
use inflexa_r_recipes::error::{EXIT_ERROR, EXIT_NETWORK, EXIT_USAGE, RecipeError};
use inflexa_r_recipes::fetch::MAX_DOCUMENT_BYTES;
use inflexa_r_recipes::generate::{
    GenerateReport, GenerateRequest, MAX_REMOTES_BYTES, generate, validate_request,
};
use inflexa_r_recipes::lock::{LockRequest, lock};
use inflexa_r_recipes::resolve::Origin;

/// An empty output directory that outlives the run, so that a test can count
/// what the run wrote.
/// The build requirements of each compiled package, as a recipe writes them.
const FIXED_BUILD: &str = "  build:\n  - ${{ compiler('c') }}\n  - ${{ compiler('cxx') }}\n  - ${{ compiler('fortran') }}\n  - make\n  - pkg-config\n  - patch\n";

fn out_dir() -> PathBuf {
    tempfile::tempdir().expect("tempdir").keep()
}

fn request() -> GenerateRequest {
    GenerateRequest {
        sources_path: None,
        lock_path: None,
        cran_roots: Vec::new(),
        bioc_roots: Vec::new(),
        github_roots: Vec::new(),
        repairs: Vec::new(),
        channel: None,
        corrections_path: None,
        out_dir: out_dir(),
    }
}

/// The path of the command: the checks of the request, then the run.
async fn run(request: &GenerateRequest, fake: &FakeFetch) -> Result<GenerateReport, RecipeError> {
    generate(&validate_request(request)?, fake).await
}

/// Lock the catalog of `sources`, then generate its recipes from the lock.
async fn run_catalog(sources: &str, fake: &FakeFetch) -> Result<GenerateReport, RecipeError> {
    let sources_path = sources_file(sources);
    let lock_path = sources_path.with_file_name("r-lock.json");
    lock(
        &LockRequest {
            sources_path: sources_path.clone(),
            lock_path: lock_path.clone(),
            update: Vec::new(),
            update_all: false,
        },
        fake,
    )
    .await?;
    let request = GenerateRequest {
        sources_path: Some(sources_path),
        lock_path: Some(lock_path),
        ..request()
    };
    run(&request, fake).await
}

fn usage(code: u8) -> ExitCode {
    ExitCode::from(code)
}

fn read(report: &GenerateReport, conda_name: &str) -> String {
    let written = report
        .written
        .iter()
        .find(|w| w.conda_name == conda_name)
        .unwrap_or_else(|| {
            panic!(
                "{conda_name} not written; got {:?}",
                report
                    .written
                    .iter()
                    .map(|w| &w.conda_name)
                    .collect::<Vec<_>>()
            )
        });
    std::fs::read_to_string(&written.path).expect("recipe.yaml")
}

/// The recipe as a YAML tree: the emitter folds a long line, so a test that
/// reads a value goes through the parse.
fn parse(recipe: &str) -> serde_json::Value {
    serde_saphyr::from_str(recipe).expect("valid YAML")
}

fn sorted_names(report: &GenerateReport) -> Vec<String> {
    let mut names: Vec<String> = report
        .written
        .iter()
        .map(|w| w.conda_name.clone())
        .collect();
    names.sort();
    names
}

/// The CRAN index with the records that a test needs, each with a synthetic
/// archive whose `MD5sum` the record carries.
fn mini_index(records: &[(&str, &str, bool)]) -> FakeFetch {
    let mut fake = FakeFetch::empty();
    let md5sums: Vec<String> = records
        .iter()
        .map(|(name, version, compiled)| {
            let description = format!(
                "Package: {name}\nTitle: T\nVersion: {version}\nDescription: D.\nLicense: MIT\n{}\n",
                if *compiled { "NeedsCompilation: yes\n" } else { "" }
            );
            let files: Vec<(&str, &str)> = if *compiled {
                vec![("src/x.c", "int x(void) { return 0; }\n")]
            } else {
                Vec::new()
            };
            let bytes = common::tarball_gz(name, &description, &files);
            fake.documents.insert(
                format!("https://cran.r-project.org/src/contrib/{name}_{version}.tar.gz"),
                bytes.clone(),
            );
            common::md5_hex(&bytes)
        })
        .collect();
    let index: Vec<(&str, &str, bool, &str)> = records
        .iter()
        .zip(&md5sums)
        .map(|((name, version, compiled), md5sum)| (*name, *version, *compiled, md5sum.as_str()))
        .collect();
    fake.documents
        .insert(INDEX_URLS[0].to_string(), common::packages_text(&index));
    fake
}

/// Spec: "V8 resolves to the static archive in the closure of an uncatalogued
/// package" and "The closure follows the three dependency fields".
#[tokio::test]
async fn the_seedmatchr_case_builds_v8_from_the_static_archive() {
    let fake = FakeFetch::seedmatchr();
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("tacazares/SeedMatchR@{SEEDMATCHR_COMMIT}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");

    assert!(
        report.resolved.is_empty(),
        "a commit ref resolves nothing: {:?}",
        report.resolved
    );
    let names = sorted_names(&report);
    for expected in [
        "r-seedmatchr",
        "r-gt",
        "r-juicyjuice",
        "r-v8",
        "r-rcpp",
        "r-jsonlite",
        "r-curl",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "{expected} missing from {names:?}"
        );
    }
    assert!(
        !names.contains(&"r-utils".to_string()),
        "base packages need no recipe"
    );
    for suggested in [
        "r-prroc",
        "r-igraph",
        "r-stringdb",
        "r-biomart",
        "r-ggseqlogo",
    ] {
        assert!(
            !names.contains(&suggested.to_string()),
            "Suggests is not a dependency: {names:?}"
        );
    }

    let v8 = read(&report, "r-v8");
    for (selector, sha256) in [
        (
            "linux and x86_64",
            "6b3c9b490ccb283a071a53a79ef7e71b4825ce7bde974bc714d131835563d8c6",
        ),
        (
            "linux and aarch64",
            "d28268e6629a8d68574d82b3d9720a77c9814fa35f7668d3ae1e29ce138f2e15",
        ),
    ] {
        assert!(
            v8.contains(&format!("- if: {selector}\n  then:\n  - url:\n")),
            "{v8}"
        );
        assert!(
            v8.contains(&format!(
                "    sha256: {sha256}\n    target_directory: .deps\n"
            )),
            "{v8}"
        );
    }
    assert!(
        v8.contains(
            "  script:\n  - export V8_PKG_CFLAGS=\"-I$PWD/.deps/include\"\n  - export V8_PKG_LIBS=\"-L$PWD/.deps/lib -lv8_monolith\"\n  - R CMD INSTALL .\n"
        ),
        "{v8}"
    );
    let parsed = parse(&v8);
    assert_eq!(
        parsed["source"][1]["then"][0]["url"][0],
        serde_json::json!(
            "https://github.com/jeroen/build-v8-static/releases/download/12.4.254.21/v8-debian-11-amd64.tar.gz"
        ),
        "{v8}"
    );
    assert_eq!(
        parsed["source"][2]["then"][0]["url"][0],
        serde_json::json!(
            "https://github.com/jeroen/build-v8-static/releases/download/12.4.254.21/v8-debian-11-arm64.tar.gz"
        ),
        "{v8}"
    );
    assert_eq!(
        parsed["build"]["script"][1],
        serde_json::json!("export V8_PKG_LIBS=\"-L$PWD/.deps/lib -lv8_monolith\""),
        "{v8}"
    );
    assert!(!v8.contains("DOWNLOAD_STATIC_LIBV8"), "{v8}");
    assert!(!v8.contains("libv8") && !v8.contains("icu"), "{v8}");
    assert!(
        v8.contains("  - https://cran.r-project.org/src/contrib/V8_8.3.0.tar.gz\n  - https://cran.r-project.org/src/contrib/Archive/V8/V8_8.3.0.tar.gz\n  sha256: "),
        "the archive is pinned: {v8}"
    );
    assert!(v8.contains(FIXED_BUILD), "{v8}");
    assert!(
        v8.contains("  host:\n  - r-base ==4.6.2\n  - r-rcpp >=0.12.12\n  - r-jsonlite >=1.0\n  - r-curl >=1.0\n  - zlib\n  run:\n  - r-base ==4.6.2\n  - r-rcpp >=0.12.12\n  - r-jsonlite >=1.0\n  - r-curl >=1.0\n"),
        "{v8}"
    );
    assert!(
        v8.contains("  dynamic_linking:\n    rpaths:\n    - lib/R/lib/\n    - lib/\n"),
        "{v8}"
    );
    assert!(
        v8.contains("tests:\n- script:\n  - R -e \"library('V8')\"\n"),
        "{v8}"
    );
    assert!(
        !report.unmapped.contains_key("V8"),
        "the override covers the v8 rule: {:?}",
        report.unmapped
    );

    let seedmatchr = read(&report, "r-seedmatchr");
    assert!(
        seedmatchr.contains("source:\n- git: https://github.com/tacazares/SeedMatchR\n  rev: 2fc0c4fba31e7306377488ac8b4c81d6445df5e2\n"),
        "{seedmatchr}"
    );
    assert!(seedmatchr.contains("  noarch: generic\n"), "{seedmatchr}");
    assert!(
        seedmatchr.contains("  - r-gt\n") && seedmatchr.contains("  - r-annotationhub >=3.6.0\n"),
        "{seedmatchr}"
    );

    let juicyjuice = read(&report, "r-juicyjuice");
    assert!(juicyjuice.contains("  - r-v8 >=4.2.0\n"), "{juicyjuice}");

    let rcpp = read(&report, "r-rcpp");
    assert!(
        rcpp.contains(FIXED_BUILD)
            && rcpp.contains("  host:\n  - r-base ==4.6.2\n  - zlib\n  run:\n"),
        "{rcpp}"
    );

    // `stringi` declares `License: file LICENSE`.
    let stringi = read(&report, "r-stringi");
    assert!(
        stringi.contains("  license: LicenseRef-stringi\n  license_file:\n  - LICENSE\n"),
        "{stringi}"
    );

    let report_text = report.to_string();
    assert!(
        report_text.contains("recipe r-v8 8.3.0 (arch)"),
        "{report_text}"
    );
    assert!(
        report_text.contains("recipe r-seedmatchr 2.0.0 (noarch)"),
        "{report_text}"
    );
}

/// Spec: "A GitHub root by branch pins the commit".
#[tokio::test]
async fn a_github_root_by_branch_pins_the_commit() {
    let mut fake = FakeFetch::empty();
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fake.add_github(
        "example/pkg/sub",
        commit,
        "Package: branchpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/pkg/commits/main".to_string(),
        common::github_commit_json(commit),
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec!["example/pkg/sub@main".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(
        report.resolved,
        [format!("example/pkg/sub@main -> {commit}")]
    );
    let recipe = read(&report, "r-branchpkg");
    assert!(
        recipe.contains(&format!(
            "source:\n- git: https://github.com/example/pkg\n  rev: {commit}\n"
        )),
        "{recipe}"
    );
}

/// A GitHub root that names a `subdir` reads the `DESCRIPTION` there and
/// enters the `subdir` in the build script.
#[tokio::test]
async fn a_github_root_with_a_subdir_enters_it() {
    let mut fake = FakeFetch::empty();
    let commit = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
    fake.add_github(
        "example/monorepo/pkg",
        commit,
        "Package: subpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats\n",
    )
    .has_src = true;
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/monorepo/pkg@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    let recipe = read(&report, "r-subpkg");
    assert!(
        recipe.contains(&format!(
            "source:\n- git: https://github.com/example/monorepo\n  rev: {commit}\n"
        )),
        "{recipe}"
    );
    assert!(
        recipe.contains(
            "  script:\n  - rm -f pkg/src/*.o pkg/src/*.so\n  - cd pkg && R CMD INSTALL .\n"
        ),
        "{recipe}"
    );
    assert!(recipe.contains("  - ${{ compiler('cxx') }}\n"), "{recipe}");
    assert_eq!(
        fake.origins(),
        [Origin::GitHub {
            repo: "example/monorepo".to_string(),
            subdir: Some("pkg".to_string()),
            commit: commit.to_string(),
        }],
        "the subdir goes into the origin that reads the DESCRIPTION"
    );
}

/// The build requirements of a compiled package are one fixed set: a `src`
/// entry makes a GitHub source compiled without `NeedsCompilation`, and
/// `r-base` brings BLAS and LAPACK, so the host lists neither.
#[tokio::test]
async fn a_github_source_with_src_gets_the_fixed_build_set() {
    let mut fake = FakeFetch::empty();
    let commit = "f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6";
    fake.add_github(
        "example/compiled",
        commit,
        "Package: compiled\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats\n",
    )
    .has_src = true;
    fake.add_github(
        "example/pure",
        commit,
        "Package: pure\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats\n",
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec![
                format!("example/compiled@{commit}"),
                format!("example/pure@{commit}"),
            ],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    let compiled = read(&report, "r-compiled");
    assert!(
        compiled.contains(FIXED_BUILD)
            && compiled.contains("  host:\n  - r-base ==4.6.2\n  - zlib\n  run:\n"),
        "{compiled}"
    );
    let pure = read(&report, "r-pure");
    assert!(
        pure.contains("  noarch: generic\n") && !pure.contains("compiler"),
        "{pure}"
    );
}

/// A GitHub root without a ref pins the commit of the default branch.
#[tokio::test]
async fn a_github_root_without_a_ref_pins_the_default_branch_commit() {
    let mut fake = FakeFetch::empty();
    let commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    fake.add_github(
        "example/pkg",
        commit,
        "Package: defaultpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/pkg".to_string(),
        common::github_repo_json("develop"),
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/pkg/commits/develop".to_string(),
        common::github_commit_json(commit),
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec!["example/pkg".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(
        report.resolved,
        [format!("example/pkg@develop -> {commit}")]
    );
}

/// Spec: "A name that two sources give is refused", for an ad hoc root next
/// to a GitHub root, next to another ad hoc root, next to a catalog list,
/// and for a GitHub entry next to a `[[git]]` entry.
#[tokio::test]
async fn a_root_and_another_source_of_one_name_are_refused() {
    let commit = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
    let mut fake = mini_index(&[("coda", "1.0", false)]);
    fake.add_github(
        "example/coda/r",
        commit,
        "Package: coda\nTitle: T\nVersion: 9.9\nDescription: D.\nLicense: MIT\n",
    );
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["coda".to_string()],
            github_roots: vec![format!("example/coda/r@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("CRAN and GitHub give coda");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "coda" && first == "--cran root coda" && second == "github root example/coda/r"
        ),
        "{err}"
    );

    let fake = mini_index(&[("alpha", "1.0", false)]);
    let out = out_dir().join("out");
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            bioc_roots: vec!["Alpha".to_string()],
            out_dir: out.clone(),
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("two roots give alpha");
    assert!(!out.exists(), "a refused request makes no --out");
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "Alpha" && first == "--cran root alpha" && second == "--bioc root Alpha"
        ),
        "{err}"
    );
    assert!(
        fake.requests().is_empty(),
        "the roots are compared before the network: {:?}",
        fake.requests()
    );

    let mut fake = mini_index(&[("coda", "1.0", false)]);
    fake.add_github(
        "example/coda",
        commit,
        "Package: coda\nTitle: T\nVersion: 9.9\nDescription: D.\nLicense: MIT\n",
    );
    let err = run_catalog(&format!(
                "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[git]]\nname = \"coda\"\nurl = \"https://git.bioconductor.org/packages/coda\"\ncommit = \"{commit}\"\n[[github]]\nrepo = \"example/coda\"\ncommit = \"{commit}\"\n"
            ), &fake)
    .await
    .expect_err("a git entry and a GitHub entry give coda");
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "coda" && first == "git" && second == "github entry example/coda"
        ),
        "{err}"
    );
    assert!(
        fake.requests()
            .iter()
            .all(|url| !url.contains("git.bioconductor.org")),
        "the GitHub entry is read first, and its name hits the name of the git entry before the git source is read: {:?}",
        fake.requests()
    );
    assert!(
        fake.origins().is_empty(),
        "the name checks come before the src check: {:?}",
        fake.origins()
    );
}

/// Spec: "Usage errors exit with code 2": a root that is not an R package
/// name.
#[tokio::test]
async fn a_root_that_is_not_an_r_package_name_is_a_usage_error() {
    let fake = FakeFetch::empty();
    for (request, name) in [
        (
            GenerateRequest {
                cran_roots: vec!["bad-name".to_string()],
                ..request()
            },
            "bad-name",
        ),
        (
            GenerateRequest {
                bioc_roots: vec!["a".to_string()],
                ..request()
            },
            "a",
        ),
    ] {
        let err = run(&request, &fake).await.expect_err("not a name");
        assert!(
            matches!(&err, RecipeError::Usage(text) if text == &format!("invalid root {name:?}: not an R package name")),
            "{err}"
        );
    }
    assert!(fake.requests().is_empty(), "nothing is fetched");
}

/// Spec: "A malformed record is refused with its position": a `DESCRIPTION`
/// without `Version` in an archive stops the run before any recipe is
/// written.
#[tokio::test]
async fn a_malformed_description_in_an_archive_writes_no_recipe() {
    let mut fake = mini_index(&[("alpha", "1.0", false), ("beta", "2.0", true)]);
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/beta_2.0.tar.gz".to_string(),
        common::tarball_gz(
            "beta",
            "Package: beta\nTitle: T\nDescription: D.\nLicense: MIT\n",
            &[("src/x.c", "int x(void) { return 0; }\n")],
        ),
    );
    let out = out_dir();
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string(), "beta".to_string()],
            out_dir: out.clone(),
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the DESCRIPTION has no Version");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    let text = err.to_string();
    assert!(
        text.contains("invalid https://cran.r-project.org/src/contrib/beta_2.0.tar.gz/DESCRIPTION: record \"beta\": missing Version"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_dir(&out).expect("out dir").count(),
        0,
        "no recipe is written"
    );
}

/// Spec: "A text that is almost a known license fails the run" and "An unknown text in the install of
/// a user".
#[tokio::test]
async fn an_unknown_license_fails_the_catalog_and_not_the_install_of_a_user() {
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let description = |name: &str, license: &str| {
        format!("Package: {name}\nTitle: T\nVersion: 2.0\nDescription: D.\nLicense: {license}\n")
    };
    let mut fake = FakeFetch::empty();
    let mut records = Vec::new();
    for (name, license) in [
        ("beta", "Free for academic use"),
        ("named", "GPL-3 + file TERMS"),
        ("clear", "MIT + file LICENSE"),
    ] {
        let files = [
            ("LICENSE", "Ask us.\n"),
            ("TERMS", "No war.\n"),
            ("inst/COPYING", "x"),
        ];
        let archive = common::tarball_gz(name, &description(name, license), &files);
        records.push((name, common::md5_hex(&archive)));
        let url = format!("https://cran.r-project.org/src/contrib/{name}_2.0.tar.gz");
        fake.documents.insert(url, archive);
    }
    let records: Vec<_> = records
        .iter()
        .map(|(name, md5)| (*name, "2.0", false, md5.as_str()))
        .collect();
    fake.documents
        .insert(INDEX_URLS[0].to_string(), common::packages_text(&records));
    let source = fake.add_github("me/repo", commit, &description("mine", "file COPYING"));
    source
        .files
        .insert("COPYING".to_string(), b"Caf\xe9".to_vec());
    source
        .files
        .insert("LICENSE".to_string(), b"not named".to_vec());

    let report = run(
        &GenerateRequest {
            cran_roots: ["beta", "named", "clear"].map(str::to_string).to_vec(),
            github_roots: vec![format!("me/repo@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("a person decides");
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    let packages = json["packages"].as_array().expect("packages").iter();
    let licenses: Vec<_> = packages
        .map(|of| (of["name"].clone(), of["license"].clone()))
        .collect();
    let file = |name: &str, text: &str| serde_json::json!([{ "name": name, "text": text }]);
    for (name, stated, files) in [
        (
            "r-beta",
            "Free for academic use",
            file("LICENSE", "Ask us.\n"),
        ),
        ("r-clear", "MIT + file LICENSE", serde_json::json!([])),
        ("r-mine", "file COPYING", file("COPYING", "Caf\u{fffd}")),
        ("r-named", "GPL-3 + file TERMS", file("TERMS", "No war.\n")),
    ] {
        let license = serde_json::json!({ "stated": stated, "files": files });
        assert!(
            licenses.contains(&(name.into(), license)),
            "{name}: {licenses:?}"
        );
    }
    let recipe = parse(&read(&report, "r-beta"));
    assert_eq!(recipe["about"]["license"], "LicenseRef-beta");

    let err = run_catalog(
        "bioconductor = \"3.24\"\ncran = [\"beta\"]\nbioc = []\n",
        &fake,
    )
    .await
    .expect_err("the text names no license");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert_eq!(
        err.to_string(),
        "beta: License \"Free for academic use\": \"Free for academic use\" has no SPDX mapping"
    );
}

/// Spec: "A moved tag is refused".
#[tokio::test]
async fn a_moved_tag_is_refused() {
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
        "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/pkg/commits/v1.0".to_string(),
        common::github_commit_json("b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2"),
    );
    let err = run_catalog("bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[github]]\nrepo = \"example/pkg\"\ntag = \"v1.0\"\ncommit = \"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1\"\n", &fake)
    .await
    .expect_err("the tag moved");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string().contains(
            "github entry example/pkg: refs/tags/v1.0 resolves to b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2, not a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1"
        ),
        "{err}"
    );
}

/// Spec: "A name that two sources give is refused", with the GitHub names
/// that `check-r-sources` cannot see.
#[tokio::test]
async fn a_name_that_two_sources_give_is_refused() {
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
        "Package: numbat\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.add_github(
        "example/copy",
        "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3",
        "Package: Numbat\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    let sources = "bioconductor = \"3.24\"\ncran = [\"Numbat\"]\nbioc = []\n[[github]]\nrepo = \"example/pkg\"\ncommit = \"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1\"\n[[github]]\nrepo = \"example/copy\"\ncommit = \"c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3\"\n";
    let err = run_catalog(sources, &fake)
        .await
        .expect_err("CRAN and a GitHub entry give numbat");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "numbat" && first == "cran" && second == "github entry example/pkg"
        ),
        "{err}"
    );
    assert!(
        fake.requests().iter().all(|url| !url.contains(".tar.gz")),
        "no archive downloads after the refusal: {:?}",
        fake.requests()
    );

    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
        "Package: numbat\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.add_github(
        "example/copy/r",
        "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3",
        "Package: numbat\nTitle: T\nVersion: 2.0\nDescription: D.\nLicense: MIT\n",
    );
    let err = run_catalog("bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[github]]\nrepo = \"example/pkg\"\ncommit = \"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1\"\n[[github]]\nrepo = \"example/copy\"\nsubdir = \"r\"\ncommit = \"c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3\"\n", &fake)
    .await
    .expect_err("two GitHub entries give numbat");
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "numbat" && first == "github entry example/pkg" && second == "github entry example/copy/r"
        ),
        "{err}"
    );
}

/// Spec: "A dependency that no source gives fails the run".
#[tokio::test]
async fn a_dependency_that_no_source_gives_fails_the_run() {
    let mut fake = mini_index(&[("alpha", "1.0", false), ("beta", "2.0", false)]);
    let records = [("alpha", "1.0", false), ("beta", "2.0", false)];
    let mut text = String::new();
    for (name, version, _) in records {
        let imports = match name {
            "alpha" => "beta, nowhere",
            _ => "missing",
        };
        text.push_str(&format!(
            "Package: {name}\nVersion: {version}\nImports: {imports}\nLicense: MIT\nMD5sum: 00000000000000000000000000000000\nNeedsCompilation: no\n\n"
        ));
    }
    fake.documents
        .insert(INDEX_URLS[0].to_string(), common::gzip(text.as_bytes()));
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("unresolved");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string().contains(
            "no source gives these R packages: missing (needed by beta); nowhere (needed by alpha)"
        ),
        "{err}"
    );
}

/// A root is matched without regard to case, as the catalog lists `Rcpp`
/// and `Matrix`.
#[tokio::test]
async fn a_root_is_matched_without_regard_to_case() {
    let fake = mini_index(&[("AlphaPkg", "1.0", false)]);
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["ALPHAPKG".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-alphapkg"]);
    assert_eq!(report.written[0].version, "1.0");
}

/// Spec: "A malformed record is refused with its position".
#[tokio::test]
async fn a_malformed_record_fails_and_names_the_file_and_the_record() {
    let mut fake = FakeFetch::empty();
    fake.documents.insert(
        INDEX_URLS[0].to_string(),
        common::gzip(b"Package: alpha\nImports: stats\nLicense: MIT\n\n"),
    );
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the record has no Version");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string()
            .contains("invalid CRAN PACKAGES: record \"alpha\": missing Version"),
        "{err}"
    );
}

/// Spec: "A package that the channel has is skipped", "A package with
/// another version is written", "A package built for one architecture only is
/// written", and "A channel subdir that answers 404 is empty".
#[tokio::test]
async fn the_channel_skips_the_packages_it_has() {
    let fake = mini_index(&[
        ("alpha", "1.0", false),
        ("beta", "2.0", true),
        ("gamma", "3.0", true),
    ]);
    let mut fake = fake;
    let repodata = |packages: &[(&str, &str, &str)]| {
        let mut json = serde_json::json!({
            "info": {"subdir": "x"},
            "packages": {},
            "packages.conda": {},
            "repodata_version": 1
        });
        for (name, version, build) in packages {
            json["packages"][format!("{name}-{version}-{build}.tar.bz2")] = serde_json::json!({
                "name": name,
                "version": version,
                "build": build,
                "build_number": 0,
                "depends": [],
                "subdir": "x"
            });
        }
        json.to_string()
    };
    fake.documents.insert(
        "https://packages.example.test/noarch/repodata.json".to_string(),
        repodata(&[("r-alpha", "1.0", "r46_0"), ("r-gamma", "2.9", "r46_0")]).into_bytes(),
    );
    fake.documents.insert(
        "https://packages.example.test/linux-64/repodata.json".to_string(),
        repodata(&[("r-beta", "2.0", "r46h1234_0")]).into_bytes(),
    );
    // linux-aarch64 answers 404.
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()],
            channel: Some("https://packages.example.test".to_string()),
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(
        report.skipped,
        ["r-alpha"],
        "noarch alpha is in the channel"
    );
    assert_eq!(
        sorted_names(&report),
        ["r-beta", "r-gamma"],
        "beta is in linux-64 only and gamma has another version"
    );
    assert!(
        fake.requests()
            .contains(&"https://packages.example.test/linux-aarch64/repodata.json".to_string()),
        "{:?}",
        fake.requests()
    );
}

/// `rtop` (compiled) needs `rmid` (noarch), `rmid` needs `rlow` (compiled), and `rlow` needs `rhdr`
/// (noarch). Each edge is in a different field.
fn chain_index() -> FakeFetch {
    let mut fake = FakeFetch::empty();
    let mut index = String::new();
    for (name, needs, compiled) in [
        ("rhdr", "Imports: stats", false),
        ("rlow", "LinkingTo: rhdr", true),
        ("rmid", "Depends: rlow", false),
        ("rtop", "Imports: rmid", true),
    ] {
        let needs_compilation = if compiled { "yes" } else { "no" };
        let record = format!(
            "Package: {name}\nVersion: 1.0-2\n{needs}\nLicense: MIT\nNeedsCompilation: {needs_compilation}\n"
        );
        let files: &[(&str, &str)] = if compiled {
            &[("src/x.c", "int x(void) { return 0; }\n")]
        } else {
            &[]
        };
        let description = format!("{record}Title: T\nDescription: D.\n");
        let bytes = common::tarball_gz(name, &description, files);
        index.push_str(&format!("{record}MD5sum: {}\n\n", common::md5_hex(&bytes)));
        fake.documents.insert(
            format!("https://cran.r-project.org/src/contrib/{name}_1.0-2.tar.gz"),
            bytes,
        );
    }
    fake.documents
        .insert(INDEX_URLS[0].to_string(), common::gzip(index.as_bytes()));
    fake
}

/// The plan of the DAG CI reads the output of this command. The recipe of `rmid` has the edge to
/// `rlow`, and `rmid` is live in the channel.
#[tokio::test]
async fn the_build_order_keeps_an_edge_through_a_package_that_the_channel_has() {
    let fake = chain_index();
    let request = GenerateRequest {
        cran_roots: vec!["rtop".to_string()],
        ..request()
    };
    run(&request, &fake).await.expect("generates");

    let tmp = tempfile::tempdir().expect("tempdir");
    let noarch = tmp.path().join("channel/noarch");
    std::fs::create_dir_all(&noarch).expect("mkdir");
    let repodata = serde_json::json!({
        "info": {"subdir": "noarch"},
        "packages": {},
        "packages.conda": {"r-rmid-1.0_2-r46_0.conda": {
            "name": "r-rmid", "version": "1.0_2", "build": "r46_0", "build_number": 0,
            "depends": ["r-rlow"], "subdir": "noarch", "sha256": "0".repeat(64)
        }},
        "repodata_version": 1
    });
    std::fs::write(noarch.join("repodata.json"), repodata.to_string()).expect("repodata");
    let channel = format!("file://{}", tmp.path().join("channel").display());
    let (plan, recipes) = compute_plan(&request.out_dir, &channel, None, None)
        .await
        .expect("plan");
    let plan_dir = tmp.path().join("plan");
    write_plan_outputs(&plan_dir, &plan, &recipes).expect("plan outputs");
    let order = read_build_order(&plan_dir.join("recipes-linux-64")).expect("build order");
    assert_eq!(
        order.waves,
        [["r-rhdr"], ["r-rlow"], ["r-rtop"]],
        "r-rmid is live, thus it is not in the plan, and its need stays"
    );
}

/// Each file of `dir` with its content, by its path under `dir`.
fn tree(dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut files = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).expect("read a directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let text = std::fs::read_to_string(&path).expect("read a file");
                let name = path.strip_prefix(dir).expect("under the directory");
                files.insert(name.to_path_buf(), text);
            }
        }
    }
    files
}

const CHANNEL: &str = "https://packages.example.test";

/// Make a channel with `version` of each package in its subdirs: at `dir` for `dag-plan`, and at
/// `CHANNEL` for `generate`.
fn write_channel(fake: &mut FakeFetch, dir: &Path, version: &str, packages: &[(&str, &[&str])]) {
    let builds: Vec<(&str, &str, u64)> = packages
        .iter()
        .flat_map(|(name, subdirs)| subdirs.iter().map(|subdir| (*name, *subdir, 0)))
        .collect();
    write_builds(fake, dir, version, &builds);
}

/// `write_channel` with `(name, subdir, build number)` for each archive.
fn write_builds(fake: &mut FakeFetch, dir: &Path, version: &str, builds: &[(&str, &str, u64)]) {
    for subdir in ["noarch", "linux-64", "linux-aarch64"] {
        let mut records = serde_json::Map::new();
        for (name, _, number) in builds.iter().filter(|(_, of, _)| *of == subdir) {
            let record = serde_json::json!({
                "name": name, "version": version, "build": format!("r46_{number}"),
                "build_number": number, "depends": [], "subdir": subdir, "sha256": "0".repeat(64)
            });
            records.insert(format!("{name}-{version}-r46_{number}.conda"), record);
        }
        let repodata = serde_json::json!({
            "info": {"subdir": subdir}, "packages": {}, "packages.conda": records,
            "repodata_version": 1
        })
        .to_string();
        std::fs::create_dir_all(dir.join(subdir)).expect("mkdir");
        std::fs::write(dir.join(subdir).join("repodata.json"), &repodata).expect("repodata");
        fake.documents.insert(
            format!("{CHANNEL}/{subdir}/repodata.json"),
            repodata.into_bytes(),
        );
    }
}

/// Lock the catalog with the root `rtop`, and give the paths of the sources and of the lock.
async fn lock_chain(fake: &FakeFetch) -> (PathBuf, PathBuf) {
    let sources_path = sources_file("bioconductor = \"3.24\"\ncran = [\"rtop\"]\nbioc = []\n");
    let lock_path = sources_path.with_file_name("r-lock.json");
    let request = LockRequest {
        sources_path: sources_path.clone(),
        lock_path: lock_path.clone(),
        update: Vec::new(),
        update_all: false,
    };
    lock(&request, fake).await.expect("locks");
    (sources_path, lock_path)
}

/// Spec: "The plan is the same without the recipes of the published packages", for each state of the
/// channel: a package is absent, has an earlier version, is there, or is there for one architecture.
#[tokio::test]
async fn the_plan_is_the_same_without_the_recipes_of_the_published_packages() {
    const NOARCH: [&[&str]; 2] = [&[], &["noarch"]];
    const COMPILED: [&[&str]; 4] = [
        &[],
        &["linux-64"],
        &["linux-aarch64"],
        &["linux-64", "linux-aarch64"],
    ];
    let mut fake = chain_index();
    let tmp = tempfile::tempdir().expect("tempdir");
    let (sources_path, lock_path) = lock_chain(&fake).await;
    let request = |out: &str, channel: Option<&str>| GenerateRequest {
        sources_path: Some(sources_path.clone()),
        lock_path: Some(lock_path.clone()),
        channel: channel.map(str::to_string),
        out_dir: tmp.path().join(out),
        ..request()
    };
    let all = request("all", None);
    run(&all, &fake).await.expect("generates");

    let mut states = Vec::new();
    for low in COMPILED {
        for mid in NOARCH {
            for top in COMPILED {
                for hdr in NOARCH {
                    for version in ["1.0_2", "0.9"] {
                        states.push((
                            version,
                            [
                                ("r-rhdr", hdr),
                                ("r-rlow", low),
                                ("r-rmid", mid),
                                ("r-rtop", top),
                            ],
                        ));
                    }
                }
            }
        }
    }
    for (case, (version, packages)) in states.iter().enumerate() {
        let channel_dir = tmp.path().join(format!("channel-{case}"));
        write_channel(&mut fake, &channel_dir, version, packages);

        let new = request(&format!("new-{case}"), Some(CHANNEL));
        let report = run(&new, &fake).await.expect("generates");
        let published = |name: &str, subdirs: &[&str]| {
            *version == "1.0_2"
                && subdirs.len()
                    == if ["r-rhdr", "r-rmid"].contains(&name) {
                        1
                    } else {
                        2
                    }
        };
        let expected: Vec<&str> = packages
            .iter()
            .filter(|(name, subdirs)| !published(name, subdirs))
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(sorted_names(&report), expected, "{version} {packages:?}");

        let url = format!("file://{}", channel_dir.display());
        let mut plans = Vec::new();
        for (out, recipes_dir, r_lock) in [
            ("plan-all", &all.out_dir, None),
            ("plan-new", &new.out_dir, Some(lock_path.as_path())),
        ] {
            let (plan, recipes) = compute_plan(recipes_dir, &url, None, r_lock)
                .await
                .expect("plan");
            let plan_dir = tmp.path().join(format!("{out}-{case}"));
            write_plan_outputs(&plan_dir, &plan, &recipes).expect("plan outputs");
            plans.push(tree(&plan_dir));
        }
        assert!(plans[0].contains_key(Path::new("plan.json")));
        assert_eq!(plans[0], plans[1], "{version} {packages:?}");
    }
}

/// Spec: "A published version keeps its kind": `rmid` is `noarch` now, and `rtop` is compiled now.
#[tokio::test]
async fn a_published_version_keeps_its_kind() {
    const BOTH: &[&str] = &["linux-64", "linux-aarch64"];
    let mut fake = chain_index();
    let (sources_path, lock_path) = lock_chain(&fake).await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let channel_dir = tmp.path().join("channel");
    write_channel(
        &mut fake,
        &channel_dir,
        "1.0_2",
        &[
            ("r-rhdr", &["noarch"]),
            ("r-rlow", BOTH),
            ("r-rmid", BOTH),
            ("r-rtop", &["noarch"]),
        ],
    );
    let new = GenerateRequest {
        sources_path: Some(sources_path),
        lock_path: Some(lock_path.clone()),
        channel: Some(CHANNEL.to_string()),
        ..request()
    };
    let report = run(&new, &fake).await.expect("generates");
    assert_eq!(sorted_names(&report), Vec::<String>::new());

    let url = format!("file://{}", channel_dir.display());
    let (plan, _) = compute_plan(&new.out_dir, &url, None, Some(&lock_path))
        .await
        .expect("plan");
    assert!(!plan.has_work, "{:?}", plan.targets);
}

/// Spec: "Only the corrected package builds again" and "A build number that goes down". The channel
/// has each other package of the lock. `dag-plan` gets the output of `generate`, as in `packages.yml`.
#[tokio::test]
async fn a_correction_builds_only_its_package_beside_the_published_one() {
    const X64: &str = "linux-64";
    const ARM64: &str = "linux-aarch64";
    /// `(version, build number)` of `r-rlow`.
    type Rows<'a> = Option<&'a [(&'a str, u64)]>;
    /// `(subdir, build number)` of `r-rlow` in the channel.
    type Builds<'a> = &'a [(&'a str, u64)];
    /// The targets that build `r-rlow`, or the end of the error.
    type Expected<'a> = Result<&'a [&'a str], &'a str>;
    const BOTH: &[&str] = &[X64, ARM64];
    let row: Rows<'_> = Some(&[("1.0-2", 1)]);
    let first: Builds<'_> = &[(X64, 0), (ARM64, 0)];
    let cases: &[(&str, Rows<'_>, Builds<'_>, Expected<'_>)] = &[
        ("published", row, first, Ok(BOTH)),
        ("conda-version", Some(&[("1.0_2", 1)]), first, Ok(BOTH)),
        ("not-published", row, &[], Ok(BOTH)),
        (
            "second",
            Some(&[("1.0-2", 2)]),
            &[(X64, 0), (X64, 1), (ARM64, 0), (ARM64, 1)],
            Ok(BOTH),
        ),
        (
            "corrected-on-one",
            row,
            &[(X64, 0), (X64, 1), (ARM64, 0)],
            Ok(&[ARM64]),
        ),
        // The highest number is not the last one of the index.
        (
            "corrected",
            Some(&[("1.0-2", 10)]),
            &[(X64, 10), (X64, 9), (ARM64, 10), (ARM64, 9)],
            Ok(&[]),
        ),
        ("no-row", Some(&[]), first, Ok(&[])),
        ("other-version", Some(&[("0.9", 1)]), first, Ok(&[])),
        (
            "lower",
            row,
            &[(X64, 2), (ARM64, 2)],
            Err("corrections.toml gives 1, and the channel has 2"),
        ),
        (
            "row-is-gone",
            Some(&[]),
            &[(X64, 0), (X64, 1), (ARM64, 0)],
            Err("corrections.toml gives 0, and the channel has 1"),
        ),
        // A run without `corrections.toml`.
        ("no-file", None, &[(X64, 0), (X64, 1), (ARM64, 1)], Ok(&[])),
    ];
    let mut fake = chain_index();
    let (sources_path, lock_path) = lock_chain(&fake).await;
    let tmp = tempfile::tempdir().expect("tempdir");
    for (case, rows, builds, expected) in cases {
        let channel_dir = tmp.path().join(format!("channel-{case}"));
        let mut channel = vec![
            ("r-rhdr", "noarch", 0),
            ("r-rmid", "noarch", 0),
            ("r-rtop", X64, 0),
            ("r-rtop", ARM64, 0),
        ];
        channel.extend(
            builds
                .iter()
                .map(|(subdir, number)| ("r-rlow", *subdir, *number)),
        );
        write_builds(&mut fake, &channel_dir, "1.0_2", &channel);
        let corrections_path = rows.map(|rows| {
            let text: String = rows
                .iter()
                .map(|(version, number)| {
                    format!(
                        "[[correction]]\npackage = \"r-rlow\"\nversion = \"{version}\"\nbuild = {number}\nreason = \"A defect\"\n"
                    )
                })
                .collect();
            let path = tmp.path().join(format!("{case}.toml"));
            std::fs::write(&path, text).expect("corrections.toml");
            path
        });
        let request = GenerateRequest {
            sources_path: Some(sources_path.clone()),
            lock_path: Some(lock_path.clone()),
            channel: Some(CHANNEL.to_string()),
            corrections_path,
            out_dir: tmp.path().join(format!("recipes-{case}")),
            ..request()
        };
        let report = run(&request, &fake).await;
        let targets = match expected {
            Ok(targets) => targets,
            Err(expected) => {
                let err = report.expect_err(case).to_string();
                let expected = format!("the build number of r-rlow 1.0_2 goes down: {expected}");
                assert!(err.contains(&expected), "{case}: {err}");
                continue;
            }
        };
        let report = report.expect(case);
        let written: &[&str] = if targets.is_empty() { &[] } else { &["r-rlow"] };
        assert_eq!(sorted_names(&report), written, "{case}");
        for name in written {
            let number = &parse(&read(&report, name))["build"]["number"];
            let row = rows.expect("the rows")[0].1;
            assert_eq!(number.as_u64(), Some(row), "{case}");
        }
        let url = format!("file://{}", channel_dir.display());
        let (plan, _) = compute_plan(&request.out_dir, &url, None, Some(&lock_path))
            .await
            .expect(case);
        for (target, planned) in [
            (X64, plan.targets.linux_64),
            (ARM64, plan.targets.linux_aarch64),
        ] {
            let builds = targets.contains(&target);
            assert_eq!(!planned.is_empty(), builds, "{case}, {target}: {planned:?}");
            assert!(planned.iter().all(|name| name == "r-rlow"), "{planned:?}");
        }
    }
}

/// Spec: "Another network error fails the run".
#[tokio::test]
async fn a_channel_network_error_fails_the_run() {
    let mut fake = mini_index(&[("alpha", "1.0", false)]);
    fake.failing.push((
        "https://packages.example.test/".to_string(),
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
    ));
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            channel: Some("https://packages.example.test/t/tok3n/ch?key=s3cret".to_string()),
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the channel fails");
    assert_eq!(err.exit_code(), usage(EXIT_NETWORK));
    assert!(
        matches!(&err, RecipeError::Network { target, .. } if target == "https://packages.example.test"),
        "{err}"
    );
    assert!(err.to_string().contains("500"), "{err}");
    assert!(
        !err.to_string().contains("tok3n") && !err.to_string().contains("s3cret"),
        "the error names the channel by its origin: {err}"
    );
}

/// Spec: "A `--cran` root that the CRAN index lacks falls back to the newest
/// archive".
#[tokio::test]
async fn a_cran_root_absent_from_the_index_comes_from_the_archive() {
    let mut fake = FakeFetch::empty();
    let listing = "<a href=\"?C=N;O=D\">name</a> <a href=\"../\">Parent</a> <a href=\"RPMM_1.0.1.tar.gz\">RPMM_1.0.1.tar.gz</a> <a href=\"RPMM_1.25.tar.gz\">RPMM_1.25.tar.gz</a> <a href=\"PACKAGES.rds\">rds</a>";
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/Archive/RPMM/".to_string(),
        listing.as_bytes().to_vec(),
    );
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/Archive/RPMM/RPMM_1.25.tar.gz".to_string(),
        common::tarball_gz(
            "RPMM",
            "Package: RPMM\nTitle: T\nVersion: 1.25\nDescription: D.\nLicense: GPL (>= 2)\nImports: stats\n",
            &[("src/c.c", "int c(void) { return 0; }\n")],
        ),
    );
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["RPMM".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(
        report.archives,
        ["RPMM -> RPMM_1.25.tar.gz"],
        "the newest archive wins"
    );
    let recipe = read(&report, "r-rpmm");
    assert!(
        recipe.contains(
            "  - https://cran.r-project.org/src/contrib/Archive/RPMM/RPMM_1.25.tar.gz\n  sha256: "
        ),
        "{recipe}"
    );
    assert!(
        recipe.contains("  version: \"1.25\"\n"),
        "the version stays a string: {recipe}"
    );
    assert!(report.to_string().contains("recipe r-rpmm 1.25 (arch)"));
    let recipe = report.packages[0].recipe.as_ref().expect("a recipe");
    // Two files with a header and one block each, and the end marker.
    assert_eq!(recipe.unpacked, Some(6 * 512));
}

/// Spec: "A source archive that unpacks to more than 1 GiB" and "A source archive over the unpacked
/// limit".
#[tokio::test]
async fn a_source_archive_can_unpack_to_eight_gibibytes() {
    /// `reactome.db` 1.96.0.
    const REACTOME: usize = 1_431_625_728;
    let description =
        "Package: big\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: file LICENSE\n";
    let small = common::tarball_gz("big", description, &[("LICENSE", "Only for tests.\n")]);
    let size = common::gunzip(&small).len();
    // The large file comes before each file that the run reads.
    let large = common::with_large_file(&small, "big", REACTOME - 512 - size);
    let too_large = common::with_zeros(small, (8 << 30) + 1 - size);
    for (archive, is_refused) in [(large, false), (too_large, true)] {
        let mut fake = FakeFetch::empty();
        let index = common::packages_text(&[("big", "1.0", false, &common::md5_hex(&archive))]);
        fake.documents.insert(INDEX_URLS[0].to_string(), index);
        fake.documents.insert(
            "https://cran.r-project.org/src/contrib/big_1.0.tar.gz".to_string(),
            archive,
        );
        let request = GenerateRequest {
            cran_roots: vec!["big".to_string()],
            ..request()
        };
        let result = run(&request, &fake).await;
        if is_refused {
            let err = result.expect_err("too large");
            assert_eq!(err.exit_code(), ExitCode::from(EXIT_USAGE), "{err}");
            let expected = "it unpacks to more than 8 GiB";
            assert!(err.to_string().contains(expected), "{err}");
            assert!(!request.out_dir.join("r-big").exists());
        } else {
            let report = result.expect("generates");
            let recipe = report.packages[0].recipe.as_ref().expect("a recipe");
            assert_eq!(recipe.unpacked, Some(REACTOME as u64));
            assert_eq!(recipe.license.files.len(), 1, "{:?}", recipe.license);
        }
    }
}

/// A `[[git]]` source reads its `DESCRIPTION` at the commit through a
/// shallow git fetch, enters its `subdir`, and pins the commit. Its `src`
/// entry makes it compiled without `NeedsCompilation`. Spec: "A git source
/// pins the commit".
#[tokio::test]
async fn a_git_source_reads_the_description_at_the_commit() {
    let mut fake = FakeFetch::empty();
    let url = "https://git.bioconductor.org/packages/gitpkg";
    let commit = fake.add_git_repo(
        url,
        &[
            ("pkg/DESCRIPTION", b"Package: gitpkg\nTitle: T\nVersion: 0.9.1\nDescription: D.\nLicense: MIT\nImports: stats\n"),
            ("pkg/src/a.cpp", b"int a() { return 0; }\n"),
        ],
    );
    let report = run_catalog(&format!(
                "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[git]]\nname = \"gitpkg\"\nurl = \"{url}\"\ncommit = \"{commit}\"\nsubdir = \"pkg\"\n"
            ), &fake)
    .await
    .expect("generates");
    let recipe = read(&report, "r-gitpkg");
    assert!(
        recipe.contains(&format!("source:\n- git: {url}\n  rev: {commit}\n")),
        "{recipe}"
    );
    assert!(
        recipe.contains(
            "  script:\n  - rm -f pkg/src/*.o pkg/src/*.so\n  - cd pkg && R CMD INSTALL .\n"
        ),
        "{recipe}"
    );
    assert!(recipe.contains(FIXED_BUILD), "{recipe}");
    assert!(recipe.contains("  version: \"0.9.1\"\n"), "{recipe}");
}

/// A `[[git]]` entry whose `DESCRIPTION` names another package is refused.
#[tokio::test]
async fn a_git_entry_whose_description_names_another_package_is_refused() {
    let mut fake = FakeFetch::empty();
    let url = "https://git.bioconductor.org/packages/other";
    let commit = fake.add_git_repo(
        url,
        &[(
            "DESCRIPTION",
            b"Package: other\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
        )],
    );
    let err = run_catalog(&format!(
                "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[git]]\nname = \"declared\"\nurl = \"{url}\"\ncommit = \"{commit}\"\n"
            ), &fake)
    .await
    .expect_err("the name differs");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string()
            .contains("git entry declared: DESCRIPTION names package \"other\", not \"declared\""),
        "{err}"
    );
}

/// A `Remotes:` entry gives a dependency that no index gives.
#[tokio::test]
async fn a_remotes_entry_gives_a_missing_dependency() {
    let mut fake = FakeFetch::empty();
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/orphan\n",
    );
    let orphan_commit = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    fake.add_github(
        "example/orphan",
        orphan_commit,
        "Package: orphanpkg\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/orphan".to_string(),
        common::github_repo_json("main"),
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/orphan/commits/main".to_string(),
        common::github_commit_json(orphan_commit),
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-orphanpkg", "r-rootpkg"]);
    assert_eq!(
        report.resolved,
        [format!(
            "example/orphan -> {orphan_commit} (through Remotes)"
        )]
    );
    let orphan = read(&report, "r-orphanpkg");
    assert!(
        orphan.contains(&format!(
            "- git: https://github.com/example/orphan\n  rev: {orphan_commit}\n"
        )),
        "{orphan}"
    );
    assert!(read(&report, "r-rootpkg").contains("  - r-orphanpkg\n"));
}

/// `monocle3` names `github::bnprks/BPCells/r`. One repository can hold two packages.
#[tokio::test]
async fn a_remotes_entry_can_name_a_subfolder() {
    let mut fake = FakeFetch::empty();
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: one, two\nRemotes: github::example/mono/r, two=github::example/mono/pkgs/two@v2, Example/Mono/r\n",
    );
    let main = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    let tag = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
    for (place, commit, name) in [
        ("example/mono/r", main, "one"),
        ("example/mono/pkgs/two", tag, "two"),
    ] {
        fake.add_github(
            place,
            commit,
            &format!("Package: {name}\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n"),
        );
    }
    fake.documents.insert(
        "https://api.github.com/repos/example/mono".to_string(),
        common::github_repo_json("main"),
    );
    for (reference, commit) in [("main", main), ("v2", tag)] {
        fake.documents.insert(
            format!("https://api.github.com/repos/example/mono/commits/{reference}"),
            common::github_commit_json(commit),
        );
    }
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-one", "r-rootpkg", "r-two"]);
    let requests = fake.requests();
    let twice = |url: &String| url.contains("Example/Mono");
    assert!(!requests.iter().any(twice), "{requests:?}");
    assert_eq!(
        report.resolved,
        [
            format!("example/mono/pkgs/two -> {tag} (through Remotes)"),
            format!("example/mono/r -> {main} (through Remotes)"),
        ]
    );
    for (name, commit, folder) in [("r-one", main, "r"), ("r-two", tag, "pkgs/two")] {
        let recipe = read(&report, name);
        for part in [
            format!("- git: https://github.com/example/mono\n  rev: {commit}\n"),
            format!("  script:\n  - cd {folder} && R CMD INSTALL"),
        ] {
            assert!(recipe.contains(&part), "{part:?}\n{recipe}");
        }
    }
}

/// Spec: "Another network error fails the run": only the answer for the ref says that an entry has no
/// source. The error names what the run knew then.
#[tokio::test]
async fn a_remote_that_fails_with_a_network_error_fails_the_run() {
    use reqwest::StatusCode;
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let api = "https://api.github.com/repos/example/orphan";
    let place = "example/orphan/r";
    let at_commit = format!("{place}@{commit}");
    for (url, status, label) in [
        (api, StatusCode::INTERNAL_SERVER_ERROR, place),
        (api, StatusCode::CONFLICT, place),
        (
            "https://github.com/example/orphan/r",
            StatusCode::CONFLICT,
            &at_commit,
        ),
        (
            "https://github.com/example/orphan/has_src",
            StatusCode::INTERNAL_SERVER_ERROR,
            &at_commit,
        ),
    ] {
        let mut fake = FakeFetch::empty();
        fake.add_github(
            "example/root",
            commit,
            "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/orphan/r\n",
        );
        fake.add_github(
            place,
            commit,
            "Package: orphanpkg\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
        );
        fake.documents
            .insert(api.to_string(), common::github_repo_json("main"));
        fake.documents.insert(
            format!("{api}/commits/main"),
            common::github_commit_json(commit),
        );
        fake.failing.push((url.to_string(), status));
        let err = run(
            &GenerateRequest {
                github_roots: vec![format!("example/root@{commit}")],
                ..request()
            },
            &fake,
        )
        .await
        .expect_err("the remote fails");
        assert_eq!(err.exit_code(), usage(EXIT_NETWORK));
        assert!(
            matches!(&err, RecipeError::Network { target, .. } if target == label),
            "{url} {status}: {err}"
        );
    }
}

/// Each `DESCRIPTION` stays for the later rounds, thus all of them together have a limit.
#[tokio::test]
async fn the_descriptions_of_the_remotes_have_a_limit_together() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let part = MAX_REMOTES_BYTES / 4;
    for (last, message) in [
        (0, "missingpkg (needed by rootpkg)"),
        (
            1,
            "example/mono/p4@c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3: the DESCRIPTION files of the Remotes: entries have more than the 16777216 bytes of a run",
        ),
    ] {
        let mut fake = FakeFetch::empty();
        let entries: Vec<String> = (0..5)
            .map(|i| format!("example/mono/p{i}@{commit}"))
            .collect();
        fake.add_github(
            "example/root",
            commit,
            &format!("Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: missingpkg\nRemotes: {}\n", entries.join(", ")),
        );
        for (i, size) in [part, part, part, part, last].into_iter().enumerate() {
            fake.add_github(&format!("example/mono/p{i}"), commit, &"x".repeat(size));
        }
        let err = run(
            &GenerateRequest {
                github_roots: vec![format!("example/root@{commit}")],
                ..request()
            },
            &fake,
        )
        .await
        .expect_err("nothing gives missingpkg");
        assert_eq!(err.exit_code(), usage(EXIT_USAGE));
        assert!(err.to_string().contains(message), "{err}");
    }
}

/// Of 130 packages in a subfolder that name a license file, 57 have it in the two places, 49 only in
/// their folder, and 8 only at the root of the repository (2026-12-30).
#[tokio::test]
async fn a_package_in_a_subfolder_ships_the_license_text_that_it_names() {
    let commit = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
    let (folder, root) = ("example/monorepo/pkg", "example/monorepo");
    for (field, has, shipped, shown) in [
        ("MIT + file recipe.yaml", vec![folder], Some(folder), None),
        ("MIT + file recipe.yaml", vec![root], Some(root), None),
        (
            "MIT + file recipe.yaml",
            vec![folder, root],
            Some(folder),
            None,
        ),
        ("MIT + file recipe.yaml", vec![], None, None),
        (
            "file recipe.yaml",
            vec![folder, root],
            Some(folder),
            Some(folder),
        ),
        ("file recipe.yaml", vec![root], Some(root), Some(root)),
        ("Ask us", vec![root], None, None),
    ] {
        let case = format!("{field} in {has:?}");
        let mut fake = FakeFetch::empty();
        for place in [folder, root] {
            let description = format!(
                "Package: subpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: {field}\n"
            );
            let source = fake.add_github(place, commit, &description);
            for name in ["recipe.yaml", "LICENSE"] {
                if has.contains(&place) {
                    let text = place.as_bytes().to_vec();
                    source.files.insert(name.to_string(), text);
                }
            }
        }
        let report = run(
            &GenerateRequest {
                github_roots: vec![format!("{folder}@{commit}")],
                ..request()
            },
            &fake,
        )
        .await
        .expect("generates");
        let recipe = read(&report, "r-subpkg");
        let dir = report.written[0].path.parent().expect("a directory");
        let text = std::fs::read_to_string(dir.join("license/recipe.yaml.txt"));
        assert_eq!(text.ok().as_deref(), shipped, "{case}");
        assert_eq!(
            recipe.contains("  - license/recipe.yaml.txt\n"),
            shipped.is_some(),
            "{case}\n{recipe}"
        );
        let json: serde_json::Value =
            serde_json::from_str(&report.to_json()).expect("one document");
        let shown: Vec<_> = shown
            .map(|text| serde_json::json!({ "name": "recipe.yaml", "text": text }))
            .into_iter()
            .collect();
        let files = &json["packages"][0]["license"]["files"];
        assert_eq!(*files, serde_json::json!(shown), "{case}");
    }
}

/// Two `Remotes:` entries that give one package name are refused.
#[tokio::test]
async fn two_remotes_that_give_one_name_are_refused() {
    let mut fake = FakeFetch::empty();
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/one@main, example/two@main\n",
    );
    let remote_commit = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    for repo in ["example/one", "example/two"] {
        fake.add_github(
            repo,
            remote_commit,
            "Package: orphanpkg\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
        );
        fake.documents.insert(
            format!("https://api.github.com/repos/{repo}/commits/main"),
            common::github_commit_json(remote_commit),
        );
    }
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("two remotes give orphanpkg");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "orphanpkg"
                    && first == "Remotes entry example/one"
                    && second == "Remotes entry example/two"
        ),
        "{err}"
    );
}

/// A `Remotes:` repository is read one time, whatever the number of rounds.
#[tokio::test]
async fn a_remote_is_read_one_time() {
    let mut fake = FakeFetch::empty();
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg, missingtoo\nRemotes: example/orphan, example/unrelated, Example/Unrelated\n",
    );
    let orphan_commit = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    fake.add_github(
        "example/orphan",
        orphan_commit,
        "Package: orphanpkg\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
    );
    fake.add_github(
        "example/unrelated",
        orphan_commit,
        "Package: unrelated\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
    );
    for repo in ["example/orphan", "example/unrelated"] {
        fake.documents.insert(
            format!("https://api.github.com/repos/{repo}"),
            common::github_repo_json("main"),
        );
        fake.documents.insert(
            format!("https://api.github.com/repos/{repo}/commits/main"),
            common::github_commit_json(orphan_commit),
        );
    }
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("missingtoo stays unresolved after two rounds");
    assert!(
        err.to_string().contains("missingtoo (needed by rootpkg)"),
        "{err}"
    );
    assert!(
        !err.to_string().contains("orphanpkg"),
        "the remote gave it: {err}"
    );
    let unrelated = fake
        .requests()
        .iter()
        .filter(|url| url.to_lowercase().contains("example/unrelated"))
        .count();
    assert_eq!(unrelated, 2, "the default branch and the commit, one time");
}

/// GitHub answers HTTP 422 for a ref that does not exist, and HTTP 409 for an empty repository.
#[tokio::test]
async fn a_remote_without_its_commit_gives_no_source() {
    use reqwest::StatusCode;
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    for status in [StatusCode::UNPROCESSABLE_ENTITY, StatusCode::CONFLICT] {
        let mut fake = FakeFetch::empty();
        fake.add_github(
            "example/root",
            commit,
            &format!("Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: orphan\nRemotes: github::example/other@gone, example/orphan@gone, example/orphan@{commit}\n"),
        );
        fake.add_github(
            "example/orphan",
            commit,
            "Package: orphan\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
        );
        let gone = ["other", "orphan"]
            .map(|repo| format!("https://api.github.com/repos/example/{repo}/commits/gone"));
        for url in &gone {
            fake.failing.push((url.clone(), status));
        }
        let report = run(
            &GenerateRequest {
                github_roots: vec![format!("example/root@{commit}")],
                ..request()
            },
            &fake,
        )
        .await
        .expect("generates");
        assert_eq!(sorted_names(&report), ["r-orphan", "r-rootpkg"]);
        assert_eq!(fake.requests()[4..6], gone);
    }
}

/// An index gives each dependency, thus no `Remotes:` entry can change the run.
#[tokio::test]
async fn a_run_that_misses_no_package_reads_no_remote() {
    let mut fake = mini_index(&[("alpha", "1.0", false)]);
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: alpha\nRemotes: example/alpha, github::example/alpha/sub\n",
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-alpha", "r-rootpkg"]);
    let requests = fake.requests();
    let of_remote = |url: &String| url.contains("example/alpha");
    assert!(!requests.iter().any(of_remote), "{requests:?}");
}

/// `one` of `Remotes` needs `two`, which the first round does not need.
#[tokio::test]
async fn a_remote_can_give_a_package_that_a_later_round_needs() {
    let mut fake = FakeFetch::empty();
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let description = |name: &str, fields: &str| {
        format!("Package: {name}\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n{fields}")
    };
    let remotes =
        format!("Imports: one\nRemotes: example/mono/two@{commit}, example/mono/one@{commit}\n");
    fake.add_github("example/root", commit, &description("rootpkg", &remotes));
    fake.add_github(
        "example/mono/one",
        commit,
        &description("one", "Imports: two\n"),
    );
    fake.add_github("example/mono/two", commit, &description("two", ""));
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-one", "r-rootpkg", "r-two"]);
}

/// One owner for the version: the archive must agree with the index record
/// on name and version, and on the `MD5sum`.
#[tokio::test]
async fn an_archive_that_disagrees_with_the_index_is_refused() {
    let mut fake = mini_index(&[("alpha", "1.0", false)]);
    // The record says 1.0 with the MD5 of the 1.0 archive, but the archive
    // that the URL serves holds 1.1.
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz".to_string(),
        common::tarball_gz(
            "alpha",
            "Package: alpha\nTitle: T\nVersion: 1.1\nDescription: D.\nLicense: MIT\n",
            &[],
        ),
    );
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the versions disagree");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string()
            .contains("the source archive of alpha holds alpha 1.1, the index says alpha 1.0"),
        "{err}"
    );

    let mut fake = mini_index(&[("alpha", "1.0", false)]);
    let bytes = common::tarball_gz(
        "alpha",
        "Package: alpha\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
        &[("R/extra.R", "x <- 1\n")],
    );
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz".to_string(),
        bytes.clone(),
    );
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the md5 disagrees");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string().contains(&format!(
            "the source archive of alpha has md5 {}, the index says",
            common::md5_hex(&bytes)
        )),
        "{err}"
    );
}

/// Spec: "A rule without a conda-forge counterpart is reported" in the
/// report, and a noarch recipe has no compiler. Spec: "A matched rule adds
/// its libraries to host".
#[tokio::test]
async fn an_unmapped_rule_is_reported_and_a_noarch_recipe_has_no_compiler() {
    let mut fake = mini_index(&[("alpha", "1.0", false), ("beta", "2.0", true)]);
    // beta is compiled and asks for CUDA, pandoc, libxml2, and CMake.
    let bytes = common::tarball_gz(
        "beta",
        "Package: beta\nTitle: T\nVersion: 2.0\nDescription: D.\nLicense: MIT\nSystemRequirements: CUDA, pandoc (>= 2.8), libxml2, CMake\nNeedsCompilation: yes\nImports: alpha\n",
        &[("src/x.c", "int x(void) { return 0; }\n")],
    );
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/beta_2.0.tar.gz".to_string(),
        bytes.clone(),
    );
    let records = [("alpha", "1.0", false), ("beta", "2.0", true)];
    let mut text = String::new();
    for (name, version, compiled) in records {
        let imports = if name == "beta" {
            "Imports: alpha\n"
        } else {
            ""
        };
        text.push_str(&format!(
            "Package: {name}\nVersion: {version}\n{imports}License: MIT\nMD5sum: {}\nNeedsCompilation: {}\n\n",
            common::md5_hex(fake.documents.get(&format!("https://cran.r-project.org/src/contrib/{name}_{version}.tar.gz")).expect("archive")),
            if compiled { "yes" } else { "no" }
        ));
    }
    fake.documents
        .insert(INDEX_URLS[0].to_string(), common::gzip(text.as_bytes()));
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["beta".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(
        report.unmapped,
        BTreeMap::from([("beta".to_string(), vec!["cuda".to_string()])])
    );
    assert!(report.to_string().contains(
        "note beta: SystemRequirements matched rules with no conda-forge counterpart: cuda (the packages build for the CPU only)"
    ));
    let alpha = read(&report, "r-alpha");
    assert!(
        alpha.contains("  noarch: generic\n") && !alpha.contains("compiler"),
        "{alpha}"
    );
    assert!(
        alpha.contains("  host:\n  - r-base ==4.6.2\n  run:\n  - r-base ==4.6.2\n"),
        "{alpha}"
    );
    let beta = read(&report, "r-beta");
    assert!(
        beta.contains(&format!("{FIXED_BUILD}  - cmake\n")),
        "the rule adds cmake after the fixed set: {beta}"
    );
    assert!(
        beta.contains("  host:\n  - r-base ==4.6.2\n  - r-alpha\n  - libxml2-devel\n  - zlib\n"),
        "{beta}"
    );
    assert!(
        beta.contains("  run:\n  - r-base ==4.6.2\n  - r-alpha\n  - pandoc\n"),
        "{beta}"
    );
    assert_eq!(report.written.iter().filter(|w| w.noarch).count(), 1);
}

/// `mini_index` with one compiled package `beta` 2.0, whose archive has `files`.
fn index_with_source(description: &str, files: &[(&str, &str)]) -> FakeFetch {
    let mut fake = mini_index(&[("beta", "2.0", true)]);
    let bytes = common::tarball_gz(
        "beta",
        &format!(
            "Package: beta\nTitle: T\nVersion: 2.0\nDescription: D.\nLicense: MIT\nNeedsCompilation: yes\n{description}"
        ),
        files,
    );
    let index = common::packages_text(&[("beta", "2.0", true, &common::md5_hex(&bytes))]);
    fake.documents.insert(INDEX_URLS[0].to_string(), index);
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/beta_2.0.tar.gz".to_string(),
        bytes,
    );
    fake
}

/// The `host` section of the recipe of `beta`, and the report.
async fn host_of_beta(description: &str, files: &[(&str, &str)]) -> (String, String) {
    let request = GenerateRequest {
        cran_roots: vec!["beta".to_string()],
        ..request()
    };
    let report = run(&request, &index_with_source(description, files))
        .await
        .expect("generates");
    let recipe = read(&report, "r-beta");
    let (_, host) = recipe.split_once("  host:\n").expect("a host section");
    let (host, _) = host.split_once("  run:\n").expect("a run section");
    (host.to_string(), report.to_string())
}

/// Spec: "A library that only an include names is in host".
#[tokio::test]
async fn a_library_that_only_an_include_names_is_in_host() {
    let (host, report) = host_of_beta(
        "SystemRequirements: libcurl\n",
        &[
            (
                "src/a.cpp",
                "#include <R.h>\n  #  include <fftw3.h>\n#include <curl/curl.h>\n",
            ),
            (
                "src/deep/b.h",
                "#include \"lzma.h\"\r\n#include <RcppGSL.h>\n",
            ),
            ("src/RcppGSL.hpp", ""),
        ],
    )
    .await;
    assert_eq!(
        host,
        "  - r-base ==4.6.2\n  - libcurl\n  - fftw\n  - gsl\n  - xz\n  - zlib\n"
    );
    assert!(
        report.contains("note beta: its source includes headers of libraries that its SystemRequirements do not name, thus its build gets them: fftw3, gsl, liblzma\n"),
        "{report}"
    );
}

/// Spec: "A header that the archive has gives no library".
#[tokio::test]
async fn a_header_that_the_archive_has_gives_no_library() {
    let (host, report) = host_of_beta(
        "",
        &[
            (
                "src/a.c",
                "#include <lzma.h>\n#include <gsl/gsl>\n#include <openssl/ssl.h>\n#include <cairo.h>\n#include <zlib.h>\n",
            ),
            ("src/xz/api/lzma.h", ""),
            ("src/cairo/cairo.h", ""),
            ("src/include/openssl/evp.h", ""),
        ],
    )
    .await;
    assert_eq!(host, "  - r-base ==4.6.2\n  - zlib\n");
    assert!(!report.contains("includes headers"), "{report}");
}

/// A certificate is no copy of OpenSSL.
#[tokio::test]
async fn a_file_that_is_no_header_does_not_hide_a_library() {
    let (host, _) = host_of_beta(
        "",
        &[
            (
                "src/a.c",
                "#include <openssl/ssl.h>\n#include <X11/Xft/Xft.h>\n",
            ),
            ("inst/openssl/cert.pem", ""),
            ("src/myX11/a.h", ""),
        ],
    )
    .await;
    assert_eq!(
        host,
        "  - r-base ==4.6.2\n  - openssl\n  - xorg-libx11\n  - xorg-xorgproto\n  - xorg-libxft\n  - expat\n  - freetype\n  - zlib\n"
    );
}

/// Spec: "Only an include of a C or C++ file of src counts".
#[tokio::test]
async fn only_an_include_of_a_c_file_of_src_counts() {
    let (host, _) = host_of_beta(
        "",
        &[
            ("src/a.c", "// #include <png.h>\nint x; /* fftw3.h */\n"),
            ("src/configure", "#include <png.h>\n"),
            ("tests/b.c", "#include <png.h>\n"),
        ],
    )
    .await;
    assert_eq!(host, "  - r-base ==4.6.2\n  - zlib\n");
}

#[tokio::test]
async fn the_scan_reads_only_the_start_of_a_file() {
    let filler = "int x;\n".repeat(4 * 1024 * 1024 / 7);
    let source = format!("#include <png.h>\n{filler}#include <lzma.h>\n");
    let (host, _) = host_of_beta("", &[("src/a.c", &source)]).await;
    assert_eq!(host, "  - r-base ==4.6.2\n  - libpng\n  - zlib\n");
}

/// No roots is a usage error that reaches no network.
#[tokio::test]
async fn no_roots_is_a_usage_error() {
    let fake = FakeFetch::empty();
    let err = run(&request(), &fake).await.expect_err("no roots");
    assert!(matches!(err, RecipeError::Usage(_)), "{err}");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(fake.requests().is_empty(), "nothing is fetched");
}

/// Spec: "Usage errors exit with code 2": a root that is not an R package
/// name, and a `--github` location that the catalog rule refuses: a ref with
/// a `..` segment, a repository `..`, a name that starts with `-` or `.`.
#[tokio::test]
async fn a_malformed_github_root_is_a_usage_error() {
    let fake = FakeFetch::empty();
    let err = run(
        &GenerateRequest {
            github_roots: vec!["example/pkg@".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("malformed");
    assert!(
        err.to_string().contains(
            "malformed --github \"example/pkg@\": use owner/repo[/subdir] or owner/repo[/subdir]@ref",
        ),
        "{err}"
    );
    for spec in ["example/pkg@../../../../user", "o/..", "-o/-r", "o/.hidden"] {
        let err = run(
            &GenerateRequest {
                github_roots: vec![spec.to_string()],
                ..request()
            },
            &fake,
        )
        .await
        .expect_err("a location that the rule refuses");
        assert_eq!(err.exit_code(), usage(EXIT_USAGE), "{spec}: {err}");
        assert!(matches!(&err, RecipeError::Usage(_)), "{spec}: {err}");
    }
    assert!(fake.requests().is_empty(), "nothing is fetched");
}

/// `rattler-build` renders each string of the recipe as a template on the
/// build host, so a field of a `DESCRIPTION` that holds a Jinja delimiter is
/// refused, from a GitHub source and from an archive. Spec: "A
/// `DESCRIPTION` that holds a template delimiter is refused".
#[tokio::test]
async fn a_field_that_holds_a_template_delimiter_is_refused() {
    let commit = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        commit,
        "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nURL: https://x.org/${{ env.SECRET }}\n",
    );
    let out = out_dir();
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/pkg@{commit}")],
            out_dir: out.clone(),
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the URL holds a template expression");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string().contains(
            "invalid github root example/pkg/DESCRIPTION: record \"pkg\": URL holds the Jinja delimiter \"{{\""
        ),
        "{err}"
    );
    assert_eq!(
        std::fs::read_dir(&out).expect("out dir").count(),
        0,
        "no recipe is written"
    );

    let mut fake = mini_index(&[("alpha", "1.0", false)]);
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz".to_string(),
        common::tarball_gz(
            "alpha",
            "Package: alpha\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nSystemRequirements: {% raw %}x{% endraw %}\n",
            &[],
        ),
    );
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("SystemRequirements holds a Jinja statement");
    assert!(
        err.to_string().contains(
            "alpha_1.0.tar.gz/DESCRIPTION: record \"alpha\": SystemRequirements holds the Jinja delimiter \"{%\""
        ),
        "{err}"
    );
}

/// `whisker` has `{{mustache}}` in its Title. Spec: "A template delimiter in
/// the Title or the Description is plain text".
#[tokio::test]
async fn a_template_delimiter_in_the_free_text_is_plain_text_of_the_recipe() {
    let commit = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/whisker",
        commit,
        "Package: whisker\nTitle: {{mustache}} for R\nVersion: 1.0\nDescription: Render {{{x}}} and ${{ env.get('TOKEN')\n    }} with {% raw %} and {# this #}.\nLicense: MIT\n",
    );
    let out = out_dir();
    run(
        &GenerateRequest {
            github_roots: vec![format!("example/whisker@{commit}")],
            out_dir: out.clone(),
            ..request()
        },
        &fake,
    )
    .await
    .expect("the free text is no reason to stop");
    let recipe = std::fs::read_to_string(out.join("r-whisker/recipe.yaml")).expect("the recipe");
    let (_, about) = recipe.split_once("\nabout:\n").expect("the about section");
    let about: serde_json::Value = serde_saphyr::from_str(about).expect("YAML");
    assert_eq!(about["summary"], "{ {mustache}} for R");
    assert_eq!(
        about["description"],
        "Render { { {x}}} and ${ { env.get('TOKEN')\n}} with { % raw %} and { # this #}."
    );
}

/// Spec: "A name that two sources give is refused": a `Remotes:` source that
/// gives the name of a catalog list, or of an ad hoc root that the index and
/// the archive lack.
#[tokio::test]
async fn a_remotes_entry_and_a_root_of_one_name_are_refused() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let remote_commit = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/orphan\n",
    );
    fake.add_github(
        "example/orphan",
        remote_commit,
        "Package: orphanpkg\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/orphan".to_string(),
        common::github_repo_json("main"),
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/orphan/commits/main".to_string(),
        common::github_commit_json(remote_commit),
    );
    let sources = format!(
        "bioconductor = \"3.24\"\ncran = [\"orphanpkg\"]\nbioc = []\n[[github]]\nrepo = \"example/root\"\ncommit = \"{commit}\"\n"
    );
    let err = run_catalog(&sources, &fake)
        .await
        .expect_err("the catalog list and the remote give orphanpkg");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "orphanpkg" && first == "cran" && second == "Remotes entry example/orphan"
        ),
        "{err}"
    );

    let ad_hoc = GenerateRequest {
        cran_roots: vec!["orphanpkg".to_string()],
        github_roots: vec![format!("example/root@{commit}")],
        ..request()
    };
    let err = run(&ad_hoc, &fake)
        .await
        .expect_err("the ad hoc root and the remote give orphanpkg");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::DuplicateName { name, first, second }
                if name == "orphanpkg"
                    && first == "--cran root orphanpkg"
                    && second == "Remotes entry example/orphan"
        ),
        "{err}"
    );
}

/// `rattler-build` copies a license file from the build host into the package, thus no recipe has the
/// path of a `+ file X` that is not a plain file name.
#[tokio::test]
async fn a_license_file_that_is_not_a_plain_file_name_is_not_in_the_recipe() {
    let commit = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        commit,
        "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: GPL-3 + file ../../.git/config\n",
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/pkg@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("a person decides");
    let recipe = read(&report, "r-pkg");
    assert!(!recipe.contains(".git/config"), "{recipe}");
    assert_eq!(parse(&recipe)["about"]["license"], "LicenseRef-pkg");
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    assert_eq!(
        json["packages"][0]["license"]["files"],
        serde_json::json!([])
    );
}

/// The `@ref` of a `Remotes:` entry obeys the rule of `--github`: a ref that
/// is not a reference gives no entry, and no request reaches another
/// endpoint of the API with it.
#[tokio::test]
async fn a_remotes_ref_that_is_not_a_reference_gives_no_entry() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let remote_commit = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/orphan@../../../../user\n",
    );
    fake.add_github(
        "example/orphan",
        remote_commit,
        "Package: orphanpkg\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the ref is not a reference");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::Unresolved { missing } if missing == "orphanpkg (needed by rootpkg)"
        ),
        "{err}"
    );
    assert!(
        fake.requests()
            .iter()
            .all(|url| !url.contains("api.github.com/user")),
        "the ref reaches no URL: {:?}",
        fake.requests()
    );
}

/// A `sha` of the GitHub API that is not a commit SHA is refused before it
/// reaches a URL or a recipe.
#[tokio::test]
async fn a_resolved_commit_that_is_not_a_sha_is_refused() {
    let commit = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        commit,
        "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/pkg/commits/main".to_string(),
        serde_json::json!({ "sha": "${{ compiler('c') }}" })
            .to_string()
            .into_bytes(),
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec!["example/pkg@main".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the answer of the API is not a commit SHA");
    assert_eq!(err.exit_code(), usage(EXIT_NETWORK));
    assert!(
        err.to_string().contains(
            "network error for example/pkg: example/pkg@main: \"${{ compiler('c') }}\" is not a commit SHA"
        ),
        "{err}"
    );
}

/// The output of a git command is bounded: a `DESCRIPTION` of a `[[git]]`
/// source over the document limit fails the run.
#[tokio::test]
async fn a_git_description_over_the_limit_fails_the_run() {
    let mut fake = FakeFetch::empty();
    let url = "https://git.bioconductor.org/packages/bigpkg";
    let description = format!(
        "Package: bigpkg\nTitle: T\nVersion: 1.0\nDescription: {}\nLicense: MIT\n",
        "x".repeat(5 * 1024 * 1024)
    );
    let commit = fake.add_git_repo(url, &[("DESCRIPTION", description.as_bytes())]);
    let err = run_catalog(&format!(
                "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[git]]\nname = \"bigpkg\"\nurl = \"{url}\"\ncommit = \"{commit}\"\n"
            ), &fake)
    .await
    .expect_err("the DESCRIPTION is over the limit");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert_eq!(
        err.to_string(),
        "invalid git entry bigpkg/DESCRIPTION: it has more than the limit of 4194304 bytes"
    );
}

/// A `--channel` URL with a user name or a password is a usage error that
/// does not echo the URL, so that a credential stays out of the log.
#[tokio::test]
async fn a_channel_with_a_credential_is_a_usage_error() {
    let fake = mini_index(&[("alpha", "1.0", false)]);
    for channel in [
        "https://user:secret@packages.example.test",
        "https://user:secret@",
    ] {
        let err = run(
            &GenerateRequest {
                cran_roots: vec!["alpha".to_string()],
                channel: Some(channel.to_string()),
                ..request()
            },
            &fake,
        )
        .await
        .expect_err("a credential in the channel URL");
        assert_eq!(err.exit_code(), usage(EXIT_USAGE));
        assert!(matches!(&err, RecipeError::Usage(_)), "{err}");
        assert!(
            !err.to_string().contains("secret"),
            "the error echoes the credential: {err}"
        );
    }
    assert!(
        fake.requests().is_empty(),
        "each argument is validated before the run reads the network: {:?}",
        fake.requests()
    );
}

/// Spec: "An archive document over the limit fails the run". The scan does not read on with a
/// truncated text.
#[tokio::test]
async fn an_archive_document_over_the_limit_fails_the_run() {
    let long = "x".repeat(5 << 20);
    for (description, license, message) in [
        (long.as_str(), "", "alpha_1.0.tar.gz/DESCRIPTION: it has"),
        ("D.", long.as_str(), "alpha/LICENSE: it has"),
    ] {
        let description = format!(
            "Package: alpha\nTitle: T\nVersion: 1.0\nDescription: {description}\nLicense: file LICENSE\n"
        );
        let archive = common::tarball_gz("alpha", &description, &[("LICENSE", license)]);
        let mut fake = FakeFetch::empty();
        let index = common::packages_text(&[("alpha", "1.0", false, &common::md5_hex(&archive))]);
        fake.documents.insert(INDEX_URLS[0].to_string(), index);
        fake.documents.insert(
            "https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz".to_string(),
            archive,
        );
        let err = run(
            &GenerateRequest {
                cran_roots: vec!["alpha".to_string()],
                ..request()
            },
            &fake,
        )
        .await
        .expect_err("the document is over the limit");
        assert_eq!(err.exit_code(), usage(EXIT_USAGE));
        let message = format!("{message} more than the limit of 4194304 bytes");
        assert!(err.to_string().contains(&message), "{err}");
    }
}

/// The `default_branch` of the API obeys the rule of a ref before it enters
/// a URL, for a `--github` root and for a `Remotes:` entry.
#[tokio::test]
async fn a_default_branch_that_is_not_a_reference_fails_the_run() {
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/pkg",
        "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1",
        "Package: pkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/pkg".to_string(),
        serde_json::json!({ "default_branch": "x/%2e%2e/%2e%2e/user" })
            .to_string()
            .into_bytes(),
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec!["example/pkg".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the default branch is not a reference");
    assert_eq!(err.exit_code(), usage(EXIT_NETWORK));
    assert!(
        err.to_string().contains(
            "network error for example/pkg: default_branch \"x/%2e%2e/%2e%2e/user\" is not a reference"
        ),
        "{err}"
    );
    let expected = |api: &str| {
        let mut urls: Vec<String> = INDEX_URLS.iter().map(ToString::to_string).collect();
        urls.push(api.to_string());
        urls
    };
    assert_eq!(
        fake.requests(),
        expected("https://api.github.com/repos/example/pkg"),
        "the branch reaches no URL"
    );
    fake.requests.lock().expect("requests").clear();

    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/orphan\n",
    );
    fake.documents.insert(
        "https://api.github.com/repos/example/orphan".to_string(),
        serde_json::json!({ "default_branch": "x/%2e%2e/%2e%2e/user" })
            .to_string()
            .into_bytes(),
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the default branch of the remote is not a reference");
    assert_eq!(err.exit_code(), usage(EXIT_NETWORK));
    assert_eq!(
        fake.requests(),
        expected("https://api.github.com/repos/example/orphan"),
        "the branch reaches no URL"
    );
}

/// Spec: "A network error on a `Remotes:` repository fails the run": a
/// repository that does not exist gives no package.
#[tokio::test]
async fn a_remotes_repository_that_does_not_exist_is_skipped() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/root",
        commit,
        "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/gone\n",
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the repository does not exist");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        matches!(
            &err,
            RecipeError::Unresolved { missing } if missing == "orphanpkg (needed by rootpkg)"
        ),
        "{err}"
    );
}

/// A `DESCRIPTION` of an archive that is not UTF-8 fails with exit code 2
/// and the file name where it enters.
#[tokio::test]
async fn a_description_that_is_not_utf8_fails_with_the_file_name() {
    let mut fake = mini_index(&[("alpha", "1.0", false)]);
    fake.documents.insert(
        "https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz".to_string(),
        common::tarball_gz_bytes(
            "alpha",
            b"Package: alpha\nTitle: Caf\xe9\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
            &[],
        ),
    );
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the DESCRIPTION is not UTF-8");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string().contains(
            "invalid https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz/DESCRIPTION: not UTF-8"
        ),
        "{err}"
    );
}

/// Spec: "A package built for one architecture only is written", and its
/// complement: a package in each of `linux-64` and `linux-aarch64` is skipped.
#[tokio::test]
async fn a_package_in_each_architecture_of_the_channel_is_skipped() {
    let fake = mini_index(&[("alpha", "1.0", false), ("beta", "2.0", true)]);
    let mut fake = fake;
    let repodata = |subdir: &str, packages: &[(&str, &str, &str)]| {
        let mut json = serde_json::json!({
            "info": {"subdir": subdir},
            "packages": {},
            "packages.conda": {},
            "repodata_version": 1
        });
        for (name, version, build) in packages {
            json["packages"][format!("{name}-{version}-{build}.tar.bz2")] = serde_json::json!({
                "name": name, "version": version, "build": build,
                "build_number": 0, "depends": [], "subdir": subdir
            });
        }
        json.to_string()
    };
    fake.documents.insert(
        "https://packages.example.test/noarch/repodata.json".to_string(),
        repodata("noarch", &[("r-alpha", "1.0", "r46_0")]).into_bytes(),
    );
    for subdir in ["linux-64", "linux-aarch64"] {
        fake.documents.insert(
            format!("https://packages.example.test/{subdir}/repodata.json"),
            repodata(subdir, &[("r-beta", "2.0", "r46h1234_0")]).into_bytes(),
        );
    }
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string(), "beta".to_string()],
            channel: Some("https://packages.example.test".to_string()),
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(
        report.skipped,
        ["r-alpha", "r-beta"],
        "each is in the channel"
    );
    assert!(report.written.is_empty(), "{:?}", report.written);
}

/// Spec: "An explicit source wins over an index": a `[[github]]` entry of
/// the catalog gives the dependency that the CRAN index also lists.
#[tokio::test]
async fn an_explicit_source_wins_over_an_index_through_generate() {
    let commit = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
    let mut fake = FakeFetch::empty();
    let archives = [
        (
            "alpha",
            "Imports: xpkg\n",
            common::tarball_gz(
                "alpha",
                "Package: alpha\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: xpkg\n",
                &[],
            ),
        ),
        (
            "xpkg",
            "",
            common::tarball_gz(
                "xpkg",
                "Package: xpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
                &[],
            ),
        ),
    ];
    let mut text = String::new();
    for (name, imports, archive) in &archives {
        fake.documents.insert(
            format!("https://cran.r-project.org/src/contrib/{name}_1.0.tar.gz"),
            archive.clone(),
        );
        text.push_str(&format!(
            "Package: {name}\nVersion: 1.0\n{imports}License: MIT\nMD5sum: {}\nNeedsCompilation: no\n\n",
            common::md5_hex(archive)
        ));
    }
    fake.documents
        .insert(INDEX_URLS[0].to_string(), common::gzip(text.as_bytes()));
    fake.add_github(
        "example/xpkg",
        commit,
        "Package: xpkg\nTitle: T\nVersion: 9.9\nDescription: D.\nLicense: MIT\n",
    );
    let report = run_catalog(&format!(
                "bioconductor = \"3.24\"\ncran = [\"alpha\"]\nbioc = []\n[[github]]\nrepo = \"example/xpkg\"\ncommit = \"{commit}\"\n"
            ), &fake)
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-alpha", "r-xpkg"]);
    let x = read(&report, "r-xpkg");
    assert!(
        x.contains(&format!(
            "source:\n- git: https://github.com/example/xpkg\n  rev: {commit}\n"
        )),
        "{x}"
    );
    assert!(x.contains("  version: \"9.9\"\n"), "{x}");
    assert!(
        fake.requests()
            .iter()
            .all(|url| !url.contains("xpkg_1.0.tar.gz")),
        "the index archive of x is not read: {:?}",
        fake.requests()
    );
}

/// The `Remotes:` entries of a run have a cap, so that a `DESCRIPTION` cannot
/// make the run spend the API quota of the hour.
#[tokio::test]
async fn too_many_remotes_fail_the_run() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let remotes = (0..1001)
        .map(|i| format!("o{i}/r{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/root",
        commit,
        &format!(
            "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: {remotes}\n"
        ),
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("more Remotes entries than the cap");
    assert_eq!(err.exit_code(), usage(EXIT_USAGE));
    assert!(
        err.to_string()
            .contains("1001 Remotes: entries, more than the 1000 of a run"),
        "{err}"
    );
    assert!(
        fake.requests().iter().all(|url| !url.contains("/o0/")),
        "no remote is read: {:?}",
        fake.requests()
    );
}

/// The `Remotes:` entries of a run at the cap: each is tried, and the run
/// ends with the names that stay unresolved.
#[tokio::test]
async fn remotes_at_the_cap_are_tried() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let remotes = (0..1000)
        .map(|i| format!("o{i}/r{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/root",
        commit,
        &format!(
            "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: {remotes}\n"
        ),
    );
    let err = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("no remote gives orphanpkg");
    assert!(
        matches!(
            &err,
            RecipeError::Unresolved { missing } if missing == "orphanpkg (needed by rootpkg)"
        ),
        "{err}"
    );
    assert!(
        fake.requests()
            .contains(&"https://api.github.com/repos/o999/r999".to_string()),
        "the last remote is tried"
    );
}

/// The `DESCRIPTION` of an archive at exactly the document limit is
/// complete: the limit fails on the byte after it.
#[tokio::test]
async fn an_archive_description_at_the_limit_gives_a_recipe() {
    let head = "Package: alpha\nTitle: T\nVersion: 1.0\nLicense: MIT\nDescription: ";
    let mut description = head.to_string();
    description.push_str(&"x".repeat(MAX_DOCUMENT_BYTES - head.len() - 1));
    description.push('\n');
    assert_eq!(description.len(), MAX_DOCUMENT_BYTES);
    let fake = one_archive(
        "alpha",
        common::tarball_gz_bytes("alpha", description.as_bytes(), &[]),
    );
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("the DESCRIPTION is at the limit");
    assert_eq!(sorted_names(&report), ["r-alpha"]);
}

/// The `--out` directory is made before the network: a path under a file is
/// an I/O error (exit code 1), and no request goes out.
#[tokio::test]
async fn an_out_directory_under_a_file_is_an_io_error_before_the_network() {
    let fake = mini_index(&[("alpha", "1.0", false)]);
    let file = out_dir().join("file");
    std::fs::write(&file, "x").expect("a file");
    let err = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            out_dir: file.join("recipes"),
            ..request()
        },
        &fake,
    )
    .await
    .expect_err("the directory cannot be made");
    assert_eq!(err.exit_code(), usage(EXIT_ERROR));
    assert!(matches!(&err, RecipeError::Io { .. }), "{err}");
    assert!(
        fake.requests().is_empty(),
        "no request: {:?}",
        fake.requests()
    );
}

/// A `Remotes:` repository whose `DESCRIPTION` gives no missing name is not
/// read past that file, and a `DESCRIPTION` that it cannot read does not end
/// the run.
#[tokio::test]
async fn an_unneeded_remotes_repository_is_not_read_past_its_description() {
    let commit = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
    let other = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    let orphan = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
    let latin = "f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6f6";
    let mut fake = FakeFetch::empty();
    fake.add_github(
        "example/root",
        commit,
        &format!(
            "Package: rootpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: stats, orphanpkg\nRemotes: example/other@{other}, example/latin@{latin}, example/orphan@{orphan}\n"
        ),
    );
    fake.add_github(
        "example/other",
        other,
        "Package: otherpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.add_github(
        "example/orphan",
        orphan,
        "Package: orphanpkg\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    fake.add_github("example/latin", latin, "").files.insert(
        "DESCRIPTION".to_string(),
        b"Package: latinpkg\nTitle: Caf\xe9\nVersion: 1.0\n".to_vec(),
    );
    let report = run(
        &GenerateRequest {
            github_roots: vec![format!("example/root@{commit}")],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(sorted_names(&report), ["r-orphanpkg", "r-rootpkg"]);
    let trees: Vec<String> = fake
        .origins()
        .iter()
        .filter_map(|origin| match origin {
            Origin::GitHub { repo, .. } => Some(repo.clone()),
            Origin::Cran | Origin::Bioc(_) | Origin::CranArchive { .. } | Origin::Git { .. } => {
                None
            }
        })
        .collect();
    assert_eq!(trees, ["example/root", "example/orphan"]);
}

/// A PAX or long-name record over the document limit fails the run before
/// `tar` reads it into memory.
#[tokio::test]
async fn a_pax_record_over_the_document_limit_fails_the_run() {
    for kind in [
        tar::EntryType::XHeader,
        tar::EntryType::GNULongName,
        tar::EntryType::GNULongLink,
    ] {
        let mut archive = common::raw_entry(b"alpha/DESCRIPTION", tar::EntryType::Regular, ALPHA);
        archive.extend(common::raw_entry(
            b"././@LongLink",
            kind,
            &vec![b'\n'; MAX_DOCUMENT_BYTES + 1],
        ));
        archive.extend(common::raw_entry(
            b"alpha/src/x.c",
            tar::EntryType::Regular,
            b"int x;\n",
        ));
        archive.extend(common::TAR_END);
        let fake = one_archive("alpha", common::gzip(&archive));
        let err = run(
            &GenerateRequest {
                cran_roots: vec!["alpha".to_string()],
                ..request()
            },
            &fake,
        )
        .await
        .expect_err("the record is over the limit");
        assert_eq!(err.exit_code(), usage(EXIT_USAGE), "{kind:?}");
        assert!(
            err.to_string()
                .contains("alpha: a tar record has more than 4194304 bytes"),
            "{kind:?}: {err}"
        );
    }
}

/// An R source archive holds no sparse entry, whose map `tar` reads into memory, and no PAX `size`
/// key, which can hide a record from the check of the raw entries.
#[tokio::test]
async fn an_archive_entry_that_escapes_the_size_checks_is_refused() {
    for (path, kind, contents, expected) in [
        (
            &b"alpha/src/data"[..],
            tar::EntryType::GNUSparse,
            &b""[..],
            "src/data: a sparse entry",
        ),
        (
            b"alpha/PaxHeaders/data",
            tar::EntryType::XHeader,
            b"10 size=0\n",
            "PaxHeaders/data: a PAX record with a size key",
        ),
    ] {
        let mut archive = common::raw_entry(b"alpha/DESCRIPTION", tar::EntryType::Regular, ALPHA);
        archive.extend(common::raw_entry(path, kind, contents));
        archive.extend(common::raw_entry(
            b"alpha/data",
            tar::EntryType::Regular,
            b"",
        ));
        archive.extend(common::TAR_END);
        let fake = one_archive("alpha", common::gzip(&archive));
        let err = run(
            &GenerateRequest {
                cran_roots: vec!["alpha".to_string()],
                ..request()
            },
            &fake,
        )
        .await
        .expect_err(expected);
        assert_eq!(err.exit_code(), usage(EXIT_USAGE));
        assert_eq!(
            err.to_string(),
            format!("invalid https://cran.r-project.org/src/contrib/alpha_1.0.tar.gz/{expected}")
        );
    }
}

/// The scan compares the components of a path: `.`, `//`, and a leading
/// `./` do not hide `src`.
#[tokio::test]
async fn a_dot_in_an_archive_path_does_not_hide_src() {
    for path in [
        &b"alpha/./src/x.c"[..],
        b"./alpha/src/x.c",
        b"alpha//src/x.c",
    ] {
        let mut archive = common::raw_entry(b"alpha/DESCRIPTION", tar::EntryType::Regular, ALPHA);
        archive.extend(common::raw_entry(
            path,
            tar::EntryType::Regular,
            b"int x;\n",
        ));
        archive.extend(common::TAR_END);
        let fake = one_archive("alpha", common::gzip(&archive));
        let report = run(
            &GenerateRequest {
                cran_roots: vec!["alpha".to_string()],
                ..request()
            },
            &fake,
        )
        .await
        .expect("generates");
        let recipe = read(&report, "r-alpha");
        assert!(
            recipe.contains(FIXED_BUILD),
            "{}: {recipe}",
            String::from_utf8_lossy(path)
        );
    }
}

/// The scan reads each gzip member of an archive: the sha256 covers the
/// whole file, so the scan covers it too.
#[tokio::test]
async fn a_second_gzip_member_of_an_archive_is_read() {
    let mut archive = common::gzip(&common::raw_entry(
        b"alpha/DESCRIPTION",
        tar::EntryType::Regular,
        ALPHA,
    ));
    let mut second = common::raw_entry(b"alpha/src/x.c", tar::EntryType::Regular, b"int x;\n");
    second.extend(common::TAR_END);
    archive.extend(common::gzip(&second));
    let fake = one_archive("alpha", archive);
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    let recipe = read(&report, "r-alpha");
    assert!(recipe.contains("compiler('c')"), "{recipe}");
}

/// A package that links BLAS gets the fixed set and no BLAS requirement:
/// `configure` writes `src/Makevars` from `src/Makevars.in` at build time,
/// and `r-base` brings `libblas` and `liblapack` into host and run.
#[tokio::test]
async fn a_package_that_links_blas_gets_no_blas_requirement() {
    let fake = one_archive(
        "alpha",
        common::tarball_gz_bytes(
            "alpha",
            ALPHA,
            &[
                ("src/x.cpp", b"int x;\n"),
                (
                    "src/Makevars.in",
                    b"PKG_LIBS = @BLAS@ $(LAPACK_LIBS) $(BLAS_LIBS)\n",
                ),
            ],
        ),
    );
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    let recipe = read(&report, "r-alpha");
    assert!(recipe.contains(FIXED_BUILD), "{recipe}");
    assert!(
        recipe.contains("  host:\n  - r-base ==4.6.2\n  - zlib\n  run:\n  - r-base ==4.6.2\n"),
        "{recipe}"
    );
}

/// The channel skip compares conda versions as values: `5.6` in the channel
/// is the version `5_6` of the R version `5-6`.
#[tokio::test]
async fn the_channel_skip_compares_versions_as_values() {
    let mut fake = mini_index(&[("alpha", "5-6", false)]);
    fake.documents.insert(
        "https://packages.example.test/noarch/repodata.json".to_string(),
        serde_json::json!({
            "info": {"subdir": "noarch"},
            "packages": {"r-alpha-5.6-r46_0.tar.bz2": {
                "name": "r-alpha", "version": "5.6", "build": "r46_0", "build_number": 0,
                "depends": [], "subdir": "noarch"
            }},
            "packages.conda": {},
            "repodata_version": 1
        })
        .to_string()
        .into_bytes(),
    );
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            channel: Some("https://packages.example.test".to_string()),
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert_eq!(report.skipped, ["r-alpha"]);
}

const ALPHA: &[u8] = b"Package: alpha\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n";

/// The CRAN index of `name 1.0`, whose source archive is `archive`.
fn one_archive(name: &str, archive: Vec<u8>) -> FakeFetch {
    let mut fake = FakeFetch::empty();
    let md5sum = common::md5_hex(&archive);
    fake.documents.insert(
        format!("https://cran.r-project.org/src/contrib/{name}_1.0.tar.gz"),
        archive,
    );
    fake.documents.insert(
        INDEX_URLS[0].to_string(),
        common::packages_text(&[(name, "1.0", false, &md5sum)]),
    );
    fake
}

fn sources_file(contents: &str) -> PathBuf {
    let dir = tempfile::tempdir().expect("tempdir").keep();
    let path = dir.join("r-sources.toml");
    std::fs::write(&path, contents).expect("sources");
    path
}

const SIX: [(&str, &str, bool); 6] = [
    ("alpha", "1.0", false),
    ("beta", "1.0", false),
    ("gamma", "1.0", false),
    ("delta", "1.0", false),
    ("epsilon", "1.0", false),
    ("zeta", "1.0", false),
];

fn six_roots() -> GenerateRequest {
    GenerateRequest {
        cran_roots: SIX.iter().map(|(name, ..)| name.to_string()).collect(),
        ..request()
    }
}

fn archive_requests(fake: &FakeFetch) -> usize {
    fake.requests()
        .iter()
        .filter(|url| url.ends_with(".tar.gz"))
        .count()
}

/// The first failure of a package stops the run: no other archive starts to
/// download after it.
#[tokio::test]
async fn the_first_failure_stops_the_downloads() {
    let mut fake = mini_index(&SIX);
    for (name, ..) in SIX {
        fake.failing.push((
            format!("https://cran.r-project.org/src/contrib/{name}_"),
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        ));
    }
    let err = run(&six_roots(), &fake)
        .await
        .expect_err("each archive fails");
    assert_eq!(err.exit_code(), usage(EXIT_NETWORK), "{err}");
    let downloads = archive_requests(&fake);
    assert!(
        (1..=4).contains(&downloads),
        "at most the downloads in flight: {:?}",
        fake.requests()
    );
}

/// Each archive goes after its scan, so the downloads in flight bound the
/// disk use of a run.
#[tokio::test]
async fn each_archive_goes_after_its_scan() {
    let fake = mini_index(&SIX);
    let report = run(&six_roots(), &fake).await.expect("generates");
    assert_eq!(report.written.len(), 6);
    assert_eq!(archive_requests(&fake), 6);
    let live = fake.live_archives();
    assert!(
        (1..=4).contains(&live),
        "at most the downloads in flight are on disk: {live}"
    );
}

/// A `src` entry of any type makes a package compiled: `R CMD INSTALL`
/// follows a symbolic link.
#[tokio::test]
async fn a_symbolic_link_src_makes_a_compiled_package() {
    let mut archive = common::raw_entry(b"alpha/DESCRIPTION", tar::EntryType::Regular, ALPHA);
    archive.extend(common::raw_entry(
        b"alpha/src",
        tar::EntryType::Symlink,
        b"",
    ));
    archive.extend(common::TAR_END);
    let fake = one_archive("alpha", common::gzip(&archive));
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert!(read(&report, "r-alpha").contains(FIXED_BUILD));
}

/// Only a regular file gives the `DESCRIPTION`: a global PAX record of the
/// same name does not replace it.
#[tokio::test]
async fn a_global_record_named_description_does_not_replace_it() {
    let mut archive = common::raw_entry(b"alpha/DESCRIPTION", tar::EntryType::Regular, ALPHA);
    archive.extend(common::raw_entry(
        b"alpha/DESCRIPTION",
        tar::EntryType::XGlobalHeader,
        b"9 a=b\n",
    ));
    archive.extend(common::TAR_END);
    let fake = one_archive("alpha", common::gzip(&archive));
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("generates");
    assert!(read(&report, "r-alpha").contains("  noarch: generic\n"));
}

/// A long-name record of exactly the document limit passes, and its name
/// applies to the next entry.
#[tokio::test]
async fn a_long_name_at_the_document_limit_passes() {
    let mut name = b"alpha/src/".to_vec();
    name.resize(MAX_DOCUMENT_BYTES, b'x');
    let mut archive = common::raw_entry(b"alpha/DESCRIPTION", tar::EntryType::Regular, ALPHA);
    archive.extend(common::raw_entry(
        b"././@LongLink",
        tar::EntryType::GNULongName,
        &name,
    ));
    archive.extend(common::raw_entry(
        b"ignored",
        tar::EntryType::Regular,
        b"int x;\n",
    ));
    archive.extend(common::TAR_END);
    let fake = one_archive("alpha", common::gzip(&archive));
    let report = run(
        &GenerateRequest {
            cran_roots: vec!["alpha".to_string()],
            ..request()
        },
        &fake,
    )
    .await
    .expect("a record at the limit passes");
    assert!(read(&report, "r-alpha").contains(FIXED_BUILD));
}
