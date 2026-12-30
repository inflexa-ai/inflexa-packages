//! `lock`, and what `generate` does with the lock. The upstream of each test
//! changes between two runs, as CRAN and Bioconductor do.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

use common::{FakeFetch, INDEX_URLS};
use inflexa_r_recipes::error::{EXIT_NETWORK, EXIT_USAGE, RecipeError};
use inflexa_r_recipes::generate::{GenerateReport, GenerateRequest, generate, validate_request};
use inflexa_r_recipes::lock::{LockReport, LockRequest, lock};

const CRAN: &str = "https://cran.r-project.org/src/contrib";
const BIOC: &str = "https://bioconductor.org/packages/3.24/bioc/src/contrib";
const COMMIT: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";

/// The upstream, the two files of the catalog, and the output directories.
struct World {
    fake: FakeFetch,
    /// The current record of each package, by the repository and the name.
    records: BTreeMap<(&'static str, String), (String, String)>,
    dir: tempfile::TempDir,
}

const C_FILE: (&str, &str) = ("src/x.c", "int x(void) { return 0; }\n");

fn archive(name: &str, version: &str, fields: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let description = format!(
        "Package: {name}\nTitle: T\nVersion: {version}\nDescription: D.\nLicense: MIT\n{fields}"
    );
    common::tarball_gz(name, &description, files)
}

impl World {
    fn new() -> Self {
        Self {
            fake: FakeFetch::empty(),
            records: BTreeMap::new(),
            dir: tempfile::tempdir().expect("tempdir"),
        }
    }

    /// Release `name version` in `repository`. The version before it moves to
    /// the archive folder.
    fn release(&mut self, repository: &'static str, name: &str, version: &str, fields: &str) {
        self.release_as(repository, name, version, fields, &[]);
    }

    fn release_as(
        &mut self,
        repository: &'static str,
        name: &str,
        version: &str,
        fields: &str,
        files: &[(&str, &str)],
    ) {
        self.archive(repository, name);
        let bytes = archive(name, version, fields, files);
        let record = format!(
            "Package: {name}\nVersion: {version}\nLicense: MIT\n{fields}MD5sum: {}\n\n",
            common::md5_hex(&bytes)
        );
        let file = format!("{name}_{version}.tar.gz");
        self.fake
            .documents
            .insert(format!("{repository}/{file}"), bytes);
        self.records
            .insert((repository, name.to_string()), (file, record));
        self.write_indexes();
    }

    /// `release` with the text of a `NAMESPACE`. An empty text gives no file.
    fn release_with(
        &mut self,
        repository: &'static str,
        name: &str,
        version: &str,
        fields: &str,
        namespace: &str,
    ) {
        let files = [("NAMESPACE", namespace)];
        let files = if namespace.is_empty() {
            &[][..]
        } else {
            &files[..]
        };
        self.release_as(repository, name, version, fields, files);
    }

    /// Take `name` out of the index and move its archive.
    fn archive(&mut self, repository: &'static str, name: &str) {
        if let Some((file, _)) = self.records.remove(&(repository, name.to_string())) {
            let bytes = self
                .fake
                .documents
                .remove(&format!("{repository}/{file}"))
                .expect("the current archive");
            self.fake
                .documents
                .insert(format!("{repository}/Archive/{name}/{file}"), bytes);
            self.write_indexes();
        }
    }

    fn write_indexes(&mut self) {
        for (repository, index) in [(CRAN, INDEX_URLS[0]), (BIOC, INDEX_URLS[1])] {
            let text: String = self
                .records
                .iter()
                .filter(|((of, _), _)| *of == repository)
                .map(|(_, (_, record))| record.as_str())
                .collect();
            self.fake
                .documents
                .insert(index.to_string(), common::gzip(text.as_bytes()));
        }
    }

    fn sources_path(&self) -> PathBuf {
        self.dir.path().join("r-sources.toml")
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.path().join("r-lock.json")
    }

    fn sources(&self, cran: &[&str], bioc: &[&str], more: &str) {
        std::fs::write(
            self.sources_path(),
            format!("bioconductor = \"3.24\"\ncran = {cran:?}\nbioc = {bioc:?}\n{more}"),
        )
        .expect("r-sources.toml");
    }

    async fn lock(&self) -> Result<LockReport, RecipeError> {
        self.lock_with(&[], false).await
    }

    async fn lock_with(
        &self,
        update: &[&str],
        update_all: bool,
    ) -> Result<LockReport, RecipeError> {
        let request = LockRequest {
            sources_path: self.sources_path(),
            lock_path: self.lock_path(),
            update: update.iter().map(ToString::to_string).collect(),
            update_all,
        };
        lock(&request, &self.fake).await
    }

    fn lock_text(&self) -> String {
        std::fs::read_to_string(self.lock_path()).expect("r-lock.json")
    }

    /// The lines that the lock has now and did not have in `before`, and the
    /// lines that it lost, each as the name of its package.
    fn changed(&self, before: &str) -> (Vec<String>, Vec<String>) {
        let after = self.lock_text();
        let lines = |text: &str| -> BTreeSet<String> {
            text.lines()
                .filter(|line| line.contains("\"name\""))
                .map(|line| line.trim_end_matches(',').to_string())
                .collect()
        };
        let names = |lines: Vec<&String>| {
            lines
                .into_iter()
                .map(|line| line.split('"').nth(3).expect("a name").to_string())
                .collect()
        };
        let (before, after) = (lines(before), lines(&after));
        (
            names(after.difference(&before).collect()),
            names(before.difference(&after).collect()),
        )
    }

    fn version(&self, name: &str) -> String {
        let lock: serde_json::Value = serde_json::from_str(&self.lock_text()).expect("JSON");
        let rows = lock["packages"].as_array().expect("the rows");
        let row = rows.iter().find(|row| row["name"] == name);
        row.unwrap_or_else(|| panic!("no row of {name}"))["version"]
            .as_str()
            .expect("a version")
            .to_string()
    }

    async fn generate(&self, out: &str) -> Result<GenerateReport, RecipeError> {
        self.request(GenerateRequest {
            sources_path: Some(self.sources_path()),
            ..self.ad_hoc(out)
        })
        .await
    }

    async fn request(&self, request: GenerateRequest) -> Result<GenerateReport, RecipeError> {
        generate(&validate_request(&request)?, &self.fake).await
    }

    fn ad_hoc(&self, out: &str) -> GenerateRequest {
        GenerateRequest {
            sources_path: None,
            lock_path: Some(self.lock_path()),
            cran_roots: Vec::new(),
            bioc_roots: Vec::new(),
            github_roots: Vec::new(),
            repairs: Vec::new(),
            channel: None,
            corrections_path: None,
            out_dir: self.dir.path().join(out),
        }
    }

    /// The bytes of each recipe of an output directory, by conda name.
    fn recipes(&self, out: &str) -> BTreeMap<String, String> {
        std::fs::read_dir(self.dir.path().join(out))
            .expect("the output directory")
            .map(|entry| {
                let path = entry.expect("an entry").path();
                (
                    path.file_name()
                        .expect("a name")
                        .to_string_lossy()
                        .into_owned(),
                    std::fs::read_to_string(path.join("recipe.yaml")).expect("a recipe"),
                )
            })
            .collect()
    }

    fn requested(&self, part: &str) -> bool {
        self.fake.requests().iter().any(|url| url.contains(part))
    }

    fn forget_requests(&self) {
        self.fake.requests.lock().expect("requests").clear();
    }
}

fn github(repo: &str, commit: &str) -> String {
    format!("[[github]]\nrepo = \"{repo}\"\ncommit = \"{commit}\"\n")
}

fn refused(err: &RecipeError, needles: &[&str]) {
    assert_eq!(err.exit_code(), ExitCode::from(EXIT_USAGE), "{err}");
    for needle in needles {
        assert!(err.to_string().contains(needle), "{needle:?} in: {err}");
    }
}

/// `root` (CRAN) needs `dep` (CRAN) and `bdep` (Bioconductor).
async fn locked_world() -> World {
    let mut world = World::new();
    world.release(CRAN, "dep", "1.0", "");
    world.release(CRAN, "root", "1.0-1", "Imports: dep (>= 1.0), bdep\n");
    world.release(BIOC, "bdep", "1.0", "");
    world.sources(&["root"], &[], "");
    world.lock().await.expect("locks");
    world
}

/// Spec: "A new upstream version changes no recipe". The plan of issue #7
/// comes from these recipes only.
#[tokio::test]
async fn a_new_upstream_version_changes_no_recipe() {
    let mut world = locked_world().await;
    world.generate("before").await.expect("generates");

    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "root", "2.0", "Imports: dep (>= 2.0), more\n");
    world.release(BIOC, "bdep", "2.0", "");
    let status = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
    world.fake.failing = INDEX_URLS.map(|url| (url.to_string(), status)).to_vec();
    world.forget_requests();
    world.generate("after").await.expect("generates");

    assert_eq!(world.recipes("before"), world.recipes("after"));
    assert_eq!(world.recipes("after").len(), 3);
    assert!(!world.requested("PACKAGES"), "{:?}", world.fake.requests());
}

/// Spec: "A source that left its first URL comes from the archive URL" and "A
/// source that is nowhere stops the run".
#[tokio::test]
async fn a_source_that_moved_comes_from_the_archive() {
    let mut world = locked_world().await;
    world.generate("before").await.expect("generates");
    for (repository, name) in [(CRAN, "dep"), (CRAN, "root"), (BIOC, "bdep")] {
        world.archive(repository, name);
    }
    world.generate("after").await.expect("generates");
    assert_eq!(world.recipes("before"), world.recipes("after"));
    assert!(world.requested(&format!("{BIOC}/Archive/bdep/bdep_1.0.tar.gz")));

    world
        .fake
        .documents
        .remove(&format!("{BIOC}/Archive/bdep/bdep_1.0.tar.gz"));
    let err = world.generate("gone").await.expect_err("no source");
    refused(&err, &["no source archive for bdep"]);
    assert_eq!(world.recipes("gone"), BTreeMap::new());
}

/// Spec: "Different bytes stop the run".
#[tokio::test]
async fn different_bytes_stop_the_run() {
    let mut world = locked_world().await;
    let good = archive("dep", "1.0", "", &[]);
    let other = archive("dep", "1.0", "URL: https://example.test\n", &[]);
    world
        .fake
        .documents
        .insert(format!("{CRAN}/dep_1.0.tar.gz"), other.clone());
    world
        .fake
        .documents
        .insert(format!("{CRAN}/Archive/dep/dep_1.0.tar.gz"), good.clone());
    let err = world.generate("out").await.expect_err("other bytes");
    refused(
        &err,
        &[
            "dep: ",
            &common::sha256_hex(&other),
            &common::sha256_hex(&good),
        ],
    );
    assert_eq!(world.recipes("out"), BTreeMap::new());
}

