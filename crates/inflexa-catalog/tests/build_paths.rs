//! `check-build-paths`. R 4.6.2 wrote the packages in `fixtures/build_paths` (`make.sh`). The other
//! files have the form of `makeLazyLoadDB`, with a fault or a size that R does not write.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use bzip2::write::BzEncoder;
use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use inflexa_catalog::CatalogError;
use inflexa_catalog::build_paths::{BuildPathsSummary, check_build_paths};
use tempfile::TempDir;

const BUILD_DIR: &str = "/tmp/bld/rattler-build_r-fixture_0";
const LIBRARY: &str = "/tmp/bld/rattler-build_r-fixture_0/host_env/lib/R/library";
const MIB: usize = 1024 * 1024;

/// A folder with unpacked packages, as `inflexa-pkg extract` leaves them.
struct Cache {
    dir: TempDir,
    packages: Vec<String>,
}

impl Cache {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("a temporary folder"),
            packages: Vec::new(),
        }
    }

    fn package(&mut self, name: &str) -> PathBuf {
        let folder = format!("r-{name}-1.0-0");
        let dir = self.dir.path().join(&folder);
        self.packages.push(folder);
        write(
            &dir.join("info/recipe/rendered_recipe.yaml"),
            format!("build_configuration:\n  directories:\n    build_dir: {BUILD_DIR}\n")
                .as_bytes(),
        );
        dir
    }

    fn fixture(&mut self, name: &str) -> PathBuf {
        let dir = self.package(name);
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/build_paths")
            .join(name);
        for entry in walkdir::WalkDir::new(&from) {
            let entry = entry.expect("the fixture");
            if entry.file_type().is_file() {
                let path = entry.path().strip_prefix(&from).expect("a relative path");
                let bytes = fs::read(entry.path()).expect("the fixture");
                write(&dir.join("lib/R/library").join(name).join(path), &bytes);
            }
        }
        dir
    }

    /// A package with one object `x` in `R/<name>.rdb`.
    fn with_record(&mut self, name: &str, compressed: i32, record: &[u8]) -> PathBuf {
        let dir = self.package(name);
        write(&database(&dir, name, "rdb"), record);
        write(
            &database(&dir, name, "rdx"),
            &index(record.len(), compressed),
        );
        dir
    }

    /// A package with a record for each name, without compression.
    fn with_records(&mut self, name: &str, records: &[(&str, &[u8])]) -> PathBuf {
        let dir = self.package(name);
        let mut data = Vec::new();
        let mut index = Vec::new();
        for (record, content) in records {
            index.push((*record, key(data.len(), content.len())));
            data.extend(*content);
        }
        write(&database(&dir, name, "rdb"), &data);
        write(&database(&dir, name, "rdx"), &index_of(&index, 0));
        dir
    }

    fn check(&self) -> Result<BuildPathsSummary, CatalogError> {
        let specs = self.dir.path().join("specs.tsv");
        let rows: Vec<String> = self
            .packages
            .iter()
            .map(|package| format!("noarch\t{package}.conda\tname\t1.0\t0\tsha256\n"))
            .collect();
        write(&specs, rows.concat().as_bytes());
        check_build_paths(self.dir.path(), &specs)
    }

    /// The lines of the failure.
    fn errors(&self) -> Vec<String> {
        match self.check() {
            Err(CatalogError::Validation(errors)) => errors,
            other => panic!("expected a failed check: {other:?}"),
        }
    }
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("a parent")).expect("the folder");
    fs::write(path, bytes).expect("the file");
}

fn database(dir: &Path, name: &str, extension: &str) -> PathBuf {
    dir.join(format!("lib/R/library/{name}/R/{name}.{extension}"))
}

fn int(value: usize) -> [u8; 4] {
    i32::try_from(value).expect("a small number").to_be_bytes()
}

fn strings(values: &[&str]) -> Vec<u8> {
    let mut out = [int(16), int(values.len())].concat();
    for value in values {
        out.extend([int(0x40009), int(value.len())].concat());
        out.extend(value.as_bytes());
    }
    out
}

/// A list of R with a name for each element.
fn list(elements: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let names: Vec<&str> = elements.iter().map(|(name, _)| *name).collect();
    let mut out = [int(0x213), int(elements.len())].concat();
    for (_, element) in elements {
        out.extend(element);
    }
    out.extend([int(0x402), int(1), int(0x40009), int(5)].concat());
    out.extend(b"names");
    out.extend(strings(&names));
    out.extend(int(0xfe));
    out
}

