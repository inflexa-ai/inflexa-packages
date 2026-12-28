use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};
use serde::Deserialize;

use crate::recipe::Source;

static RULES: OnceLock<Vec<Rule>> = OnceLock::new();

/// The upstream rule files, combined by rule name (`RULES_SOURCE.txt`).
static RULES_JSON: &str = include_str!("sysreqs/rules.json");

#[derive(Debug, Deserialize)]
struct RuleFile {
    patterns: Vec<String>,
}

#[derive(Debug)]
struct Rule {
    name: String,
    patterns: Vec<Regex>,
}

/// The `conda-forge` packages of one rule, by recipe section. A library goes
/// into `host` alone: its `run_exports` add the pin to `run`. A library with no
/// strong export is listed in `run` too, as the conda-forge feedstocks do.
struct Counterpart {
    host: &'static [&'static str],
    run: &'static [&'static str],
    build: &'static [&'static str],
    /// The `host` packages pin themselves in `run` through their
    /// `run_exports`. A test checks each build of `conda-forge` for it.
    #[cfg(test)]
    exports_run: bool,
}

const fn lib(host: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host,
        run: &[],
        build: &[],
        #[cfg(test)]
        exports_run: true,
    }
}

/// A header library: the package compiles it in, thus nothing goes in `run`.
const fn headers(host: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host,
        run: &[],
        build: &[],
        #[cfg(test)]
        exports_run: false,
    }
}

/// A program that the package calls at run time, such as `pandoc`.
const fn runtime_tool(run: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host: &[],
        run,
        build: &[],
        #[cfg(test)]
        exports_run: false,
    }
}

const fn tool(build: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host: &[],
        run: &[],
        build,
        #[cfg(test)]
        exports_run: false,
    }
}

const fn host_and_run(names: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host: names,
        run: names,
        build: &[],
        #[cfg(test)]
        exports_run: false,
    }
}

/// Its activation makes the C compiler of the recipe the linker of Cargo. The
/// package `rust` has no activation, and Cargo then calls the `cc` of `PATH`.
const RUST_COMPILER: &str = "${{ compiler('rust') }}";

static COUNTERPARTS: &[(&str, Counterpart)] = &[
    ("zlib", lib(&["zlib"])),
    ("libxml2", lib(&["libxml2-devel"])),
    ("libcurl", lib(&["libcurl"])),
    ("openssl", lib(&["openssl"])),
    ("hdf5", lib(&["hdf5"])),
    ("jags", host_and_run(&["jags"])),
    ("nlopt", host_and_run(&["nlopt"])),
    ("libpng", lib(&["libpng"])),
    ("libjpeg", lib(&["libjpeg-turbo"])),
    ("freetype", lib(&["freetype"])),
    ("fontconfig", lib(&["fontconfig"])),
    ("harfbuzz", lib(&["harfbuzz"])),
    ("fribidi", lib(&["fribidi"])),
    ("imagemagick", host_and_run(&["imagemagick"])),
    ("glpk", lib(&["glpk"])),
    ("gsl", lib(&["gsl"])),
    ("gmp", lib(&["gmp"])),
    ("mpfr", lib(&["mpfr"])),
    ("netcdf4", lib(&["libnetcdf"])),
    ("libuv", lib(&["libuv"])),
    ("libprotobuf", lib(&["libprotobuf"])),
    ("protobuf-compiler", tool(&["protobuf"])),
    ("libicu", lib(&["icu"])),
    ("libbz2", lib(&["bzip2"])),
    ("liblzma", lib(&["xz"])),
    ("libzstd", lib(&["zstd"])),
    ("opengl", lib(&["libgl-devel"])),
    ("glu", host_and_run(&["libglu"])),
    ("x11", lib(&["xorg-libx11"])),
    ("pandoc", runtime_tool(&["pandoc"])),
    ("python", runtime_tool(&["python"])),
    ("gdal", lib(&["libgdal-core"])),
    ("geos", lib(&["geos"])),
    ("proj", lib(&["proj"])),
    ("cairo", lib(&["cairo"])),
    ("pango", lib(&["pango"])),
    ("libtiff", lib(&["libtiff"])),
    ("fftw3", lib(&["fftw"])),
    ("eigen", headers(&["eigen"])),
    ("boost", lib(&["libboost-devel"])),
    ("libarchive", lib(&["libarchive"])),
    ("sqlite3", lib(&["sqlite"])),
    ("libgit2", lib(&["libgit2"])),
    ("coin-or-clp", lib(&["coin-or-clp"])),
    ("udunits2", host_and_run(&["udunits2"])),
    ("gnumake", tool(&["make"])),
    ("cmake", tool(&["cmake"])),
    ("pkg-config", tool(&["pkg-config"])),
    // The packages have their crates in `vendor.tar.xz`, and few of them name `xz`.
    ("rust", tool(&[RUST_COMPILER, "xz"])),
    ("xz", tool(&["xz"])),
    ("odbc", lib(&["unixodbc"])),
];