/// Spec: "A row that does not agree with its source is refused", for a git
/// commit: no sha256 protects its row.
#[tokio::test]
async fn a_git_row_that_disagrees_with_its_commit_is_refused() {
    let mut world = locked_world().await;
    world.fake.add_github(
        "owner/tool",
        COMMIT,
        "Package: tool\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: dep (>= 1.0)\n",
    );
    world.sources(&["root"], &[], &github("owner/tool", COMMIT));
    world.lock().await.expect("locks");
    let good = world.lock_text();
    let row = good
        .lines()
        .find(|line| line.contains("\"tool\""))
        .expect("the row");
    for (from, to, needle) in [
        ("\"version\":\"1.0\"", "\"version\":\"1.1\"", "tool 1.1"),
        ("dep >=1.0", "dep", "Imports"),
    ] {
        std::fs::write(world.lock_path(), good.replace(row, &row.replace(from, to)))
            .expect("the edited lock");
        let err = world.generate("out").await.expect_err("the row lies");
        refused(&err, &["tool", needle, "r-lock.json says"]);
    }
}

/// Spec: "A catalog run without the lock is a usage error".
#[tokio::test]
async fn a_catalog_run_needs_the_lock_alone() {
    let world = locked_world().await;
    world.forget_requests();
    let catalog = GenerateRequest {
        sources_path: Some(world.sources_path()),
        ..world.ad_hoc("out")
    };
    for (request, needle) in [
        (
            GenerateRequest {
                lock_path: None,
                ..catalog.clone()
            },
            "--sources needs --lock",
        ),
        (
            GenerateRequest {
                bioc_roots: vec!["bdep".to_string()],
                ..catalog.clone()
            },
            "--sources does not go with --bioc",
        ),
        (world.ad_hoc("out"), "no roots"),
    ] {
        let err = world.request(request).await.expect_err("refused");
        assert!(matches!(err, RecipeError::Usage(_)), "{err:?}");
        refused(&err, &[needle]);
    }
    world.sources(&["root", "absent"], &[], "");
    let err = world.request(catalog).await.expect_err("the lock is old");
    refused(&err, &["absent has no row", "inflexa-r-recipes lock"]);
    assert_eq!(world.fake.requests(), Vec::<String>::new());
}

/// Spec: "An added package changes only its own row and its new dependencies".
#[tokio::test]
async fn an_added_package_changes_only_its_row_and_its_new_dependencies() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.generate("before").await.expect("generates");
    world.release(CRAN, "dep", "2.0", "");
    world.release(BIOC, "bdep", "2.0", "");
    world.release(CRAN, "fresh", "0.1", "");
    world.release(
        CRAN,
        "added",
        "3.0",
        "Imports: dep, fresh\nLinkingTo: bdep\n",
    );
    world.sources(&["root", "added"], &[], "");
    let report = world.lock().await.expect("locks");
    assert_eq!(
        report,
        LockReport {
            added: vec!["added 3.0".to_string(), "fresh 0.1".to_string()],
            ..LockReport::default()
        }
    );
    assert_eq!(
        world.changed(&before),
        (vec!["added".to_string(), "fresh".to_string()], Vec::new())
    );

    world.generate("after").await.expect("generates");
    let mut after = world.recipes("after");
    assert!(after.remove("r-added").is_some() && after.remove("r-fresh").is_some());
    assert_eq!(world.recipes("before"), after);

    let text = world.lock_text();
    let report = world.lock().await.expect("locks again");
    assert_eq!(report.to_string(), "the lock is up to date\n");
    assert_eq!(world.lock_text(), text);
}

/// Spec: "A deleted package keeps its row".
#[tokio::test]
async fn a_deleted_package_keeps_its_row() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.archive(CRAN, "dep");
    world.archive(CRAN, "root");
    world.lock().await.expect("locks");
    assert_eq!(world.lock_text(), before);
    let err = world
        .lock_with(&["dep"], false)
        .await
        .expect_err("no index has it");
    refused(&err, &["no source gives", "dep (needed by root)"]);
    world.fake.documents.insert(
        format!("{CRAN}/Archive/root/"),
        b"<a href=\"root_1.0-1.tar.gz\">root_1.0-1.tar.gz</a>".to_vec(),
    );
    let err = world
        .lock_with(&["root"], false)
        .await
        .expect_err("the catalog takes no archived root");
    refused(&err, &["no source gives", "root (a root)"]);
    assert_eq!(world.lock_text(), before);
}

/// Spec: "A locked name hides the live records of that name". Without the
/// lock, a dependency resolves in CRAN before Bioconductor.
#[tokio::test]
async fn a_locked_name_hides_the_live_records() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "bdep", "9.0", "");
    world.lock().await.expect("locks");
    assert_eq!(world.lock_text(), before);
}

/// Spec: "A removed root drops its rows".
#[tokio::test]
async fn a_removed_root_drops_its_rows() {
    let mut world = locked_world().await;
    world.release(CRAN, "other", "1.0", "Imports: dep\n");
    world.sources(&["root", "other"], &[], "");
    world.lock().await.expect("locks");
    world.sources(&["other"], &[], "");
    let report = world.lock().await.expect("locks");
    assert_eq!(report.removed, ["bdep 1.0", "root 1.0-1"]);
    assert_eq!((report.added, report.moved), (Vec::new(), Vec::new()));
    assert_eq!(world.version("dep"), "1.0");
}

/// Spec: "A changed entry replaces its row".
#[tokio::test]
async fn a_changed_entry_replaces_its_row() {
    let mut world = locked_world().await;
    let other = "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2";
    for (commit, version) in [(COMMIT, "0.8"), (other, "1.5")] {
        world.fake.add_github(
            "cran/dep",
            commit,
            &format!("Package: dep\nTitle: T\nVersion: {version}\nDescription: D.\nLicense: MIT\n"),
        );
    }
    let before = world.lock_text();
    world.sources(&["root"], &[], &github("cran/dep", other));
    let report = world.lock().await.expect("locks");
    assert_eq!(
        report.moved,
        ["dep 1.0 -> 1.5: the github entry cran/dep gives it"]
    );
    assert_eq!(world.changed(&before).0, ["dep"]);

    // `root` needs `dep >= 1.0`, and no other source than the entry is allowed.
    world.sources(&["root"], &[], &github("cran/dep", COMMIT));
    let err = world.lock().await.expect_err("the pin is too old");
    refused(
        &err,
        &["root needs dep >=1.0", "the pinned commit has dep 0.8"],
    );

    world.sources(&["root"], &[], "");
    let report = world.lock().await.expect("locks");
    assert_eq!(report.moved, ["dep 1.5 -> 1.0: r-sources.toml changed"]);
    assert_eq!(world.lock_text(), before);
}

/// Spec: "A new Bioconductor release makes the Bioconductor rows again".
#[tokio::test]
async fn a_new_bioconductor_release_makes_its_rows_again() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "dep", "2.0", "");
    let bytes = archive("bdep", "5.0", "", &[]);
    let index = format!(
        "Package: bdep\nVersion: 5.0\nLicense: MIT\nMD5sum: {}\n",
        common::md5_hex(&bytes)
    );
    for url in INDEX_URLS {
        world
            .fake
            .documents
            .entry(url.replace("/3.24/", "/3.25/"))
            .or_insert_with(|| common::gzip(b""));
    }
    world.fake.documents.insert(
        INDEX_URLS[1].replace("/3.24/", "/3.25/"),
        common::gzip(index.as_bytes()),
    );
    world.fake.documents.insert(
        format!("{}/bdep_5.0.tar.gz", BIOC.replace("/3.24/", "/3.25/")),
        bytes,
    );
    let sources = std::fs::read_to_string(world.sources_path()).expect("r-sources.toml");
    std::fs::write(world.sources_path(), sources.replace("3.24", "3.25")).expect("the release");
    let report = world.lock().await.expect("locks");
    assert_eq!(report.moved, ["bdep 1.0 -> 5.0: r-sources.toml changed"]);
    assert_eq!(world.changed(&before).0, ["bdep"]);
    assert!(world.lock_text().contains("\"bioconductor\": \"3.25\""));
    world.generate("out").await.expect("the lock is valid");
    assert!(world.recipes("out")["r-bdep"].contains("/packages/3.25/bioc/"));
}

/// Spec: "A failure changes no file".
#[tokio::test]
async fn a_failure_changes_no_file() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "added", "1.0", "");
    world
        .fake
        .documents
        .remove(&format!("{CRAN}/added_1.0.tar.gz"));
    world.sources(&["root", "added"], &[], "");
    let err = world.lock().await.expect_err("no archive");
    refused(&err, &["no source archive for added"]);
    assert_eq!(world.lock_text(), before);
}

/// Spec: "A requirement moves one locked package".
#[tokio::test]
async fn a_requirement_moves_one_locked_package() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "root", "2.0", "Imports: dep, bdep\n");
    world.release(BIOC, "bdep", "2.0", "");
    world.release(CRAN, "added", "3.0", "Imports: dep (>= 1.5-1)\n");
    world.sources(&["root", "added"], &[], "");
    let report = world.lock().await.expect("locks");
    assert_eq!(report.added, ["added 3.0"]);
    assert_eq!(report.moved, ["dep 1.0 -> 2.0: added needs dep >=1.5.1"]);
    assert_eq!(world.changed(&before).0, ["added", "dep"]);
    assert_eq!(world.version("root"), "1.0-1");
}

/// Spec: "A constraint that no version satisfies stops the command".
#[tokio::test]
async fn a_constraint_that_no_version_satisfies_stops() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "added", "3.0", "Imports: dep (< 1.0)\n");
    world.sources(&["root", "added"], &[], "");
    let err = world.lock().await.expect_err("no version");
    refused(&err, &["added needs dep <1.0", "dep 2.0"]);
    assert_eq!(world.lock_text(), before);
}

/// Spec: "A package that leaves the closure moves no row". `lib 2.0` needs
/// `ccc >= 2.0`, but `keep 2.0` does not need `lib` any more.
#[tokio::test]
async fn a_package_that_leaves_the_closure_moves_no_row() {
    let mut world = World::new();
    world.release(CRAN, "bbb", "1.0", "");
    world.release(CRAN, "ccc", "1.0", "Imports: bbb\n");
    world.release(CRAN, "lib", "1.0", "");
    world.release(CRAN, "keep", "1.0", "Imports: bbb, ccc, lib\n");
    world.sources(&["keep"], &[], "");
    world.lock().await.expect("locks");
    let before = world.lock_text();
    world.release(CRAN, "bbb", "2.0", "");
    world.release(CRAN, "ccc", "2.0", "Imports: bbb (>= 2.0)\n");
    world.release(CRAN, "lib", "2.0", "Imports: ccc (>= 2.0)\n");
    world.release(CRAN, "keep", "2.0", "Imports: bbb, ccc\n");
    world.release(CRAN, "new", "1.0", "Imports: keep (>= 2.0)\n");
    world.sources(&["keep", "new"], &[], "");
    let report = world.lock_with(&["lib"], false).await.expect("locks");
    assert_eq!(report.moved, ["keep 1.0 -> 2.0: new needs keep >=2.0"]);
    assert_eq!(report.removed, ["lib 1.0"]);
    assert_eq!(world.changed(&before).0, ["keep", "new"]);

    // A user install writes no recipe for a package that nothing moved.
    std::fs::write(world.lock_path(), &before).expect("the first lock");
    let report = world
        .request(GenerateRequest {
            cran_roots: vec!["new".to_string()],
            ..world.ad_hoc("new")
        })
        .await
        .expect("generates");
    assert_eq!(report.moved, ["r-keep 1.0 -> 2.0: new needs keep >=2.0"]);
    assert_eq!(report.locked, ["r-bbb", "r-ccc"]);
}