/// The index of a file with the one object `x`.
fn index(length: usize, compressed: i32) -> Vec<u8> {
    index_of(&[("x", key(0, length))], compressed)
}

fn key(position: usize, length: usize) -> Vec<u8> {
    [int(13), int(2), int(position), int(length)].concat()
}

/// The index of records with a name and a key. `env::` starts the name of an environment.
fn index_of(records: &[(&str, Vec<u8>)], compressed: i32) -> Vec<u8> {
    let section = |of_environments: bool| {
        let records = records.iter();
        let records: Vec<_> = records
            .filter(|(name, _)| name.starts_with("env::") == of_environments)
            .cloned()
            .collect();
        list(&records)
    };
    let compressed = [int(13), int(1), compressed.to_be_bytes()].concat();
    let mut out = b"X\n".to_vec();
    out.extend([int(2), int(0x0004_0602), int(0x0002_0300)].concat());
    out.extend(list(&[
        ("variables", section(false)),
        ("references", section(true)),
        ("compressed", compressed),
    ]));
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(&out).expect("gzip");
    gzip.finish().expect("gzip")
}

fn zlib(size: usize, content: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(int(size).to_vec(), Compression::fast());
    encoder.write_all(content).expect("zlib");
    encoder.finish().expect("zlib")
}

/// The form of a reference to an environment in a record.
fn reference(environment: &str) -> Vec<u8> {
    let mut out = [
        int(247),
        int(0),
        int(1),
        int(0x40009),
        int(environment.len()),
    ]
    .concat();
    out.extend(environment.as_bytes());
    out
}

/// The record of `.__NAMESPACE__.` for the environment `env::9`.
fn namespace_record() -> Vec<u8> {
    [&b"X\n\0\0\0\x02\0\0\0\0\0\0\0\0"[..], &reference("env::9")].concat()
}

/// `length` bytes with a path of the build at `at`.
fn content(length: usize, at: usize) -> Vec<u8> {
    let path = format!("{BUILD_DIR}/work\0");
    let mut content = vec![0; length];
    content[at..at + path.len()].copy_from_slice(path.as_bytes());
    content
}

#[test]
fn each_object_that_an_install_computed_from_a_folder_of_the_build_is_found() {
    let mut cache = Cache::new();
    cache.fixture("computed");
    let in_library = |file: &str, object: &str, path: &str| {
        format!(
            "r-computed-1.0-0: lib/R/library/computed/{file}.rdb: {object} holds {LIBRARY}/{path}"
        )
    };
    let errors = cache.errors();
    let (advice, findings) = errors.split_last().expect("findings");
    assert_eq!(
        findings,
        [
            in_library("R/computed", "the object `page`", "widgets/www"),
            in_library(
                "R/computed",
                "the environment env::5 of the object `parser`",
                "widgets/bin/python3"
            ),
            in_library("R/sysdata", "the object `installed`", "widgets"),
            in_library("data/Rdata", "the object `folders`", "widgets/www"),
        ],
        "not the namespace record, not the source file, and not help/"
    );
    for text in ["override_for", "delayedAssign", "no list of exceptions"] {
        assert!(advice.contains(text), "{advice}");
    }
}

#[test]
fn an_object_that_r_computes_at_its_first_use_passes() {
    let mut cache = Cache::new();
    let dir = cache.fixture("delayed");
    let help = fs::read(dir.join("lib/R/library/delayed/help/delayed.rdb")).expect("the help");
    assert!(!help.is_empty(), "the package has help pages");
    let summary = cache.check().expect("no finding");
    assert_eq!((summary.packages, summary.files), (1, 1));
    assert!(summary.records > 0);
}

#[test]
fn one_run_shows_the_findings_of_all_packages() {
    let mut cache = Cache::new();
    cache.with_record("one", 1, &zlib(100, &content(100, 0)));
    cache.fixture("delayed");
    cache.with_record("two", 1, &zlib(100, &content(100, 0)));
    cache.with_record("three", 1, b"cut");
    let errors = cache.errors();
    for name in ["one", "two"] {
        let finding = format!(
            "r-{name}-1.0-0: lib/R/library/{name}/R/{name}.rdb: the object `x` holds {BUILD_DIR}/work"
        );
        assert!(errors.contains(&finding), "{errors:?}");
    }
    assert!(
        errors
            .iter()
            .any(|error| error.starts_with("r-three-1.0-0"))
    );
    assert_eq!(errors.len(), 4, "{errors:?}");
}

