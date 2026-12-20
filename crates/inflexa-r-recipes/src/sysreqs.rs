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
}

const fn lib(host: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host,
        run: &[],
        build: &[],
    }
}

/// A program that the package calls at run time, such as `pandoc`.
const fn runtime_tool(run: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host: &[],
        run,
        build: &[],
    }
}

const fn tool(build: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host: &[],
        run: &[],
        build,
    }
}

const fn host_and_run(names: &'static [&'static str]) -> Counterpart {
    Counterpart {
        host: names,
        run: names,
        build: &[],
    }
}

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
    ("eigen", lib(&["eigen"])),
    ("boost", lib(&["boost"])),
    ("libarchive", lib(&["libarchive"])),
    ("sqlite3", lib(&["sqlite"])),
    ("libgit2", lib(&["libgit2"])),
    ("coin-or-clp", lib(&["coin-or-clp"])),
    ("udunits2", host_and_run(&["udunits2"])),
    ("gnumake", tool(&["make"])),
    ("cmake", tool(&["cmake"])),
    ("pkg-config", tool(&["pkg-config"])),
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

pub fn map_system_requirements(text: &str) -> Mapped {
    let mut mapped = Mapped::default();
    for rule in rules() {
        if !rule.patterns.iter().any(|pattern| pattern.is_match(text)) {
            continue;
        }
        match COUNTERPARTS
            .iter()
            .find(|(name, _)| *name == rule.name.as_str())
        {
            Some((_, counterpart)) => {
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
            None => mapped.unmapped.push(rule.name.clone()),
        }
    }
    mapped
}

/// An explicit, per-package change on top of the rules, with its reason.
pub struct Override {
    /// The environment variables of the build, as `(name, value)`.
    pub script_env: Vec<(&'static str, &'static str)>,
    pub host: Vec<String>,
    pub sources: Vec<Source>,
    /// The rules of `rstudio/r-system-requirements` that the override
    /// resolves, so that they are not reported as unmapped.
    pub covers: &'static [&'static str],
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
        })
    };
    Override {
        script_env: vec![
            ("V8_PKG_CFLAGS", "-I$PWD/.deps/include"),
            ("V8_PKG_LIBS", "-L$PWD/.deps/lib -lv8_monolith"),
        ],
        host: Vec::new(),
        covers: &["v8"],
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

/// `arrow` links the prebuilt `conda-forge` `libarrow` instead of a slow C++
/// source build (`ARCHITECTURE.md`).
fn arrow_override() -> Override {
    Override {
        script_env: vec![("ARROW_HOME", "$PREFIX"), ("LIBARROW_BUILD", "false")],
        host: vec!["libarrow".to_string()],
        sources: Vec::new(),
        covers: &[],
    }
}

/// `systemfonts` includes `<freetype2/ft2build.h>`, which the conda-forge
/// `freetype` keeps outside the default include path.
fn systemfonts_override() -> Override {
    Override {
        script_env: vec![("PKG_CXXFLAGS", "-I${PREFIX}/include/freetype2")],
        host: Vec::new(),
        sources: Vec::new(),
        covers: &[],
    }
}

/// The override of an R package, in any case.
pub fn override_for(r_package: &str) -> Option<Override> {
    match r_package.to_ascii_lowercase().as_str() {
        "v8" => Some(v8_override()),
        "arrow" => Some(arrow_override()),
        "systemfonts" => Some(systemfonts_override()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_vendored_rule_compiles() {
        assert!(!rules().is_empty());
        for rule in rules() {
            assert!(!rule.patterns.is_empty(), "{}", rule.name);
        }
    }

    #[test]
    fn patterns_match_without_regard_to_case() {
        let mapped = map_system_requirements("JAGS (>= 5.0.0), CMake (>= 3.5), OpenSSL >= 1.0.2");
        assert_eq!(mapped.host, ["jags", "openssl"]);
        assert_eq!(mapped.run, ["jags"]);
        assert_eq!(mapped.build, ["cmake"]);
        assert!(mapped.unmapped.is_empty(), "{mapped:?}");
    }

    /// conda-forge `libxml2` 2.14 and later keeps `xml2-config`, the headers,
    /// and `libxml-2.0.pc` in the output `libxml2-devel`.
    #[test]
    fn the_libxml2_rule_maps_to_its_development_files() {
        let mapped = map_system_requirements("libxml2 (>= 2.6.3)");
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
            let mapped = map_system_requirements(text);
            assert_eq!(mapped.host, [package], "{text}");
            assert_eq!(mapped.run, [package], "{text}");
        }
    }

    #[test]
    fn a_rule_without_a_counterpart_is_reported() {
        let mapped = map_system_requirements("perl, GNU make, pandoc (>= 2.8), Quarto");
        assert_eq!(mapped.build, ["make"]);
        assert_eq!(
            mapped.run,
            ["pandoc"],
            "as the r-rmarkdown feedstock lists it"
        );
        assert_eq!(mapped.unmapped, ["perl"]);
    }

    #[test]
    fn prose_without_a_rule_maps_to_nothing() {
        let mapped =
            map_system_requirements("C++17, USE_C17, 'libnng' >= 1.12 (optional, bundled)");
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
        assert!(override_.host.is_empty());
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

    #[test]
    fn the_arrow_and_systemfonts_overrides() {
        let arrow = override_for("arrow").expect("arrow has an override");
        assert_eq!(arrow.host, ["libarrow"]);
        assert_eq!(
            arrow.script_env,
            [("ARROW_HOME", "$PREFIX"), ("LIBARROW_BUILD", "false")]
        );
        let systemfonts = override_for("systemfonts").expect("systemfonts has an override");
        assert_eq!(
            systemfonts.script_env,
            [("PKG_CXXFLAGS", "-I${PREFIX}/include/freetype2")]
        );
    }
}