/// Spec: "A package of Remotes needs an entry": only a package of the closure
/// needs one. `ccc 2.0` needs `orphan`, but `ccc` keeps its row.
#[tokio::test]
async fn a_repository_that_the_closure_does_not_need_wants_no_entry() {
    let mut world = World::new();
    world.release(CRAN, "ccc", "1.0", "");
    world.release(CRAN, "lib", "1.0", "");
    world.release(CRAN, "keep", "1.0", "Imports: ccc, lib\n");
    world.sources(&["keep"], &[], "");
    world.lock().await.expect("locks");
    let before = world.lock_text();
    let orphan = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    world.fake.add_github(
        "example/tool",
        COMMIT,
        "Package: tool\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: keep (>= 2.0)\nRemotes: example/orphan\n",
    );
    world.fake.add_github(
        "example/orphan",
        orphan,
        "Package: orphan\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
    );
    world.fake.documents.insert(
        "https://api.github.com/repos/example/orphan".to_string(),
        common::github_repo_json("main"),
    );
    world.fake.documents.insert(
        "https://api.github.com/repos/example/orphan/commits/main".to_string(),
        common::github_commit_json(orphan),
    );
    world.release(CRAN, "ccc", "2.0", "Imports: orphan\n");
    world.release(CRAN, "lib", "2.0", "Imports: ccc (>= 2.0)\n");
    world.release(CRAN, "keep", "2.0", "Imports: ccc\n");
    world.sources(&["keep"], &[], &github("example/tool", COMMIT));
    let report = world.lock_with(&["lib"], false).await.expect("locks");
    assert!(world.requested("example/orphan"));
    assert_eq!(report.moved, ["keep 1.0 -> 2.0: tool needs keep >=2.0"]);
    assert_eq!(world.changed(&before).0, ["keep", "tool"]);
}

/// Spec: "A requirement moves one locked package", when the locked version of
/// `keep` does not permit the new version of `ccc`.
#[tokio::test]
async fn two_rows_that_need_each_other_move_together() {
    let mut world = World::new();
    world.release(CRAN, "ccc", "1.0", "");
    world.release(CRAN, "keep", "1.0", "Imports: ccc (< 2.0)\n");
    world.sources(&["keep"], &[], "");
    world.lock().await.expect("locks");
    world.release(CRAN, "ccc", "2.0", "");
    world.release(CRAN, "keep", "2.0", "Imports: ccc\n");
    world.release(CRAN, "new", "1.0", "Imports: ccc (>= 2.0), keep (>= 2.0)\n");
    world.sources(&["keep", "new"], &[], "");
    let report = world.lock().await.expect("locks");
    assert_eq!(
        report.moved,
        [
            "ccc 1.0 -> 2.0: new needs ccc >=2.0",
            "keep 1.0 -> 2.0: new needs keep >=2.0",
        ]
    );
}

/// Spec: "A requirement does not move a pinned commit", also when an index has
/// the newer version.
#[tokio::test]
async fn a_requirement_does_not_move_a_pinned_commit() {
    let mut world = locked_world().await;
    world.fake.add_github(
        "cran/pinned",
        COMMIT,
        "Package: pinned\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    let entry = github("cran/pinned", COMMIT);
    world.sources(&["root"], &[], &entry);
    world.lock().await.expect("locks");
    let before = world.lock_text();
    world.release(CRAN, "pinned", "3.0", "");
    world.release(CRAN, "added", "1.0", "Imports: pinned (>= 2.0)\n");
    world.sources(&["root", "added"], &[], &entry);
    let err = world.lock().await.expect_err("the commit is pinned");
    refused(
        &err,
        &[
            "added needs pinned >=2.0",
            "the pinned commit has pinned 1.0",
        ],
    );
    assert_eq!(world.lock_text(), before);
}

/// Spec: "An update moves only the named packages" and "An update of an
/// unknown package is a usage error".
#[tokio::test]
async fn an_update_moves_only_the_named_packages() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "dep", "2.0", "");
    world.release(BIOC, "bdep", "2.0", "");
    let report = world.lock_with(&["DEP"], false).await.expect("locks");
    assert_eq!(report.moved, ["dep 1.0 -> 2.0: an update was asked for"]);
    assert_eq!(world.changed(&before).0, ["dep"]);

    world.forget_requests();
    let err = world
        .lock_with(&["absent"], false)
        .await
        .expect_err("no row");
    refused(&err, &["--update absent", "no row"]);
    assert_eq!(world.fake.requests(), Vec::<String>::new());
}

/// Spec: "An update of all moves each package".
#[tokio::test]
async fn an_update_of_all_moves_each_package() {
    let mut world = locked_world().await;
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "root", "2.0", "Imports: dep\n");
    let report = world.lock_with(&[], true).await.expect("locks");
    assert_eq!(report.moved.len(), 2, "{report}");
    assert_eq!(report.removed, ["bdep 1.0"]);
    assert_eq!(world.version("root"), "2.0");
}

/// Spec: "A package of Remotes needs an entry".
#[tokio::test]
async fn a_package_of_remotes_needs_an_entry() {
    let orphan = "d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4";
    for (place, subdir) in [
        ("example/orphan", ""),
        ("example/orphan/r", "subdir = \"r\"\n"),
    ] {
        let mut world = locked_world().await;
        let before = world.lock_text();
        world.fake.add_github(
            "example/tool",
            COMMIT,
            &format!("Package: tool\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\nImports: orphan\nRemotes: {place}\n"),
        );
        world.fake.add_github(
            place,
            orphan,
            "Package: orphan\nTitle: T\nVersion: 2.1\nDescription: D.\nLicense: MIT\n",
        );
        world.fake.documents.insert(
            "https://api.github.com/repos/example/orphan".to_string(),
            common::github_repo_json("main"),
        );
        world.fake.documents.insert(
            "https://api.github.com/repos/example/orphan/commits/main".to_string(),
            common::github_commit_json(orphan),
        );
        let tool = github("example/tool", COMMIT);
        world.sources(&["root"], &[], &tool);
        let err = world.lock().await.expect_err("an unpinned repository");
        let entry = format!("{}{subdir}", github("example/orphan", orphan));
        let (header, fields) = entry.split_once('\n').expect("two parts");
        refused(&err, &[header, "# orphan 2.1", fields.trim_end()]);
        assert_eq!(
            err.to_string().contains("subdir"),
            !subdir.is_empty(),
            "{err}"
        );
        assert_eq!(world.lock_text(), before);

        world.sources(&["root"], &[], &format!("{tool}{entry}"));
        let report = world.lock().await.expect("locks");
        assert_eq!(report.added, ["orphan 2.1", "tool 1.0"]);
    }
}

/// Spec: "A dependency keeps its locked version", "A new compiled package and
/// its new dependencies get recipes", and "An ad hoc run never writes the
/// lock".
#[tokio::test]
async fn a_user_install_keeps_the_locked_versions() {
    let mut world = locked_world().await;
    let before = world.lock_text();
    world.release(CRAN, "dep", "2.0", "Imports: extra\n");
    world.release(CRAN, "extra", "1.0", "");
    world.release(CRAN, "helper", "1.0", "");
    world.release_as(
        CRAN,
        "mine",
        "1.0",
        "Imports: dep, bdep, helper\n",
        &[C_FILE],
    );
    let mine = GenerateRequest {
        cran_roots: vec!["mine".to_string()],
        ..world.ad_hoc("mine")
    };
    let report = world.request(mine.clone()).await.expect("generates");
    let recipes = world.recipes("mine");
    assert_eq!(
        recipes.keys().collect::<Vec<_>>(),
        ["r-helper", "r-mine"],
        "{report}"
    );
    assert!(recipes["r-mine"].contains("compiler('c')"));
    assert_eq!(report.locked, ["r-bdep", "r-dep"]);
    assert_eq!(report.moved, Vec::<String>::new());
    assert_eq!(world.lock_text(), before);

    let unlocked = GenerateRequest {
        lock_path: None,
        out_dir: world.dir.path().join("unlocked"),
        ..mine
    };
    world.request(unlocked).await.expect("generates");
    assert_eq!(
        world.recipes("unlocked").len(),
        5,
        "without the lock, each package comes from the live indexes"
    );
}

/// Spec: "A requirement of a user package moves a locked package", also when
/// the lock has it from a git commit, and a `--github` root wins over a row.
#[tokio::test]
async fn a_user_package_moves_one_locked_package() {
    let mut world = locked_world().await;
    world.fake.add_github(
        "cran/pinned",
        COMMIT,
        "Package: pinned\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
    );
    world.sources(&["root"], &[], &github("cran/pinned", COMMIT));
    world.lock().await.expect("locks");
    let before = world.lock_text();
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "pinned", "3.0", "");
    world.release(
        CRAN,
        "mine",
        "1.0",
        "Imports: dep (>= 2.0), bdep, pinned (> 1.0)\n",
    );
    let report = world
        .request(GenerateRequest {
            cran_roots: vec!["mine".to_string()],
            ..world.ad_hoc("mine")
        })
        .await
        .expect("generates");
    assert_eq!(
        report.moved,
        [
            "r-dep 1.0 -> 2.0: mine needs dep >=2.0",
            "r-pinned 1.0 -> 3.0: mine needs pinned >1.0",
        ]
    );
    assert!(report.to_string().contains("moved r-dep 1.0 -> 2.0"));
    let recipes = world.recipes("mine");
    assert_eq!(
        recipes.keys().collect::<Vec<_>>(),
        ["r-dep", "r-mine", "r-pinned"]
    );
    assert!(recipes["r-dep"].contains("version: \"2.0\""));
    assert_eq!(world.lock_text(), before);

    let fork = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
    world.fake.add_github(
        "me/dep",
        fork,
        "Package: dep\nTitle: T\nVersion: 1.0.9000\nDescription: D.\nLicense: MIT\n",
    );
    let report = world
        .request(GenerateRequest {
            github_roots: vec![format!("me/dep@{fork}")],
            ..world.ad_hoc("fork")
        })
        .await
        .expect("generates");
    assert_eq!(
        report.moved,
        ["r-dep 1.0 -> 1.0.9000: the github root me/dep gives it"]
    );
    assert_eq!(world.recipes("fork").len(), 1);
}

const FORK: &str = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";