fn rules() -> &'static [Rule] {
    RULES.get_or_init(|| {
        let files: BTreeMap<String, RuleFile> =
            serde_json::from_str(RULES_JSON).expect("the vendored rule files must deserialize");
        files
            .into_iter()
            .map(|(name, file)| {
                let patterns = file
                    .patterns
                    .iter()
                    .map(|pattern| {
                        RegexBuilder::new(pattern)
                            .case_insensitive(true)
                            .build()
                            .expect("the vendored rule patterns must compile")
                    })
                    .collect();
                Rule { name, patterns }
            })
            .collect()
    })
}

/// What one `SystemRequirements` text maps to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Mapped {
    pub host: Vec<String>,
    pub run: Vec<String>,
    pub build: Vec<String>,
    /// The matched rules that have no `conda-forge` counterpart (such as
    /// `pandoc`), so that the report can name them.
    pub unmapped: Vec<String>,
}

impl Mapped {
    pub fn needs_rust(&self) -> bool {
        self.build.iter().any(|package| package == RUST_COMPILER)
    }
}

/// A noarch package has no build tools: a rule that only gives them is
/// unmapped, because the package can call the tool at run time (`rextendr`).
pub fn map_system_requirements(text: &str, compiled: bool) -> Mapped {
    let mut mapped = Mapped::default();
    for rule in rules() {
        if !rule.patterns.iter().any(|pattern| pattern.is_match(text)) {
            continue;
        }
        match COUNTERPARTS
            .iter()
            .find(|(name, _)| *name == rule.name.as_str())
        {
            Some((_, counterpart))
                if compiled || !counterpart.host.is_empty() || !counterpart.run.is_empty() =>
            {
                mapped
                    .host
                    .extend(counterpart.host.iter().map(|s| s.to_string()));
                mapped
                    .run
                    .extend(counterpart.run.iter().map(|s| s.to_string()));
                mapped
                    .build
                    .extend(counterpart.build.iter().map(|s| s.to_string()));
            }
            _ => mapped.unmapped.push(rule.name.clone()),
        }
    }
    mapped
}

/// An explicit, per-package change on top of the rules, with its reason.
#[derive(Default)]
pub struct Override {
    /// The environment variables of the build, as `(name, value)`. The shell
    /// expands a value such as `$PWD`.
    pub script_env: Vec<(&'static str, &'static str)>,
    pub sources: Vec<Source>,
    /// The rules of `rstudio/r-system-requirements` that the override
    /// resolves, so that they are not reported as unmapped.
    pub covers: &'static [&'static str],
    /// Whether the override replaces the published recipe of the package.
    pub replaces_published: bool,
    pub patch: Option<Patch>,
}

/// A patch of the generator for the source of a package.
#[derive(Clone, Copy)]
pub struct Patch {
    /// The file name in the recipe directory.
    pub file: &'static str,
    pub text: &'static str,
    /// What can occur in a package that a user installs without the patch.
    pub without: &'static str,
}

/// An object that the package computes while it installs, from a folder of the build, becomes a
/// `delayedAssign`. R stores the result of the first form in compressed code, where a conda
/// install cannot correct the path. It stores the expression of the second form, and computes it
/// at the first use. `inflexa-catalog check-build-paths` finds each such object.
fn at_first_use(text: &'static str) -> Override {
    Override {
        patch: Some(Patch {
            file: "compute-at-first-use.patch",
            text,
            without: "An object of the package can hold a path of the build that does not exist",
        }),
        ..Override::default()
    }
}

/// `preprocessCore` asks for threads with a stack of `PTHREAD_STACK_MIN` and one page. glibc puts
/// the static thread-local storage of the process into this stack, and OpenBLAS has 140 KiB of it
/// on x86_64. Thus `pthread_create` fails there with `EINVAL`, also with one thread. The patch
/// drops the size, and a thread gets the default stack of the system.
///
/// The threads of `subColSummarizeMedianpolish` run the function for the median, which gives other
/// numbers and no error. The patch gives them the function for the median polish.
fn preprocess_core_override() -> Override {
    Override {
        patch: Some(Patch {
            file: "threads.patch",
            text: include_str!("sysreqs/preprocesscore.patch"),
            without: "Its functions that start a thread can stop with an error of pthread_create, and subColSummarizeMedianpolish gives the medians",
        }),
        ..Override::default()
    }
}

