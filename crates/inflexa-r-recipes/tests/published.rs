//! The build facts that `generate` takes from the published recipe of a
//! package. Each test makes its published archive in memory.

mod common;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use common::{FakeFetch, INDEX_URLS};
use inflexa_r_recipes::error::{EXIT_USAGE, RecipeError};
use inflexa_r_recipes::generate::{GenerateReport, GenerateRequest, generate, validate_request};
use rattler_conda_types::compression_level::CompressionLevel;
use rattler_package_streaming::write::write_conda_package;

const LICENSE: (&str, &str) = ("recipe-scripts-license.txt", "BSD-3-Clause license\n");
const SCRIPT: (&str, &str) = ("build.sh", "#!/bin/bash\n$R CMD INSTALL --build .\n");
const FIXED_BUILD: [&str; 6] = [
    "${{ compiler('c') }}",
    "${{ compiler('cxx') }}",
    "${{ compiler('fortran') }}",
    "make",
    "pkg-config",
    "patch",
];

/// One package of the fake CRAN index, with a source archive.
struct Source<'a> {
    name: &'a str,
    version: &'a str,
    /// More fields of `DESCRIPTION` and of the `PACKAGES` record.
    fields: &'a str,
    files: &'a [(&'a str, &'a str)],
}

const C_FILE: &[(&str, &str)] = &[("src/x.c", "int x(void) { return 0; }\n")];

fn compiled<'a>(name: &'a str, version: &'a str) -> Source<'a> {
    Source {
        name,
        version,
        fields: "",
        files: C_FILE,
    }
}

/// The file of pins and the upstream of one run.
struct World {
    fake: FakeFetch,
    rows: BTreeMap<String, serde_json::Value>,
    dir: PathBuf,
}

impl World {
    fn new(sources: &[Source<'_>]) -> Self {
        let mut fake = FakeFetch::empty();
        let mut index = String::new();
        for source in sources {
            let Source {
                name,
                version,
                fields,
                files,
            } = source;
            let description = format!(
                "Package: {name}\nTitle: T\nVersion: {version}\nDescription: D.\nLicense: MIT\n{fields}"
            );
            let bytes = common::tarball_gz(name, &description, files);
            index.push_str(&format!(
                "Package: {name}\nVersion: {version}\nLicense: MIT\n{fields}MD5sum: {}\n\n",
                common::md5_hex(&bytes)
            ));
            fake.documents.insert(
                format!("https://cran.r-project.org/src/contrib/{name}_{version}.tar.gz"),
                bytes,
            );
        }
        fake.documents
            .insert(INDEX_URLS[0].to_string(), common::gzip(index.as_bytes()));
        Self {
            fake,
            rows: BTreeMap::new(),
            dir: tempfile::tempdir().expect("tempdir").keep(),
        }
    }

    /// Publish `archive` at `path` of `https://conda.anaconda.org` and pin it.
    fn pin(&mut self, conda_name: &str, path: &str, archive: Vec<u8>) {
        let url = format!("https://conda.anaconda.org/{path}");
        self.rows.insert(
            conda_name.to_string(),
            serde_json::json!({ "url": url, "sha256": common::sha256_hex(&archive) }),
        );
        self.fake.documents.insert(url, archive);
    }

    fn pins_path(&self) -> PathBuf {
        self.dir.join("r-published.json")
    }

    async fn run(&self, roots: &[&str]) -> Result<GenerateReport, RecipeError> {
        let json = serde_json::to_string(&self.rows).expect("the rows are JSON");
        std::fs::write(self.pins_path(), json).expect("the file of pins");
        self.run_request(&GenerateRequest {
            cran_roots: roots.iter().map(ToString::to_string).collect(),
            ..self.request()
        })
        .await
    }

    async fn run_request(&self, request: &GenerateRequest) -> Result<GenerateReport, RecipeError> {
        generate(&validate_request(request)?, &self.fake).await
    }

    fn request(&self) -> GenerateRequest {
        GenerateRequest {
            sources_path: None,
            cran_roots: Vec::new(),
            bioc_roots: Vec::new(),
            github_roots: Vec::new(),
            channel: None,
            published_path: Some(self.pins_path()),
            update_published: false,
            out_dir: self.out(),
        }
    }

    fn out(&self) -> PathBuf {
        self.dir.join("recipes")
    }

    fn recipe(&self, conda_name: &str) -> serde_json::Value {
        let path = self.out().join(conda_name).join("recipe.yaml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        serde_saphyr::from_str(&text).expect("valid YAML")
    }

    fn files(&self, conda_name: &str) -> Vec<String> {
        let root = self.out().join(conda_name);
        let mut out = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).expect("the recipe directory") {
                let path = entry.expect("an entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let relative = path.strip_prefix(&root).expect("under the root");
                    out.push(relative.display().to_string());
                }
            }
        }
        out.sort();
        out
    }