impl World {
    /// A repository whose default branch is at `commit`, with an older commit
    /// for each other version. `repo` can have a subfolder.
    fn repository(&mut self, repo: &str, versions: &[(&str, &str, &str)]) {
        let parts: Vec<&str> = repo.split('/').collect();
        let name = parts.last().expect("a name");
        for (commit, version, fields) in versions {
            self.fake.add_github(
                repo,
                commit,
                &format!("Package: {name}\nTitle: T\nVersion: {version}\nDescription: D.\nLicense: MIT\n{fields}"),
            );
        }
        let (newest, _, _) = versions.last().expect("a version");
        let api = format!("https://api.github.com/repos/{}", parts[..2].join("/"));
        self.fake.documents.insert(
            format!("{api}/commits/main"),
            common::github_commit_json(newest),
        );
        self.fake
            .documents
            .insert(api, common::github_repo_json("main"));
    }

    /// Give the package of `repo` at `COMMIT` a `NAMESPACE`.
    fn namespace(&mut self, repo: &str, text: &str) {
        let source = self.fake.github.get_mut(&format!("{repo}@{COMMIT}"));
        let files = &mut source.expect("the source").files;
        files.insert("NAMESPACE".to_string(), text.as_bytes().to_vec());
    }

    /// The report of a user install with the lock, after the same install
    /// without the lock gives recipes.
    async fn install(&self, cran: &[&str], github: &[&str]) -> GenerateReport {
        let names = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        let request = GenerateRequest {
            cran_roots: names(cran),
            github_roots: names(github),
            ..self.ad_hoc("with")
        };
        self.request(GenerateRequest {
            lock_path: None,
            out_dir: self.dir.path().join("without"),
            ..request.clone()
        })
        .await
        .expect("works without the lock");
        self.request(request).await.expect("works with the lock")
    }
}

/// Spec: "An install that works without the lock works with it". The first
/// round reads `example/npkg` and does not need it, because `npkg` is locked.
#[tokio::test]
async fn a_user_install_takes_a_remote_that_an_earlier_round_did_not_need() {
    let mut world = locked_world().await;
    world.repository("example/mpkg", &[(COMMIT, "1.0", "")]);
    world.repository("example/npkg", &[(COMMIT, "1.0", ""), (FORK, "2.0", "")]);
    world.repository(
        "me/mine",
        &[(
            COMMIT,
            "1.0",
            "Imports: mpkg, npkg (>= 2.0), dep\nRemotes: example/mpkg, example/npkg\n",
        )],
    );
    world.sources(&["root"], &[], &github("example/npkg", COMMIT));
    world.lock().await.expect("locks");
    let report = world.install(&[], &["me/mine"]).await;
    assert_eq!(report.moved, ["r-npkg 1.0 -> 2.0: mine needs npkg >=2.0"]);
    assert_eq!(report.locked, ["r-dep"]);
}

/// Spec: "A GitHub package imports from a package that it does not declare".
#[tokio::test]
async fn an_import_of_namespace_is_a_dependency() {
    let mut world = locked_world().await;
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "Plot", "1.0", "Imports: more\n");
    world.release(CRAN, "maybe", "1.0", "");
    world.release(BIOC, "more", "1.0", "");
    world.release(CRAN, "needed", "1.0", "");
    world.repository("me/fromgit", &[(COMMIT, "1.0", "")]);
    world.repository("me/mono/rem", &[(COMMIT, "1.0", "")]);
    let mine =
        "Depends: Needed\nImports: rem\nLinkingTo: more\nSuggests: Plot\nRemotes: me/mono/rem\n";
    world.repository("me/mine", &[(COMMIT, "1.0", mine)]);
    let mine = "import(rem, needed, stats)\nimportFrom(Plot, x)\nimportFrom(dep, y)\nimport(more, unknown.pkg)\nif (z) import(maybe)\n";
    for (repo, namespace) in [
        ("me/mine", mine),
        (
            "me/mono/rem",
            "import(fromgit)\nimport(rem)\nimport(u1, u2, u3, u4, u5, u6, u7)",
        ),
    ] {
        world.namespace(repo, namespace);
    }
    let request = GenerateRequest {
        github_roots: vec!["me/mine".to_string(), "me/fromgit".to_string()],
        ..world.ad_hoc("with")
    };
    let report = world.request(request).await.expect("generates");
    assert_eq!(report.locked, ["r-dep"]);
    let written: Vec<&str> = report
        .written
        .iter()
        .map(|of| of.conda_name.as_str())
        .collect();
    assert_eq!(
        written,
        [
            "r-fromgit",
            "r-mine",
            "r-more",
            "r-needed",
            "r-plot",
            "r-rem"
        ]
    );
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    let packages = json["packages"].as_array().expect("packages");
    let of = |name: &str| packages.iter().find(|of| of["name"] == name).expect(name);
    for (name, repairs, needs) in [
        (
            "r-mine",
            vec![
                "r-mine=package:r-dep",
                "r-mine=package:r-more",
                "r-mine=package:r-plot",
            ],
            vec![
                "r-base ==4.6.2",
                "r-dep",
                "r-more",
                "r-needed",
                "r-plot",
                "r-rem",
            ],
        ),
        (
            "r-rem",
            vec!["r-rem=package:r-fromgit"],
            vec!["r-base ==4.6.2", "r-fromgit"],
        ),
        ("r-fromgit", vec![], vec!["r-base ==4.6.2"]),
    ] {
        let package = of(name);
        assert_eq!(package["repairs"], serde_json::json!(repairs), "{name}");
        let run = package["requirements"]["run"].as_array().expect("run");
        let run: BTreeSet<&str> = run.iter().filter_map(|of| of.as_str()).collect();
        assert_eq!(run, needs.into_iter().collect(), "{name}");
    }
    let text = report.to_string();
    let notes: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("no source has"))
        .collect();
    assert_eq!(
        notes,
        [
            "note mine: its NAMESPACE imports from packages that no source has: unknown.pkg",
            "note rem: its NAMESPACE imports from packages that no source has: u1, u2, u3, u4, u5, and 2 more",
        ]
    );
    let files = world.fake.files.lock().expect("files");
    let read: Vec<&String> = files
        .iter()
        .filter(|of| of.ends_with("/NAMESPACE"))
        .collect();
    assert_eq!(
        read,
        [
            "https://github.com/me/fromgit/NAMESPACE",
            "https://github.com/me/mine/NAMESPACE",
            "https://github.com/me/mono/rem/NAMESPACE",
        ]
    );
}

/// Spec: "A NAMESPACE that imports from many packages". A declared package does not count.
#[tokio::test]
async fn a_namespace_that_imports_from_many_packages_is_refused() {
    let mut world = locked_world().await;
    for (count, is_refused) in [(100, false), (101, true)] {
        world.repository(
            "me/mine",
            &[(COMMIT, "1.0", "Depends: dep\nImports: bdep\n")],
        );
        let names: Vec<String> = (0..count).map(|of| format!("u{of}")).collect();
        world.namespace(
            "me/mine",
            &format!("import(dep, bdep, {})", names.join(", ")),
        );
        let request = GenerateRequest {
            github_roots: vec!["me/mine".to_string()],
            ..world.ad_hoc("out")
        };
        let result = world.request(request).await;
        if is_refused {
            let err = result.expect_err("too many packages");
            refused(&err, &["me/mine/NAMESPACE: it imports from more than 100"]);
        } else {
            let text = result.expect("generates").to_string();
            assert!(
                text.contains("u0, u1, u10, u11, u12, and 95 more"),
                "{text}"
            );
        }
    }
}

/// Spec: "An import that only the lock has" and "A dependency that only the lock has". The locked
/// `strict` does not permit the `dep` that `mine` needs, thus each row leaves the lock.
#[tokio::test]
async fn a_package_that_only_the_lock_has_comes_back() {
    let needs = "Imports: strict, dep (>= 2.0)";
    let imports = format!("{needs}, gone\n");
    let needs = format!("{needs}\n");
    let repair = "r-mine=package:r-gone";
    let import = "import(gone)\n";
    for (of_gone, of_mine, namespace, repairs, root, locked) in [
        ("", &needs, import, vec![], None, vec!["r-gone"]),
        ("", &needs, "", vec![repair], None, vec!["r-gone"]),
        ("", &imports, "", vec![], None, vec!["r-gone"]),
        ("", &needs, "", vec![], Some("gone"), vec!["r-gone"]),
        (
            "Imports: more\n",
            &needs,
            import,
            vec![],
            None,
            vec!["r-gone", "r-more"],
        ),
        (
            "Imports: dep (< 2.0)\n",
            &needs,
            import,
            vec![],
            None,
            vec![],
        ),
    ] {
        let mut world = locked_world().await;
        world.release(CRAN, "more", "1.0", "");
        world.release(CRAN, "gone", "1.0", of_gone);
        world.release(CRAN, "strict", "1.0", "Imports: dep (< 2.0)\n");
        world.sources(&["root", "strict", "gone", "more"], &[], "");
        world.lock().await.expect("locks");
        world.release(CRAN, "dep", "2.0", "");
        world.release(CRAN, "strict", "2.0", "Imports: dep\n");
        world.archive(CRAN, "gone");
        world.archive(CRAN, "more");
        world.repository("me/mine", &[(COMMIT, "1.0", of_mine)]);
        world.namespace("me/mine", namespace);
        let request = GenerateRequest {
            cran_roots: root.iter().map(ToString::to_string).collect(),
            github_roots: vec!["me/mine".to_string()],
            repairs: repairs
                .iter()
                .map(|of| of.parse().expect("a repair"))
                .collect(),
            ..world.ad_hoc("out")
        };
        let result = world.request(request).await;
        let case = format!("{of_gone:?} {of_mine:?} {namespace:?} {repairs:?} {root:?}");
        if locked.is_empty() {
            let err = result.expect_err(&case);
            refused(
                &err,
                &[
                    "mine 1.0 needs dep >=2.0, and gone 1.0 needs dep <2.0, and only the lock has gone 1.0",
                ],
            );
            continue;
        }
        let report = result.unwrap_or_else(|err| panic!("{case}: {err}"));
        assert_eq!(report.locked, locked, "{case}");
        assert_eq!(
            report.moved,
            [
                "r-dep 1.0 -> 2.0: mine needs dep >=2.0",
                "r-strict 1.0 -> 2.0: the closure does not resolve with the locked version",
            ],
            "{case}"
        );
        let packages = report.packages.iter();
        let recipes = packages.filter_map(|of| of.recipe.as_ref());
        let found: Vec<String> = recipes
            .flat_map(|of| of.repairs.iter().map(ToString::to_string))
            .collect();
        let is_repair = !namespace.is_empty() || !repairs.is_empty();
        assert_eq!(found, vec![repair; usize::from(is_repair)], "{case}");
        assert!(report.published.is_empty(), "{case}: {report}");
    }
}

