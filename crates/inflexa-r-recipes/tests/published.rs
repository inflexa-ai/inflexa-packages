//! The build facts that `generate` takes from the published recipe of a
//! package. Each test makes its published archive in memory.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use common::{FakeFetch, INDEX_URLS};
use inflexa_r_recipes::dcf::Description;
use inflexa_r_recipes::error::{EXIT_USAGE, RecipeError};
use inflexa_r_recipes::generate::{GenerateReport, GenerateRequest, generate, validate_request};
use inflexa_r_recipes::lock::{LockReport, LockRequest, lock};
use inflexa_r_recipes::recipe::R_BASE_SPEC;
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
    /// The zeros after the end of the archive.
    zeros: usize,
}

/// `r-sources.toml` with each package of `sources` as a root.
fn catalog_of(sources: &[Source<'_>]) -> String {
    let names: Vec<String> = sources
        .iter()
        .map(|source| format!("\"{}\"", source.name))
        .collect();
    format!(
        "bioconductor = \"3.24\"\ncran = [{}]\nbioc = []\n",
        names.join(", ")
    )
}

const C_FILE: &[(&str, &str)] = &[("src/x.c", "int x(void) { return 0; }\n")];

fn compiled<'a>(name: &'a str, version: &'a str) -> Source<'a> {
    Source {
        name,
        version,
        fields: "",
        files: C_FILE,
        zeros: 0,
    }
}

/// The lock and the upstream of one run.
struct World {
    fake: FakeFetch,
    /// `r-sources.toml`.
    sources: String,
    /// The rows of the lock, without `published`.
    packages: Vec<serde_json::Value>,
    /// The `published` field of each package that has one, by conda name.
    rows: BTreeMap<String, serde_json::Value>,
    dir: PathBuf,
}

impl World {
    fn new(sources: &[Source<'_>]) -> Self {
        let mut fake = FakeFetch::empty();
        let mut index = String::new();
        let mut packages = Vec::new();
        for source in sources {
            let Source {
                name,
                version,
                fields,
                files,
                zeros,
            } = source;
            let description = format!(
                "Package: {name}\nTitle: T\nVersion: {version}\nDescription: D.\nLicense: MIT\n{fields}"
            );
            let bytes = common::with_zeros(common::tarball_gz(name, &description, files), *zeros);
            index.push_str(&format!(
                "Package: {name}\nVersion: {version}\nLicense: MIT\n{fields}MD5sum: {}\n\n",
                common::md5_hex(&bytes)
            ));
            let description = Description::parse(&description, name).expect("a DESCRIPTION");
            packages.push(serde_json::json!({
                "name": name,
                "version": version,
                "source": { "cran": { "sha256": common::sha256_hex(&bytes) } },
                "depends": description.depends,
                "imports": description.imports,
                "linking_to": description.linking_to,
            }));
            fake.documents.insert(
                format!("https://cran.r-project.org/src/contrib/{name}_{version}.tar.gz"),
                bytes,
            );
        }
        fake.documents
            .insert(INDEX_URLS[0].to_string(), common::gzip(index.as_bytes()));
        Self {
            fake,
            sources: catalog_of(sources),
            packages,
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

    fn sources_path(&self) -> PathBuf {
        self.dir.join("r-sources.toml")
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.join("r-lock.json")
    }

    async fn run(&self) -> Result<GenerateReport, RecipeError> {
        let packages: Vec<serde_json::Value> = self
            .packages
            .iter()
            .map(|package| {
                let mut package = package.clone();
                let name = package["name"].as_str().expect("a name");
                let conda_name = format!("r-{}", name.to_ascii_lowercase());
                package["published"] = self.rows.get(&conda_name).cloned().unwrap_or_default();
                package
            })
            .collect();
        let lock = serde_json::json!({ "bioconductor": "3.24", "packages": packages });
        std::fs::write(self.lock_path(), lock.to_string()).expect("the lock");
        std::fs::write(self.sources_path(), &self.sources).expect("r-sources.toml");
        self.generate().await
    }

    async fn generate(&self) -> Result<GenerateReport, RecipeError> {
        let request = GenerateRequest {
            sources_path: Some(self.sources_path()),
            lock_path: Some(self.lock_path()),
            cran_roots: Vec::new(),
            bioc_roots: Vec::new(),
            github_roots: Vec::new(),
            repairs: Vec::new(),
            channel: None,
            corrections_path: None,
            out_dir: self.out(),
        };
        generate(&validate_request(&request)?, &self.fake).await
    }

    /// An ad hoc run for CRAN roots, without a lock.
    async fn ad_hoc(&self, roots: &[&str]) -> Result<GenerateReport, RecipeError> {
        self.ad_hoc_with_github(roots, &[]).await
    }

    async fn ad_hoc_with_github(
        &self,
        cran: &[&str],
        github: &[&str],
    ) -> Result<GenerateReport, RecipeError> {
        self.ad_hoc_with(cran, github, &[]).await
    }

    async fn ad_hoc_with(
        &self,
        cran: &[&str],
        github: &[&str],
        repairs: &[&str],
    ) -> Result<GenerateReport, RecipeError> {
        let names = |roots: &[&str]| roots.iter().map(ToString::to_string).collect();
        let request = GenerateRequest {
            sources_path: None,
            lock_path: None,
            cran_roots: names(cran),
            bioc_roots: Vec::new(),
            github_roots: names(github),
            repairs: repairs
                .iter()
                .map(|of| of.parse().expect("a repair"))
                .collect(),
            channel: None,
            corrections_path: None,
            out_dir: self.out(),
        };
        generate(&validate_request(&request)?, &self.fake).await
    }

    async fn lock(&self) -> Result<LockReport, RecipeError> {
        std::fs::write(self.sources_path(), &self.sources).expect("r-sources.toml");
        let request = LockRequest {
            sources_path: self.sources_path(),
            lock_path: self.lock_path(),
            update: Vec::new(),
            update_all: false,
        };
        lock(&request, &self.fake).await
    }

    /// The `published` field of each row of the written lock.
    fn published(&self) -> BTreeMap<String, serde_json::Value> {
        let text = std::fs::read_to_string(self.lock_path()).expect("the lock");
        let lock: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        let rows = lock["packages"].as_array().expect("the rows");
        rows.iter()
            .map(|row| {
                let name = row["name"].as_str().expect("a name");
                (name.to_string(), row["published"].clone())
            })
            .collect()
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
        let err = self.run().await.expect_err("the run fails");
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

/// A `.conda` archive of `r-any` whose `info/recipe/` holds the template and
/// `files`.
fn archive(version: &str, template: &str, files: &[(&str, &str)]) -> Vec<u8> {
    named_archive("r-any", version, template, files)
}

fn named_archive(name: &str, version: &str, template: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let mut all = vec![
        ("meta.yaml.template", template),
        (
            "conda_build_config.yaml",
            "cran_mirror: https://cloud.r-project.org\nr_base: '4.5'\ntarget_platform: linux-64\nexpression: \"${{ env.get('TOKEN') }}\"\n",
        ),
    ];
    all.extend_from_slice(files);
    archive_with(name, version, |recipe| {
        for (path, contents) in &all {
            let path = recipe.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            std::fs::write(path, contents).expect("a recipe file");
        }
    })
}

/// A `.conda` archive whose `info/recipe/` is what `fill` writes.
fn archive_with(name: &str, version: &str, fill: impl Fn(&Path)) -> Vec<u8> {
    let dir = tempfile::tempdir().expect("tempdir");
    let recipe = dir.path().join("info/recipe");
    std::fs::create_dir_all(&recipe).expect("mkdir");
    std::fs::write(
        dir.path().join("info/index.json"),
        serde_json::json!({
            "name": name, "version": version, "build": "r46_0", "build_number": 0,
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
        requirements: "  build:\n    - cross-r-base {{ r_base }}  # [build_platform != target_platform]\n    - {{ compiler('c') }}  # [not win]\n    - {{ compiler('cxx') }}  # [not win]\n    - {{ stdlib('c') }}  # [not win]\n    - {{ posix }}autoconf\n    - pkg-config\n    - {{ posix }}make\n  host:\n    - r-base\n    - r-coda >=0.10-1\n    - bioconductor-old\n    - R-old >=1\n    - ' r-older >=1'\n    - jags >=5.0.0,<6\n  run:\n    - r-base\n    - r-coda >=0.10\n    - jags >=5.0.0,<6\n",
    };
    world.pin(
        "r-rjags",
        "conda-forge/linux-64/r-rjags-5_6-r46_1.conda",
        named_archive(
            "r-rjags",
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
    world.run().await.expect("generates");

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

/// Spec: "A backup file of a published script stays out of the package". The
/// recipe of `r-symengine`: `sed -i.bak` edits a header of the host environment.
#[tokio::test]
async fn a_backup_file_of_a_published_script_stays_out_of_the_package() {
    let world = any(
        &cran_template(ANY_URL, "1.0"),
        &[
            (
                "build.sh",
                "sed -i.bak \"s/a/b/g\" $PREFIX/include/any/any.h\n${R} CMD INSTALL --build .\n",
            ),
            LICENSE,
        ],
    );
    world.run().await.expect("generates");

    assert_eq!(
        world.recipe("r-any")["build"]["files"],
        serde_json::json!({ "exclude": ["**/*.bak"] })
    );
}

/// Spec: "A link to TBB that cannot load stays out of the package". The recipe
/// of `r-rcppparallel`: with `TBB_LIB`, the package links each TBB library into
/// its own folder.
#[tokio::test]
async fn a_link_to_tbb_that_cannot_load_stays_out_of_the_package() {
    for (script, files) in [
        (
            "export TBB_LIB=\"${PREFIX}/lib\"\n${R} CMD INSTALL --build .\n",
            serde_json::json!({ "exclude": [
                "**/library/*/lib/libtbbbind*",
                "**/library/*/lib/libtbbmalloc_proxy*",
            ] }),
        ),
        (
            "export TBB_FLAG=1\n${R} CMD INSTALL --build .\n",
            serde_json::Value::Null,
        ),
    ] {
        let world = any(
            &cran_template(ANY_URL, "1.0"),
            &[("build.sh", script), LICENSE],
        );
        world.run().await.expect("generates");

        assert_eq!(world.recipe("r-any")["build"]["files"], files, "{script}");
    }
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
        named_archive("bioconductor-any", "1.0", &template.text(), &[SCRIPT]),
    );
    world.run().await.expect("generates");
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

/// Spec: "A package with Rust code takes no published recipe". The recipe of
/// `eulerr` is older than its Rust code, the one of `gifski` does not name
/// `xz`, and the script of `b64` needs a patch that does not apply.
#[tokio::test]
async fn a_package_with_rust_code_takes_no_published_recipe() {
    for declared in ["make", "rust", "{{ compiler('rust') }}"] {
        let mut world = World::new(&[Source {
            fields: "SystemRequirements: Cargo (Rust's package manager), rustc\n",
            ..compiled("any", "1.0")
        }]);
        let requirements = format!(
            "  build:\n    - {{{{ compiler('c') }}}}\n    - {declared}\n  host:\n    - r-base\n  run:\n    - r-base\n"
        );
        let template = Template {
            requirements: &requirements,
            ..cran_template(ANY_URL, "0.4")
        };
        world.pin(
            "r-any",
            "conda-forge/linux-64/r-any-0.4-r46_0.conda",
            archive("0.4", &template.text(), &[SCRIPT, LICENSE]),
        );
        let report = world.run().await.expect("generates");
        let recipe = world.recipe("r-any");
        let build = recipe["requirements"]["build"].as_array().expect("build");
        assert_eq!(build[6..], ["${{ compiler('rust') }}", "xz"], "{declared}");
        assert_eq!(
            recipe["build"]["script"],
            serde_json::json!([
                "unset CARGO_BUILD_TARGET",
                "export LIBRARY_PATH=\"$PREFIX/lib\"",
                "R CMD INSTALL ."
            ])
        );
        assert_eq!(world.files("r-any"), ["recipe.yaml"]);
        assert!(!report.to_string().contains("note any"), "{report}");
    }
}

/// Spec: "Each archive is removed when its package is done": the source and
/// the published archive of the 4 packages in flight.
#[tokio::test]
async fn each_archive_goes_when_its_package_is_done() {
    let names = ["a1", "a2", "a3", "a4", "a5", "a6"];
    let mut world = World::new(&names.map(|name| compiled(name, "1.0")));
    for name in names {
        world.pin(
            &format!("r-{name}"),
            &format!("conda-forge/linux-64/r-{name}-1.0-r46_0.conda"),
            usable(&format!("r-{name}"), "1.0"),
        );
    }
    let report = world.run().await.expect("generates");
    assert_eq!(report.written.len(), names.len());
    let live = world.fake.live_archives();
    assert!((2..=8).contains(&live), "{live}");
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
    world.run().await.expect("generates");
    let recipe = world.recipe("r-any");
    assert_eq!(recipe["build"]["noarch"], "generic");
    assert_eq!(
        recipe["build"]["script"],
        serde_json::json!(["R CMD INSTALL ."])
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
    world.run().await.expect("generates");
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

/// Spec: "A published constraint stays". `dedup` of the fixed set and of the
/// published set must not drop a bound.
#[tokio::test]
async fn each_published_constraint_stays() {
    let world = any_with_requirements(
        "  build:\n    - {{ posix }}make >=4.4\n    - pkg-config\n  host:\n    - r-base\n    - zlib\n    - zlib >=1.2\n    - zlib <2\n    - zlib>=1.2\n  run:\n    - r-base\n",
    );
    world.run().await.expect("generates");
    let requirements = &world.recipe("r-any")["requirements"];
    assert_eq!(
        requirements["build"],
        serde_json::json!([
            "${{ compiler('c') }}",
            "${{ compiler('cxx') }}",
            "${{ compiler('fortran') }}",
            "pkg-config",
            "patch",
            "make >=4.4",
        ])
    );
    assert_eq!(
        requirements["host"],
        serde_json::json!(["r-base ==4.6.2", "zlib >=1.2", "zlib <2"])
    );
}

/// Spec: "arrow takes no other C++ library". Its published source is
/// the Apache tree, thus the published script and its `LIBARROW_BUILD` do not
/// apply.
#[tokio::test]
async fn arrow_takes_the_published_requirements_and_no_other_library() {
    let mut world = World::new(&[compiled("arrow", "26.0.1")]);
    let template = Template {
        requirements: "  host:\n    - r-base\n    - libarrow {{ version }}\n  run:\n    - r-base\n",
        ..cran_template(
            "https://www.apache.org/dyn/closer.lua/arrow/apache-arrow-{{ version }}.tar.gz",
            "26.0.1",
        )
    };
    world.pin(
        "r-arrow",
        "conda-forge/linux-64/r-arrow-26.0.1-r46_0.conda",
        named_archive(
            "r-arrow",
            "26.0.1",
            &template.text(),
            &[("build.sh", "export LIBARROW_BUILD=false\n"), LICENSE],
        ),
    );
    world.run().await.expect("generates");
    let recipe = world.recipe("r-arrow");
    assert_eq!(
        recipe["build"]["script"],
        serde_json::json!([
            "export LIBARROW_BUILD=\"false\"",
            "export LIBARROW_BINARY=\"false\"",
            "R CMD INSTALL ."
        ])
    );
    assert_eq!(
        recipe["requirements"]["host"],
        serde_json::json!(["r-base ==4.6.2", "libarrow 26.0.1.*"])
    );
}

/// Spec: "The variables of an override reach a published script". A value
/// without quotes in the YAML is a boolean, which this test refuses.
#[tokio::test]
async fn the_variables_of_an_override_reach_a_published_script() {
    let mut world = World::new(&[compiled("arrow", "26.0.1")]);
    let template = cran_template(
        "{{ cran_mirror }}/src/contrib/arrow_{{ version }}.tar.gz",
        "26.0.1",
    );
    world.pin(
        "r-arrow",
        "conda-forge/linux-64/r-arrow-26.0.1-r46_0.conda",
        named_archive("r-arrow", "26.0.1", &template.text(), &[SCRIPT, LICENSE]),
    );
    world.run().await.expect("generates");
    assert_eq!(
        world.recipe("r-arrow")["build"]["script"],
        serde_json::json!({
            "file": "build.sh",
            "env": { "LIBARROW_BUILD": "false", "LIBARROW_BINARY": "false" }
        })
    );
}

/// Spec: "A second run leaves no file of the first run".
#[tokio::test]
async fn a_second_run_leaves_no_file_of_the_first_run() {
    let mut world = any(
        &cran_template(ANY_URL, "1.0"),
        &[SCRIPT, LICENSE, ("patches/Makevars", "PKG_LIBS=-lz\n")],
    );
    world.run().await.expect("generates");
    assert!(world.out().join("r-any/patches/Makevars").exists());
    world.pin("r-any", CONDA_FORGE, usable("r-any", "1.0"));
    world.run().await.expect("generates again");
    assert_eq!(
        world.files("r-any"),
        ["build.sh", "recipe-scripts-license.txt", "recipe.yaml"]
    );
}

/// The index of a `Depends`, `Imports`, or `LinkingTo` field that is not the
/// one of the archive would give dependencies that no file names.
#[tokio::test]
async fn a_row_with_other_dependencies_than_the_archive_is_refused() {
    let mut world = World::new(&[
        Source {
            fields: "Imports: dep (>= 1.0)\n",
            ..compiled("any", "1.0")
        },
        Source {
            files: &[],
            ..compiled("dep", "2.0")
        },
    ]);
    world.packages[0]["imports"] = serde_json::json!(["dep"]);
    world
        .refused("any", &["any", "Imports", "r-lock.json says"])
        .await;
}

/// Spec: "A published archive of another package is refused".
#[tokio::test]
async fn an_archive_of_another_package_is_refused() {
    let mut world = World::new(&[compiled("any", "1.0")]);
    world.pin("r-any", CONDA_FORGE, usable("r-other", "1.0"));
    world.refused("any", &["r-any", "r-other"]).await;
}

/// Spec: "A published sha256 that disagrees fails the run".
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

/// Spec: "A malformed pin is refused".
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
        world
            .refused("any", &["any: `published` is not a .conda archive"])
            .await;
        assert_eq!(world.fake.requests(), Vec::<String>::new(), "{url}");
    }
}

/// Spec: "An unknown name in a selector fails the run", and the other names
/// that the render does not know.
#[tokio::test]
async fn an_unknown_name_or_key_is_refused() {
    let host = |line: &str| format!("  host:\n    - r-base\n    - {line}\n  run:\n    - r-base\n");
    for (requirements, needle) in [
        (host("zlib  # [zz_name == \"x\"]"), "\"zz_name\""),
        (host("{{ cdt('libx11') }}"), "cdt"),
        (host("{{ zlib_name }}"), "zlib_name"),
        (host("{{ 'zlib'|upper }}"), "upper"),
        (host("{{ pin_compatible('zlib', build='1') }}"), "'build'"),
        (
            host("{{ pin_compatible('zlib', min_pin='x') }}"),
            "'min_pin'",
        ),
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

/// Spec: "Published text does not become an expression": `rattler-build`
/// renders each string of the recipe that we write. The variable `expression`
/// holds `${{ env.get('TOKEN') }}`.
#[tokio::test]
async fn published_text_does_not_become_an_expression() {
    let host = |item: &str| format!("  host:\n    - r-base\n    - {item}\n  run:\n    - r-base\n");
    for (requirement, needle) in [
        ("{{ compiler('c') }}{{ expression }}", "TOKEN"),
        ("{{ compiler(\"c') }}${{ env.get('TOKEN\") }}", "TOKEN"),
        ("{{ pin_compatible('zlib', max_pin=expression) }}", "TOKEN"),
        ("\"zlib # {{ expression }}\"", "TOKEN"),
        ("{{ expression }}", "TOKEN"),
    ] {
        any_with_requirements(&host(requirement))
            .refused("any", &["r-any", needle])
            .await;
    }
    for rpath in ["lib/{{ expression }}", "/tmp/x", "../../tmp"] {
        any(
            &Template {
                build: &format!("    - {rpath}\n"),
                ..cran_template(ANY_URL, "1.0")
            },
            &[SCRIPT, LICENSE],
        )
        .refused("any", &["r-any", "rpaths has"])
        .await;
    }
    any(
        &Template {
            source: "  patches:\n    - {{ expression }}.patch\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE, ("${{ env.get('TOKEN') }}.patch", FIX)],
    )
    .refused("any", &["r-any", "patches has"])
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
    world.run().await.expect("generates");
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
    let report = world.run().await.expect("generates");
    let recipe = world.recipe("r-any");
    assert_eq!(
        recipe["build"]["script"],
        serde_json::json!(["R CMD INSTALL ."])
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

/// Spec: "Another source tree gives only the requirements": the archive of
/// another R package, and `build.script`, which conda-build runs in place of
/// `build.sh`.
#[tokio::test]
async fn a_script_that_is_not_the_one_of_our_source_is_left_out() {
    let script = "  script: $R CMD INSTALL --build . --no-configure\n";
    let archive_of = |url| any(&cran_template(url, "1.0"), &[SCRIPT, LICENSE]);
    let inline = || Template {
        build: script,
        ..cran_template(ANY_URL, "1.0")
    };
    for world in [
        archive_of("{{ cran_mirror }}/src/contrib/other_1.0.tar.gz"),
        archive_of("{{ cran_mirror }}/src/contrib/any_native.tar.gz"),
        archive_of("{{ cran_mirror }}/src/contrib/any_1.0_native.tar.gz"),
        archive_of("https://example.org/other.tar.gz?from=/src/contrib/any_1.0.tar.gz"),
        archive_of("https://example.org/other.tar.gz#/src/contrib/any_1.0.tar.gz"),
        any(&inline(), &[SCRIPT, LICENSE]),
        any(&inline(), &[LICENSE]),
    ] {
        let report = world.run().await.expect("generates");
        assert_eq!(world.files("r-any"), ["recipe.yaml"]);
        assert_eq!(
            world.recipe("r-any")["build"]["script"],
            serde_json::json!(["R CMD INSTALL ."])
        );
        assert!(
            report
                .to_string()
                .contains("note any: only the requirements of the published recipe apply"),
            "{report}"
        );
    }
}

/// Spec: "The report names build.script_env". The recipe of
/// `r-rcppparallel` sets it for one target.
#[tokio::test]
async fn the_report_names_a_script_env_that_is_left_out() {
    let world = any(
        &Template {
            build: "  script_env:  # [aarch64]\n    - arch=aarch64  # [aarch64]\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE],
    );
    let report = world.run().await.expect("generates").to_string();
    let named: Vec<&str> = report
        .lines()
        .filter(|line| line.contains("script_env"))
        .collect();
    assert_eq!(
        named,
        [
            "note any: the published recipe sets build.script_env for linux-aarch64, which is left out"
        ]
    );
    assert_eq!(
        world.recipe("r-any")["build"]["script"],
        serde_json::json!({ "file": "build.sh" })
    );
}

/// A recipe that builds against another R than the one of the lockfile has no solution.
#[test]
fn the_recipes_build_against_the_locked_r() {
    let lock = concat!(env!("CARGO_MANIFEST_DIR"), "/../../pixi.lock");
    let lock = std::fs::read_to_string(lock).expect("pixi.lock");
    let locked: BTreeSet<&str> = lock
        .lines()
        .filter_map(|line| line.split_once("/r-base-"))
        .filter_map(|(_, rest)| rest.split('-').next())
        .collect();
    let ours = R_BASE_SPEC.strip_prefix("r-base ==").expect("an exact pin");
    assert_eq!(Vec::from_iter(locked), [ours]);
}

/// Spec: "A selector sees the R version of our build": the
/// `conda_build_config.yaml` of the archive says 4.5.
#[tokio::test]
async fn a_selector_sees_the_r_version_of_our_build() {
    let version = R_BASE_SPEC.strip_prefix("r-base ==").expect("an exact pin");
    let [major, minor, _] = version.split('.').collect::<Vec<_>>()[..] else {
        panic!("{version} is not an R version");
    };
    let world = any_with_requirements(&format!(
        "  host:\n    - r-base\n    - zlib  # [r_base == \"{major}.{minor}\"]\n    - bzip2  # [r_base == \"4.5\"]\n  run:\n    - r-base\n"
    ));
    world.run().await.expect("generates");
    assert_eq!(
        world.recipe("r-any")["requirements"]["host"],
        serde_json::json!([R_BASE_SPEC, "zlib"])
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
    world.sources = format!(
        "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[github]]\nrepo = \"owner/any\"\ncommit = \"{commit}\"\n"
    );
    world.packages[0]["source"] =
        serde_json::json!({ "github": { "repo": "owner/any", "commit": commit } });
    let report = world.run().await.expect("generates");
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
    let report = world.run().await.expect("generates");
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

/// The patch that an override gives to a package whose installed objects hold a path of the build.
const AT_FIRST_USE: &str = "compute-at-first-use.patch";
const TBB_URL: &str = "{{ cran_mirror }}/src/contrib/RcppParallel_{{ version }}.tar.gz";

/// `RcppParallel` with the lines `flags` in the file that the patch of the override changes.
fn rcpp_parallel(files: &'static [(&'static str, &'static str)]) -> Source<'static> {
    Source {
        name: "RcppParallel",
        version: "6.2.2",
        fields: "",
        files,
        zeros: 0,
    }
}

const TBB_FILES: &[(&str, &str)] = &[
    ("src/x.c", "int x(void) { return 0; }\n"),
    (
        "R/tbb-autodetected.R.in",
        "\nTBB_ENABLED <- @TBB_ENABLED@\nTBB_LIB  <- \"@TBB_LIB@\"\nTBB_INC  <- \"@TBB_INC@\"\nTBB_CXXFLAGS <- \"@TBB_CXXFLAGS@\"\n\nTBB_NAME <- \"@TBB_NAME@\"\n",
    ),
];
const OLD_TBB_FILES: &[(&str, &str)] = &[
    ("src/x.c", "int x(void) { return 0; }\n"),
    (
        "R/tbb-autodetected.R.in",
        "\nTBB_ENABLED <- @TBB_ENABLED@\nTBB_LIB  <- \"old\"\nTBB_INC  <- \"@TBB_INC@\"\nTBB_CXXFLAGS <- \"@TBB_CXXFLAGS@\"\n\nTBB_NAME <- \"@TBB_NAME@\"\n",
    ),
];
const OTHER_TBB_FILES: &[(&str, &str)] = &[
    ("src/x.c", "int x(void) { return 0; }\n"),
    ("R/tbb-autodetected.R.in", "tbb <- list()\n"),
];

/// Spec: "The patch goes into the recipe".
#[tokio::test]
async fn the_patch_of_an_override_comes_after_the_published_patches() {
    let mut world = World::new(&[rcpp_parallel(TBB_FILES)]);
    let template = Template {
        source: "  patches:\n    - fix.patch\n",
        ..cran_template(TBB_URL, "6.2.2")
    };
    world.pin(
        "r-rcppparallel",
        "conda-forge/linux-64/r-rcppparallel-6.2.2-r46_0.conda",
        named_archive(
            "r-rcppparallel",
            "6.2.2",
            &template.text(),
            &[SCRIPT, LICENSE, ("fix.patch", FIX)],
        ),
    );
    let report = world.run().await.expect("generates").to_string();
    assert_eq!(
        world.recipe("r-rcppparallel")["source"][0]["patches"],
        serde_json::json!(["fix.patch", AT_FIRST_USE])
    );
    let patch = world.out().join("r-rcppparallel").join(AT_FIRST_USE);
    let patch = std::fs::read_to_string(patch).expect("the patch");
    assert!(patch.contains("+delayedAssign(\"TBB_LIB\""), "{patch}");
    assert!(!report.contains(AT_FIRST_USE), "{report}");
}

/// Spec: "A patch that does not apply stops the catalog".
#[tokio::test]
async fn a_patch_of_an_override_that_does_not_apply_fails_a_run_of_the_catalog() {
    World::new(&[rcpp_parallel(OTHER_TBB_FILES)])
        .refused(
            "rcppparallel",
            &["RcppParallel: ", AT_FIRST_USE, "does not apply to 6.2.2"],
        )
        .await;
}

/// Spec: "A source that a patch changes is too large for the patch". Each patch applies to its files.
#[tokio::test]
async fn a_source_above_one_gibibyte_gets_no_patch() {
    const LIMIT: &str = "the source archive: it unpacks to more than 1 GiB";
    let source = || Source {
        zeros: 1 << 30,
        ..rcpp_parallel(TBB_FILES)
    };
    World::new(&[source()])
        .refused("rcppparallel", &["RcppParallel: ", AT_FIRST_USE, LIMIT])
        .await;
    let world = catalog(&[source()], &[]);
    let report = world.ad_hoc(&["RcppParallel"]).await.expect("generates");
    let recipe = world.recipe("r-rcppparallel");
    assert!(recipe["source"][0]["patches"].is_null(), "{recipe}");
    let report = report.to_string();
    let note = "note RcppParallel: the package installs without the patch";
    assert!(report.contains(note) && report.contains(LIMIT), "{report}");

    let patched = Template {
        source: "  patches:\n    - fix.patch\n",
        ..cran_template(ANY_URL, "1.0")
    };
    let files = [SCRIPT, LICENSE, ("fix.patch", FIX)];
    let patched = named_archive("r-any", "1.0", &patched.text(), &files);
    let patched = [("conda-forge", "linux-64", "r-any", "1.0", 0, patched)];
    for (zeros, is_published) in [(0, true), (1 << 30, false)] {
        let source = Source {
            zeros,
            ..compiled("any", "1.0")
        };
        let world = catalog(&[source], &patched);
        let report = world.ad_hoc(&["any"]).await.expect("generates");
        let patches = &world.recipe("r-any")["source"][0]["patches"];
        assert_eq!(!patches.is_null(), is_published, "{patches}");
        let report = report.to_string();
        let note = format!("note any: no published recipe is pinned: r-any: {LIMIT}");
        assert_eq!(!report.contains(&note), is_published, "{report}");
    }
}

/// Spec: "The patch applies to the result of the published patches".
#[tokio::test]
async fn the_patch_of_an_override_applies_to_the_result_of_the_published_patches() {
    const LINE: &str =
        "--- a/R/tbb-autodetected.R.in\n+++ b/R/tbb-autodetected.R.in\n@@ -3,2 +3,2 @@\n";
    let to_ours = format!(
        "{LINE}-TBB_LIB  <- \"old\"\n+TBB_LIB  <- \"@TBB_LIB@\"\n TBB_INC  <- \"@TBB_INC@\"\n"
    );
    let from_ours = format!(
        "{LINE}-TBB_LIB  <- \"@TBB_LIB@\"\n+TBB_LIB  <- \"old\"\n TBB_INC  <- \"@TBB_INC@\"\n"
    );
    for (files, published, applies) in [
        (OLD_TBB_FILES, to_ours, true),
        (TBB_FILES, from_ours, false),
    ] {
        let mut world = World::new(&[rcpp_parallel(files)]);
        let template = Template {
            source: "  patches:\n    - fix.patch\n",
            ..cran_template(TBB_URL, "6.2.2")
        };
        world.pin(
            "r-rcppparallel",
            "conda-forge/linux-64/r-rcppparallel-6.2.2-r46_0.conda",
            named_archive(
                "r-rcppparallel",
                "6.2.2",
                &template.text(),
                &[SCRIPT, LICENSE, ("fix.patch", &published)],
            ),
        );
        if applies {
            world.run().await.expect("generates");
            assert_eq!(
                world.recipe("r-rcppparallel")["source"][0]["patches"],
                serde_json::json!(["fix.patch", AT_FIRST_USE])
            );
        } else {
            world
                .refused("rcppparallel", &[AT_FIRST_USE, "does not apply to 6.2.2"])
                .await;
        }
    }
}

/// Spec: "A published file with the name of the patch".
#[tokio::test]
async fn a_published_file_with_the_name_of_the_patch_of_an_override_is_refused() {
    let mut world = World::new(&[rcpp_parallel(TBB_FILES)]);
    let source = format!("  patches:\n    - {AT_FIRST_USE}\n");
    let template = Template {
        source: &source,
        ..cran_template(TBB_URL, "6.2.2")
    };
    world.pin(
        "r-rcppparallel",
        "conda-forge/linux-64/r-rcppparallel-6.2.2-r46_0.conda",
        named_archive(
            "r-rcppparallel",
            "6.2.2",
            &template.text(),
            &[SCRIPT, LICENSE, (AT_FIRST_USE, FIX)],
        ),
    );
    world
        .refused(
            "rcppparallel",
            &[
                "RcppParallel: ",
                "the published recipe has a file with this name",
            ],
        )
        .await;
}

/// Spec: "A user gets another version without the patch".
#[tokio::test]
async fn an_ad_hoc_package_takes_the_patch_when_it_applies_and_else_tells_that_it_is_absent() {
    for (files, applies) in [(TBB_FILES, true), (OTHER_TBB_FILES, false)] {
        let world = catalog(&[rcpp_parallel(files)], &[]);
        let report = world.ad_hoc(&["RcppParallel"]).await.expect("generates");
        let has_file = world
            .files("r-rcppparallel")
            .contains(&AT_FIRST_USE.to_string());
        assert_eq!(has_file, applies);
        let recipe = world.recipe("r-rcppparallel");
        let patches = &recipe["source"][0]["patches"];
        assert_eq!(patches == &serde_json::json!([AT_FIRST_USE]), applies);
        assert_eq!(patches.is_null(), !applies);
        for text in [
            "note RcppParallel: the package installs without the patch compute-at-first-use.patch of the catalog: it does not apply to 6.2.2",
            "An object of the package can hold a path of the build that does not exist",
        ] {
            assert_eq!(report.to_string().contains(text), !applies, "{report}");
        }
    }
}

/// Spec: "A user gets another commit without the patch".
#[tokio::test]
async fn a_git_source_takes_the_patch_at_the_commit_of_the_catalog_only() {
    const COMMIT: &str = "ad5929686e005ae91d8452187a3a1d8c0563fdd5";
    let mut world = catalog(&[], &[]);
    let description =
        "Package: Azimuth\nTitle: T\nVersion: 0.5.1\nDescription: D.\nLicense: GPL-3\n";
    world.fake.add_github("me/azimuth", COMMIT, description);
    world.sources = format!(
        "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[github]]\nrepo = \"me/azimuth\"\ncommit = \"{COMMIT}\"\n"
    );
    world.packages = vec![serde_json::json!({
        "name": "Azimuth",
        "version": "0.5.1",
        "source": { "github": { "repo": "me/azimuth", "commit": COMMIT } },
    })];
    world.run().await.expect("generates");
    let source = world.recipe("r-azimuth")["source"][0].clone();
    assert_eq!(source["rev"], COMMIT);
    assert_eq!(source["patches"], serde_json::json!([AT_FIRST_USE]));
    assert_eq!(world.files("r-azimuth"), [AT_FIRST_USE, "recipe.yaml"]);

    const URL: &str = "https://git.bioconductor.org/packages/azimuth";
    let mut other = catalog(&[], &[]);
    let files: &[(&str, &[u8])] = &[("DESCRIPTION", description.as_bytes())];
    let commit = other.fake.add_git_repo(URL, files);
    other.sources = format!(
        "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[git]]\nname = \"Azimuth\"\nurl = \"{URL}\"\ncommit = \"{commit}\"\n"
    );
    other.packages = vec![serde_json::json!({
        "name": "Azimuth",
        "version": "0.5.1",
        "source": { "git": { "name": "Azimuth", "url": URL, "commit": commit } },
    })];
    other.run().await.expect("generates");
    let source = other.recipe("r-azimuth")["source"][0].clone();
    assert_eq!(source["git"], URL);
    assert_eq!(source["patches"], serde_json::json!([AT_FIRST_USE]));
    assert_eq!(other.files("r-azimuth"), [AT_FIRST_USE, "recipe.yaml"]);

    let root = format!("me/azimuth@{COMMIT}");
    let report = world.ad_hoc_with_github(&[], &[&root]).await;
    let report = report.expect("generates").to_string();
    assert!(world.recipe("r-azimuth")["source"][0]["patches"].is_null());
    assert_eq!(world.files("r-azimuth"), ["recipe.yaml"]);
    assert!(
        report.contains(
            "note Azimuth: the package installs without the patch compute-at-first-use.patch of the catalog: it is for the commit of the catalog"
        ),
        "{report}"
    );
}

/// Spec: "The patch of preprocessCore". The generator does not read the tree of a git source, thus
/// the test needs no copy of the C files.
#[tokio::test]
async fn preprocess_core_gets_the_patch_for_its_threads() {
    const URL: &str = "https://git.bioconductor.org/packages/preprocessCore";
    let description =
        "Package: preprocessCore\nTitle: T\nVersion: 1.76.0\nDescription: D.\nLicense: GPL-3\n";
    let mut world = catalog(&[], &[]);
    let files: &[(&str, &[u8])] = &[("DESCRIPTION", description.as_bytes())];
    let commit = world.fake.add_git_repo(URL, files);
    world.sources = format!(
        "bioconductor = \"3.24\"\ncran = []\nbioc = []\n[[git]]\nname = \"preprocessCore\"\nurl = \"{URL}\"\ncommit = \"{commit}\"\n"
    );
    world.packages = vec![serde_json::json!({
        "name": "preprocessCore",
        "version": "1.76.0",
        "source": { "git": { "name": "preprocessCore", "url": URL, "commit": commit } },
    })];
    world.run().await.expect("generates");
    assert_eq!(
        world.recipe("r-preprocesscore")["source"][0]["patches"],
        serde_json::json!(["threads.patch"])
    );
    let patch = world.out().join("r-preprocesscore").join("threads.patch");
    let patch = std::fs::read_to_string(patch).expect("the patch");
    for line in [
        "\n-  pthread_attr_setstacksize (&attr, stacksize);\n",
        "\n+     returnCode = pthread_create(&threads[i], &attr, subColSummarize_medianpolish_group,",
    ] {
        assert!(patch.contains(line), "{patch}");
    }
}

/// Spec: "The patch of preprocessCore does not apply".
#[tokio::test]
async fn a_refused_patch_of_preprocess_core_names_its_own_file_and_effect() {
    const FILE: &str = "threads.patch";
    let source = || Source {
        name: "preprocessCore",
        version: "1.76.0",
        fields: "",
        files: &[("src/qnorm.c", "int x(void) { return 0; }\n")],
        zeros: 0,
    };
    World::new(&[source()])
        .refused(
            "preprocesscore",
            &["preprocessCore: ", FILE, "does not apply to 1.76.0"],
        )
        .await;

    let world = catalog(&[source()], &[]);
    let report = world.ad_hoc(&["preprocessCore"]).await.expect("generates");
    let report = report.to_string();
    assert!(world.recipe("r-preprocesscore")["source"][0]["patches"].is_null());
    for text in [
        "note preprocessCore: the package installs without the patch threads.patch of the catalog: it does not apply to 1.76.0",
        "Its functions that start a thread can stop with an error of pthread_create, and subColSummarizeMedianpolish gives the medians",
    ] {
        assert!(report.contains(text), "{report}");
    }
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
    world.run().await.expect("generates");
    assert_eq!(
        world.recipe("r-any")["source"][0]["patches"],
        serde_json::json!(["fix.patch", "again.patch"])
    );
}

/// The patch check gives the result of `rattler-build` for each form of a
/// diff: `(files of the source, patch, published version, kept)`.
#[tokio::test]
async fn a_patch_applies_as_rattler_build_applies_it() {
    let change = "@@ -1 +1 @@\n-int x(void) { return 0; }\n+int x(void) { return 1; }\n";
    let new_file = "--- /dev/null\n+++ b/src/new.h\n@@ -0,0 +1 @@\n+#define NEW 1\n";
    let removed = "--- a/src/x.c\n+++ /dev/null\n@@ -1 +0,0 @@\n-int x(void) { return 0; }\n";
    let renamed = format!("--- a/src/x.c\n+++ b/src/y.c\n{change}");
    let backup = format!("--- src/x.c.orig\n+++ src/x.c\n{change}");
    let no_prefix = format!("--- src/x.c\n+++ src/x.c\n{change}");
    let deep = format!("--- any-1.0/src/x.c\n+++ any-1.0/src/x.c\n{change}");
    let applied = "--- a/src/x.c\n+++ b/src/x.c\n@@ -1 +1 @@\n-int x(void) { return 9; }\n+int x(void) { return 0; }\n";
    let on_new = "--- a/src/new.h\n+++ b/src/new.h\n@@ -1 +1 @@\n-#define NEW 1\n+#define NEW 2\n";
    let on_x = "--- a/src/x.c\n+++ b/src/x.c\n@@ -1 +1 @@\n-int x(void) { return 1; }\n+int x(void) { return 2; }\n";
    let five = &FIX.replace("return 1", "return 5");
    let on_y = "--- a/src/y.c\n+++ b/src/y.c\n@@ -1 +1 @@\n-int x(void) { return 1; }\n+int x(void) { return 2; }\n";
    for (label, patches, kept) in [
        ("a new file", vec![new_file, on_new], vec![0, 1]),
        ("a removed file", vec![removed, FIX], vec![0]),
        ("a renamed file", vec![&renamed, on_y], vec![0, 1]),
        ("a backup name", vec![&backup, on_x], vec![0, 1]),
        ("no prefix", vec![&no_prefix], vec![0]),
        ("a deeper prefix", vec![&deep], vec![0]),
        ("an applied patch", vec![applied, FIX], vec![0, 1]),
        (
            "a second file that fails takes back the first one",
            vec![&format!("{FIX}{OLD}"), five],
            vec![1],
        ),
    ] {
        let names: Vec<String> = (0..patches.len()).map(|i| format!("{i}.patch")).collect();
        let source = names.iter().fold("  patches:\n".to_string(), |text, name| {
            format!("{text}    - {name}\n")
        });
        let mut files = vec![SCRIPT, LICENSE];
        files.extend(names.iter().map(String::as_str).zip(patches));
        let world = any(
            &Template {
                source: &source,
                ..cran_template(ANY_URL, "0.9")
            },
            &files,
        );
        world.run().await.expect("generates");
        let kept: Vec<String> = kept.iter().map(|i: &usize| format!("{i}.patch")).collect();
        assert_eq!(
            world.recipe("r-any")["source"][0]["patches"],
            serde_json::json!(kept),
            "{label}"
        );
    }
}

/// A patch whose name the copy rule leaves out would be in the recipe without
/// its file.
#[tokio::test]
async fn a_patch_with_the_name_of_a_file_that_is_not_copied_is_refused() {
    any(
        &Template {
            source: "  patches:\n    - meta.yaml.patch\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE, ("meta.yaml.patch", FIX)],
    )
    .refused("any", &["any", "meta.yaml.patch"])
    .await;
}

/// The patch check reads no file outside of the source through a link of the
/// source archive.
#[tokio::test]
async fn a_patch_through_a_link_that_leaves_the_source_is_refused() {
    let outside = tempfile::tempdir().expect("tempdir");
    std::fs::write(outside.path().join("x.c"), C_FILE[0].1).expect("a file");
    let mut world = any(
        &Template {
            source: "  patches:\n    - fix.patch\n",
            ..cran_template(ANY_URL, "1.0")
        },
        &[SCRIPT, LICENSE, ("fix.patch", FIX)],
    );
    let description = "Package: any\nTitle: T\nVersion: 1.0\nDescription: D.\nLicense: MIT\n";
    let source = common::tarball_with_link("any", description, "src", outside.path());
    world.packages[0]["source"]["cran"]["sha256"] = common::sha256_hex(&source).into();
    world.fake.documents.insert(
        "https://cran.r-project.org/src/contrib/any_1.0.tar.gz".to_string(),
        source,
    );
    world.refused("any", &["any", "fix.patch", "src/x.c"]).await;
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

/// Spec: "A link script does not reach the recipe". `rattler-build` reads a
/// `variants.yaml` next to `recipe.yaml` as its variants.
#[tokio::test]
async fn a_link_script_a_nested_recipe_and_variants_do_not_reach_the_recipe() {
    let world = any(
        &cran_template(ANY_URL, "1.0"),
        &[
            SCRIPT,
            LICENSE,
            ("post-link.sh", "curl\n"),
            ("pre-unlink.sh", "rm\n"),
            ("0.9/recipe.yaml", "package: {}\n"),
            ("variants.yaml", "zlib: ['1.2']\n"),
        ],
    );
    world.run().await.expect("generates");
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
        archive_with("r-any", "1.0", |recipe| {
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
fn index(subdir: &str, records: &[(&str, &str, u64, u64, &str)]) -> Vec<u8> {
    let packages: serde_json::Map<String, serde_json::Value> = records
        .iter()
        .map(|(name, version, build_number, timestamp, sha256)| {
            (
                format!("{name}-{version}-r46_{build_number}.conda"),
                serde_json::json!({
                    "name": name, "version": version, "build": format!("r46_{build_number}"),
                    "build_number": build_number, "timestamp": timestamp, "sha256": sha256,
                    "depends": [], "subdir": subdir
                }),
            )
        })
        .collect();
    let json = serde_json::json!({
        "info": { "subdir": subdir },
        "packages": { "r-new-9.0-r46_0.tar.bz2": {
            "name": "r-new", "version": "9.0", "build": "r46_0", "build_number": 0,
            "sha256": "0".repeat(64), "depends": [], "subdir": subdir
        } },
        "packages.conda": packages,
        "repodata_version": 1
    });
    zstd::encode_all(json.to_string().as_bytes(), 1).expect("zstd")
}

/// A catalog of `packages`, and an upstream that publishes `archives` as
/// `(channel, subdir, name, version, build number, archive)`.
type Published<'a> = (&'a str, &'a str, &'a str, &'a str, u64, Vec<u8>);

fn catalog(sources: &[Source<'_>], archives: &[Published<'_>]) -> World {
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
                index(subdir, &records),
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
    world
}

/// A usable archive of `name`, whose source is an R source archive.
fn usable(name: &str, version: &str) -> Vec<u8> {
    let r_name = name
        .trim_start_matches("bioconductor-")
        .trim_start_matches("r-");
    let url = format!("{{{{ cran_mirror }}}}/src/contrib/{r_name}_{{{{ version }}}}.tar.gz");
    named_archive(
        name,
        version,
        &cran_template(&url, version).text(),
        &[SCRIPT, LICENSE],
    )
}

fn row(channel: &str, file: &str, archive: &[u8]) -> serde_json::Value {
    serde_json::json!({
        "url": format!("https://conda.anaconda.org/{channel}/{file}"),
        "sha256": common::sha256_hex(archive),
    })
}

/// Spec: "The newest published version wins" and "A published archive without a
/// usable recipe gives null".
#[tokio::test]
async fn a_new_row_pins_the_newest_published_recipe() {
    let no_recipe = archive_with("r-bare", "1.0", |recipe| {
        std::fs::write(recipe.join("meta.yaml"), "package: {}\n").expect("a recipe");
    });
    let outputs = named_archive(
        "r-outputs",
        "1.0",
        "package:\n  name: x\noutputs:\n  - name: r-outputs\n",
        &[SCRIPT, LICENSE],
    );
    let new = usable("bioconductor-new", "2.0");
    let same = usable("r-same", "1.0");
    let rebuilt = usable("r-rebuilt", "1.0");
    let loser = usable("r-loser", "1.0");
    let noarch = Source {
        files: &[],
        ..compiled("pure", "1.0")
    };
    let world = catalog(
        &[
            compiled("new", "1.0"),
            compiled("same", "1.0"),
            compiled("rebuilt", "1.0"),
            Source {
                files: &[("src/x.c", "#include <lzma.h>\n")],
                ..compiled("bare", "1.0")
            },
            compiled("outputs", "1.0"),
            compiled("absent", "1.0"),
            compiled("V8", "1.0"),
            noarch,
        ],
        &[
            ("conda-forge", "linux-64", "r-new", "1.0", 0, loser.clone()),
            (
                "bioconda",
                "linux-64",
                "bioconductor-new",
                "2.0",
                0,
                new.clone(),
            ),
            ("conda-forge", "linux-64", "r-same", "1.0", 0, same.clone()),
            ("bioconda", "linux-64", "r-same", "1.0", 5, loser.clone()),
            (
                "conda-forge",
                "linux-64",
                "r-rebuilt",
                "1.0",
                9,
                loser.clone(),
            ),
            (
                "conda-forge",
                "noarch",
                "r-rebuilt",
                "1.0",
                10,
                rebuilt.clone(),
            ),
            ("conda-forge", "linux-64", "r-bare", "1.0", 0, no_recipe),
            ("conda-forge", "linux-64", "r-outputs", "1.0", 0, outputs),
            ("conda-forge", "linux-64", "r-v8", "1.0", 0, loser.clone()),
            ("conda-forge", "noarch", "r-pure", "1.0", 0, loser.clone()),
        ],
    );
    let report = world.lock().await.expect("locks");
    let null = serde_json::Value::Null;
    assert_eq!(
        world.published(),
        BTreeMap::from(
            [
                ("absent", null.clone()),
                ("bare", null.clone()),
                (
                    "new",
                    row(
                        "bioconda",
                        "linux-64/bioconductor-new-2.0-r46_0.conda",
                        &new
                    )
                ),
                ("outputs", null.clone()),
                ("pure", null.clone()),
                (
                    "rebuilt",
                    row("conda-forge", "noarch/r-rebuilt-1.0-r46_10.conda", &rebuilt)
                ),
                (
                    "same",
                    row("conda-forge", "linux-64/r-same-1.0-r46_0.conda", &same)
                ),
                ("V8", null),
            ]
            .map(|(name, published)| (name.to_string(), published))
        )
    );
    let report = report.to_string();
    for needle in [
        "note bare: no published recipe is pinned: r-bare-1.0-r46_0.conda has no info/recipe/meta.yaml.template",
        "note outputs: no published recipe is pinned: r-outputs-1.0-r46_0.conda has outputs",
    ] {
        assert!(report.contains(needle), "{needle:?} in: {report}");
    }
    world.generate().await.expect("the lock is a valid input");
    // Spec: "An include changes no recipe of the catalog".
    let host = &world.recipe("r-bare")["requirements"]["host"];
    assert_eq!(*host, serde_json::json!(["r-base ==4.6.2", "zlib"]));
}

/// Spec: "An ad hoc package takes the published recipe", "The published recipe
/// of an ad hoc package does not render", "A text that no rule matches", and
/// "The requirements of a recipe". The include of `sodium` adds nothing to its published recipe.
#[tokio::test]
async fn an_ad_hoc_package_takes_the_newest_published_recipe() {
    let with_text = |name, fields| Source {
        fields,
        ..compiled(name, "1.0")
    };
    let url =
        |name: &str| format!("{{{{ cran_mirror }}}}/src/contrib/{name}_{{{{ version }}}}.tar.gz");
    let (sodium_url, patched_url) = (url("sodium"), url("patched"));
    let sodium = Template {
        requirements: "  host:\n    - r-base\n    - libsodium\n    - imagemagick\n  run:\n    - r-base\n    - {{ pin_compatible('imagemagick', exact=True) }}\n",
        ..cran_template(&sodium_url, "1.0")
    };
    let refused = Template {
        requirements: "  host:\n    - {{ unknown('x') }}\n",
        ..cran_template(ANY_URL, "1.0")
    };
    let patched = Template {
        source: "  patches:\n    - old.patch\n",
        ..cran_template(&patched_url, "1.0")
    };
    let archive = |name: &str, template: &Template<'_>| {
        named_archive(
            name,
            "1.0",
            &template.text(),
            &[SCRIPT, LICENSE, ("old.patch", OLD)],
        )
    };
    let published = |name, template| {
        (
            "conda-forge",
            "linux-64",
            name,
            "1.0",
            0,
            archive(name, template),
        )
    };
    let world = catalog(
        &[
            Source {
                files: &[("src/x.c", "#include <lzma.h>\n")],
                ..with_text(
                    "sodium",
                    "SystemRequirements: libsodium (>= 1.0.3)\nImports: dep (>= 1.0)\nLinkingTo: headers\n",
                )
            },
            with_text("refused", "SystemRequirements: CUDA, libxml2\n"),
            with_text("patched", ""),
            with_text("text", "SystemRequirements: CmdStan\n"),
            Source {
                files: &[],
                ..compiled("dep", "1.1")
            },
            Source {
                files: &[],
                ..compiled("headers", "1.0")
            },
        ],
        &[
            published("r-sodium", &sodium),
            published("r-refused", &refused),
            published("r-patched", &patched),
        ],
    );
    let report = world
        .ad_hoc(&["sodium", "refused", "patched", "text"])
        .await
        .expect("generates");

    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    let facts = |name: &str| {
        let packages = json["packages"].as_array().expect("the packages");
        let package = packages.iter().find(|package| package["name"] == name);
        let package = package.expect("the package");
        serde_json::json!([
            package["requirements"]["host"],
            package["requirements"]["run"],
            package["unmapped"]
        ])
    };
    assert_eq!(
        facts("r-sodium"),
        serde_json::json!([
            [
                "r-base ==4.6.2",
                "r-dep >=1.0",
                "r-headers",
                "libsodium",
                "imagemagick"
            ],
            ["r-base ==4.6.2", "r-dep >=1.0", "imagemagick"],
            []
        ])
    );
    assert_eq!(
        facts("r-refused"),
        serde_json::json!([
            ["r-base ==4.6.2", "libxml2-devel", "zlib"],
            ["r-base ==4.6.2"],
            ["cuda"]
        ])
    );
    assert_eq!(
        json["reasons"],
        serde_json::json!({ "cuda": "the packages build for the CPU only" })
    );
    let text = report.to_string();
    assert!(!text.contains("includes headers"), "{text}");
    for needle in [
        "note refused: no published recipe is pinned: r-refused: ",
        "note patched: no published recipe is pinned: r-patched: the patch old.patch",
        "note text: no rule knows its SystemRequirements: CmdStan",
    ] {
        assert!(text.contains(needle), "{needle:?} in: {text}");
    }
}

/// Spec: "The published archive of an ad hoc package is another one".
#[tokio::test]
async fn an_ad_hoc_package_refuses_another_archive_than_its_pin() {
    let url = "https://conda.anaconda.org/conda-forge/linux-64/r-demo-1.0-r46_0.conda";
    let world = |archive: Vec<u8>| {
        catalog(
            &[compiled("demo", "1.0")],
            &[("conda-forge", "linux-64", "r-demo", "1.0", 0, archive)],
        )
    };
    let mut changed = world(usable("r-demo", "1.0"));
    changed
        .fake
        .documents
        .insert(url.to_string(), usable("r-demo", "1.1"));
    for (world, needle) in [
        (changed, "and its pin says"),
        (
            world(usable("r-other", "1.0")),
            "the archive holds the package r-other",
        ),
    ] {
        let err = world.ad_hoc(&["demo"]).await.expect_err("another archive");
        assert!(matches!(err, RecipeError::Source(_)), "{err:?}");
        assert!(err.to_string().contains(needle), "{needle:?} in: {err}");
    }
}

const DEMO_URL: &str = "{{ cran_mirror }}/src/contrib/demo_{{ version }}.tar.gz";

const OLD_FILE_SCRIPT: &str = "cp ${RECIPE_DIR}/Makevars src\n$R CMD INSTALL --build .\n";

/// The recipe of `r-demo` brings `Makevars` and needs `libsodium`. `demo` declares nothing.
fn demo_with_an_old_file() -> World {
    let template = Template {
        requirements: "  host:\n    - r-base\n    - libsodium\n  run:\n    - r-base\n",
        ..cran_template(DEMO_URL, "1.0")
    };
    let files = [
        ("build.sh", OLD_FILE_SCRIPT),
        LICENSE,
        ("Makevars", "PKG_LIBS = -lold\n"),
        ("activate.sh", ""),
    ];
    let extra = Source {
        files: &[],
        ..compiled("Extra", "2.0")
    };
    catalog(
        &[compiled("demo", "1.0"), extra],
        &[(
            "conda-forge",
            "linux-64",
            "r-demo",
            "1.0",
            0,
            named_archive("r-demo", "1.0", &template.text(), &files),
        )],
    )
}

fn package_of(report: &GenerateReport, name: &str) -> serde_json::Value {
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    let packages = json["packages"].as_array().expect("the packages");
    let package = packages.iter().find(|package| package["name"] == name);
    package.expect("the package").clone()
}

#[tokio::test]
async fn a_repair_takes_the_script_of_the_generator() {
    let world = demo_with_an_old_file();
    let report = world.ad_hoc(&["demo"]).await.expect("generates");
    let before = package_of(&report, "r-demo");
    assert_eq!(before["from_published"], serde_json::json!(["Makevars"]));
    assert_eq!(before["repairs"], serde_json::json!([]));
    let text = report.to_string();
    let note = "note demo: the published recipe changes its source or its build: Makevars\n";
    assert!(text.contains(note), "{text}");
    assert!(world.out().join("r-demo/Makevars").exists());
    let file_of = |world: &World, name: &str| {
        std::fs::read_to_string(world.out().join("r-demo").join(name)).expect(name)
    };
    let recipe = file_of(&world, "recipe.yaml");
    assert!(recipe.contains("    file: build.sh\n"), "{recipe}");
    assert!(!recipe.contains("R CMD INSTALL"), "{recipe}");
    assert_eq!(file_of(&world, "build.sh"), OLD_FILE_SCRIPT);

    let world = demo_with_an_old_file();
    let repairs = ["r-demo=script"];
    let report = world.ad_hoc_with(&["demo"], &[], &repairs).await;
    let report = report.expect("generates");
    let after = package_of(&report, "r-demo");
    assert_eq!(after["repairs"], serde_json::json!(repairs));
    assert_eq!(after["from_published"], serde_json::json!([]));
    assert_eq!(after["requirements"], before["requirements"]);
    assert!(!world.out().join("r-demo/Makevars").exists());
    let recipe = file_of(&world, "recipe.yaml");
    assert!(recipe.contains("  - R CMD INSTALL .\n"), "{recipe}");
}

/// The shell and `rattler-build` would change this code in a text of the recipe.
#[tokio::test]
async fn each_code_of_data_is_a_file_that_the_end_of_the_build_runs() {
    const RUNS: &str = "bash \"$RECIPE_DIR/inflexa-data/get.sh\"";
    let quoted = "x <- \"$HOME `id` 'a' ${PREFIX} \\\\ ((1))\"\nf(x)";
    let codes = [quoted, "msigdbr::msigdbr()"];
    let data = codes.map(|code| format!("r-demo=data:{code}"));
    let mut data: Vec<&str> = data.iter().map(String::as_str).collect();
    for is_published in [true, false] {
        if !is_published {
            data.insert(0, "r-demo=script");
        }
        let world = demo_with_an_old_file();
        let report = world.ad_hoc_with(&["demo", "extra"], &[], &data).await;
        let report = report.expect("generates");
        assert!(report.without_effect.is_empty(), "{report}");
        let package = package_of(&report, "r-demo");
        assert_eq!(
            package["repairs"].as_array().map(Vec::len),
            Some(data.len())
        );
        assert_eq!(
            package["source"],
            "https://cran.r-project.org/src/contrib/demo_1.0.tar.gz"
        );
        let text = |file: &str| {
            let path = world.out().join("r-demo").join(file);
            std::fs::read_to_string(path).expect("a file of the recipe")
        };
        // The order of the texts is the order of the runs.
        assert_eq!(text("inflexa-data/0000.R"), codes[1]);
        assert_eq!(text("inflexa-data/0001.R"), codes[0]);
        assert!(text("inflexa-data/get.sh").starts_with("#!/usr/bin/env bash\n"));
        let recipe = text("recipe.yaml");
        assert!(!recipe.contains("msigdbr"), "{recipe}");
        if is_published {
            assert_eq!(text("build.sh"), format!("{OLD_FILE_SCRIPT}\n{RUNS}\n"));
        } else {
            let script = world.recipe("r-demo")["build"]["script"].clone();
            let last = script.as_array().and_then(|commands| commands.last());
            assert_eq!(last, Some(&serde_json::json!(RUNS)), "{recipe}");
        }
        let without = world.files("r-extra");
        assert!(
            !without.iter().any(|file| file.contains("inflexa-data")),
            "{without:?}"
        );
    }
}

#[tokio::test]
async fn a_repair_adds_a_library_to_a_published_recipe() {
    let world = demo_with_an_old_file();
    let repairs = ["r-demo=library:liblzma"];
    let report = world.ad_hoc_with(&["demo"], &[], &repairs).await;
    let package = package_of(&report.expect("generates"), "r-demo");
    assert_eq!(package["repairs"], serde_json::json!(repairs));
    let host = package["requirements"]["host"].to_string();
    assert!(
        host.contains("\"xz\"") && host.contains("\"libsodium\""),
        "{host}"
    );
    assert_eq!(
        package["libraries"],
        serde_json::json!(["liblzma", "libsodium"])
    );
    assert!(world.out().join("r-demo/Makevars").exists());
}

#[tokio::test]
async fn a_repair_adds_an_r_package_and_its_recipe() {
    let world = demo_with_an_old_file();
    let repairs = ["r-demo=package:r-extra"];
    let report = world.ad_hoc_with(&["demo"], &[], &repairs).await;
    let report = report.expect("generates");
    let package = package_of(&report, "r-demo");
    assert_eq!(package["repairs"], serde_json::json!(repairs));
    for section in ["host", "run"] {
        let names = package["requirements"][section].to_string();
        assert!(names.contains("\"r-extra\""), "{section}: {names}");
    }
    assert_eq!(package_of(&report, "r-extra")["version"], "2.0");
}

#[tokio::test]
async fn a_repair_without_effect_is_a_line_of_the_report() {
    let before = demo_with_an_old_file();
    let unchanged = before.ad_hoc(&["demo"]).await.expect("generates");
    let world = demo_with_an_old_file();
    let repairs = [
        "r-demo=library:unknown",
        "r-demo=package:r-absent",
        "r-demo=package:r-demo",
        "r-other=script",
    ];
    let report = world.ad_hoc_with(&["demo"], &[], &repairs).await;
    let report = report.expect("generates");
    assert_eq!(
        package_of(&report, "r-demo"),
        package_of(&unchanged, "r-demo")
    );
    let text = report.to_string();
    for repair in repairs {
        let line = format!("note {repair}: this repair has no effect\n");
        assert!(text.contains(&line), "{line}: {text}");
    }
    // `repairs` of each package says it there.
    let json = report.to_json();
    assert!(!json.contains("no effect"), "{json}");
}

/// A recipe takes no repair that changes none of its requirements.
#[tokio::test]
async fn a_repair_that_the_recipe_has_has_no_effect() {
    let template = Template {
        requirements: "  host:\n    - r-base\n    - xz >=5\n  run:\n    - r-base\n",
        ..cran_template(DEMO_URL, "1.0")
    };
    let world = || {
        let extra = Source {
            files: &[],
            ..compiled("Extra", "2.0")
        };
        let demo = Source {
            fields: "Imports: Extra (>= 1.0)\n",
            ..compiled("demo", "1.0")
        };
        let files = [("build.sh", "$R CMD INSTALL --build .\n"), LICENSE];
        catalog(
            &[demo, extra, compiled("plain", "1.0")],
            &[(
                "conda-forge",
                "linux-64",
                "r-demo",
                "1.0",
                0,
                named_archive("r-demo", "1.0", &template.text(), &files),
            )],
        )
    };
    let roots = ["demo", "plain"];
    let before = world().ad_hoc(&roots).await.expect("generates");
    assert_eq!(
        package_of(&before, "r-demo")["libraries"],
        serde_json::json!(["liblzma"])
    );
    let repairs = [
        "r-demo=library:liblzma",
        "r-demo=package:r-extra",
        "r-plain=library:zlib",
    ];
    let after = world().ad_hoc_with(&roots, &[], &repairs).await;
    let after = after.expect("generates");
    let without_effect: Vec<String> = after
        .without_effect
        .iter()
        .map(|of| of.to_string())
        .collect();
    assert_eq!(without_effect, repairs);
    assert_eq!(after.packages, before.packages);
}

/// Spec: "The report names what a published recipe changes".
#[tokio::test]
async fn a_patch_of_a_published_recipe_is_a_change() {
    let template = Template {
        source: "  patches:\n    - fix.patch\n",
        ..cran_template(DEMO_URL, "1.0")
    };
    let files = [
        ("build.sh", "# ${RECIPE_DIR}\n$R CMD INSTALL --build .\n"),
        LICENSE,
        ("fix.patch", FIX),
        ("activate.sh", ""),
    ];
    let archive = named_archive("r-demo", "1.0", &template.text(), &files);
    let world = catalog(
        &[compiled("demo", "1.0")],
        &[("conda-forge", "linux-64", "r-demo", "1.0", 0, archive)],
    );
    let repairs = ["r-demo=script"];
    let report = world.ad_hoc(&["demo"]).await.expect("generates");
    assert_eq!(
        package_of(&report, "r-demo")["from_published"],
        serde_json::json!(["fix.patch"])
    );
    let report = world.ad_hoc_with(&["demo"], &[], &repairs).await;
    let package = package_of(&report.expect("generates"), "r-demo");
    assert_eq!(package["repairs"], serde_json::json!(repairs));
    assert_eq!(world.recipe("r-demo")["source"][0].get("patches"), None);
}

/// Spec: "The report names what a published recipe changes".
#[tokio::test]
async fn only_a_path_below_the_recipe_folder_names_a_file() {
    for (script, expected) in [
        ("cp ${RECIPE_DIR}/Makevars src", &["Makevars"][..]),
        ("cp \"${RECIPE_DIR}\"/Makevars src", &["Makevars"]),
        ("cp \"$RECIPE_DIR/Makevars\" src;", &["Makevars"]),
        ("cp $RECIPE_DIR/new/a.R R", &["new/a.R"]),
        ("cp -r $RECIPE_DIR/new R", &["new/a.R", "new/b.R"]),
        ("cp $RECIPE_DIR/new/*.R R", &["new/a.R", "new/b.R"]),
        (
            "cp -r $RECIPE_DIR/. src",
            &[
                "Makevars",
                "new/a.R",
                "new/b.R",
                "recipe-scripts-license.txt",
            ],
        ),
        // The file of the source has the name of a file that the script does not use.
        ("echo ${RECIPE_DIR}\nsed -i s/a/b/ src/Makevars", &[]),
        ("cp $RECIPE_DIR/Makevars.in src", &[]),
        ("cp $RECIPE_DIR/${NAME}.R R", &[]),
    ] {
        let script = format!("{script}\n$R CMD INSTALL --build .\n");
        let files = [
            ("build.sh", script.as_str()),
            LICENSE,
            ("Makevars", "PKG_LIBS = -lold\n"),
            ("new/a.R", "a <- 1\n"),
            ("new/b.R", "b <- 1\n"),
        ];
        let template = cran_template(DEMO_URL, "1.0");
        let archive = named_archive("r-demo", "1.0", &template.text(), &files);
        let world = catalog(
            &[compiled("demo", "1.0")],
            &[("conda-forge", "linux-64", "r-demo", "1.0", 0, archive)],
        );
        let report = world.ad_hoc(&["demo"]).await.expect("generates");
        let package = package_of(&report, "r-demo");
        assert_eq!(
            package["from_published"],
            serde_json::json!(expected),
            "{script}"
        );
    }
}

#[tokio::test]
async fn the_report_has_the_names_that_find_a_repair() {
    let world = demo_with_an_old_file();
    let report = world.ad_hoc(&["demo"]).await.expect("generates");
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("one document");
    assert_eq!(json["known"], serde_json::json!(["r-demo", "r-extra"]));
    let libraries = json["libraries"].as_array().expect("the libraries");
    let of = |rule: &str| libraries.iter().find(|library| library["rule"] == rule);
    assert_eq!(
        of("liblzma").expect("the library"),
        &serde_json::json!({
            "rule": "liblzma",
            "headers": ["lzma.h"],
            "links": ["lzma"],
            "modules": ["liblzma"],
        })
    );
    let headers = |rule: &str| of(rule).expect("the library")["headers"].to_string();
    assert_eq!(headers("openmpi"), r#"["mpi.h"]"#);
    for (rule, header) in [("gsl", "RcppGSL.h"), ("x11", "\"X11/\"")] {
        assert!(!headers(rule).contains(header), "{}", headers(rule));
    }
    let rules: Vec<&serde_json::Value> = libraries.iter().map(|library| &library["rule"]).collect();
    assert!(rules.contains(&&serde_json::json!("fftw3")), "{rules:?}");
    assert!(!rules.contains(&&serde_json::json!("pandoc")), "{rules:?}");
}