#[test]
fn a_package_that_the_cache_does_not_have_fails() {
    let mut cache = Cache::new();
    fs::remove_dir_all(cache.fixture("delayed")).expect("removed");
    assert_eq!(
        cache.errors(),
        ["r-delayed-1.0-0: the package has no folder in the package cache"]
    );
}

#[test]
fn a_package_without_r_objects_needs_no_render() {
    let mut cache = Cache::new();
    let dir = cache.package("tool");
    fs::remove_file(dir.join("info/recipe/rendered_recipe.yaml")).expect("removed");
    assert_eq!(cache.check().expect("no finding").files, 0);
}

/// The check reads blocks of 1 MiB.
#[test]
fn a_path_is_found_at_each_position_around_the_end_of_a_block() {
    let path = BUILD_DIR.len() + "/work\0".len();
    let positions = [
        0,
        MIB - 4096 - 1,
        MIB - 4096,
        MIB - path,
        MIB - path + 3,
        MIB - 1,
        MIB,
        3 * MIB - path,
    ];
    let mut cache = Cache::new();
    for (number, at) in positions.into_iter().enumerate() {
        let content = content(3 * MIB, at);
        cache.with_record(&format!("p{number}"), 1, &zlib(content.len(), &content));
    }
    let errors = cache.errors();
    let findings = errors
        .iter()
        .filter(|error| error.ends_with(&format!("the object `x` holds {BUILD_DIR}/work")));
    assert_eq!(findings.count(), positions.len(), "{errors:?}");
}

#[test]
fn a_finding_names_the_variable_that_leads_to_the_environment_through_other_ones() {
    let path = format!("{BUILD_DIR}/work");
    let mut cache = Cache::new();
    cache.with_records(
        "chain",
        &[
            (".__NAMESPACE__.", &namespace_record()),
            ("app", &reference("env::12")),
            ("other", &reference("env::1")),
            ("text", b"\0\x04\0\x09\0\0\0\x07env::13"),
            ("env::1", b"nothing"),
            ("env::9", &reference("env::12")),
            ("env::12", &reference("env::13")),
            ("env::13", path.as_bytes()),
        ],
    );
    assert_eq!(
        cache.errors()[0],
        format!(
            "r-chain-1.0-0: lib/R/library/chain/R/chain.rdb: the environment env::13 of the object `app` holds {path}"
        )
    );
}

/// Only an environment is a source file of R.
#[test]
fn an_object_with_the_class_of_a_source_file_is_reported() {
    let class = list(&[("class", strings(&["srcfile"]))]);
    let mut object = b"X\n\0\0\0\x02\0\0\0\0\0\0\0\0".to_vec();
    object.extend(list(&[
        ("attributes", class),
        ("path", strings(&[BUILD_DIR])),
    ]));
    let mut cache = Cache::new();
    cache.with_records("class", &[("x", &object), ("env::1", &object)]);
    let errors = cache.errors();
    let (_, findings) = errors.split_last().expect("the advice");
    assert_eq!(
        findings,
        [format!(
            "r-class-1.0-0: lib/R/library/class/R/class.rdb: the object `x` holds {BUILD_DIR}"
        )]
    );
}

/// The check reports no path of these records, and reads them as each other record.
#[test]
fn a_damaged_record_that_the_check_leaves_out_fails() {
    let path = format!("{BUILD_DIR}/work");
    let namespace = namespace_record();
    let data = [path.as_bytes(), &namespace].concat();
    let whole = || key(0, path.len());
    let past = || key(0, data.len() + 1);
    let named = || key(path.len(), namespace.len());
    let divided = |eager, lines| {
        let lazy = list(&[("lines", lines)]);
        list(&[("eagerKey", eager), ("lazyKeys", lazy)])
    };
    for (records, of) in [
        (vec![("env::1", divided(past(), whole()))], "env::1"),
        (vec![("env::1", divided(whole(), past()))], "env::1"),
        (vec![(".__NAMESPACE__.", past())], ".__NAMESPACE__."),
        (
            vec![(".__NAMESPACE__.", named()), ("env::9", past())],
            "env::9",
        ),
    ] {
        let mut cache = Cache::new();
        let dir = cache.with_records("part", &[("x", &data)]);
        let records = [vec![("x", whole())], records].concat();
        write(&database(&dir, "part", "rdx"), &index_of(&records, 0));
        assert_eq!(
            cache.errors(),
            [format!(
                "r-part-1.0-0: lib/R/library/part/R/part: .rdb: the record of `{of}`: it is not complete in the file"
            )]
        );
    }
}