/// The newest `strict` works with the row of `gone`, thus its own row does not come back.
#[tokio::test]
async fn only_the_row_of_the_absent_package_comes_back() {
    let mut world = locked_world().await;
    world.release(CRAN, "gone", "1.0", "");
    world.release(CRAN, "strict", "1.0", "");
    world.release(CRAN, "holder", "1.0", "Imports: dep (< 2.0)\n");
    world.sources(&["root", "strict", "holder", "gone"], &[], "");
    world.lock().await.expect("locks");
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "holder", "2.0", "Imports: dep\n");
    world.release(CRAN, "strict", "2.0", "Imports: gone\n");
    world.archive(CRAN, "gone");
    let needs = "Imports: strict (>= 2.0), holder, dep (>= 2.0)\n";
    world.repository("me/mine", &[(COMMIT, "1.0", needs)]);
    let request = GenerateRequest {
        github_roots: vec!["me/mine".to_string()],
        ..world.ad_hoc("out")
    };
    let report = world.request(request).await.expect("generates");
    assert_eq!(report.locked, ["r-gone"]);
}

/// Spec: "A dependency that only the lock has". `gone` agrees only with the locked `dep`, and the
/// locked `dep` only with the locked `plain`. The user can take the newer `dep` from GitHub.
#[tokio::test]
async fn the_rows_that_a_package_of_the_lock_needs_come_back_with_it() {
    let mut world = locked_world().await;
    world.release(CRAN, "extra", "1.0", "");
    world.release(CRAN, "gone", "1.0", "Imports: dep (< 2.0)\n");
    world.release(CRAN, "plain", "1.0", "Imports: dep\n");
    world.release(CRAN, "strict", "1.0", "Imports: extra (< 2.0)\n");
    world.sources(&["root", "gone", "plain", "strict"], &[], "");
    world.lock().await.expect("locks");
    for (name, fields) in [
        ("dep", ""),
        ("extra", ""),
        ("plain", "Imports: dep (>= 2.0)\n"),
        ("strict", "Imports: extra\n"),
    ] {
        world.release(CRAN, name, "2.0", fields);
    }
    world.archive(CRAN, "gone");
    let needs = "Imports: gone, plain, strict, extra (>= 2.0)\n";
    world.repository("me/mine", &[(COMMIT, "1.0", needs)]);
    world.repository("me/dep", &[(COMMIT, "2.0", "")]);
    let request = GenerateRequest {
        github_roots: vec!["me/mine".to_string()],
        ..world.ad_hoc("out")
    };
    let report = world.request(request.clone()).await.expect("generates");
    assert_eq!(report.locked, ["r-dep", "r-gone", "r-plain"]);
    let github_roots = vec!["me/mine".to_string(), "me/dep".to_string()];
    let request = GenerateRequest {
        github_roots,
        ..request
    };
    let err = world.request(request).await.expect_err("two versions");
    refused(
        &err,
        &[
            "gone 1.0 needs dep <2.0, and the run can have only dep 2.0, and only the lock has gone 1.0",
        ],
    );
}

/// Spec: "A new version needs a package that no source has". The locked `strict` does not permit the
/// `dep` that `mine` needs, thus each row leaves the lock.
#[tokio::test]
async fn a_row_comes_back_when_its_new_version_needs_an_absent_package() {
    let mut world = locked_world().await;
    world.release(CRAN, "plain", "1.0", "");
    world.release(CRAN, "strict", "1.0", "Imports: dep (< 2.0)\n");
    world.release(CRAN, "user", "1.0", "Imports: plain\n");
    world.sources(&["root", "plain", "strict", "user"], &[], "");
    world.lock().await.expect("locks");
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "plain", "2.0", "Imports: nowhere\n");
    world.release(CRAN, "strict", "2.0", "Imports: dep\n");
    let needs = "Imports: strict, plain, dep (>= 2.0)\n";
    world.repository("me/mine", &[(COMMIT, "1.0", needs)]);
    let request = |out: &str| GenerateRequest {
        github_roots: vec!["me/mine".to_string()],
        ..world.ad_hoc(out)
    };
    let report = world.request(request("out")).await.expect("generates");
    assert_eq!(report.locked, ["r-plain"]);
    let moved: Vec<&str> = report.moved.iter().map(|of| &of[..6]).collect();
    assert_eq!(moved, ["r-dep ", "r-stri"]);

    let request = request("newer");
    let needs = "Imports: strict, plain (>= 2.0), dep (>= 2.0)\n";
    world.repository("me/mine", &[(COMMIT, "1.0", needs)]);
    let err = world.request(request).await.expect_err("no version works");
    refused(
        &err,
        &[
            "mine 1.0 needs plain >=2.0, and the newest version of plain needs nowhere, which no source has",
        ],
    );

    // The error has each step to the absent package.
    world.release(CRAN, "user", "2.0", "Imports: plain (>= 2.0)\n");
    let needs = "Imports: strict, plain, user (>= 2.0), dep (>= 2.0)\n";
    world.repository("me/mine", &[(COMMIT, "1.0", needs)]);
    let request = GenerateRequest {
        github_roots: vec!["me/mine".to_string()],
        ..world.ad_hoc("chain")
    };
    let err = world.request(request).await.expect_err("no version works");
    refused(
        &err,
        &[
            "mine 1.0 needs user >=2.0, and user 2.0 needs plain >=2.0, and the newest version of plain needs nowhere, which no source has",
        ],
    );

    // The locked `plain` does not take the place of the one that the user requests.
    let needs = "Imports: plain\n";
    world.repository("me/mine", &[(COMMIT, "1.0", needs)]);
    world.repository("me/plain", &[(COMMIT, "3.0", "Imports: nowhere\n")]);
    let request = GenerateRequest {
        github_roots: vec!["me/mine".to_string(), "me/plain".to_string()],
        ..world.ad_hoc("root")
    };
    let err = world.request(request).await.expect_err("an absent package");
    refused(&err, &["nowhere (needed by plain)"]);
}

/// Spec: "GitHub does not answer for the NAMESPACE of a package" and "A NAMESPACE over the limit".
#[tokio::test]
async fn a_namespace_that_does_not_load_fails_the_run() {
    let mut world = locked_world().await;
    world.repository("me/mine", &[(COMMIT, "1.0", "Imports: dep\n")]);
    let url = "https://github.com/me/mine/NAMESPACE".to_string();
    let request = GenerateRequest {
        github_roots: vec!["me/mine".to_string()],
        ..world.ad_hoc("out")
    };
    world.namespace("me/mine", &" ".repeat(4 * 1024 * 1024 + 1));
    let err = world.request(request.clone()).await.expect_err("too large");
    refused(&err, &["me/mine/NAMESPACE", "4194304 bytes"]);
    let status = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
    world.fake.failing.push((url, status));
    let err = world.request(request).await.expect_err("no answer");
    assert_eq!(err.exit_code(), ExitCode::from(EXIT_NETWORK), "{err}");
    assert!(err.to_string().contains("me/mine/NAMESPACE"), "{err}");
}

/// Spec: "A run of the catalog reads no NAMESPACE". The gate builds each package of the catalog.
#[tokio::test]
async fn the_catalog_reads_no_namespace() {
    let mut world = locked_world().await;
    world.repository("example/tool", &[(COMMIT, "1.0", "Imports: dep\n")]);
    let status = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
    let url = "https://github.com/example/tool/NAMESPACE";
    world.fake.failing.push((url.to_string(), status));
    world.sources(&["root"], &[], &github("example/tool", COMMIT));
    world.lock().await.expect("locks");
    world.generate("out").await.expect("generates");
}

/// Release each version of `name` with its fields and its `NAMESPACE`. The last one is current, and the
/// CRAN archive has the others.
fn release_all(world: &mut World, name: &str, versions: &[(&str, &str, &str)]) {
    let mut listing = String::new();
    for (index, (version, fields, namespace)) in versions.iter().enumerate() {
        world.release_with(CRAN, name, version, fields, namespace);
        if index + 1 < versions.len() {
            listing.push_str(&format!("<a href=\"{name}_{version}.tar.gz\">x</a>\n"));
        }
    }
    let folder = format!("{CRAN}/Archive/{name}/");
    world.fake.documents.insert(folder, listing.into_bytes());
}

/// `importer` 1.0, whose `NAMESPACE` is `imports`, and the versions of `dep` with their `NAMESPACE`, the
/// last one current. A version with no text has no `NAMESPACE`.
fn lost_world(imports: &str, versions: &[(&str, &str)], fields: &str) -> World {
    let mut world = World::new();
    let versions: Vec<(&str, &str, &str)> = versions
        .iter()
        .map(|(version, namespace)| (*version, "", *namespace))
        .collect();
    release_all(&mut world, "dep", &versions);
    let fields = format!("Imports: dep\n{fields}");
    world.release_with(BIOC, "importer", "1.0", &fields, imports);
    world
}

async fn install_importer(world: &World, cran: &[&str]) -> GenerateReport {
    let request = GenerateRequest {
        lock_path: None,
        cran_roots: cran.iter().map(ToString::to_string).collect(),
        bioc_roots: vec!["importer".to_string()],
        ..world.ad_hoc("out")
    };
    world.request(request).await.expect("generates")
}

fn package_of(report: &GenerateReport, name: &str) -> serde_json::Value {
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    let packages = json["packages"].as_array().expect("packages");
    let package = packages.iter().find(|of| of["name"] == name);
    package.expect(name).clone()
}

/// The texts about the names that `package` misses.
fn lost_of(report: &GenerateReport, package: &str) -> Vec<String> {
    let lost = report.lost_names.iter();
    let lost = lost.filter(|lost| lost.package == package);
    lost.map(ToString::to_string).collect()
}

/// Spec: "The newest version of a dependency lost a function".
#[tokio::test]
async fn a_dependency_that_lost_a_name_gets_its_newest_version_that_has_it() {
    let world = lost_world(
        "importFrom(dep, \"%>%\", kept)\nimportFrom(dep, kept)\n",
        &[
            ("0.9", "export(\"%>%\", kept)\n"),
            ("1.0-5", "export(\"%>%\")\nexport(kept)\n"),
            ("1.0-6", "export(kept)\n"),
            ("1.1.0", "export(kept)\n"),
        ],
        "",
    );
    let report = install_importer(&world, &[]).await;
    assert_eq!(package_of(&report, "r-dep")["version"], "1.0_5");
    let lost = "`r-importer` imports %>%, which `r-dep` 1.1.0 does not export, thus the install takes 1.0_5";
    assert!(
        report.to_string().contains(&format!("note {lost}\n")),
        "{report}"
    );
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    assert_eq!(
        json["lost_names"],
        serde_json::json!([{
            "package": "r-importer", "dependency": "r-dep", "newest": "1.1.0", "older": "1.0_5",
            "names": "%>%",
        }])
    );
    assert!(!json["report"].to_string().contains("does not export"));
    let importer = package_of(&report, "r-importer");
    assert_eq!(importer["repairs"], serde_json::json!([]));
    for part in ["host", "run"] {
        let needs = importer["requirements"][part].as_array().expect("a list");
        assert!(needs.contains(&"r-dep <=1.0_5".into()), "{part}: {needs:?}");
        assert!(!needs.contains(&"r-dep".into()), "{part}: {needs:?}");
    }
    let recipes = world.recipes("out");
    assert!(recipes["r-dep"].contains("/Archive/dep/dep_1.0-5.tar.gz"));
    assert_eq!(report.archives, ["dep -> dep_1.0-5.tar.gz"]);
    assert!(!world.requested("dep_0.9"), "{:?}", world.fake.requests());
}