const V8_RELEASE: &str = "https://github.com/jeroen/build-v8-static/releases/download/12.4.254.21";

/// The R package `V8` builds against a static `libv8` that the recipe pins.
/// `conda-forge::libv8` stays at 8.9.83 with `icu 73`, which conflicts with
/// `r-base 4.6.2` (`icu >=78.3`). `V8_PKG_CFLAGS` and `V8_PKG_LIBS` are the
/// documented override of the `configure` script of V8 for a provided libv8.
/// `DOWNLOAD_STATIC_LIBV8` is not set: with it, `configure` downloads and
/// sources `get-v8-linux.sh` with no checksum.
fn v8_override() -> Override {
    let archive = |file: &str, sha256: &str| {
        Source::Url(crate::recipe::UrlSource {
            url: vec![format!("{V8_RELEASE}/{file}")],
            sha256: Some(sha256.to_string()),
            target_directory: Some(".deps".to_string()),
            patches: Vec::new(),
        })
    };
    Override {
        script_env: vec![
            ("V8_PKG_CFLAGS", "-I$PWD/.deps/include"),
            ("V8_PKG_LIBS", "-L$PWD/.deps/lib -lv8_monolith"),
        ],
        covers: &["v8"],
        replaces_published: true,
        patch: None,
        sources: vec![
            Source::Conditional(crate::recipe::Conditional {
                condition: "linux and x86_64".to_string(),
                then: vec![archive(
                    "v8-debian-11-amd64.tar.gz",
                    "6b3c9b490ccb283a071a53a79ef7e71b4825ce7bde974bc714d131835563d8c6",
                )],
            }),
            Source::Conditional(crate::recipe::Conditional {
                condition: "linux and aarch64".to_string(),
                then: vec![archive(
                    "v8-debian-11-arm64.tar.gz",
                    "d28268e6629a8d68574d82b3d9720a77c9814fa35f7668d3ae1e29ce138f2e15",
                )],
            }),
        ],
    }
}

/// The published recipe of `arrow` gives its libraries. Its script does not
/// apply, because it builds the Apache source tree. When `libarrow` has another
/// major version, `configure` runs `tools/nixlibs.R`, which gets its own Arrow
/// C++ and does not fail: it downloads a binary for the systems that a list on
/// the `main` branch of apache/arrow names (`LIBARROW_BINARY`), and else it
/// builds the library (`LIBARROW_BUILD`).
fn arrow_override() -> Override {
    Override {
        script_env: vec![("LIBARROW_BUILD", "false"), ("LIBARROW_BINARY", "false")],
        ..Override::default()
    }
}