#[test]
fn a_name_of_a_package_cannot_start_a_line_of_the_log() {
    let mut cache = Cache::new();
    let path = format!("{BUILD_DIR}/work");
    cache.with_records("line", &[("x\ngate.sh: PASSED\u{1b}[2K", path.as_bytes())]);
    assert!(
        cache.errors()[0].contains(r"the object `x\ngate.sh: PASSED\u{1b}[2K` holds"),
        "{:?}",
        cache.errors()
    );
}

#[test]
fn a_row_without_the_name_of_an_archive_is_refused() {
    for file in [
        "...conda",
        "..conda",
        "../r-one-1.0-0.conda",
        "r-one-1.0-0.txt",
    ] {
        let mut cache = Cache::new();
        cache.with_records("one", &[]);
        let specs = cache.dir.path().join("rows.tsv");
        write(&specs, format!("noarch\t{file}\tr-one\n").as_bytes());
        let error = check_build_paths(cache.dir.path(), &specs).expect_err("refused");
        assert!(error.to_string().contains("--specs"), "{file}: {error}");
    }
}

/// `inflexa-pkg extract` names the folder after the archive without its last `.conda`.
#[test]
fn a_build_with_the_name_of_an_archive_has_its_own_folder() {
    let mut cache = Cache::new();
    cache.fixture("delayed");
    let dir = cache.with_record("other", 1, &zlib(100, &content(100, 0)));
    let folder = "r-delayed-1.0-0.conda";
    fs::rename(dir, cache.dir.path().join(folder)).expect("moved");
    cache.packages[1] = folder.to_string();
    assert!(cache.errors()[0].starts_with("r-delayed-1.0-0.conda: "));
}

#[test]
fn a_file_next_to_the_r_packages_is_no_package() {
    let mut cache = Cache::new();
    let dir = cache.fixture("delayed");
    write(&dir.join("lib/R/library/R.css"), b"body {}");
    assert_eq!(cache.check().expect("no finding").files, 1);
}

#[test]
fn a_record_that_r_did_not_compress_with_zlib_is_read() {
    let content = content(100, 7);
    let mut bzip2 = [&int(100)[..], b"2"].concat();
    let mut encoder = BzEncoder::new(&mut bzip2, bzip2::Compression::fast());
    encoder.write_all(&content).expect("bzip2");
    encoder.finish().expect("bzip2");
    for (compressed, record) in [
        (0, content.clone()),
        (2, bzip2),
        (2, [&int(100)[..], b"0", &content].concat()),
        (3, [&int(100)[..], b"0", &content].concat()),
    ] {
        let mut cache = Cache::new();
        cache.with_record("plain", compressed, &record);
        assert!(
            cache.errors()[0].ends_with(&format!("the object `x` holds {BUILD_DIR}/work")),
            "compressed = {compressed}"
        );
    }
}

#[test]
fn a_file_that_the_check_cannot_read_fails() {
    let clean = vec![0; 100];
    let cut = zlib(100, &clean);
    for (compressed, record, error) in [
        (1, zlib(101, &clean), "it has less than its 101 bytes"),
        (1, zlib(99, &clean), "it has more than its 99 bytes"),
        (1, cut[..cut.len() - 8].to_vec(), "the record of `x`"),
        (1, b"\0\0".to_vec(), "the record of `x`"),
        (4, b"\0\0\0\x012BZh".to_vec(), "unknown compression"),
        (2, b"\0\0\0\x012BZh".to_vec(), "the record of `x`"),
        (3, b"\0\0\0\x01q".to_vec(), "unknown compression 'q'"),
        (3, b"\0\0\0\x01Z\x7f".to_vec(), "the record of `x`"),
    ] {
        let mut cache = Cache::new();
        cache.with_record("bad", compressed, &record);
        let errors = cache.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("r-bad-1.0-0: lib/R/library/bad/R/bad")
                && errors[0].contains(error),
            "expected {error:?}: {errors:?}"
        );
    }
}