const LOST: &str = "`r-importer` imports gone, which `r-dep` 2.0 does not export";

/// Spec: "It is not certain that a name is absent".
#[tokio::test]
async fn a_name_that_can_be_there_changes_nothing() {
    let too_large = format!("export(b){}", " ".repeat(4 * 1024 * 1024));
    for (imports, newest) in [
        ("importFrom(dep, gone)", "exportPattern(\"^b\")"),
        ("importFrom(dep, gone)", "if (x) export(gone)"),
        ("importFrom(dep, gone)", ""),
        ("importFrom(dep, gone)", "export(b"),
        ("importFrom(dep, gone)", &too_large),
        ("if (x) importFrom(dep, gone)", "export(b)"),
        ("import(dep)", "export(b)"),
        ("importClassesFrom(dep, gone)", "export(b)"),
    ] {
        let versions = [("1.0", "export(gone)"), ("2.0", newest)];
        let world = lost_world(imports, &versions, "");
        let report = install_importer(&world, &[]).await;
        let case = format!("{imports}, {}", &newest[..newest.len().min(80)]);
        assert_eq!(package_of(&report, "r-dep")["version"], "2.0", "{case}");
        assert_eq!(report.lost_names, [], "{case}");
        assert!(!world.requested("/Archive/dep/"), "{case}");
    }
}

/// Spec: "No older version has the name". The last field is the one of `importer`.
#[tokio::test]
async fn an_older_version_needs_two_proofs() {
    for (imports, version, older, fields) in [
        ("importFrom(dep, gone)", "1.0", "export(b)", ""),
        ("importFrom(dep, gone)", "1.0", "exportPattern(\".\")", ""),
        ("importFrom(dep, gone)", "1.0", "if (x) export(gone)", ""),
        ("importFrom(dep, gone)", "1.0", "exportClasses(gone)", ""),
        ("importFrom(dep, gone, b)", "1.0", "export(gone)", ""),
        (
            "importFrom(dep, gone)",
            "1.0",
            "export(gone)",
            "Depends: dep (>= 2.0)\n",
        ),
        // The archive of CRAN can have a version that is newer than the current one, or equal to it.
        ("importFrom(dep, gone)", "3.0", "export(gone)", ""),
        ("importFrom(dep, gone)", "2-0", "export(gone)", ""),
    ] {
        let versions = [(version, older), ("2.0", "export(b)")];
        let world = lost_world(imports, &versions, fields);
        let report = install_importer(&world, &[]).await;
        let case = format!("{imports}, {version}, {older}");
        assert_eq!(package_of(&report, "r-dep")["version"], "2.0", "{case}");
        assert_eq!(lost_of(&report, "r-importer"), [LOST], "{case}");
        let importer = package_of(&report, "r-importer");
        let run = importer["requirements"]["run"].as_array().expect("a list");
        assert!(!run[1].to_string().contains('<'), "{case}: {run:?}");
    }
}

/// Spec: "A damaged archive is no older version".
#[tokio::test]
async fn a_damaged_archive_is_no_older_version() {
    let versions = [
        ("1.0", "export(gone)"),
        ("1.5", "export(gone)"),
        ("2.0", "export(b)"),
    ];
    let mut world = lost_world("importFrom(dep, gone)", &versions, "");
    let archive = |version: &str| format!("{CRAN}/Archive/dep/dep_{version}.tar.gz");
    let documents = &mut world.fake.documents;
    for damaged in [documents[&archive("1.0")].clone(), b"no archive".to_vec()] {
        world.fake.documents.insert(archive("1.5"), damaged);
        let report = install_importer(&world, &[]).await;
        assert_eq!(report.archives, ["dep -> dep_1.0.tar.gz"]);
    }
}

/// Spec: "The older version cannot be in the run". Without it, the run is as before.
#[tokio::test]
async fn an_older_version_never_fails_the_run() {
    for older in ["Imports: nowhere\n", "Imports: held (< 1.0)\n"] {
        let mut world = World::new();
        world.release(CRAN, "held", "1.0", "");
        world.release(CRAN, "strict", "1.0", "Imports: held (>= 1.0)\n");
        world.sources(&["strict"], &[], "");
        world.lock().await.expect("locks");
        release_all(
            &mut world,
            "dep",
            &[("1.0", older, "export(gone)"), ("2.0", "", "export(b)")],
        );
        let imports = "importFrom(dep, gone)";
        world.release_with(BIOC, "importer", "1.0", "Imports: dep, strict\n", imports);
        let request = GenerateRequest {
            bioc_roots: vec!["importer".to_string()],
            ..world.ad_hoc("out")
        };
        let report = world.request(request).await.expect("generates");
        assert_eq!(package_of(&report, "r-dep")["version"], "2.0", "{older}");
        assert_eq!(lost_of(&report, "r-importer"), [LOST], "{older}");
    }
}

/// Spec: "An older version changes the packages of the run". The older `dep` needs `helper`, or needs
/// it no more, and `helper` imports a name of `bee`.
#[tokio::test]
async fn each_round_compares_the_names_again() {
    const OF_BEE: &str = "imports x, which `r-bee` 2.0 does not export";
    let takes = |package: &str| format!("`{package}` {OF_BEE}, thus the install takes 1.0");
    let helped = "Imports: helper\n";
    for (older, newest, of_importer, of_bee, version, lost) in [
        // Only the newest `dep` needs the older `bee`.
        ("", helped, "", "export(x)", "2.0", vec![]),
        // The older `dep` brings one more package that needs it.
        (
            helped,
            "",
            "importFrom(bee, x)",
            "export(x)",
            "1.0",
            vec![takes("r-helper"), takes("r-importer")],
        ),
        // The package that it brings needs a name that the older `bee` does not have.
        (
            helped,
            "",
            "importFrom(bee, w)",
            "export(w)",
            "2.0",
            vec![
                format!("`r-helper` {OF_BEE}"),
                "`r-importer` imports w, which `r-bee` 2.0 does not export".to_string(),
            ],
        ),
    ] {
        let mut world = World::new();
        let dep = [("1.0", older, "export(gone)"), ("2.0", newest, "export(b)")];
        release_all(&mut world, "dep", &dep);
        let bee = [("1.0", "", of_bee), ("2.0", "", "export(y)")];
        release_all(&mut world, "bee", &bee);
        world.release_with(
            CRAN,
            "helper",
            "1.0",
            "Imports: bee\n",
            "importFrom(bee, x)",
        );
        let imports = format!("importFrom(dep, gone)\n{of_importer}");
        world.release_with(BIOC, "importer", "1.0", "Imports: dep, bee\n", &imports);
        let report = install_importer(&world, &[]).await;
        let case = format!("{older:?}, {of_importer}, {of_bee}");
        assert_eq!(package_of(&report, "r-dep")["version"], "1.0", "{case}");
        assert_eq!(package_of(&report, "r-bee")["version"], version, "{case}");
        let of_bee = report
            .lost_names
            .iter()
            .filter(|of| of.dependency == "r-bee");
        let of_bee: Vec<String> = of_bee.map(ToString::to_string).collect();
        assert_eq!(of_bee, lost, "{case}");
        for lost in report.lost_names.iter().filter(|of| of.older.is_some()) {
            let importer = package_of(&report, &lost.package);
            let bound = format!("{} <=1.0", lost.dependency);
            let run = importer["requirements"]["run"].as_array().expect("a list");
            assert!(
                run.contains(&bound.clone().into()),
                "{case}: {bound}: {run:?}"
            );
        }
        let listings = world.fake.requests();
        let listings = listings.iter().filter(|url| url.ends_with("/Archive/bee/"));
        assert_eq!(listings.count(), 1, "{case}");
    }
}

/// `bee` 2.0 has the name that the older `dep` imports, and only the older `bee` has the one of the
/// newest `dep`.
#[tokio::test]
async fn an_older_version_of_a_dependency_that_changed_its_imports_leaves() {
    let mut world = lost_world("importFrom(dep, gone)", &[("2.0", "")], "");
    let dep = [
        ("1.0", "Imports: bee\n", "export(gone)\nimportFrom(bee, y)"),
        ("2.0", "Imports: bee\n", "export(b)\nimportFrom(bee, x)"),
    ];
    release_all(&mut world, "dep", &dep);
    let bee = [("1.0", "", "export(x)"), ("2.0", "", "export(y)")];
    release_all(&mut world, "bee", &bee);
    let report = install_importer(&world, &[]).await;
    assert_eq!(package_of(&report, "r-dep")["version"], "1.0");
    assert_eq!(package_of(&report, "r-bee")["version"], "2.0");
    let lost = report.lost_names.iter().map(|of| of.dependency.as_str());
    assert_eq!(lost.collect::<Vec<_>>(), ["r-dep"]);
}

/// The older `bee` needs `helper`, and `helper` needs the newest `dep`.
#[tokio::test]
async fn an_older_version_leaves_when_another_one_does_not_permit_it() {
    let versions = [("1.0", "export(gone)"), ("2.0", "export(b)")];
    let imports = "importFrom(dep, gone)\nimportFrom(bee, x)";
    let mut world = lost_world(imports, &versions, "Depends: bee\n");
    let bee = [
        ("1.0", "Imports: helper\n", "export(x)"),
        ("2.0", "", "export(y)"),
    ];
    release_all(&mut world, "bee", &bee);
    world.release(CRAN, "helper", "1.0", "Imports: dep (>= 2.0)\n");
    let report = install_importer(&world, &[]).await;
    assert_eq!(package_of(&report, "r-bee")["version"], "1.0");
    assert_eq!(package_of(&report, "r-dep")["version"], "2.0");
    let taken =
        "`r-importer` imports x, which `r-bee` 2.0 does not export, thus the install takes 1.0";
    assert_eq!(lost_of(&report, "r-importer"), [taken, LOST]);
}

/// Only the newest `dep` needs `helper`, and `helper` needs `bee`.
#[tokio::test]
async fn a_dependency_that_left_the_run_lost_no_name() {
    let mut world = lost_world("importFrom(dep, gone)", &[("2.0", "")], "");
    let dep = [
        ("1.0", "", "export(gone)"),
        ("2.0", "Imports: helper\n", "export(b)"),
    ];
    release_all(&mut world, "dep", &dep);
    let bee = [("1.0", "", "export(x)"), ("2.0", "", "export(y)")];
    release_all(&mut world, "bee", &bee);
    let imports = "importFrom(bee, x)";
    world.release_with(CRAN, "helper", "1.0", "Imports: bee\n", imports);
    let report = install_importer(&world, &[]).await;
    let lost = report.lost_names.iter().map(|of| of.dependency.as_str());
    assert_eq!(lost.collect::<Vec<_>>(), ["r-dep"]);
    assert_eq!(report.archives, ["dep -> dep_1.0.tar.gz"]);
}