    /// The run fails with exit code 2, the message holds each needle, and no
    /// recipe is written.
    async fn refused(&self, root: &str, needles: &[&str]) {
        let err = self.run(&[root]).await.expect_err("the run fails");
        assert_eq!(err.exit_code(), ExitCode::from(EXIT_USAGE), "{err}");
        for needle in needles {
            assert!(err.to_string().contains(needle), "{needle:?} in: {err}");
        }
        assert!(!self.out().join(format!("r-{root}")).exists());
    }
}

/// The parts of a `meta.yaml.template` that differ between the tests.
struct Template<'a> {
    url: &'a str,
    version: &'a str,
    /// More lines of `source`.
    source: &'a str,
    /// More lines of `build`.
    build: &'a str,
    requirements: &'a str,
}

impl Template<'_> {
    fn text(&self) -> String {
        let Template {
            url,
            version,
            source,
            build,
            requirements,
        } = self;
        format!(
            "{{% set version = \"{version}\" %}}\n{{% set posix = 'm2-' if win else '' %}}\n\npackage:\n  name: r-any\n  version: '{{{{ version|replace(\"-\", \"_\") }}}}'\n\nsource:\n  url:\n    - {url}\n  sha256: 00\n{source}\nbuild:\n  number: 1\n  skip: true  # [win]\n  rpaths:\n    - lib/R/lib/\n    - lib/\n{build}\nrequirements:\n{requirements}\ntest:\n  commands:\n    - $R -e \"library('any')\"  # [not win]\n\nabout:\n  license_file: {{{{ environ[\"PREFIX\"] }}}}/lib/R/share/licenses/MIT\n"
        )
    }
}

const ZLIB_ONLY: &str = "  build:\n    - {{ compiler('c') }}  # [not win]\n    - {{ stdlib('c') }}  # [not win]\n    - {{ posix }}make\n  host:\n    - r-base\n    - zlib\n  run:\n    - r-base\n";

fn cran_template<'a>(url: &'a str, version: &'a str) -> Template<'a> {
    Template {
        url,
        version,
        source: "",
        build: "",
        requirements: ZLIB_ONLY,
    }
}

const ANY_URL: &str = "{{ cran_mirror }}/src/contrib/any_{{ version }}.tar.gz";

/// A `.conda` archive whose `info/recipe/` holds the template and `files`.
fn archive(version: &str, template: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let mut all = vec![
        ("meta.yaml.template", template),
        (
            "conda_build_config.yaml",
            "cran_mirror: https://cloud.r-project.org\nr_base: '4.6'\ntarget_platform: linux-64\n",
        ),
    ];
    all.extend_from_slice(files);
    archive_with(version, |recipe| {
        for (path, contents) in &all {
            let path = recipe.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            std::fs::write(path, contents).expect("a recipe file");
        }
    })
}

/// A `.conda` archive whose `info/recipe/` is what `fill` writes.
fn archive_with(version: &str, fill: impl Fn(&Path)) -> Vec<u8> {
    let dir = tempfile::tempdir().expect("tempdir");
    let recipe = dir.path().join("info/recipe");
    std::fs::create_dir_all(&recipe).expect("mkdir");
    std::fs::write(
        dir.path().join("info/index.json"),
        serde_json::json!({
            "name": "r-any", "version": version, "build": "r46_0", "build_number": 0,
            "depends": [], "subdir": "linux-64"
        })
        .to_string(),
    )
    .expect("index.json");
    fill(&recipe);
    let mut paths = vec![dir.path().join("info/index.json")];
    let mut dirs = vec![recipe];
    while let Some(next) = dirs.pop() {
        for entry in std::fs::read_dir(next).expect("a directory") {
            let entry = entry.expect("an entry");
            if entry.file_type().expect("a type").is_dir() {
                dirs.push(entry.path());
            } else {
                paths.push(entry.path());
            }
        }
    }
    let mut out = Cursor::new(Vec::new());
    write_conda_package(
        &mut out,
        dir.path(),
        &paths,
        CompressionLevel::Lowest,
        Some(1),
        "any",
        None,
        None,
    )
    .expect("the archive");
    out.into_inner()
}

const CONDA_FORGE: &str = "conda-forge/linux-64/r-any-1.0-r46_0.conda";
const BIOCONDA: &str = "bioconda/linux-64/bioconductor-any-1.0-r46_0.conda";