/// Write `content` as the index of the package `delayed`.
fn write_index(dir: &Path, content: &[u8]) {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(content).expect("gzip");
    let bytes = gzip.finish().expect("gzip");
    fs::write(database(dir, "delayed", "rdx"), bytes).expect("written");
}

#[test]
fn half_a_pair_a_link_and_a_bad_index_fail() {
    type Damage = fn(&Path);
    let cases: [(Damage, &str); 8] = [
        (
            |dir| {
                let folder = dir.join("lib/R/library/delayed/R");
                fs::rename(&folder, dir.join("moved")).expect("moved");
                std::os::unix::fs::symlink(dir.join("moved"), folder).expect("linked");
            },
            "lib/R/library/delayed/R: not a folder",
        ),
        (
            |dir| fs::remove_file(database(dir, "delayed", "rdx")).expect("removed"),
            ".rdx: No such file",
        ),
        (
            |dir| fs::remove_file(database(dir, "delayed", "rdb")).expect("removed"),
            ".rdb: No such file",
        ),
        (
            |dir| {
                let file = database(dir, "delayed", "rdb");
                fs::rename(&file, dir.join("moved")).expect("moved");
                std::os::unix::fs::symlink(dir.join("moved"), file).expect("linked");
            },
            ".rdb: not a regular file",
        ),
        (
            |dir| fs::write(database(dir, "delayed", "rdx"), b"text").expect("written"),
            ".rdx: ",
        ),
        (
            |dir| {
                write_index(
                    dir,
                    b"X\n\0\0\0\x02\0\0\0\0\0\0\0\0\0\0\0\x13\x7f\xff\xff\xff",
                )
            },
            ".rdx: a vector that is longer than its object",
        ),
        (
            |dir| {
                let lists = [int(19), int(1)].concat().repeat(100);
                write_index(
                    dir,
                    &[&b"X\n\0\0\0\x02\0\0\0\0\0\0\0\0"[..], &lists].concat(),
                )
            },
            ".rdx: an object that is too deep",
        ),
        (
            |dir| write_index(dir, &vec![0; 8 * MIB + 1]),
            ".rdx: the read passed the limit of 8388608 bytes",
        ),
    ];
    for (damage, error) in cases {
        let mut cache = Cache::new();
        damage(&cache.fixture("delayed"));
        let errors = cache.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("r-delayed-1.0-0: ") && errors[0].contains(error),
            "expected {error:?}: {errors:?}"
        );
    }
}

/// Without the folder of the build, the check would search for nothing and pass.
#[test]
fn a_package_that_does_not_tell_its_build_folder_fails() {
    for (render, error) in [
        (None, "is missing"),
        (Some("build_configuration: {directories: {}}"), "build_dir"),
        (
            Some("build_configuration: {directories: {build_dir: /out/other_1}}"),
            "build_dir is \"/out/other_1\"",
        ),
        (
            Some("build_configuration: {directories: {build_dir: bld/rattler-build_1}}"),
            "build_dir is \"bld/rattler-build_1\"",
        ),
    ] {
        let mut cache = Cache::new();
        let path = cache
            .fixture("delayed")
            .join("info/recipe/rendered_recipe.yaml");
        fs::remove_file(&path).expect("removed");
        if let Some(render) = render {
            write(&path, render.as_bytes());
        }
        let errors = cache.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].contains("rendered_recipe.yaml") && errors[0].contains(error),
            "expected {error:?}: {errors:?}"
        );
    }

    for (linked, error) in [
        ("info/recipe/rendered_recipe.yaml", "is not a regular file"),
        ("info/recipe", "is not a real directory"),
    ] {
        let mut cache = Cache::new();
        let dir = cache.fixture("delayed");
        let path = dir.join(linked);
        fs::rename(&path, dir.join("moved")).expect("moved");
        std::os::unix::fs::symlink(dir.join("moved"), path).expect("linked");
        let errors = cache.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].ends_with(error), "{errors:?}");
    }
}