/// The override of an R package, in any case.
pub fn override_for(r_package: &str) -> Option<Override> {
    match r_package.to_ascii_lowercase().as_str() {
        "v8" => Some(v8_override()),
        "arrow" => Some(arrow_override()),
        "azimuth" => Some(at_first_use(include_str!("sysreqs/azimuth.patch"))),
        "infercnv" => Some(at_first_use(include_str!("sysreqs/infercnv.patch"))),
        "preprocesscore" => Some(preprocess_core_override()),
        "processx" => Some(at_first_use(include_str!("sysreqs/processx.patch"))),
        "rcppparallel" => Some(at_first_use(include_str!("sysreqs/rcppparallel.patch"))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::COMPILED_HOST;
    use crate::fetch::{Fetch, HttpFetch};
    use rattler_conda_types::Version;
    use serde::Serialize;
    use std::str::FromStr;

    /// The `conda-forge` subdirs that the recipes build for.
    const SUBDIRS: [&str; 2] = ["linux-64", "linux-aarch64"];

    /// The record of `run_exports` for the latest version of each library
    /// that `host` alone lists, by subdir and package. The live test
    /// `the_record_of_run_exports_matches_conda_forge` writes it.
    const RECORD_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/sysreqs/run_exports.json");
    static RECORD_JSON: &str = include_str!("sysreqs/run_exports.json");

    type Record = BTreeMap<String, BTreeMap<String, Latest>>;

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Latest {
        version: String,
        builds: usize,
        without_run_exports: Vec<String>,
    }

    /// The libraries that trust their `run_exports` for `run`: the rules
    /// built with `lib()` and the fixed host set of a compiled recipe.
    fn libraries_in_host_alone() -> Vec<&'static str> {
        let mut names: Vec<&'static str> = COUNTERPARTS
            .iter()
            .filter(|(_, counterpart)| counterpart.exports_run)
            .flat_map(|(_, counterpart)| counterpart.host.iter().copied())
            .chain(COMPILED_HOST)
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// A build without `run_exports` leaves its library out of `run`, and the
    /// package then fails to load, as `r-magick` did. The record holds the latest version of each library, which a solve takes
    /// unless a pin of another package holds it back.
    #[test]
    fn each_library_in_host_alone_has_run_exports_in_each_build() {
        let record: Record = serde_json::from_str(RECORD_JSON).expect("the record is JSON");
        for subdir in SUBDIRS {
            for name in libraries_in_host_alone() {
                let latest = record.get(subdir).and_then(|packages| packages.get(name));
                let Some(latest) = latest else {
                    panic!(
                        "{subdir}/{name} is not in src/sysreqs/run_exports.json: run `cargo test -p inflexa-r-recipes --lib the_record_of_run_exports_matches_conda_forge -- --ignored`"
                    );
                };
                assert!(
                    latest.without_run_exports.is_empty(),
                    "{subdir}/{name} {}: the builds {:?} have no run_exports, thus the rule must use host_and_run",
                    latest.version,
                    latest.without_run_exports
                );
            }
        }
    }

    /// The `run_exports.json` index of `conda-forge` (CEP 12), by file name.
    #[derive(Deserialize)]
    struct Index {
        #[serde(default)]
        packages: BTreeMap<String, IndexEntry>,
        #[serde(default, rename = "packages.conda")]
        packages_conda: BTreeMap<String, IndexEntry>,
    }

    #[derive(Deserialize)]
    struct IndexEntry {
        #[serde(default)]
        run_exports: BTreeMap<String, Vec<String>>,
    }

    fn latest(index: &Index, name: &str) -> Option<Latest> {
        let mut builds: BTreeMap<(Version, String), bool> = BTreeMap::new();
        for (file, entry) in index.packages.iter().chain(&index.packages_conda) {
            let stem = file
                .strip_suffix(".conda")
                .or_else(|| file.strip_suffix(".tar.bz2"))
                .unwrap_or(file);
            let mut parts = stem.rsplitn(3, '-');
            let (Some(build), Some(version), Some(package)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if package != name {
                continue;
            }
            let Ok(version) = Version::from_str(version) else {
                continue;
            };
            let exports = ["weak", "strong"].iter().any(|kind| {
                entry
                    .run_exports
                    .get(*kind)
                    .is_some_and(|pins| !pins.is_empty())
            });
            let has = builds.entry((version, build.to_string())).or_insert(true);
            *has &= exports;
        }
        let top = builds.keys().map(|(version, _)| version).max()?.clone();
        let of_top: Vec<(&String, &bool)> = builds
            .iter()
            .filter(|((version, _), _)| *version == top)
            .map(|((_, build), has)| (build, has))
            .collect();
        Some(Latest {
            version: top.to_string(),
            builds: of_top.len(),
            without_run_exports: of_top
                .iter()
                .filter(|(_, has)| !**has)
                .map(|(build, _)| (*build).clone())
                .collect(),
        })
    }

    /// Writes the record from the live index and fails when it changed, so
    /// that the diff of `src/sysreqs/run_exports.json` is reviewed.
    #[tokio::test]
    #[ignore = "reaches conda-forge"]
    async fn the_record_of_run_exports_matches_conda_forge() {
        let fetch = HttpFetch::new().expect("the HTTP client builds");
        let mut record = Record::new();
        for subdir in SUBDIRS {
            let url = url::Url::parse(&format!(
                "https://conda.anaconda.org/conda-forge/{subdir}/run_exports.json"
            ))
            .expect("a valid URL");
            let bytes = fetch
                .get(&url, 512 << 20)
                .await
                .expect("the index downloads");
            let index: Index = serde_json::from_slice(&bytes).expect("the index is JSON");
            let packages = record.entry(subdir.to_string()).or_default();
            for name in libraries_in_host_alone() {
                if let Some(latest) = latest(&index, name) {
                    packages.insert(name.to_string(), latest);
                }
            }
        }
        let json = serde_json::to_string_pretty(&record).expect("the record serializes") + "\n";
        if json != RECORD_JSON {
            std::fs::write(RECORD_PATH, &json).expect("the record is written");
            panic!("src/sysreqs/run_exports.json changed: review its diff");
        }
    }

    #[test]
    fn every_vendored_rule_compiles() {
        assert!(!rules().is_empty());
        for rule in rules() {
            assert!(!rule.patterns.is_empty(), "{}", rule.name);
        }
    }

    #[test]
    fn patterns_match_without_regard_to_case() {
        let mapped =
            map_system_requirements("JAGS (>= 5.0.0), CMake (>= 3.5), OpenSSL >= 1.0.2", true);
        assert_eq!(mapped.host, ["jags", "openssl"]);
        assert_eq!(mapped.run, ["jags"]);
        assert_eq!(mapped.build, ["cmake"]);
        assert!(mapped.unmapped.is_empty(), "{mapped:?}");
    }

    /// conda-forge `libxml2` 2.14 and later keeps `xml2-config`, the headers,
    /// and `libxml-2.0.pc` in the output `libxml2-devel`.
    #[test]
    fn the_libxml2_rule_maps_to_its_development_files() {
        let mapped = map_system_requirements("libxml2 (>= 2.6.3)", true);
        assert_eq!(mapped.host, ["libxml2-devel"]);
        assert!(
            mapped.run.is_empty() && mapped.build.is_empty(),
            "{mapped:?}"
        );
    }

    /// conda-forge publishes builds of these libraries with no `run_exports`,
    /// thus the recipe lists each in `run` too: `r-magick` did not load
    /// without `imagemagick` in its test environment.
    #[test]
    fn a_library_without_run_exports_is_listed_in_run() {
        for (text, package) in [
            ("ImageMagick++: ImageMagick-c++-devel", "imagemagick"),
            ("GLU", "libglu"),
            ("udunits-2", "udunits2"),
        ] {
            let mapped = map_system_requirements(text, true);
            assert_eq!(mapped.host, [package], "{text}");
            assert_eq!(mapped.run, [package], "{text}");
        }
    }

    #[test]
    fn a_rule_without_a_counterpart_is_reported() {
        let mapped = map_system_requirements("perl, GNU make, pandoc (>= 2.8), Quarto", true);
        assert_eq!(mapped.build, ["make"]);
        assert_eq!(
            mapped.run,
            ["pandoc"],
            "as the r-rmarkdown feedstock lists it"
        );
        assert_eq!(mapped.unmapped, ["perl"]);
    }

    #[test]
    fn xz_is_a_build_tool_and_odbc_is_a_library() {
        let mapped = map_system_requirements("xz, ODBC driver manager (unixODBC on Linux)", true);
        assert_eq!(mapped.build, ["xz"]);
        assert_eq!(mapped.host, ["unixodbc"]);
        assert!(
            mapped.run.is_empty() && mapped.unmapped.is_empty(),
            "{mapped:?}"
        );
    }

    #[test]
    fn a_noarch_package_gets_no_build_tool() {
        let mapped = map_system_requirements("Cargo, rustc, CMake, pandoc", false);
        assert!(
            mapped.build.is_empty() && mapped.host.is_empty(),
            "{mapped:?}"
        );
        assert_eq!(mapped.run, ["pandoc"]);
        assert_eq!(mapped.unmapped, ["cmake", "rust"]);
    }

    #[test]
    fn prose_without_a_rule_maps_to_nothing() {
        let mapped =
            map_system_requirements("C++17, USE_C17, 'libnng' >= 1.12 (optional, bundled)", true);
        assert_eq!(mapped, Mapped::default());
    }

    #[test]
    fn the_v8_override_pins_the_static_archive_per_platform() {
        let override_ = override_for("V8").expect("V8 has an override");
        assert_eq!(
            override_.script_env,
            [
                ("V8_PKG_CFLAGS", "-I$PWD/.deps/include"),
                ("V8_PKG_LIBS", "-L$PWD/.deps/lib -lv8_monolith"),
            ]
        );
        let yaml = serde_saphyr::to_string(&override_.sources).expect("serializes");
        assert!(yaml.contains("v8-debian-11-amd64.tar.gz"), "{yaml}");
        assert!(
            yaml.contains("6b3c9b490ccb283a071a53a79ef7e71b4825ce7bde974bc714d131835563d8c6"),
            "{yaml}"
        );
        assert!(yaml.contains("v8-debian-11-arm64.tar.gz"), "{yaml}");
        assert!(
            yaml.contains("d28268e6629a8d68574d82b3d9720a77c9814fa35f7668d3ae1e29ce138f2e15"),
            "{yaml}"
        );
        assert!(yaml.contains("target_directory: .deps"), "{yaml}");
        assert!(!yaml.contains("DOWNLOAD_STATIC_LIBV8"), "{yaml}");
        assert_eq!(override_.covers, ["v8"]);
        assert!(
            override_for("v8").is_some(),
            "the override keys on the lowercase name"
        );
        assert!(override_for("Rcpp").is_none());
    }
}