/// `any` 1.0 with a conda-forge recipe of the given parts.
fn any(template: &Template<'_>, files: &[(&str, &str)]) -> World {
    let mut world = World::new(&[compiled("any", "1.0")]);
    world.pin(
        "r-any",
        CONDA_FORGE,
        archive(template.version, &template.text(), files),
    );
    world
}

fn any_with_requirements(requirements: &str) -> World {
    any(
        &Template {
            requirements,
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE],
    )
}

/// Spec: "A published script brings its files and its rpaths". The recipe of
/// `r-rjags`: its `configure` runs a test program, thus the script copies the
/// result and passes `--no-configure`.
#[tokio::test]
async fn a_published_script_brings_its_files_and_its_rpaths() {
    let mut world = World::new(&[
        Source {
            fields: "Depends: R (>= 2.14.0), coda (>= 0.13)\nSystemRequirements: JAGS 5.x.y (see http://mcmc-jags.sourceforge.net)\n",
            ..compiled("rjags", "5-6")
        },
        Source {
            files: &[],
            ..compiled("coda", "0.19")
        },
    ]);
    let template = Template {
        url: "{{ cran_mirror }}/src/contrib/rjags_{{ version }}.tar.gz",
        version: "5-6",
        source: "",
        build: "    - lib/JAGS/modules-5/\n",
        requirements: "  build:\n    - cross-r-base {{ r_base }}  # [build_platform != target_platform]\n    - {{ compiler('c') }}  # [not win]\n    - {{ compiler('cxx') }}  # [not win]\n    - {{ stdlib('c') }}  # [not win]\n    - {{ posix }}autoconf\n    - pkg-config\n    - {{ posix }}make\n  host:\n    - r-base\n    - r-coda >=0.10-1\n    - bioconductor-old\n    - jags >=5.0.0,<6\n  run:\n    - r-base\n    - r-coda >=0.10\n    - jags >=5.0.0,<6\n",
    };
    world.pin(
        "r-rjags",
        "conda-forge/linux-64/r-rjags-5_6-r46_1.conda",
        archive(
            "5_6",
            &template.text(),
            &[
                (
                    "build.sh",
                    "cp ${RECIPE_DIR}/patches/Makevars src/Makevars\n",
                ),
                ("bld.bat", "echo windows\n"),
                ("meta.yaml", "package: {}\n"),
                ("patches/Makevars", "PKG_LIBS=-ljags\n"),
                LICENSE,
            ],
        ),
    );
    world.run(&["rjags"]).await.expect("generates");

    assert_eq!(
        world.files("r-rjags"),
        [
            "build.sh",
            "patches/Makevars",
            "recipe-scripts-license.txt",
            "recipe.yaml"
        ]
    );
    let recipe = world.recipe("r-rjags");
    assert_eq!(
        recipe["build"],
        serde_json::json!({
            "number": 0,
            "script": { "file": "build.sh" },
            "dynamic_linking": { "rpaths": ["lib/R/lib/", "lib/", "lib/JAGS/modules-5/"] }
        })
    );
    let mut build = FIXED_BUILD.to_vec();
    build.push("autoconf");
    assert_eq!(
        recipe["requirements"],
        serde_json::json!({
            "build": build,
            "host": ["r-base ==4.6.2", "r-coda >=0.13", "jags >=5.0.0,<6"],
            "run": ["r-base ==4.6.2", "r-coda >=0.13", "jags >=5.0.0,<6"],
        }),
        "DESCRIPTION gives the R packages, and the published recipe gives the others"
    );
}

/// Spec: "A bioconda script gets the license of bioconda-recipes". The recipe
/// of `Rsamtools`: no field of `DESCRIPTION` names `liblzma`.
#[tokio::test]
async fn a_bioconda_recipe_gives_its_libraries_and_gets_the_mit_text() {
    let mut world = World::new(&[Source {
        fields: "SystemRequirements: GNU make\n",
        ..compiled("any", "1.0")
    }]);
    let template = Template {
        url: "https://bioconductor.org/packages/{{ \"3.23\" }}/bioc/src/contrib/{{ \"Any\"|lower }}_{{ version }}.tar.gz",
        build: "  run_exports: '{{ pin_subpackage(\"bioconductor-any\", max_pin=\"x.x\") }}'\n",
        requirements: "  build:\n    - {{ compiler('c') }}\n    - make\n  host:\n    - r-base\n    - libblas\n    - liblzma-devel\n  run:\n    - r-base\n",
        ..cran_template(ANY_URL, "1.0")
    };
    world.pin(
        "r-any",
        BIOCONDA,
        archive("1.0", &template.text(), &[SCRIPT]),
    );
    world.run(&["any"]).await.expect("generates");
    let recipe = world.recipe("r-any");
    assert_eq!(
        recipe["requirements"]["host"],
        serde_json::json!(["r-base ==4.6.2", "libblas", "liblzma-devel"])
    );
    let license = std::fs::read_to_string(world.out().join("r-any/recipe-scripts-license.txt"))
        .expect("a license");
    assert!(license.contains("The Bioconda team"), "{license}");
    assert!(
        license.contains("Permission is hereby granted, free of charge"),
        "{license}"
    );
}