/// `NAMESPACE` gives the dependency, and the bound is no second repair.
#[tokio::test]
async fn a_github_package_can_miss_names_of_a_package_that_it_does_not_declare() {
    let versions = [("1.0", "export(a, b, c, d, e, f, g)"), ("2.0", "export(z)")];
    let mut world = lost_world("", &versions, "");
    world.repository("me/mine", &[(COMMIT, "1.0", "")]);
    world.namespace("me/mine", "importFrom(dep, a, b, c, d, e, f, g)");
    let request = GenerateRequest {
        lock_path: None,
        github_roots: vec!["me/mine".to_string()],
        ..world.ad_hoc("out")
    };
    let report = world.request(request).await.expect("generates");
    assert_eq!(package_of(&report, "r-dep")["version"], "1.0");
    let mine = package_of(&report, "r-mine");
    assert_eq!(mine["repairs"], serde_json::json!(["r-mine=package:r-dep"]));
    assert_eq!(report.lost_names[0].names, "a, b, c, d, e, and 2 more");
}

/// Spec: "A person requests the dependency that lost a function".
#[tokio::test]
async fn a_request_for_the_dependency_keeps_its_newest_version() {
    let versions = [("1.0", "export(gone)"), ("2.0", "export(b)")];
    let world = lost_world("importFrom(dep, gone)", &versions, "");
    let report = install_importer(&world, &["dep"]).await;
    assert_eq!(package_of(&report, "r-dep")["version"], "2.0");
    assert_eq!(lost_of(&report, "r-importer"), [LOST]);
    assert!(!world.requested("/Archive/dep/"));
}

/// Spec: "The search for an older version ends".
#[tokio::test]
async fn the_search_for_an_older_version_reads_ten_archives() {
    for (first_with_it, expected) in [(3, "1.3"), (2, "2.0")] {
        let versions: Vec<(String, &str)> = (0..=12)
            .map(|of| {
                let namespace = if of <= first_with_it {
                    "export(gone)"
                } else {
                    "export(b)"
                };
                (format!("1.{of}"), namespace)
            })
            .chain([("2.0".to_string(), "export(b)")])
            .collect();
        let versions: Vec<(&str, &str)> =
            versions.iter().map(|(of, text)| (&**of, *text)).collect();
        let world = lost_world("importFrom(dep, gone)", &versions, "");
        let report = install_importer(&world, &[]).await;
        assert_eq!(package_of(&report, "r-dep")["version"], expected);
        assert!(!world.requested("dep_1.2.tar.gz"));
    }
}

/// Spec: "The search for an older version ends".
#[tokio::test]
async fn a_run_looks_for_an_older_version_of_ten_dependencies() {
    let mut world = World::new();
    let names: Vec<String> = (10..=20).map(|of| format!("d{of}")).collect();
    let mut imports = String::new();
    for name in &names {
        let versions = [("1.0", "", "export(gone)"), ("2.0", "", "export(b)")];
        release_all(&mut world, name, &versions);
        imports.push_str(&format!("importFrom({name}, gone)\n"));
    }
    let fields = format!("Imports: {}\n", names.join(", "));
    world.release_with(BIOC, "importer", "1.0", &fields, &imports);
    let report = install_importer(&world, &[]).await;
    for name in &names {
        let version = if name == "d20" { "2.0" } else { "1.0" };
        assert_eq!(
            package_of(&report, &format!("r-{name}"))["version"],
            version
        );
    }
    assert_eq!(report.lost_names.len(), names.len());
    assert!(!world.requested("/Archive/d20/"));
}

/// Spec: "The lock has the dependency that lost a function".
#[tokio::test]
async fn a_locked_dependency_never_gets_an_older_version() {
    let mut world = lost_world("", &[("1.0", "export(gone)"), ("2.0", "export(b)")], "");
    world.release(CRAN, "root", "1.0", "Imports: dep\n");
    world.sources(&["root"], &[], "");
    world.lock().await.expect("locks");
    world.release_with(
        BIOC,
        "importer",
        "1.0",
        "Imports: dep\n",
        "importFrom(dep, gone)",
    );
    let request = GenerateRequest {
        bioc_roots: vec!["importer".to_string()],
        ..world.ad_hoc("out")
    };
    let report = world.request(request).await.expect("generates");
    assert_eq!(report.locked, ["r-dep"]);
    assert_eq!(report.lost_names, []);
}

/// Spec: "A dependency that lost a function left the lock". The locked `root` keeps its row.
#[tokio::test]
async fn a_dependency_that_left_the_lock_gets_an_older_version_too() {
    let versions = [
        ("1.0", "export(gone)"),
        ("1.5", "export(gone)"),
        ("2.0", "export(b)"),
    ];
    let mut world = lost_world("", &versions[..1], "");
    world.release(CRAN, "root", "1.0", "Imports: dep (>= 0.5)\n");
    world.sources(&["root"], &[], "");
    world.lock().await.expect("locks");
    let lock = world.lock_text();
    let fields = "Depends: dep (>= 1.1), root\n";
    world = lost_world("importFrom(dep, gone)", &versions, fields);
    world.release(CRAN, "root", "1.0", "Imports: dep (>= 0.5)\n");
    std::fs::write(world.lock_path(), lock).expect("r-lock.json");
    let request = GenerateRequest {
        bioc_roots: vec!["importer".to_string()],
        ..world.ad_hoc("out")
    };
    let report = world.request(request).await.expect("generates");
    assert_eq!(report.locked, ["r-root"]);
    assert_eq!(package_of(&report, "r-dep")["version"], "1.5");
    assert_eq!(report.moved, ["r-dep 1.0 -> 1.5: importer needs dep >=1.1"]);
}

/// Spec: "A dependency of Bioconductor lost a function".
#[tokio::test]
async fn a_dependency_of_bioconductor_keeps_its_version() {
    let versions = [("1.0", "export(gone)"), ("2.0", "export(b)")];
    let mut world = lost_world("importFrom(dep, gone)", &versions, "");
    world.archive(CRAN, "dep");
    world.release_with(BIOC, "dep", "3.0", "", "export(b)");
    let report = install_importer(&world, &[]).await;
    assert_eq!(package_of(&report, "r-dep")["version"], "3.0");
    assert!(!world.requested("/Archive/dep/"));
}

/// Spec: "The catalog has a dependency that lost a function".
#[tokio::test]
async fn the_catalog_never_takes_an_older_version() {
    let versions = [("1.0", "export(gone)"), ("2.0", "export(b)")];
    let world = lost_world("importFrom(dep, gone)", &versions, "");
    world.sources(&[], &["importer"], "");
    world.lock().await.expect("locks");
    let report = world.generate("out").await.expect("generates");
    assert_eq!(package_of(&report, "r-dep")["version"], "2.0");
    assert_eq!(report.lost_names, []);
}

/// Two packages miss names of one dependency, thus one version must have the names of the two.
#[tokio::test]
async fn one_older_version_has_the_names_of_each_package() {
    let mut world = lost_world(
        "importFrom(dep, a)",
        &[
            ("1.0", "export(a, b)"),
            ("1.5", "export(a)"),
            ("2.0", "export(c)"),
        ],
        "Suggests: x\n",
    );
    world.release_with(
        CRAN,
        "second",
        "1.0",
        "Imports: dep (>= 0.5)\n",
        "importFrom(dep, b)",
    );
    let report = install_importer(&world, &["second"]).await;
    assert_eq!(package_of(&report, "r-dep")["version"], "1.0");
    for (name, lost) in [("r-importer", "a"), ("r-second", "b")] {
        let text = format!(
            "`{name}` imports {lost}, which `r-dep` 2.0 does not export, thus the install takes 1.0"
        );
        assert_eq!(lost_of(&report, name), [text]);
    }
}

/// Spec: "CRAN does not answer for an older version".
#[tokio::test]
async fn an_older_version_that_fails_with_a_network_error_fails_the_run() {
    let versions = [
        ("1.0", "Imports: helper\n", "export(gone)"),
        ("2.0", "", "export(b)"),
    ];
    // Only the older version needs `helper`.
    for file in [
        "Archive/dep/",
        "Archive/dep/dep_1.0.tar.gz",
        "helper_1.0.tar.gz",
    ] {
        let mut world = lost_world("importFrom(dep, gone)", &[("2.0", "")], "");
        release_all(&mut world, "dep", &versions);
        world.release(CRAN, "helper", "1.0", "");
        let status = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
        world.fake.failing.push((format!("{CRAN}/{file}"), status));
        let request = GenerateRequest {
            lock_path: None,
            bioc_roots: vec!["importer".to_string()],
            ..world.ad_hoc("out")
        };
        let err = world.request(request).await.expect_err("no answer");
        assert_eq!(
            err.exit_code(),
            ExitCode::from(EXIT_NETWORK),
            "{file}: {err}"
        );
    }
}

/// Spec: "A License field names many files".
#[tokio::test]
async fn a_license_field_that_names_many_files_is_refused() {
    let mut world = locked_world().await;
    for (count, is_refused) in [(10, false), (11, true)] {
        let repo = format!("me/of{count}");
        world.repository(&repo, &[(COMMIT, "1.0", "")]);
        let files: Vec<String> = (0..count).map(|of| format!("file L{of}")).collect();
        let source = world.fake.github.get_mut(&format!("{repo}@{COMMIT}"));
        let files_of = &mut source.expect("the source").files;
        let description = String::from_utf8(files_of["DESCRIPTION"].clone()).expect("UTF-8");
        let description = description.replace("MIT", &files.join(" + "));
        files_of.insert("DESCRIPTION".to_string(), description.into_bytes());
        let request = GenerateRequest {
            github_roots: vec![repo.clone()],
            ..world.ad_hoc("out")
        };
        let result = world.request(request).await;
        if is_refused {
            let err = result.expect_err("too many files");
            refused(&err, &["of11: its License field names more than 10 files"]);
        } else {
            result.expect("generates");
        }
    }
}

/// Spec: "An install that works without the lock works with it". Only the
/// `Remotes:` field of `tool` gives `npkg`, and `tool` is locked.
#[tokio::test]
async fn a_user_install_finds_a_repository_that_a_locked_package_names() {
    let mut world = locked_world().await;
    let tool = "Imports: npkg, dep\nRemotes: example/npkg\n";
    world.repository("example/npkg", &[(COMMIT, "1.0", ""), (FORK, "2.0", "")]);
    world.repository("example/tool", &[(COMMIT, "1.0", tool)]);
    world.repository(
        "me/mine",
        &[(
            COMMIT,
            "1.0",
            "Imports: npkg (>= 2.0), root, tool\nRemotes: example/tool\n",
        )],
    );
    let entries = github("example/npkg", COMMIT) + &github("example/tool", COMMIT);
    world.sources(&["root"], &[], &entries);
    world.lock().await.expect("locks");
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "root", "2.0", "Imports: dep (>= 2.0), bdep\n");
    let report = world.install(&[], &["me/mine"]).await;
    assert_eq!(report.locked, ["r-bdep", "r-dep", "r-root", "r-tool"]);
    assert_eq!(report.moved, ["r-npkg 1.0 -> 2.0: mine needs npkg >=2.0"]);
}