/// Spec: "A noarch package takes no published recipe": the build of a data
/// package on bioconda is empty, and its `post-link.sh` downloads the data.
#[tokio::test]
async fn a_noarch_package_takes_no_published_recipe() {
    let mut world = World::new(&[Source {
        files: &[],
        ..compiled("any", "1.0")
    }]);
    let template = cran_template(ANY_URL, "1.0").text();
    world.pin(
        "r-any",
        BIOCONDA,
        archive("1.0", &template, &[("post-link.sh", "curl\n")]),
    );
    world.run(&["any"]).await.expect("generates");
    let recipe = world.recipe("r-any");
    assert_eq!(recipe["build"]["noarch"], "generic");
    assert_eq!(
        recipe["build"]["script"],
        serde_json::json!(["R CMD INSTALL --build ."])
    );
    assert_eq!(world.files("r-any"), ["recipe.yaml"]);
    let requests = world.fake.requests();
    assert!(
        !requests
            .iter()
            .any(|url| url.contains("conda.anaconda.org")),
        "{requests:?}"
    );
}

/// Spec: "A package without a published recipe uses the rules".
#[tokio::test]
async fn an_empty_row_uses_the_rules_of_system_requirements() {
    let mut world = World::new(&[Source {
        fields: "SystemRequirements: libxml2\n",
        ..compiled("any", "1.0")
    }]);
    world
        .rows
        .insert("r-any".to_string(), serde_json::Value::Null);
    world.run(&["any"]).await.expect("generates");
    let recipe = world.recipe("r-any");
    assert_eq!(
        recipe["requirements"]["host"],
        serde_json::json!(["r-base ==4.6.2", "libxml2-devel", "zlib"])
    );
    assert_eq!(
        recipe["requirements"]["build"],
        serde_json::json!(FIXED_BUILD)
    );
}

/// Spec: "A sha256 that disagrees fails the run".
#[tokio::test]
async fn an_archive_with_another_sha256_is_refused() {
    let mut world = any(&cran_template(ANY_URL, "1.0"), &[SCRIPT, LICENSE]);
    let url = format!("https://conda.anaconda.org/{CONDA_FORGE}");
    world
        .fake
        .documents
        .get_mut(&url)
        .expect("the archive")
        .push(0);
    world.refused("any", &["any", "sha256"]).await;
}

/// Spec: "A compiled package without a row fails the run".
#[tokio::test]
async fn a_compiled_package_without_a_row_is_refused() {
    let world = World::new(&[compiled("any", "1.0")]);
    world
        .refused("any", &["r-any", "r-published.json", "--update-published"])
        .await;
}

/// Spec: "A row that names another host is refused".
#[tokio::test]
async fn a_row_outside_of_the_two_channels_is_refused_before_the_network() {
    let sha256 = "ab".repeat(32);
    for (url, sha256) in [
        (
            "https://conda.anaconda.org/defaults/linux-64/r-any-1.0-0.conda",
            sha256.as_str(),
        ),
        (
            "https://example.test/conda-forge/linux-64/r-any-1.0-0.conda",
            sha256.as_str(),
        ),
        (
            "https://conda.anaconda.org/conda-forge/linux-64/r-any-1.0-0.tar.bz2",
            sha256.as_str(),
        ),
        (
            "https://conda.anaconda.org/conda-forge/linux-64/../../x/r-any-1.0-0.conda",
            sha256.as_str(),
        ),
        (
            "https://conda.anaconda.org/conda-forge/linux-64/r-any-1.0-0.conda",
            "ABAB",
        ),
    ] {
        let mut world = World::new(&[compiled("any", "1.0")]);
        world.rows.insert(
            "r-any".to_string(),
            serde_json::json!({ "url": url, "sha256": sha256 }),
        );
        world.refused("any", &["r-any"]).await;
        assert_eq!(world.fake.requests(), Vec::<String>::new(), "{url}");
    }
}