/// Spec: "A GitHub root has the name of its DESCRIPTION" and "A root that the
/// lock has".
#[tokio::test]
async fn the_json_report_has_each_package_of_the_closure() {
    let mut world = locked_world().await;
    world.release(CRAN, "helper", "1.0-2", "");
    world.fake.add_github(
        "me/Repo",
        COMMIT,
        "Package: Mine\nTitle: T\nVersion: 0.1\nDescription: D.\nLicense: MIT\nImports: dep, helper\n",
    );
    let report = world
        .install(&["Root"], &[&format!("me/Repo@{COMMIT}")])
        .await;
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    assert_eq!(
        json["packages"],
        serde_json::json!([
            { "name": "r-bdep", "version": "1.0", "kind": "locked", "root": null, "request": null },
            { "name": "r-dep", "version": "1.0", "kind": "locked", "root": null, "request": null },
            {
                "name": "r-helper", "version": "1.0_2", "kind": "noarch", "root": null, "request": null,
                "requirements": { "host": ["r-base ==4.6.2"], "run": ["r-base ==4.6.2"] },
                "unmapped": [],
                "repairs": [],
                "from_published": [],
                "libraries": [],
                "license": { "stated": "MIT", "files": [] },
                "source": "https://cran.r-project.org/src/contrib/helper_1.0-2.tar.gz",
                "unpacked": 2048,
            },
            {
                "name": "r-mine", "version": "0.1", "kind": "noarch", "root": "github",
                "request": format!("me/Repo@{COMMIT}"),
                "requirements": {
                    "host": ["r-base ==4.6.2", "r-dep", "r-helper"],
                    "run": ["r-base ==4.6.2", "r-dep", "r-helper"]
                },
                "unmapped": [],
                "repairs": [],
                "from_published": [],
                "libraries": [],
                "license": { "stated": "MIT", "files": [] },
                "source": format!("https://github.com/me/Repo@{COMMIT}"),
                "unpacked": null,
            },
            { "name": "r-root", "version": "1.0_1", "kind": "locked", "root": "cran", "request": "Root" },
        ])
    );
}

#[tokio::test]
async fn a_repair_can_add_a_locked_package_that_left_its_index() {
    let mut world = locked_world().await;
    world.archive(BIOC, "bdep");
    world.release(CRAN, "other", "1.0", "");
    let repair = "r-other=package:r-bdep".parse().expect("a repair");
    let request = GenerateRequest {
        cran_roots: vec!["other".to_string()],
        repairs: vec![repair],
        ..world.ad_hoc("with")
    };
    let report = world.request(request).await.expect("generates");
    assert!(report.known.contains("r-bdep"), "{:?}", report.known);
    assert!(report.without_effect.is_empty(), "{report}");
}

/// Spec: "Two GitHub roots". The order of the names is not the one of the roots.
#[tokio::test]
async fn each_github_root_has_its_own_request() {
    let mut world = locked_world().await;
    for (repo, name) in [("me/first", "Pear"), ("me/second", "Apple")] {
        let description =
            format!("Package: {name}\nTitle: T\nVersion: 0.1\nDescription: D.\nLicense: MIT\n");
        world.fake.add_github(repo, COMMIT, &description);
    }
    let [first, second] = ["me/first", "me/second"].map(|repo| format!("{repo}@{COMMIT}"));
    let report = world.install(&[], &[&first, &second]).await;
    let found: Vec<(&str, Option<&str>)> = report
        .packages
        .iter()
        .map(|of| (of.name.as_str(), of.request.as_deref()))
        .collect();
    assert_eq!(
        found,
        [
            ("r-apple", Some(second.as_str())),
            ("r-pear", Some(first.as_str()))
        ]
    );
}

/// Spec: "An install that works without the lock works with it". The locked
/// version of `strict` does not permit the version of `dep` that `mine` needs.
#[tokio::test]
async fn a_user_install_moves_a_locked_package_that_forbids_a_new_version() {
    let mut world = locked_world().await;
    world.release(CRAN, "strict", "1.0", "Imports: dep (< 2.0)\n");
    world.sources(&["root", "strict"], &[], "");
    world.lock().await.expect("locks");
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "root", "2.0", "Imports: dep (>= 2.0)\n");
    world.archive(BIOC, "bdep");
    world.release(CRAN, "strict", "2.0", "Imports: dep\n");
    world.release(CRAN, "mine", "1.0", "Imports: dep (>= 2.0), root, strict\n");
    let report = world.install(&["mine"], &[]).await;
    assert_eq!(report.locked, ["r-bdep", "r-root"]);
    assert_eq!(
        report.moved,
        [
            "r-dep 1.0 -> 2.0: mine needs dep >=2.0",
            "r-strict 1.0 -> 2.0: the closure does not resolve with the locked version",
        ]
    );
}

/// Spec: "An install that works without the lock works with it". CRAN archived
/// `old`, and the lock has an earlier version of it from a mirror.
#[tokio::test]
async fn a_user_install_moves_a_locked_root_to_the_cran_archive() {
    let mut world = locked_world().await;
    world.repository("cran/old", &[(COMMIT, "1.0", "")]);
    world.sources(&["root"], &[], &github("cran/old", COMMIT));
    world.lock().await.expect("locks");
    world.fake.documents.insert(
        format!("{CRAN}/Archive/old/"),
        b"<a href=\"old_1.5.tar.gz\">old_1.5.tar.gz</a>".to_vec(),
    );
    world.fake.documents.insert(
        format!("{CRAN}/Archive/old/old_1.5.tar.gz"),
        archive("old", "1.5", "", &[]),
    );
    world.release(CRAN, "mine", "1.0", "Imports: old (>= 1.5)\n");
    let report = world.install(&["old", "mine"], &[]).await;
    assert_eq!(report.moved, ["r-old 1.0 -> 1.5: mine needs old >=1.5"]);
}

/// Spec: "An install that works without the lock works with it". After `old`
/// leaves the locked packages, the `Remotes:` field of `mine` also gives it.
#[tokio::test]
async fn a_user_install_takes_an_archived_root_and_not_its_repository() {
    let mut world = locked_world().await;
    world.repository("cran/old", &[(COMMIT, "1.0", "")]);
    world.sources(&["root"], &[], &github("cran/old", COMMIT));
    world.lock().await.expect("locks");
    world.fake.documents.insert(
        format!("{CRAN}/Archive/old/"),
        b"<a href=\"old_1.5.tar.gz\">old_1.5.tar.gz</a>".to_vec(),
    );
    world.fake.documents.insert(
        format!("{CRAN}/Archive/old/old_1.5.tar.gz"),
        archive("old", "1.5", "", &[]),
    );
    world.repository("fork/old", &[(FORK, "3.0", "")]);
    world.repository(
        "me/mine",
        &[(COMMIT, "1.0", "Imports: old (>= 1.5)\nRemotes: fork/old\n")],
    );
    let report = world.install(&["old"], &["me/mine"]).await;
    assert_eq!(report.moved, ["r-old 1.0 -> 1.5: mine needs old >=1.5"]);
    assert_eq!(report.archives, ["old -> old_1.5.tar.gz"]);
}

/// Spec: "A locked root does not need the CRAN archive". The newest archive of
/// `old` does not parse, and the install takes the row.
#[tokio::test]
async fn a_locked_root_does_not_read_the_cran_archive() {
    let mut world = locked_world().await;
    world.repository("cran/old", &[(COMMIT, "1.0", "")]);
    world.sources(&["root"], &[], &github("cran/old", COMMIT));
    world.lock().await.expect("locks");
    world.fake.documents.insert(
        format!("{CRAN}/Archive/old/"),
        b"<a href=\"old_1.5.tar.gz\">old_1.5.tar.gz</a>".to_vec(),
    );
    world.fake.documents.insert(
        format!("{CRAN}/Archive/old/old_1.5.tar.gz"),
        b"not an archive".to_vec(),
    );
    world.forget_requests();
    let report = world
        .request(GenerateRequest {
            cran_roots: vec!["old".to_string()],
            ..world.ad_hoc("old")
        })
        .await
        .expect("the row gives the package");
    assert_eq!(report.locked, ["r-old"]);
    assert_eq!(report.archives, Vec::<String>::new());
    assert!(!world.requested("/Archive/old/"));
}

/// Spec: "Two rows that agree only with each other", the limit of R10: `lib`
/// moves `aaa` and `bbb` and then leaves the closure. Git brings them back.
#[tokio::test]
async fn two_rows_that_agree_only_with_each_other_come_back_from_git() {
    let mut world = World::new();
    world.release(CRAN, "bbb", "1.0", "");
    world.release(CRAN, "aaa", "1.0", "Imports: bbb (< 2.0)\n");
    world.release(CRAN, "lib", "1.0", "");
    world.release(CRAN, "keep", "1.0", "Imports: aaa, bbb, lib\n");
    world.sources(&["keep"], &[], "");
    world.lock().await.expect("locks");
    let before = world.lock_text();
    world.release(CRAN, "bbb", "2.0", "");
    world.release(CRAN, "aaa", "2.0", "Imports: bbb (>= 2.0)\n");
    world.release(CRAN, "lib", "2.0", "Imports: aaa (>= 2.0), bbb (>= 2.0)\n");
    world.release(CRAN, "keep", "2.0", "Imports: aaa, bbb\n");
    world.release(CRAN, "new", "1.0", "Imports: keep (>= 2.0)\n");
    world.sources(&["keep", "new"], &[], "");
    let report = world.lock_with(&["lib"], false).await.expect("locks");
    assert_eq!(
        report.moved,
        [
            "aaa 1.0 -> 2.0: lib needs aaa >=2.0",
            "bbb 1.0 -> 2.0: aaa needs bbb >=2.0",
            "keep 1.0 -> 2.0: new needs keep >=2.0",
        ]
    );
    assert!(report.to_string().contains("from git together"));

    let row = |text: &str, name: &str| {
        let start = format!("{{\"name\":\"{name}\"");
        let mut lines = text.lines().map(|line| line.trim().trim_end_matches(','));
        lines
            .find(|line| line.starts_with(&start))
            .expect("a row")
            .to_string()
    };
    let mut text = world.lock_text();
    for name in ["aaa", "bbb"] {
        text = text.replace(&row(&text, name), &row(&before, name));
    }
    std::fs::write(world.lock_path(), &text).expect("the restored rows");
    let report = world.lock().await.expect("the rows agree");
    assert_eq!(report.moved, Vec::<String>::new());
    assert_eq!(world.lock_text(), text);
}

/// Spec: "An install that works without the lock works with it". No version of
/// `extra` satisfies `mine`, and no locked package has a part in that.
#[tokio::test]
async fn a_user_install_does_not_compare_two_live_packages() {
    let mut world = locked_world().await;
    world.release(CRAN, "dep", "2.0", "");
    world.release(CRAN, "extra", "2.0", "");
    world.release(CRAN, "mine", "1.0", "Imports: dep, extra (< 2.0)\n");
    let report = world.install(&["mine"], &[]).await;
    assert_eq!(report.locked, ["r-dep"]);
    assert_eq!(report.moved, Vec::<String>::new());
}