/// Spec: "An unknown name in a selector fails the run", and the other names
/// that the render does not know.
#[tokio::test]
async fn an_unknown_name_or_key_is_refused() {
    let host = |line: &str| format!("  host:\n    - r-base\n    - {line}\n  run:\n    - r-base\n");
    for (requirements, needle) in [
        (host("zlib  # [unknown == \"x\"]"), "unknown"),
        (host("{{ cdt('libx11') }}"), "cdt"),
        (host("{{ zlib_name }}"), "zlib_name"),
        (host("{{ 'zlib'|upper }}"), "upper"),
        (host("{{ pin_compatible('zlib', build=1) }}"), "build"),
        (host("conda-forge::zlib"), "conda-forge::zlib"),
        (
            format!("{}  run_constrained:\n    - zlib\n", host("zlib")),
            "run_constrained",
        ),
    ] {
        any_with_requirements(&requirements)
            .refused("any", &["r-any", needle])
            .await;
    }
    any(
        &Template {
            build: "  merge_build_host: true\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE],
    )
    .refused("any", &["r-any", "merge_build_host"])
    .await;
}

/// Spec: "A fact for one platform only fails the run".
#[tokio::test]
async fn a_requirement_for_one_platform_is_refused() {
    any_with_requirements("  host:\n    - r-base\n    - zlib  # [aarch64]\n  run:\n    - r-base\n")
        .refused("any", &["r-any", "linux-64", "linux-aarch64"])
        .await;
}

/// A render that takes too many steps stops.
#[tokio::test]
async fn a_render_that_does_not_end_is_refused() {
    let digits = "{% for a in [1,2,3,4,5,6,7,8,9,0] %}".repeat(9);
    let ends = "{% endfor %}".repeat(9);
    any_with_requirements(&format!(
        "  host:\n    - r-base\n{digits}{ends}\n  run:\n    - r-base\n"
    ))
    .refused("any", &["r-any", "fuel"])
    .await;
}

/// Spec: "A pin of conda-build becomes a pin of rattler-build". A bare
/// version is a prefix for conda-build and an exact version for rattler-build.
#[tokio::test]
async fn pins_and_bare_versions_become_the_syntax_of_rattler_build() {
    let world = any_with_requirements(
        "  host:\n    - r-base\n    - imagemagick\n    - libarrow 26.0.1\n    - nng >=1.9.0\n  run:\n    - r-base\n    - {{ pin_compatible('imagemagick', exact=True) }}  # [not win]\n    - {{ pin_compatible('nng', max_pin='x.x.x') }}\n    - {{ pin_compatible('r-matrix', exact=True) }}\n    # zlib\n",
    );
    world.run(&["any"]).await.expect("generates");
    let requirements = &world.recipe("r-any")["requirements"];
    assert_eq!(
        requirements["host"],
        serde_json::json!([
            "r-base ==4.6.2",
            "imagemagick",
            "libarrow 26.0.1.*",
            "nng >=1.9.0"
        ])
    );
    assert_eq!(
        requirements["run"],
        serde_json::json!([
            "r-base ==4.6.2",
            "${{ pin_compatible('imagemagick', exact=true) }}",
            "${{ pin_compatible('nng', upper_bound='x.x.x') }}"
        ])
    );
}

/// Spec: "Another source tree gives only the requirements". The published
/// source of `r-arrow` is the Apache archive, and its script installs `r/.`.
#[tokio::test]
async fn another_source_tree_gives_only_the_requirements() {
    let world = any(
        &Template {
            source: "  patches:\n    - fix.patch\n",
            ..cran_template(
                "https://www.apache.org/dyn/closer.lua/arrow/any_{{ version }}.tar.gz",
                "1.0",
            )
        },
        &[
            ("build.sh", "$R CMD INSTALL r/.\n"),
            ("fix.patch", FIX),
            LICENSE,
        ],
    );
    let report = world.run(&["any"]).await.expect("generates");
    let recipe = world.recipe("r-any");
    assert_eq!(
        recipe["build"]["script"],
        serde_json::json!(["R CMD INSTALL --build ."])
    );
    assert_eq!(recipe["source"][0].get("patches"), None);
    assert_eq!(
        recipe["requirements"]["host"],
        serde_json::json!(["r-base ==4.6.2", "zlib"])
    );
    assert_eq!(world.files("r-any"), ["recipe.yaml"]);
    let report = report.to_string();
    assert!(
        report.contains("note any: only the requirements of the published recipe apply"),
        "{report}"
    );
}

/// Spec: "Another source tree gives only the requirements": our source is a
/// git tree, and not the archive that the script was written for.
#[tokio::test]
async fn our_git_source_gets_only_the_requirements() {
    let commit = "19052052a6f30833b27e2148294459b0ba2f923e";
    let mut world = any(&cran_template(ANY_URL, "1.0"), &[SCRIPT, LICENSE]);
    world
        .fake
        .add_github(
            "owner/any",
            commit,
            "Package: any\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n",
        )
        .has_src = true;
    std::fs::write(
        world.pins_path(),
        serde_json::to_string(&world.rows).expect("JSON"),
    )
    .expect("the file of pins");
    let report = world
        .run_request(&GenerateRequest {
            github_roots: vec![format!("owner/any@{commit}")],
            ..world.request()
        })
        .await
        .expect("generates");
    assert_eq!(world.files("r-any"), ["recipe.yaml"]);
    assert_eq!(
        world.recipe("r-any")["requirements"]["host"],
        serde_json::json!(["r-base ==4.6.2", "zlib"])
    );
    assert!(
        report
            .to_string()
            .contains("note any: only the requirements of the published recipe apply"),
        "{report}"
    );
}

/// A patch of `src/x.c` with the `a/` and `b/` prefixes of git.
const FIX: &str = "diff --git a/src/x.c b/src/x.c\n--- a/src/x.c\n+++ b/src/x.c\n@@ -1 +1 @@\n-int x(void) { return 0; }\n+int x(void) { return 1; }\n";
/// A patch of a line that the source does not have.
const OLD: &str = "--- src/x.c\n+++ src/x.c\n@@ -1,3 +1,3 @@\n #include <R.h>\n-double gone(double a, double b);\n+double kept(double a, double b);\n #include <Rmath.h>\n";

fn two_patches(version: &str) -> World {
    any(
        &Template {
            source: "  patches:\n    - fix.patch\n    - patches/old.patch\n    - win.patch  # [win]\n",
            ..cran_template(ANY_URL, version)
        },
        &[
            SCRIPT,
            LICENSE,
            ("fix.patch", FIX),
            ("patches/old.patch", OLD),
        ],
    )
}

/// Spec: "A patch that does not apply to the same version fails the run".
#[tokio::test]
async fn a_patch_that_does_not_apply_to_the_same_version_is_refused() {
    two_patches("1.0")
        .refused("any", &["any", "patches/old.patch"])
        .await;
}

/// Spec: "A patch that does not apply to another version is left out".
#[tokio::test]
async fn a_patch_that_does_not_apply_to_another_version_is_left_out() {
    let world = two_patches("0.9");
    let report = world.run(&["any"]).await.expect("generates");
    assert_eq!(
        world.recipe("r-any")["source"][0]["patches"],
        serde_json::json!(["fix.patch"])
    );
    assert_eq!(
        world.files("r-any"),
        [
            "build.sh",
            "fix.patch",
            "recipe-scripts-license.txt",
            "recipe.yaml"
        ]
    );
    let report = report.to_string();
    assert!(
        report.contains("note any: the patch patches/old.patch of the published version 0.9 does not apply to 1.0"),
        "{report}"
    );
    assert!(!report.contains("Hunk content"), "{report}");
}

/// Two patches of one line: the second one applies to the result of the first.
#[tokio::test]
async fn a_patch_applies_to_the_result_of_the_patch_before_it() {
    let again = FIX
        .replace("return 1", "return 2")
        .replace("return 0", "return 1");
    let world = any(
        &Template {
            source: "  patches:\n    - fix.patch\n    - again.patch\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE, ("fix.patch", FIX), ("again.patch", &again)],
    );
    world.run(&["any"]).await.expect("generates");
    assert_eq!(
        world.recipe("r-any")["source"][0]["patches"],
        serde_json::json!(["fix.patch", "again.patch"])
    );
}

/// The patch check reads no file outside of the source.
#[tokio::test]
async fn a_patch_that_leaves_the_source_is_refused() {
    let world = any(
        &Template {
            source: "  patches:\n    - out.patch\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[
            SCRIPT,
            LICENSE,
            ("out.patch", &FIX.replace("a/src/x.c", "a/../../x.c")),
        ],
    );
    world.refused("any", &["any", "out.patch"]).await;
}

/// Spec: "A link script does not reach the recipe".
#[tokio::test]
async fn a_link_script_and_a_nested_recipe_do_not_reach_the_recipe() {
    let world = any(
        &cran_template(ANY_URL, "1.0"),
        &[
            SCRIPT,
            LICENSE,
            ("post-link.sh", "curl\n"),
            ("pre-unlink.sh", "rm\n"),
            ("0.9/recipe.yaml", "package: {}\n"),
        ],
    );
    world.run(&["any"]).await.expect("generates");
    assert_eq!(
        world.files("r-any"),
        ["build.sh", "recipe-scripts-license.txt", "recipe.yaml"]
    );
}

/// Spec: "A link in the published recipe fails the run".
#[tokio::test]
async fn a_symbolic_link_in_the_published_recipe_is_refused() {
    let mut world = World::new(&[compiled("any", "1.0")]);
    let template = cran_template(ANY_URL, "1.0").text();
    world.pin(
        "r-any",
        CONDA_FORGE,
        archive_with("1.0", |recipe| {
            std::fs::write(recipe.join("meta.yaml.template"), &template).expect("a template");
            std::os::unix::fs::symlink("/etc/passwd", recipe.join("build.sh")).expect("a link");
        }),
    );
    world
        .refused("any", &["r-any", "info/recipe/build.sh"])
        .await;
}

/// The requirement of the license of conda-forge: its recipes ship the text.
#[tokio::test]
async fn a_conda_forge_script_without_its_license_is_refused() {
    any(&cran_template(ANY_URL, "1.0"), &[SCRIPT])
        .refused("any", &["r-any", "recipe-scripts-license.txt"])
        .await;
}

/// A recipe directory over the limit.
#[tokio::test]
async fn a_published_recipe_over_the_limit_is_refused() {
    let big = "x".repeat(2 * 1024 * 1024);
    any(
        &cran_template(ANY_URL, "1.0"),
        &[SCRIPT, LICENSE, ("big.txt", &big)],
    )
    .refused("any", &["r-any", "limit"])
    .await;
}

/// The `repodata.json.zst` of one subdir with the given records.
fn index(records: &[(&str, &str, u64, u64, &str)]) -> Vec<u8> {
    let packages: serde_json::Map<String, serde_json::Value> = records
        .iter()
        .map(|(name, version, build_number, timestamp, sha256)| {
            (
                format!("{name}-{version}-r46_{build_number}.conda"),
                serde_json::json!({
                    "name": name, "version": version, "build": format!("r46_{build_number}"),
                    "build_number": build_number, "timestamp": timestamp, "sha256": sha256,
                    "depends": [], "subdir": "linux-64"
                }),
            )
        })
        .collect();
    let json = serde_json::json!({
        "info": { "subdir": "linux-64" },
        "packages": { "r-new-9.0-r46_0.tar.bz2": { "name": "r-new", "version": "9.0" } },
        "packages.conda": packages,
        "repodata_version": 1
    });
    zstd::encode_all(json.to_string().as_bytes(), 1).expect("zstd")
}

/// A catalog of `packages`, and an upstream that publishes `archives` as
/// `(channel, subdir, name, version, build number, archive)`.
type Published<'a> = (&'a str, &'a str, &'a str, &'a str, u64, Vec<u8>);

fn catalog(sources: &[Source<'_>], archives: &[Published<'_>]) -> (World, GenerateRequest) {
    let mut world = World::new(sources);
    for channel in ["conda-forge", "bioconda"] {
        for subdir in ["linux-64", "noarch"] {
            let shas: Vec<(&str, &str, u64, String)> = archives
                .iter()
                .filter(|(c, s, ..)| (*c, *s) == (channel, subdir))
                .map(|(_, _, name, version, build, bytes)| {
                    (*name, *version, *build, common::sha256_hex(bytes))
                })
                .collect();
            let records: Vec<(&str, &str, u64, u64, &str)> = shas
                .iter()
                .map(|(name, version, build, sha256)| (*name, *version, *build, 0, sha256.as_str()))
                .collect();
            world.fake.documents.insert(
                format!("https://conda.anaconda.org/{channel}/{subdir}/repodata.json.zst"),
                index(&records),
            );
        }
    }
    for (channel, subdir, name, version, build, bytes) in archives {
        world.fake.documents.insert(
            format!(
                "https://conda.anaconda.org/{channel}/{subdir}/{name}-{version}-r46_{build}.conda"
            ),
            bytes.clone(),
        );
    }
    let names: Vec<String> = sources
        .iter()
        .map(|source| format!("\"{}\"", source.name))
        .collect();
    let sources_path = world.dir.join("r-sources.toml");
    std::fs::write(
        &sources_path,
        format!(
            "bioconductor = \"3.24\"\ncran = [{}]\nbioc = []\ngithub = []\ngit = []\n",
            names.join(", ")
        ),
    )
    .expect("r-sources.toml");
    let request = GenerateRequest {
        sources_path: Some(sources_path),
        update_published: true,
        ..world.request()
    };
    (world, request)
}

fn usable(version: &str) -> Vec<u8> {
    archive(
        version,
        &cran_template(ANY_URL, version).text(),
        &[SCRIPT, LICENSE],
    )
}

fn row(channel: &str, file: &str, archive: &[u8]) -> String {
    format!(
        "{{\"url\": \"https://conda.anaconda.org/{channel}/{file}\", \"sha256\": \"{}\"}}",
        common::sha256_hex(archive)
    )
}

/// Spec: "An update writes the rows of the closure", "The newest version
/// wins", and "An archive without a usable recipe gives an empty row".
#[tokio::test]
async fn an_update_writes_one_row_for_each_compiled_package() {
    let no_recipe = archive_with("1.0", |recipe| {
        std::fs::write(recipe.join("meta.yaml"), "package: {}\n").expect("a recipe");
    });
    let outputs = archive(
        "1.0",
        "package:\n  name: x\noutputs:\n  - name: r-outputs\n",
        &[SCRIPT, LICENSE],
    );
    let (old, new, same) = (usable("1.0"), usable("2.0"), usable("1.0"));
    let noarch = Source {
        files: &[],
        ..compiled("pure", "1.0")
    };
    let (world, request) = catalog(
        &[
            compiled("new", "1.0"),
            compiled("same", "1.0"),
            compiled("rebuilt", "1.0"),
            compiled("bare", "1.0"),
            compiled("outputs", "1.0"),
            compiled("absent", "1.0"),
            compiled("V8", "1.0"),
            noarch,
        ],
        &[
            ("conda-forge", "linux-64", "r-new", "1.0", 0, old.clone()),
            (
                "bioconda",
                "linux-64",
                "bioconductor-new",
                "2.0",
                0,
                new.clone(),
            ),
            ("conda-forge", "linux-64", "r-same", "1.0", 0, same.clone()),
            ("bioconda", "linux-64", "r-same", "1.0", 5, old.clone()),
            (
                "conda-forge",
                "linux-64",
                "r-rebuilt",
                "1.0",
                9,
                old.clone(),
            ),
            ("conda-forge", "noarch", "r-rebuilt", "1.0", 10, new.clone()),
            ("conda-forge", "linux-64", "r-bare", "1.0", 0, no_recipe),
            ("conda-forge", "linux-64", "r-outputs", "1.0", 0, outputs),
            ("conda-forge", "linux-64", "r-v8", "1.0", 0, old.clone()),
            ("conda-forge", "noarch", "r-pure", "1.0", 0, old.clone()),
        ],
    );
    std::fs::write(world.pins_path(), "{\n  \"r-gone\": null\n}\n").expect("the old pins");
    let report = world.run_request(&request).await.expect("updates");
    assert_eq!(
        std::fs::read_to_string(world.pins_path()).expect("the new pins"),
        format!(
            "{{\n  \"r-absent\": null,\n  \"r-bare\": null,\n  \"r-new\": {},\n  \"r-outputs\": null,\n  \"r-rebuilt\": {},\n  \"r-same\": {}\n}}\n",
            row(
                "bioconda",
                "linux-64/bioconductor-new-2.0-r46_0.conda",
                &new
            ),
            row("conda-forge", "noarch/r-rebuilt-1.0-r46_10.conda", &new),
            row("conda-forge", "linux-64/r-same-1.0-r46_0.conda", &same),
        )
    );
    let report = report.to_string();
    for needle in [
        "note bare: no published recipe is pinned: r-bare-1.0-r46_0.conda has no info/recipe/meta.yaml.template",
        "note outputs: no published recipe is pinned: r-outputs-1.0-r46_0.conda has outputs",
    ] {
        assert!(report.contains(needle), "{needle:?} in: {report}");
    }
    let host = &world.recipe("r-bare")["requirements"]["host"];
    assert_eq!(*host, serde_json::json!(["r-base ==4.6.2", "zlib"]));

    let again = GenerateRequest {
        update_published: false,
        ..request
    };
    world
        .run_request(&again)
        .await
        .expect("the written file is a valid input");
}

/// Each of these requests would drop or add rows of other packages.
#[tokio::test]
async fn an_update_needs_the_catalog_alone() {
    let (world, request) = catalog(&[compiled("any", "1.0")], &[]);
    let ad_hoc = vec!["any".to_string()];
    for (request, needle) in [
        (
            GenerateRequest {
                published_path: None,
                ..request.clone()
            },
            "--published",
        ),
        (
            GenerateRequest {
                sources_path: None,
                cran_roots: ad_hoc.clone(),
                ..request.clone()
            },
            "--sources",
        ),
        (
            GenerateRequest {
                channel: Some("https://packages.example.test".to_string()),
                ..request.clone()
            },
            "--channel",
        ),
        (
            GenerateRequest {
                bioc_roots: ad_hoc,
                ..request.clone()
            },
            "--bioc",
        ),
    ] {
        let err = world.run_request(&request).await.expect_err("refused");
        assert!(matches!(err, RecipeError::Usage(_)), "{err:?}");
        assert!(err.to_string().contains(needle), "{needle:?} in: {err}");
        assert!(!world.pins_path().exists());
    }
}
