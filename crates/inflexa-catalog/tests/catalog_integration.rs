use std::error::Error as StdError;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use inflexa_catalog::CatalogError;
use inflexa_catalog::lock::{R2_CHANNEL_URL, verify_lock_file, verify_lock_str};
use inflexa_catalog::r_sources::{
    MAX_R_SOURCES_BYTES, validate_r_sources_file, validate_r_sources_str,
};
use inflexa_pkg::exceptions::{Exception, read_exceptions};
use inflexa_pkg::materialize::{DEFAULT_ENV_PREFIX, TOOLS_ENV_PREFIX};
use rattler_lock::LockFile;
use tempfile::TempDir;

const VALID_SHA256: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn minimal_valid_r_sources() -> &'static str {
    r#"
bioconductor = "3.24"
cran = ["data.table", "WGCNA"]
bioc = ["DESeq2", "GENIE3"]

[[github]]
repo = "Danko-Lab/BayesPrism"
subdir = "BayesPrism"
commit = "19052052a6f30833b27e2148294459b0ba2f923e"

[[git]]
name = "DEP"
url = "https://git.bioconductor.org/packages/DEP"
commit = "251eef42dac5d6e648742ab8b79b8322d6218533"
"#
}

fn minimal_valid_lock() -> String {
    format!(
        r#"
version: 7
platforms:
  - name: linux-64
  - name: linux-aarch64
environments:
  default:
    channels:
      - url: https://conda.anaconda.org/conda-forge/
    indexes:
      - https://pypi.org/simple
    packages:
      linux-64:
        - conda: https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda
        - pypi: https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl
      linux-aarch64:
        - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/python-3.12.16-h5f976f7_0_cpython.conda
        - pypi: https://files.pythonhosted.org/packages/c2/22/numpy-2.5.5-cp312-cp312-manylinux_2_28_aarch64.whl
  tools:
    channels:
      - url: https://conda.anaconda.org/conda-forge/
      - url: https://conda.anaconda.org/bioconda/
    packages:
      linux-64:
        - conda: https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.tar.bz2
        - conda: https://conda.anaconda.org/bioconda/linux-64/plink2-2.0.0b1.post4-hea6131b_0.conda
        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2
      linux-aarch64:
        - conda: https://conda.anaconda.org/bioconda/linux-aarch64/samtools-1.22.1-h0b41a95_0.tar.bz2
        - conda: https://conda.anaconda.org/bioconda/linux-aarch64/plink2-2.0.0b1.post4-he764272_0.conda
        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2
packages:
  - conda: https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda
    sha256: "{VALID_SHA256}"
  - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/python-3.12.16-h5f976f7_0_cpython.conda
    sha256: "{VALID_SHA256}"
  - conda: https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.tar.bz2
    sha256: "{VALID_SHA256}"
  - conda: https://conda.anaconda.org/bioconda/linux-64/plink2-2.0.0b1.post4-hea6131b_0.conda
    sha256: "{VALID_SHA256}"
  - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2
    sha256: "{VALID_SHA256}"
  - conda: https://conda.anaconda.org/bioconda/linux-aarch64/samtools-1.22.1-h0b41a95_0.tar.bz2
    sha256: "{VALID_SHA256}"
  - conda: https://conda.anaconda.org/bioconda/linux-aarch64/plink2-2.0.0b1.post4-he764272_0.conda
    sha256: "{VALID_SHA256}"
  - pypi: https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl
    name: numpy
    version: "2.5.5"
    sha256: "{VALID_SHA256}"
  - pypi: https://files.pythonhosted.org/packages/c2/22/numpy-2.5.5-cp312-cp312-manylinux_2_28_aarch64.whl
    name: numpy
    version: "2.5.5"
    sha256: "{VALID_SHA256}"
"#
    )
}

/// The reason why a row of `check-exceptions.toml` is refused: the lock does not have its package at
/// its platform, or we build the package.
fn exception_problem(lock: &LockFile, row: &Exception) -> Option<String> {
    let environment = match row.prefix.to_str() {
        Some(DEFAULT_ENV_PREFIX) => "default",
        Some(TOOLS_ENV_PREFIX) => "tools",
        _ => return Some("the prefix is not a prefix of the catalog".to_string()),
    };
    let env = lock
        .environment(environment)
        .expect("check-lock needs the two environments");
    let platform = row.platform.as_str();
    let conda: Vec<&str> = env
        .conda_packages_by_platform()
        .filter(|(own, _)| own.name().as_str() == platform)
        .flat_map(|(_, packages)| packages)
        .filter(|package| package.name().as_normalized() == row.package)
        .map(|package| package.location().as_str())
        .collect();
    let pypi: Vec<&str> = env
        .pypi_packages_by_platform()
        .filter(|(own, _)| own.name().as_str() == platform)
        .flat_map(|(_, packages)| packages)
        .filter(|package| package.name().as_ref() == row.package)
        .map(|package| package.location().inner().as_str())
        .collect();
    if conda.is_empty() && pypi.is_empty() {
        return Some("the lock does not have the package".to_string());
    }
    let ours = conda.iter().find(|url| url.starts_with(R2_CHANNEL_URL));
    ours.map(|url| format!("we build the package (`{url}`), thus its failure needs a fix"))
}

#[test]
fn scenario_committed_pixi_manifest_r_sources_and_lockfile_satisfy_contracts() {
    let root = repo_root();

    // Spec scenario: Committed `pixi.toml` defines isolated environments and target runtimes.
    let pixi_raw = fs::read_to_string(root.join("pixi.toml")).expect("read pixi.toml");
    let pixi: toml::Value = toml::from_str(&pixi_raw).expect("parse pixi.toml");
    let ws = pixi.get("workspace").expect("workspace table");
    let channels: Vec<&str> = ws
        .get("channels")
        .and_then(toml::Value::as_array)
        .expect("workspace.channels")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    assert_eq!(channels, vec!["conda-forge"]);
    let platforms: Vec<&str> = ws
        .get("platforms")
        .and_then(toml::Value::as_array)
        .expect("workspace.platforms")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    assert_eq!(platforms, vec!["linux-64", "linux-aarch64"]);
    let deps = pixi.get("dependencies").expect("dependencies table");
    assert_eq!(
        deps.get("r-base").and_then(toml::Value::as_str),
        Some("==4.6.2")
    );
    assert_eq!(
        deps.get("python").and_then(toml::Value::as_str),
        Some("3.12.*")
    );
    let tools_channels: Vec<&str> = pixi
        .get("feature")
        .and_then(|f| f.get("tools"))
        .and_then(|t| t.get("channels"))
        .and_then(toml::Value::as_array)
        .expect("feature.tools.channels")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    assert_eq!(tools_channels, vec!["conda-forge", "bioconda"]);
    let tools_env = pixi
        .get("environments")
        .and_then(|e| e.get("tools"))
        .expect("environments.tools");
    assert_eq!(
        tools_env
            .get("no-default-feature")
            .and_then(toml::Value::as_bool),
        Some(true)
    );

    // Spec scenario: Committed `r-sources.toml` validates cleanly and omits interactive R installers.
    let sources = validate_r_sources_file(&root.join("r-sources.toml"))
        .expect("committed r-sources.toml must validate");
    assert_eq!(sources.bioconductor, "3.24");
    assert!(sources.cran.iter().any(|n| n == "WGCNA"));
    assert!(sources.bioc.iter().any(|n| n == "GENIE3"));
    assert!(!sources.bioc.iter().any(|n| n == "WGCNA"));
    assert!(!sources.bioc.iter().any(|n| n == "cosmosR"));
    for omitted in ["remotes", "BiocManager", "devtools", "pak"] {
        assert!(
            !sources.cran.iter().any(|n| n.eq_ignore_ascii_case(omitted)),
            "r-sources.toml must omit interactive R installer {omitted:?}"
        );
        assert!(
            !sources.bioc.iter().any(|n| n.eq_ignore_ascii_case(omitted)),
            "r-sources.toml must omit interactive R installer {omitted:?}"
        );
    }
    assert!(
        sources
            .git
            .iter()
            .any(|g| { g.name == "DEP" && g.commit == "251eef42dac5d6e648742ab8b79b8322d6218533" })
    );
    assert!(sources.git.iter().any(|g| {
        g.name == "cosmosR" && g.commit == "208168d0e76b3e31f108ae38e08775f32cfececb"
    }));
    assert!(!sources.github.is_empty());
    for gh in &sources.github {
        assert_eq!(gh.commit.len(), 40);
    }

    // Spec scenario: Committed `pixi.lock` satisfies the `tools` R-package ban.
    verify_lock_file(&root.join("pixi.lock")).expect("committed pixi.lock must pass check-lock");

    let lock = LockFile::from_path(&root.join("pixi.lock")).expect("read pixi.lock");

    // Spec scenario: The committed lock has no GPU package.
    let mut found = Vec::new();
    for (env_name, env) in lock.environments() {
        for (platform, packages) in env.packages_by_platform() {
            for package in packages {
                let (name, platform) = (package.name(), platform.name());
                assert!(
                    name == "nvidia-ml-py"
                        || !["cuda", "nvidia", "triton"]
                            .iter()
                            .any(|gpu| name.starts_with(gpu)),
                    "{name} ({platform})"
                );
                if ["torch", "torchaudio", "torchvision"].contains(&name) {
                    let wheel = package.as_pypi().and_then(|pypi| pypi.as_wheel());
                    let version = wheel.expect("a wheel").version.to_string();
                    assert!(version.ends_with("+cpu"), "{name} {version} ({platform})");
                    found.push(format!("{env_name} {name} {platform}"));
                }
                if name == "libopenblas" {
                    let url = package.location().to_string();
                    assert!(url.contains("-pthreads_"), "{url}");
                    found.push(format!("{env_name} {name} {platform}"));
                }
            }
        }
    }
    found.retain(|package| package.starts_with("default "));
    found.sort();
    assert_eq!(
        found,
        ["libopenblas", "torch", "torchaudio", "torchvision"]
            .iter()
            .flat_map(|name| ["linux-64", "linux-aarch64"].map(|at| format!("default {name} {at}")))
            .collect::<Vec<_>>()
    );

    // Spec scenario: Each committed exception is for an upstream package of the lock.
    let rows = read_exceptions(&root.join("check-exceptions.toml")).expect("read the exceptions");
    assert!(!rows.is_empty());
    let problems: Vec<String> = rows
        .iter()
        .filter_map(|row| Some(format!("{row:?}: {}", exception_problem(&lock, row)?)))
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn scenario_an_exception_needs_an_upstream_package_of_the_lock_at_its_platform() {
    let tmp = TempDir::new().expect("tempdir");
    let rows_path = tmp.path().join("check-exceptions.toml");
    let ours = format!("{R2_CHANNEL_URL}/linux-64/r-foo-1.0-0.conda");
    // A PyPI package can have the name of our conda package.
    let same_name = "https://files.pythonhosted.org/packages/aa/bb/r_foo-1.0-py3-none-any.whl";
    let numpy = "        - pypi: https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl\n";
    let lock = minimal_valid_lock().replacen(
        numpy,
        &format!("        - conda: {ours}\n{numpy}        - pypi: {same_name}\n"),
        1,
    ) + &format!(
        "  - conda: {ours}\n    sha256: \"{VALID_SHA256}\"\n  - pypi: {same_name}\n    name: r-foo\n    version: \"1.0\"\n    sha256: \"{VALID_SHA256}\"\n"
    );
    verify_lock_str(&lock).expect("the lock of the test is valid");
    let lock = LockFile::from_str_with_base_directory(&lock, None).expect("parse the lock");

    let problem = |platform: &str, prefix: &str, package: &str| {
        let row = format!(
            "[[exception]]\ncheck = \"elf-audit\"\nplatform = \"{platform}\"\nprefix = \"{prefix}\"\npackage = \"{package}\"\nfile = \"lib/x.so\"\nfailure = \"f\"\nreason = \"r\"\n"
        );
        fs::write(&rows_path, row).expect("write the row");
        let rows = read_exceptions(&rows_path).expect("the row is valid");
        exception_problem(&lock, &rows[0]).unwrap_or_default()
    };
    for (platform, prefix, package) in [
        ("linux-64", "/opt/env", "python"),
        ("linux-aarch64", "/opt/env", "numpy"),
        ("linux-64", "/opt/tools", "samtools"),
    ] {
        assert_eq!(problem(platform, prefix, package), "", "{package}");
    }
    for (platform, prefix, package, expected) in [
        (
            "linux-64",
            "/opt/env",
            "samtools",
            "does not have the package",
        ),
        (
            "linux-aarch64",
            "/opt/env",
            "r-foo",
            "does not have the package",
        ),
        (
            "linux-64",
            "/opt/project",
            "python",
            "is not a prefix of the catalog",
        ),
        ("linux-64", "/opt/env", "r-foo", ours.as_str()),
    ] {
        let found = problem(platform, prefix, package);
        assert!(found.contains(expected), "{package}: {found}");
    }
}

#[test]
fn scenario_r_sources_rejects_unknown_fields_bad_names_and_duplicates() {
    let with_unknown = format!("{}\nnode = [\"echarts\"]\n", minimal_valid_r_sources());
    let err = validate_r_sources_str(&with_unknown).expect_err("unknown field must be rejected");
    assert!(matches!(err, CatalogError::Toml(_)), "got: {err}");
    assert!(err.to_string().contains("unknown field"), "got: {err}");
    assert!(err.to_string().contains("node"), "got: {err}");

    let bad_bioc =
        minimal_valid_r_sources().replace("bioconductor = \"3.24\"", "bioconductor = \"3\"");
    let err = validate_r_sources_str(&bad_bioc).expect_err("malformed bioconductor must fail");
    assert!(
        err.to_string().contains("must have format X.Y"),
        "got: {err}"
    );
    assert!(
        !err.to_string().ends_with('\n'),
        "Validation Display must not include a trailing newline: {:?}",
        err.to_string()
    );

    // Invalid R package names: too short, digit start, underscore, trailing dot, empty.
    for bad_name in ["a", "1pkg", "bad_pkg", "pkg.", ""] {
        let bad_r = minimal_valid_r_sources().replace("\"data.table\"", &format!("{bad_name:?}"));
        let err = validate_r_sources_str(&bad_r)
            .expect_err(&format!("invalid R name {bad_name:?} must fail"));
        assert!(
            err.to_string().contains("is not a valid R package name"),
            "got: {err}"
        );
    }

    let dup_case = minimal_valid_r_sources().replace("\"GENIE3\"", "\"wgcna\"");
    let err = validate_r_sources_str(&dup_case).expect_err("case-variant duplicate must fail");
    assert!(
        err.to_string().contains("duplicate R package \"wgcna\""),
        "got: {err}"
    );

    let dup_git = minimal_valid_r_sources().replace("name = \"DEP\"", "name = \"data.table\"");
    let err = validate_r_sources_str(&dup_git).expect_err("duplicate git R name must fail");
    assert!(
        err.to_string()
            .contains("duplicate R package \"data.table\""),
        "got: {err}"
    );

    // Case-variant duplicate github repo + subdir must fail.
    let dup_gh = format!(
        "{}\n[[github]]\nrepo = \"danko-lab/bayesprism\"\nsubdir = \"bayesprism\"\ncommit = \"19052052a6f30833b27e2148294459b0ba2f923e\"\n",
        minimal_valid_r_sources()
    );
    let err = validate_r_sources_str(&dup_gh).expect_err("duplicate github repo+subdir must fail");
    assert!(
        err.to_string().contains("duplicate github entry"),
        "got: {err}"
    );
}

#[test]
fn scenario_r_sources_enforces_exact_github_and_git_pins_and_url_hygiene() {
    // Valid commit-only and tag+commit entries.
    let valid_variants = format!(
        "{}\n[[github]]\nrepo = \"stuart-lab/signac\"\ntag = \"1.16.0\"\ncommit = \"f5a84118508d2f0d6b04bd7fd28ad7f3576de461\"\n",
        minimal_valid_r_sources()
    );
    validate_r_sources_str(&valid_variants).expect("commit-only and tag+commit must pass");

    // TOML schema rejects missing commit (including tag-only) and unknown `branch` field.
    for (label, replacement, needle) in [
        (
            "unpinned github",
            "[[github]]\nrepo = \"AlmogAngel/xCell2\"\n",
            "missing field `commit`",
        ),
        (
            "tag-only mutable github",
            "[[github]]\nrepo = \"MRCIEU/TwoSampleMR\"\ntag = \"v0.7.10\"\n",
            "missing field `commit`",
        ),
        (
            "branch field",
            "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"19052052a6f30833b27e2148294459b0ba2f923e\"\nbranch = \"main\"\n",
            "unknown field `branch`",
        ),
    ] {
        let content = minimal_valid_r_sources().replace(
            "[[github]]\nrepo = \"Danko-Lab/BayesPrism\"\nsubdir = \"BayesPrism\"\ncommit = \"19052052a6f30833b27e2148294459b0ba2f923e\"\n",
            replacement,
        );
        let err = validate_r_sources_str(&content)
            .expect_err(&format!("case `{label}` must be rejected"));
        assert!(matches!(err, CatalogError::Toml(_)), "got: {err}");
        assert!(
            err.to_string().contains(needle),
            "case `{label}` did not contain `{needle}`: {err}"
        );
    }

    let valid_commit = "19052052a6f30833b27e2148294459b0ba2f923e";
    let sha_39 = "19052052a6f30833b27e2148294459b0ba2f923";
    let sha_41 = "19052052a6f30833b27e2148294459b0ba2f923ea";
    let sha_upper = "19052052A6F30833B27E2148294459B0BA2F923E";

    let gh_cases = [
        (
            "floating HEAD tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"HEAD\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "mixed-case Main tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"Main\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "floating latest tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"latest\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "floating nightly tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"nightly\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "git range .. tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"v1.0..v2.0\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "trailing dot tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"v1.0.\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            ".lock suffix tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"v1.0.lock\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "refs/heads branch as tag",
            format!(
                "[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{valid_commit}\"\ntag = \"refs/heads/v1.0.0\"\n"
            ),
            "floating or invalid tag",
        ),
        (
            "github commit 39 chars",
            format!("[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{sha_39}\"\n"),
            "40-character lowercase hex SHA",
        ),
        (
            "github commit 41 chars",
            format!("[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{sha_41}\"\n"),
            "40-character lowercase hex SHA",
        ),
        (
            "github commit uppercase hex",
            format!("[[github]]\nrepo = \"AlmogAngel/xCell2\"\ncommit = \"{sha_upper}\"\n"),
            "40-character lowercase hex SHA",
        ),
        (
            "github repo traversal",
            format!("[[github]]\nrepo = \"owner/..\"\ncommit = \"{valid_commit}\"\n"),
            "invalid owner/repo format",
        ),
        (
            "github repo leading hyphen",
            format!("[[github]]\nrepo = \"owner/-evil\"\ncommit = \"{valid_commit}\"\n"),
            "invalid owner/repo format",
        ),
        (
            "github repo .git suffix",
            format!("[[github]]\nrepo = \"owner/repo.git\"\ncommit = \"{valid_commit}\"\n"),
            "invalid owner/repo format",
        ),
        (
            "github owner double hyphen",
            format!("[[github]]\nrepo = \"own--er/repo\"\ncommit = \"{valid_commit}\"\n"),
            "invalid owner/repo format",
        ),
        (
            "github subdir traversal",
            format!(
                "[[github]]\nrepo = \"Danko-Lab/BayesPrism\"\nsubdir = \"../escape\"\ncommit = \"{valid_commit}\"\n"
            ),
            "invalid subdir",
        ),
        (
            "github subdir leading hyphen",
            format!(
                "[[github]]\nrepo = \"Danko-Lab/BayesPrism\"\nsubdir = \"--upload-pack\"\ncommit = \"{valid_commit}\"\n"
            ),
            "invalid subdir",
        ),
        (
            "github subdir .git segment",
            format!(
                "[[github]]\nrepo = \"Danko-Lab/BayesPrism\"\nsubdir = \"pkg/.git\"\ncommit = \"{valid_commit}\"\n"
            ),
            "invalid subdir",
        ),
        (
            "github subdir shell char",
            format!(
                "[[github]]\nrepo = \"Danko-Lab/BayesPrism\"\nsubdir = \"BayesPrism;id\"\ncommit = \"{valid_commit}\"\n"
            ),
            "invalid subdir",
        ),
    ];

    for (label, replacement, needle) in gh_cases {
        let content = minimal_valid_r_sources().replace(
            "[[github]]\nrepo = \"Danko-Lab/BayesPrism\"\nsubdir = \"BayesPrism\"\ncommit = \"19052052a6f30833b27e2148294459b0ba2f923e\"\n",
            &replacement,
        );
        let err = validate_r_sources_str(&content)
            .expect_err(&format!("case `{label}` must be rejected"));
        assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
        assert!(
            err.to_string().contains(needle),
            "case `{label}` did not contain `{needle}`: {err}"
        );
    }

    // Invalid [[git]] cases: SHA boundaries, unallowlisted/SSRF/metachar/traversal URLs, bad subdirs.
    let git_cases = [
        (
            "git commit 39 chars",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d621853\"",
            "40-character lowercase hex SHA",
        ),
        (
            "git commit 41 chars",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533a\"",
            "40-character lowercase hex SHA",
        ),
        (
            "git commit uppercase hex",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"",
            "commit = \"251EEF42DAC5D6E648742AB8B79B8322D6218533\"",
            "40-character lowercase hex SHA",
        ),
        (
            "http git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"http://git.bioconductor.org/packages/DEP\"",
            "https:// URL",
        ),
        (
            "host-only git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.bioconductor.org\"",
            "https:// URL",
        ),
        (
            "hostless port git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://:8080/packages/DEP\"",
            "https:// URL",
        ),
        (
            "explicit port git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.bioconductor.org:8443/packages/DEP\"",
            "https:// URL",
        ),
        (
            "metadata IP SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://169.254.169.254/latest/meta-data\"",
            "https:// URL",
        ),
        (
            "loopback IPv4 SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://127.0.0.1/packages/DEP\"",
            "https:// URL",
        ),
        (
            "IPv6 loopback SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://[::1]/packages/DEP\"",
            "https:// URL",
        ),
        (
            "localhost SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://localhost/packages/DEP\"",
            "https:// URL",
        ),
        (
            "internal TLD SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.internal/packages/DEP\"",
            "https:// URL",
        ),
        (
            "kubernetes cluster DNS SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://kubernetes.default.svc/api\"",
            "https:// URL",
        ),
        (
            "wildcard IP nip.io SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://169.254.169.254.nip.io/latest/meta-data\"",
            "https:// URL",
        ),
        (
            "wildcard IP sslip.io SSRF",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://127.0.0.1.sslip.io/repo\"",
            "https:// URL",
        ),
        (
            "unallowlisted public git host",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://attacker.example/packages/DEP\"",
            "https:// URL",
        ),
        (
            "shell metachar git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.bioconductor.org/packages/DEP;id\"",
            "https:// URL",
        ),
        (
            "query string git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.bioconductor.org/packages/DEP?token=secret\"",
            "https:// URL",
        ),
        (
            "path traversal git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.bioconductor.org/../../etc/passwd\"",
            "https:// URL",
        ),
        (
            "percent-encoded git url",
            "url = \"https://git.bioconductor.org/packages/DEP\"",
            "url = \"https://git.bioconductor.org/packages/%2e%2e/DEP\"",
            "https:// URL",
        ),
        (
            "git subdir traversal",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"\nsubdir = \"../escape\"",
            "invalid subdir",
        ),
        (
            "git subdir leading hyphen",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"",
            "commit = \"251eef42dac5d6e648742ab8b79b8322d6218533\"\nsubdir = \"-rf\"",
            "invalid subdir",
        ),
    ];

    for (label, before, after, needle) in git_cases {
        let content = minimal_valid_r_sources().replace(before, after);
        let err = validate_r_sources_str(&content)
            .expect_err(&format!("case `{label}` must be rejected"));
        assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
        assert!(
            err.to_string().contains(needle),
            "case `{label}` did not contain `{needle}`: {err}"
        );
    }

    // TOML parse errors escape terminal control characters (ANSI ESC).
    let ansi_toml = format!(
        "{}\n\"\\u001b[31mFAKE\\u001b[0m\" = 1\n",
        minimal_valid_r_sources()
    );
    let err = validate_r_sources_str(&ansi_toml).expect_err("unknown ANSI key must fail");
    assert!(matches!(err, CatalogError::Toml(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        !msg.contains('\x1b'),
        "raw ESC leaked in TOML error: {msg:?}"
    );
    assert!(msg.contains("\\u{1b}"), "escaped ESC missing: {msg}");
}

#[test]
fn scenario_lock_rejects_r_packages_in_tools_across_platforms() {
    let base = minimal_valid_lock();
    verify_lock_str(&base).expect("minimal valid lock must pass");
    assert_eq!(R2_CHANNEL_URL, "https://packages.inflexa.dev");

    // R packages (`r`, `r-*`, `_r-*`, `bioconductor-*`) in `tools` are rejected on both arches.
    let with_r = base
        .replace(
            "        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2\n      linux-aarch64:",
            "        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2\n        - conda: https://conda.anaconda.org/bioconda/linux-64/bioconductor-depmap-1.24.0-r45_0.conda\n        - conda: https://conda.anaconda.org/conda-forge/linux-64/r-base-4.6.2-h8ceae2c_2.conda\n        - conda: https://conda.anaconda.org/conda-forge/linux-64/r-4.3-r43_0.conda\n      linux-aarch64:",
        )
        .replace(
            "        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2\npackages:",
            "        - conda: https://conda.anaconda.org/bioconda/noarch/tabix-1.11-hdfd78af_0.tar.bz2\n        - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/_r-mutex-1.0.1-anacondar_1.tar.bz2\npackages:",
        )
        + &format!(
            "  - conda: https://conda.anaconda.org/bioconda/linux-64/bioconductor-depmap-1.24.0-r45_0.conda\n    sha256: \"{VALID_SHA256}\"\n  - conda: https://conda.anaconda.org/conda-forge/linux-64/r-base-4.6.2-h8ceae2c_2.conda\n    sha256: \"{VALID_SHA256}\"\n  - conda: https://conda.anaconda.org/conda-forge/linux-64/r-4.3-r43_0.conda\n    sha256: \"{VALID_SHA256}\"\n  - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/_r-mutex-1.0.1-anacondar_1.tar.bz2\n    sha256: \"{VALID_SHA256}\"\n"
        );
    let err = verify_lock_str(&with_r).expect_err("R packages in tools must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        msg.contains(
            "environment `tools` (linux-64) must not contain R package \"bioconductor-depmap\""
        ),
        "got: {msg}"
    );
    assert!(
        msg.contains("environment `tools` (linux-64) must not contain R package \"r-base\""),
        "got: {msg}"
    );
    assert!(
        msg.contains("environment `tools` (linux-64) must not contain R package \"r\""),
        "got: {msg}"
    );
    assert!(
        msg.contains("environment `tools` (linux-aarch64) must not contain R package \"_r-mutex\""),
        "got: {msg}"
    );
    let expected_lines = [
        "  - environment `tools` (linux-64) must not contain R package \"bioconductor-depmap\"",
        "  - environment `tools` (linux-64) must not contain R package \"r\"",
        "  - environment `tools` (linux-64) must not contain R package \"r-base\"",
        "  - environment `tools` (linux-aarch64) must not contain R package \"_r-mutex\"",
    ];
    let actual_lines: Vec<&str> = msg.lines().skip(1).collect();
    assert_eq!(actual_lines, expected_lines);

    // Missing required environments are rejected (V7 lockfile).
    let missing_envs = "version: 7\nplatforms: []\nenvironments: {}\npackages: []\n";
    let err = verify_lock_str(missing_envs).expect_err("missing environments must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        msg.contains("missing required environment `default`"),
        "got: {msg}"
    );
    assert!(
        msg.contains("missing required environment `tools`"),
        "got: {msg}"
    );

    // Malformed V7 lockfile returns CatalogError::Lock with escaped control characters.
    let ansi_lock = "version: 7\nplatforms:\n  - name: \"\\x1b[31mFAKE\\x1b[0m\"\nenvironments: {}\npackages: []\n";
    let err = verify_lock_str(ansi_lock).expect_err("malformed lockfile must fail");
    assert!(matches!(err, CatalogError::Lock(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        !msg.contains('\x1b'),
        "raw ESC leaked in lock parse error: {msg:?}"
    );
    assert!(msg.contains("\\u{1b}"), "escaped ESC missing: {msg}");
}

#[test]
fn scenario_lock_enforces_bounded_url_host_allowlist() {
    let base = minimal_valid_lock();

    // 1. Edited conda host in `default` is rejected.
    let edited_default_host = base.replace(
        "https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
        "https://evil.example/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
    );
    let err =
        verify_lock_str(&edited_default_host).expect_err("edited default conda host must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        msg.contains(
            "environment `default` (linux-64) has disallowed conda URL \"https://evil.example/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda\""
        ),
        "got: {msg}"
    );

    // 2. Edited conda host in `tools` is rejected.
    let edited_tools_host = base.replace(
        "https://conda.anaconda.org/bioconda/linux-64/samtools-1.22.1-h96c455f_0.tar.bz2",
        "https://evil.example/bioconda/linux-64/samtools-1.22.1-h96c455f_0.tar.bz2",
    );
    let err = verify_lock_str(&edited_tools_host).expect_err("edited tools conda host must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        msg.contains(
            "environment `tools` (linux-64) has disallowed conda URL \"https://evil.example/bioconda/linux-64/samtools-1.22.1-h96c455f_0.tar.bz2\""
        ),
        "got: {msg}"
    );

    // 3. `bioconda` in `default` is rejected.
    let bioconda_in_default = base.replace(
        "https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
        "https://conda.anaconda.org/bioconda/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
    );
    let err = verify_lock_str(&bioconda_in_default).expect_err("bioconda in default must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    assert!(
        err.to_string().contains(
            "environment `default` (linux-64) has disallowed conda URL \"https://conda.anaconda.org/bioconda/linux-64/python-3.12.16-h5f976f7_0_cpython.conda\""
        ),
        "got: {err}"
    );

    // 4. Non-HTTPS (`http://`) package URL is rejected.
    let http_scheme = base.replace(
        "https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
        "http://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
    );
    let err = verify_lock_str(&http_scheme).expect_err("http scheme must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    assert!(
        err.to_string().contains(
            "environment `default` (linux-64) has disallowed conda URL \"http://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda\""
        ),
        "got: {err}"
    );

    // 5. Edited PyPI host is rejected.
    let edited_pypi_host = base.replace(
        "https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl",
        "https://evil.example/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl",
    );
    let err = verify_lock_str(&edited_pypi_host).expect_err("edited PyPI host must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    assert!(
        err.to_string().contains(
            "environment `default` (linux-64) has disallowed PyPI URL \"https://evil.example/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl\""
        ),
        "got: {err}"
    );
}

#[test]
fn scenario_lock_rejects_a_source_archive_of_pypi() {
    let wheel = "https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl";
    for file in ["numpy-2.5.5.tar.gz", "numpy-2.5.5.zip"] {
        let source = format!("https://files.pythonhosted.org/packages/99/61/{file}");
        let lock = minimal_valid_lock();
        let in_no_environment = format!(
            "{}\n  - pypi: {source}\n    name: numpy\n    version: 2.5.5\n    sha256: {}\n",
            lock.trim_end(),
            "a".repeat(64)
        );
        for lock in [lock.replace(wheel, &source), in_no_environment] {
            let err = verify_lock_str(&lock).expect_err("a source archive must fail");
            assert_eq!(
                err.to_string().matches("which is not a wheel").count(),
                1,
                "got: {err}"
            );
            assert!(err.to_string().contains(&source), "got: {err}");
        }
    }
}

#[test]
fn scenario_lock_accepts_r2_channel_in_default_only_and_rejects_invalid_r2_urls() {
    let base = minimal_valid_lock();

    // Positive: `default` accepts `https://packages.inflexa.dev/{noarch,linux-64,linux-aarch64}/<file>.conda`.
    let with_r2_default = base
        .replace(
            "        - conda: https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda\n",
            "        - conda: https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda\n        - conda: https://packages.inflexa.dev/linux-64/r-jsonlite-2.0.0-r46h1234_0.conda\n        - conda: https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda\n",
        )
        .replace(
            "        - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/python-3.12.16-h5f976f7_0_cpython.conda\n",
            "        - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/python-3.12.16-h5f976f7_0_cpython.conda\n        - conda: https://packages.inflexa.dev/linux-aarch64/r-jsonlite-2.0.0-r46h5678_0.conda\n        - conda: https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda\n",
        )
        + &format!(
            "  - conda: https://packages.inflexa.dev/linux-64/r-jsonlite-2.0.0-r46h1234_0.conda\n    sha256: \"{VALID_SHA256}\"\n  - conda: https://packages.inflexa.dev/linux-aarch64/r-jsonlite-2.0.0-r46h5678_0.conda\n    sha256: \"{VALID_SHA256}\"\n  - conda: https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda\n    sha256: \"{VALID_SHA256}\"\n"
        );
    verify_lock_str(&with_r2_default).expect("R2 URLs in default must be accepted");

    // Negative: R2 URL in `tools` is rejected even for a non-R package.
    let r2_in_tools = base.replace(
        "https://conda.anaconda.org/bioconda/linux-64/plink2-2.0.0b1.post4-hea6131b_0.conda",
        "https://packages.inflexa.dev/linux-64/plink2-2.0.0b1.post4-hea6131b_0.conda",
    );
    let err = verify_lock_str(&r2_in_tools).expect_err("R2 URL in tools must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    assert!(
        err.to_string().contains(
            "environment `tools` (linux-64) has disallowed conda URL \"https://packages.inflexa.dev/linux-64/plink2-2.0.0b1.post4-hea6131b_0.conda\""
        ),
        "got: {err}"
    );

    // Negative: R2 URL in `build` is also rejected (only `default` allows packages.inflexa.dev, KF19).
    let r2_in_build = base
        .replace(
            "  tools:\n",
            "  build:\n    channels:\n      - url: https://conda.anaconda.org/conda-forge/\n    packages:\n      linux-64:\n        - conda: https://packages.inflexa.dev/linux-64/gcc-14.0.0-0.conda\n      linux-aarch64:\n        - conda: https://conda.anaconda.org/conda-forge/linux-aarch64/python-3.12.16-h5f976f7_0_cpython.conda\n  tools:\n",
        )
        + &format!(
            "  - conda: https://packages.inflexa.dev/linux-64/gcc-14.0.0-0.conda\n    sha256: \"{VALID_SHA256}\"\n"
        );
    let err_build = verify_lock_str(&r2_in_build).expect_err("R2 URL in build must fail");
    assert!(
        matches!(err_build, CatalogError::Validation(_)),
        "got: {err_build}"
    );
    assert!(
        err_build.to_string().contains(
            "environment `build` (linux-64) has disallowed conda URL \"https://packages.inflexa.dev/linux-64/gcc-14.0.0-0.conda\""
        ),
        "got: {err_build}"
    );

    // Negative: malformed/unsafe R2 URLs in `default` are rejected.
    for (label, bad_url) in [
        (
            "http scheme",
            "http://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "explicit port",
            "https://packages.inflexa.dev:8443/noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "explicit default port 443 (CF14)",
            "https://packages.inflexa.dev:443/noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "path traversal collapsed by url::Url (CF14)",
            "https://packages.inflexa.dev/foo/../noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "single-dot segment collapsed by url::Url (CF14)",
            "https://packages.inflexa.dev/./noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "conda-forge explicit default port 443 (CF14)",
            "https://conda.anaconda.org:443/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
        ),
        (
            "conda-forge traversal collapsed by url::Url (CF14)",
            "https://conda.anaconda.org/conda-forge/../conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
        ),
        (
            "userinfo",
            "https://user:pass@packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "unknown subdir",
            "https://packages.inflexa.dev/win-64/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "non-conda extension",
            "https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.tar.bz2",
        ),
        (
            "nested prefix path",
            "https://packages.inflexa.dev/test-prefix/noarch/r-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "query string",
            "https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda?token=1",
        ),
        (
            "fragment",
            "https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda#frag",
        ),
        (
            "percent encoding",
            "https://packages.inflexa.dev/noarch/%72-glue-1.8.0-r46h1234_0.conda",
        ),
        (
            "hidden dotfile",
            "https://packages.inflexa.dev/noarch/.r-glue-1.8.0-r46h1234_0.conda",
        ),
    ] {
        let mutated = base.replace(
            "https://conda.anaconda.org/conda-forge/linux-64/python-3.12.16-h5f976f7_0_cpython.conda",
            bad_url,
        );
        let err =
            verify_lock_str(&mutated).expect_err(&format!("R2 case `{label}` must be rejected"));
        assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
        assert!(
            err.to_string().contains("has disallowed conda URL"),
            "R2 case `{label}` unexpected error: {err}"
        );
    }

    // CF14: Top-level `packages:` entry with `:443` or `..` must also fail even when
    // `environments:` uses the normalized URL (closing raw/normalized skew).
    let packages_only_port443 = with_r2_default.replacen(
        "\n  - conda: https://packages.inflexa.dev/noarch/r-glue-1.8.0-r46h1234_0.conda\n",
        "\n  - conda: https://packages.inflexa.dev:443/noarch/r-glue-1.8.0-r46h1234_0.conda\n",
        1,
    );
    let err_pkg_only = verify_lock_str(&packages_only_port443)
        .expect_err("top-level packages :443 URL must fail (CF14)");
    assert!(matches!(err_pkg_only, CatalogError::Validation(_)));
    assert!(
        err_pkg_only
            .to_string()
            .contains("packages section has disallowed conda URL"),
        "got: {err_pkg_only}"
    );

    // CF14 class check: PyPI URL with explicit `:443` must also be rejected.
    let pypi_port443 = base.replace(
        "https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl",
        "https://files.pythonhosted.org:443/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl",
    );
    let err_pypi = verify_lock_str(&pypi_port443).expect_err("PyPI :443 URL must fail (CF14)");
    assert!(matches!(err_pypi, CatalogError::Validation(_)));
    assert!(
        err_pypi.to_string().contains("has disallowed PyPI URL"),
        "got: {err_pypi}"
    );
}

#[test]
fn scenario_lock_accepts_only_the_cpu_wheels_of_torch_from_the_index_of_pytorch() {
    const NUMPY: &str = "https://files.pythonhosted.org/packages/99/61/numpy-2.5.5-cp312-cp312-manylinux_2_28_x86_64.whl";
    const CPU: &str = "https://download-r2.pytorch.org/whl/cpu";
    const INDEX: &str = "https://download.pytorch.org/whl/cpu";
    let lock = |name: &str, url: &str, index: Option<&str>| {
        let index = index.map_or_else(String::new, |index| format!("    index: {index}\n"));
        minimal_valid_lock().replace(NUMPY, url).replacen(
            &format!("  - pypi: {url}\n    name: numpy\n"),
            &format!("  - pypi: {url}\n    name: {name}\n{index}"),
            1,
        )
    };
    let problem = |lock: String| verify_lock_str(&lock).expect_err(&lock).to_string();

    let file = "torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl";
    let torch = format!("{CPU}/{file}");
    for (name, url) in [
        ("torch", torch.clone()),
        (
            "torchvision",
            format!("{CPU}/torchvision-0.29.2%2Bcpu-py3-none-manylinux_2_28_x86_64.whl"),
        ),
        (
            "torchaudio",
            format!("{CPU}/torchaudio-2.11.1%2Bcpu-py3-none-manylinux_2_28_x86_64.whl"),
        ),
    ] {
        verify_lock_str(&lock(name, &url, Some(INDEX))).expect(name);
    }

    for bad in [
        format!("http://download-r2.pytorch.org/whl/cpu/{file}"),
        format!("https://download-r2.pytorch.org:443/whl/cpu/{file}"),
        format!("https://user@download-r2.pytorch.org/whl/cpu/{file}"),
        format!("https://download-r2.pytorch.org/whl/cu130/{file}"),
        format!("{CPU}/../cu130/{file}"),
        format!("{CPU}/torch-1/{file}"),
        format!("{CPU}/{file}?x=1"),
        format!("{CPU}/torch-2.15.0%2Bcpu-x%2F-py3-none-any.whl"),
        format!("{CPU}/torch-2.15.0%2Bcpu-py3.tar.gz"),
        format!("{CPU}/torch-2.15.0%2Bcu130-cp312-cp312-manylinux_2_28_x86_64.whl"),
        format!("{CPU}/torch-2.15.0-cp312-cp312-manylinux_2_28_x86_64.whl"),
        format!("{CPU}/torchtext-0.18.0%2Bcpu-cp312-cp312-linux_x86_64.whl"),
        format!("https://files.pythonhosted.org/packages/{file}"),
    ] {
        let err = problem(lock("torch", &bad, Some(INDEX)));
        assert!(err.contains("has disallowed PyPI URL"), "{bad}: {err}");
    }

    for (name, url, index) in [
        ("torch", torch.as_str(), None),
        ("torch", &torch, Some("http://download.pytorch.org/whl/cpu")),
        (
            "torch",
            &torch,
            Some("https://download.pytorch.org/whl/cu130"),
        ),
        ("numpy", NUMPY, Some("https://evil.invalid/simple")),
        ("numpy", NUMPY, Some(INDEX)),
    ] {
        let err = problem(lock(name, url, index));
        assert!(
            err.contains(&format!("takes `{name}` from the disallowed index")),
            "{index:?}: {err}"
        );
    }
    // With a second index in the environment, `solve` takes `torch` from the index of the user.
    for indexes in [
        "      - https://evil.invalid/simple\n".to_string(),
        format!("      - https://pypi.org/simple\n      - {INDEX}\n"),
    ] {
        let err = problem(
            lock("torch", &torch, Some(INDEX))
                .replace("      - https://pypi.org/simple\n", &indexes),
        );
        assert!(err.contains("must have the one PyPI index"), "{err}");
    }
}

#[test]
fn file_io_errors_expose_source_and_enforce_size_limits() {
    let tmp = TempDir::new().expect("tempdir");

    let missing = tmp.path().join("does-not-exist.toml");
    let err = validate_r_sources_file(&missing).expect_err("missing file must fail");
    assert!(matches!(err, CatalogError::Io { .. }), "got: {err}");
    assert!(
        err.source().is_some(),
        "CatalogError::Io must expose Error::source"
    );

    let missing_lock = tmp.path().join("does-not-exist.lock");
    let err = verify_lock_file(&missing_lock).expect_err("missing lock must fail");
    assert!(matches!(err, CatalogError::Io { .. }), "got: {err}");
    assert!(
        err.source().is_some(),
        "CatalogError::Io must expose Error::source"
    );

    // Exact MAX_R_SOURCES_BYTES boundary is accepted; MAX_R_SOURCES_BYTES + 1 fails cleanly.
    let exact = tmp.path().join("exact.toml");
    let mut exact_bytes = minimal_valid_r_sources().as_bytes().to_vec();
    exact_bytes.resize(MAX_R_SOURCES_BYTES, b' ');
    fs::write(&exact, &exact_bytes).expect("write exact-limit file");
    validate_r_sources_file(&exact).expect("file of exact MAX_R_SOURCES_BYTES must pass");

    let huge = tmp.path().join("huge.toml");
    fs::write(&huge, vec![b' '; MAX_R_SOURCES_BYTES + 1]).expect("write oversized file");
    let err = validate_r_sources_file(&huge).expect_err("oversized r-sources must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    assert!(
        err.to_string().contains("exceeds maximum size"),
        "got: {err}"
    );

    // Invalid UTF-8 bytes fail with CatalogError::Io (ErrorKind::InvalidData).
    let non_utf8 = tmp.path().join("non-utf8.toml");
    fs::write(&non_utf8, [0xff_u8, 0xfe_u8]).expect("write invalid UTF-8");
    let err = validate_r_sources_file(&non_utf8).expect_err("non-UTF-8 file must fail");
    match err {
        CatalogError::Io { source, .. } => {
            assert_eq!(source.kind(), std::io::ErrorKind::InvalidData);
        }
        other @ (CatalogError::Toml(_)
        | CatalogError::Lock(_)
        | CatalogError::Validation(_)
        | CatalogError::Usage(_)
        | CatalogError::Dag(_)) => {
            panic!("expected CatalogError::Io(InvalidData), got: {other}");
        }
    }
}

#[test]
fn cli_end_to_end_success_defaults_help_and_errors() {
    let bin = env!("CARGO_BIN_EXE_inflexa-catalog");
    let root = repo_root();
    let tmp = TempDir::new().expect("tempdir");

    for args in [
        vec!["--help"],
        vec!["check-r-sources", "--help"],
        vec!["check-lock", "--help"],
    ] {
        let out = Command::new(bin)
            .args(&args)
            .current_dir(tmp.path())
            .output()
            .expect("run inflexa-catalog --help");
        assert!(
            out.status.success(),
            "args {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("Usage:"),
            "args {:?} stdout `{stdout}` did not contain `Usage:`",
            args
        );
    }

    for args in [
        vec!["check-r-sources"],
        vec!["check-corrections"],
        vec!["check-lock"],
        vec!["check-r-sources", "--path", "r-sources.toml"],
        vec!["check-lock", "--path", "pixi.lock"],
    ] {
        let out = Command::new(bin)
            .args(&args)
            .current_dir(&root)
            .output()
            .expect("run inflexa-catalog");
        assert!(
            out.status.success(),
            "args {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("valid:"),
            "args {:?} stdout `{stdout}` did not contain `valid:`",
            args
        );
    }

    let bad_r = tmp.path().join("bad-r.toml");
    fs::write(
        &bad_r,
        minimal_valid_r_sources().replace(
            "commit = \"19052052a6f30833b27e2148294459b0ba2f923e\"\n",
            "",
        ),
    )
    .expect("write bad r-sources");
    let out = Command::new(bin)
        .args(["check-r-sources", "--path"])
        .arg(&bad_r)
        .output()
        .expect("run check-r-sources");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing field `commit`"));

    let bad_lock = tmp.path().join("bad.lock");
    fs::write(
        &bad_lock,
        "version: 7\nplatforms: []\nenvironments: {}\npackages: []\n",
    )
    .expect("write bad lock");
    let out = Command::new(bin)
        .args(["check-lock", "--path"])
        .arg(&bad_lock)
        .output()
        .expect("run check-lock");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing required environment `tools`"));

    for (args, needle) in [
        (vec![], "Usage:"),
        (vec!["bogus"], "unknown subcommand \"bogus\""),
        (vec!["check-lock", "--bogus"], "unknown flag \"--bogus\""),
        (vec!["check-lock", "--path"], "missing value for --path"),
    ] {
        let out = Command::new(bin)
            .args(&args)
            .output()
            .expect("run bad CLI args");
        assert!(!out.status.success(), "args {args:?} must fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(needle),
            "args {args:?} stderr `{stderr}` did not contain `{needle}`"
        );
    }
}

fn strip_yaml_comments(workflow: &str) -> String {
    let mut out = String::with_capacity(workflow.len());
    let mut block_scalar_indent: Option<usize> = None;

    for line in workflow.lines() {
        let indent = line.len() - line.trim_start_matches(' ').len();
        let trimmed = line.trim_start();

        if let Some(parent_indent) = block_scalar_indent {
            if trimmed.is_empty() || indent > parent_indent {
                // Keep block-scalar content verbatim because GitHub expands `${{ }}` inside `run:` scripts.
                out.push_str(line);
                out.push('\n');
                continue;
            }
            block_scalar_indent = None;
        }

        if trimmed.starts_with('#') {
            continue;
        }

        if trimmed.starts_with("run:") || trimmed.starts_with("- run:") {
            let value = trimmed.split_once(':').map_or("", |(_, v)| v).trim();
            if matches!(value, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
                block_scalar_indent = Some(indent);
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }

        let cleaned = line.split(" #").next().unwrap_or(line);
        out.push_str(cleaned);
        out.push('\n');
    }
    out
}

fn parse_workflow_jobs(workflow: &str) -> std::collections::BTreeMap<String, String> {
    let mut jobs = std::collections::BTreeMap::new();
    let mut in_jobs = false;
    let mut current_job: Option<String> = None;
    let mut current_body = String::new();

    for line in workflow.lines() {
        if !in_jobs {
            if line == "jobs:" {
                in_jobs = true;
            }
            continue;
        }
        if !line.is_empty() && !line.starts_with(' ') {
            break;
        }
        if let Some(rest) = line.strip_prefix("  ")
            && !rest.starts_with(' ')
            && let Some(name) = rest.strip_suffix(':')
        {
            if let Some(prev) = current_job.replace(name.to_string()) {
                jobs.insert(prev, std::mem::take(&mut current_body));
            }
            continue;
        }
        if current_job.is_some() {
            current_body.push_str(line);
            current_body.push('\n');
        }
    }
    if let Some(prev) = current_job {
        jobs.insert(prev, current_body);
    }
    jobs
}

fn parse_job_steps(job_body: &str) -> Vec<String> {
    let mut steps = Vec::new();
    let mut in_steps = false;
    let mut current = String::new();

    for line in job_body.lines() {
        if !in_steps {
            if line.trim() == "steps:" {
                in_steps = true;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("    ")
            && !rest.starts_with(' ')
            && !rest.is_empty()
        {
            break;
        }
        if line.starts_with("      - ") {
            if !current.is_empty() {
                steps.push(std::mem::take(&mut current));
            }
            current.push_str(line);
            current.push('\n');
        } else if !current.is_empty() {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.is_empty() {
        steps.push(current);
    }
    steps
}

fn contains_secret_reference(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("secrets.") || lower.contains("secrets[") || lower.contains("tojson(secrets)")
}

#[test]
fn scenario_current_repository_files_use_packages_inflexa_dev_and_keep_preconditions() {
    let root = repo_root();
    let retired_host = concat!("packages.", "inflexa.ai");

    for rel in ["ARCHITECTURE.md", "pixi.toml", "r-sources.toml"] {
        let content = fs::read_to_string(root.join(rel))
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        assert!(
            content.contains("https://packages.inflexa.dev"),
            "{rel} must reference https://packages.inflexa.dev"
        );
    }

    let ls_out = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .current_dir(&root)
        .output()
        .expect("run git ls-files");
    assert!(
        ls_out.status.success(),
        "git ls-files failed: {}",
        String::from_utf8_lossy(&ls_out.stderr)
    );
    let paths: Vec<String> = ls_out
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();

    let mut offenders = Vec::new();
    for rel in paths {
        // Historical archived changes and active change proposals may record the old hostname.
        if rel.starts_with("openspec/changes/") {
            continue;
        }
        let full = root.join(&rel);
        let bytes = fs::read(&full).unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
        if text.contains(retired_host) {
            offenders.push(rel);
        }
    }
    assert!(
        offenders.is_empty(),
        "current repository files must not name the retired channel host: {offenders:?}"
    );

    assert!(
        root.join("openspec/changes/archive/2026-12-13-catalog-lockfile/proposal.md")
            .is_file(),
        "archived OpenSpec change must remain intact"
    );

    let tool_lock_path = root.join("scripts/channel-index/pixi.lock");
    let tool_lock = rattler_lock::LockFile::from_path(&tool_lock_path)
        .expect("parse scripts/channel-index/pixi.lock");
    let default_env = tool_lock
        .environment("default")
        .expect("scripts/channel-index/pixi.lock must define default environment");
    for (platform, pypi_pkgs) in default_env.pypi_packages_by_platform() {
        assert_eq!(
            pypi_pkgs.count(),
            0,
            "channel-index lockfile ({}) must contain zero PyPI packages",
            platform.name()
        );
    }
    let mut saw_rattler_index_platforms = Vec::new();
    for (platform, conda_pkgs) in default_env.conda_packages_by_platform() {
        for pkg in conda_pkgs {
            let bin = pkg
                .as_binary()
                .expect("channel-index lockfile must contain only binary conda packages");
            assert!(
                bin.package_record.sha256.is_some(),
                "locked package {} must carry a sha256 digest",
                bin.package_record.name.as_normalized()
            );
            let url = bin
                .location
                .as_url()
                .expect("locked package location must be a URL");
            let raw = url.as_str();
            assert!(
                !raw.contains("..") && !raw.contains('%'),
                "locked package URL must not contain traversal or percent-encoding: {raw}"
            );
            assert_eq!(
                url.scheme(),
                "https",
                "locked package URL must use https: {raw}"
            );
            assert_eq!(
                url.host_str(),
                Some("conda.anaconda.org"),
                "locked package URL must use conda.anaconda.org: {raw}"
            );
            assert!(
                url.username().is_empty()
                    && url.password().is_none()
                    && url.port().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "locked package URL must not have credentials, port, query, or fragment: {raw}"
            );
            let segments: Vec<&str> = url.path().split('/').collect();
            assert_eq!(
                segments.len(),
                4,
                "locked package path must be /conda-forge/<subdir>/<file>.conda: {raw}"
            );
            assert_eq!(segments[0], "");
            assert_eq!(segments[1], "conda-forge");
            assert!(
                matches!(segments[2], "linux-64" | "linux-aarch64" | "noarch"),
                "unexpected subdir in locked package URL: {raw}"
            );
            assert!(
                segments[3].ends_with(".conda") && !segments[3].is_empty(),
                "locked package filename must end with .conda: {raw}"
            );
            if bin.package_record.name.as_normalized() == "rattler-index" {
                assert_eq!(bin.package_record.version.to_string(), "0.34.12");
                saw_rattler_index_platforms.push(platform.name().to_string());
            }
        }
    }
    saw_rattler_index_platforms.sort();
    assert_eq!(
        saw_rattler_index_platforms,
        vec!["linux-64", "linux-aarch64"],
        "rattler-index 0.34.12 must be locked for linux-64 and linux-aarch64"
    );

    for rel in [
        ".github/workflows/channel-index.yml",
        "scripts/index-channel.sh",
        "scripts/install-rattler-index.sh",
    ] {
        let content = fs::read_to_string(root.join(rel))
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        assert!(
            !content.contains("--disable-precondition-checks"),
            "{rel} must not pass --disable-precondition-checks"
        );
        assert!(
            !content.contains("pixi exec"),
            "{rel} must not invoke unpinned pixi exec"
        );
    }

    let workflow_raw = fs::read_to_string(root.join(".github/workflows/channel-index.yml"))
        .expect("read channel-index.yml");
    let workflow = strip_yaml_comments(&workflow_raw);
    let workflow_lower = workflow.to_ascii_lowercase();
    assert!(
        !workflow_lower.contains("vars.") && !workflow_lower.contains("vars["),
        "channel-index.yml must not read non-secret vars into public logs"
    );
    assert!(
        !workflow_lower.contains("::add-mask::"),
        "channel-index.yml must rely on GitHub secrets.* masking instead of post-hoc ::add-mask::"
    );
    assert!(
        workflow.contains("permissions:\n  contents: read\n"),
        "channel-index.yml must set top-level permissions: contents: read"
    );
    assert!(
        workflow.contains("cancel-in-progress: ${{ github.event_name == 'pull_request' }}"),
        "channel-index.yml must keep main concurrency non-canceling"
    );

    let mut uses_count = 0usize;
    for line in workflow.lines() {
        let trimmed = line.trim();
        let after_uses = trimmed
            .strip_prefix("- uses:")
            .or_else(|| trimmed.strip_prefix("uses:"));
        if let Some(after) = after_uses {
            uses_count += 1;
            let spec = after.trim();
            let (_repo, sha) = spec
                .split_once('@')
                .unwrap_or_else(|| panic!("action uses without @SHA pin: {spec}"));
            assert!(
                sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "action {spec} must be pinned to a 40-character lowercase hex SHA"
            );
        }
    }
    assert!(
        uses_count > 0,
        "expected SHA-pinned action steps in channel-index.yml"
    );

    let jobs = parse_workflow_jobs(&workflow);
    let job_names: Vec<&str> = jobs.keys().map(String::as_str).collect();
    assert_eq!(
        job_names,
        vec!["dry-check", "index", "smoke-live"],
        "unexpected jobs in channel-index.yml"
    );

    let expected_main_if = "    if: github.ref == 'refs/heads/main' && (github.event_name == 'push' || github.event_name == 'workflow_dispatch')";

    for (name, body) in &jobs {
        let steps = parse_job_steps(body);
        let checkout_steps: Vec<&String> = steps
            .iter()
            .filter(|s| s.contains("actions/checkout@"))
            .collect();
        assert_eq!(
            checkout_steps.len(),
            1,
            "job `{name}` must have one actions/checkout step"
        );
        assert!(
            checkout_steps[0].contains("persist-credentials: false"),
            "job `{name}` checkout step must set persist-credentials: false"
        );
        assert!(
            body.lines()
                .any(|l| l.trim().starts_with("timeout-minutes:")),
            "job `{name}` must declare timeout-minutes"
        );
        assert!(
            !body
                .lines()
                .any(|l| l.trim_start().starts_with("permissions:")),
            "job `{name}` must not override top-level permissions"
        );
    }

    let dry_check = jobs.get("dry-check").expect("dry-check job");
    assert!(
        !dry_check
            .lines()
            .any(|l| l.trim().starts_with("environment:")),
        "dry-check must not bind an environment"
    );
    assert!(
        !contains_secret_reference(dry_check),
        "dry-check must not reference secrets"
    );

    let index_job = jobs.get("index").expect("index job");
    assert!(
        index_job.lines().any(|l| l == "    needs: dry-check"),
        "index job must declare needs: dry-check"
    );
    assert!(
        index_job.lines().any(|l| l == expected_main_if),
        "index job must enforce exact main push/workflow_dispatch guard"
    );
    assert!(
        index_job
            .lines()
            .any(|l| l == "    environment: r2-publish"),
        "index job must bind environment: r2-publish"
    );
    let publish_queue = "    concurrency:\n      group: packages-r2-publish\n      cancel-in-progress: false\n      queue: max\n";
    let mut writers = Vec::new();
    for entry in fs::read_dir(root.join(".github/workflows")).expect("workflows") {
        let text = fs::read_to_string(entry.expect("workflow").path()).expect("read workflow");
        for (name, body) in parse_workflow_jobs(&strip_yaml_comments(&text)) {
            // Only this environment has the credentials of the channel.
            if body.contains("    environment: r2-publish\n")
                || body.contains("      name: r2-publish\n")
            {
                assert!(
                    body.contains(publish_queue),
                    "job `{name}` must wait for each other writer of the channel, and must not cancel a job that waits"
                );
                writers.push(name);
            }
        }
    }
    writers.sort();
    assert_eq!(writers, ["index", "promote", "publish"]);
    let index_steps = parse_job_steps(index_job);
    let install_step_idx = index_steps
        .iter()
        .position(|s| s.contains("scripts/install-rattler-index.sh"))
        .expect("index job must have an install-rattler-index.sh step");
    assert!(
        !contains_secret_reference(&index_steps[install_step_idx]),
        "install-rattler-index.sh step must not reference secrets"
    );
    let first_secret_step_idx = index_steps
        .iter()
        .position(|s| contains_secret_reference(s))
        .expect("index job must have a credentialed indexing step");
    assert!(
        install_step_idx < first_secret_step_idx,
        "locked rattler-index install step must run before any step referencing secrets"
    );
    let publish_step = &index_steps[first_secret_step_idx];
    for secret in [
        "secrets.R2_BUCKET",
        "secrets.R2_ACCOUNT_ID",
        "secrets.R2_ACCESS_KEY_ID",
        "secrets.R2_SECRET_ACCESS_KEY",
    ] {
        assert!(
            publish_step.contains(secret),
            "index publish step must read {secret}"
        );
    }

    let smoke_live = jobs.get("smoke-live").expect("smoke-live job");
    assert!(
        smoke_live.lines().any(|l| l == "    needs: index"),
        "smoke-live job must declare needs: index"
    );
    assert!(
        smoke_live.lines().any(|l| l == expected_main_if),
        "smoke-live job must enforce exact main push/workflow_dispatch guard"
    );
    assert!(
        !smoke_live
            .lines()
            .any(|l| l.trim().starts_with("environment:")),
        "smoke-live must not bind an environment"
    );
    assert!(
        !contains_secret_reference(smoke_live),
        "smoke-live must not reference secrets"
    );

    let tmp = TempDir::new().expect("tempdir");
    let fake_bin = tmp.path().join("fake-rattler-index");
    let record_file = tmp.path().join("invocations.log");
    fs::write(
        &fake_bin,
        format!(
            "#!/usr/bin/env bash\ngrep -qx 'write-shards = false' \"$2\" || exit 9\nshift 4\nprintf 'ARGS=%s|EP=%s|REG=%s|STYLE=%s|ACC=%s|AWS=%s|STOK=%s\\n' \"$*\" \"${{S3_ENDPOINT_URL:-}}\" \"${{S3_REGION:-}}\" \"${{S3_ADDRESSING_STYLE:-}}\" \"${{R2_ACCOUNT_ID:-}}\" \"${{AWS_ENDPOINT_URL_S3:-}}\" \"${{S3_SESSION_TOKEN:-}}\" >> {:?}\n",
            record_file
        ),
    )
    .expect("write fake bin");
    #[cfg(unix)]
    {
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).expect("chmod fake bin");
    }

    // The store: the index of the shards of linux-64 has the status `SHARDS`, the patch has `PATCH_STATUS`, and the index of
    // linux-aarch64 has `INDEX` and the marks `REMOVED`. Only the expected URLs get an answer.
    let fake_curl = tmp.path().join("bin/curl");
    fs::create_dir(tmp.path().join("bin")).expect("create bin");
    fs::write(&fake_curl, r#"#!/usr/bin/env bash
channel=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com/valid-bucket
case "${@: -1}" in
  "${channel}/linux-64/repodata_shards.msgpack.zst") printf '%s' "${SHARDS:-404}" ;;
  "${channel}/noarch/repodata_shards.msgpack.zst" | "${channel}/linux-aarch64/repodata_shards.msgpack.zst") printf 404 ;;
  "${channel}/noarch/patches/inflexa.conda") printf '%s' "${PATCH_STATUS:-404}" ;;
  "${channel}/linux-aarch64/repodata.json")
    while [[ "$1" != --output ]]; do shift; done
    printf '{"packages.conda": {}, "removed": [\n  %s\n], "repodata_version": 2}' "${REMOVED:-}" >"$2"
    printf '%s' "${INDEX:-200}"
    ;;
  "${channel}/noarch/repodata.json" | "${channel}/linux-64/repodata.json") printf 404 ;;
  *) exit 6 ;;
esac
"#).expect("write fake curl");
    #[cfg(unix)]
    {
        fs::set_permissions(&fake_curl, fs::Permissions::from_mode(0o755)).expect("chmod curl");
    }

    let index_script = root.join("scripts/index-channel.sh");
    let path_env = format!(
        "{}:{}",
        tmp.path().join("bin").display(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
    );
    let base_index_env = [
        ("RATTLER_INDEX_BIN", fake_bin.to_str().expect("utf8 path")),
        ("R2_BUCKET", "valid-bucket"),
        ("R2_ACCOUNT_ID", "0123456789abcdef0123456789abcdef"),
        ("S3_ACCESS_KEY_ID", "validkey"),
        ("S3_SECRET_ACCESS_KEY", "validsecret"),
    ];

    // Positive s3 invocation derives endpoint, sets path style + auto region, and clears ambient AWS_*/R2_*/S3_SESSION_TOKEN.
    let mut ok_cmd = Command::new("bash");
    ok_cmd
        .arg(&index_script)
        .arg("s3")
        .env_clear()
        .env("PATH", &path_env)
        .env("AWS_ENDPOINT_URL_S3", "https://ambient.invalid")
        .env("S3_SESSION_TOKEN", "ambient-token");
    for (k, v) in base_index_env {
        ok_cmd.env(k, v);
    }
    let ok_out = ok_cmd
        .output()
        .expect("run index-channel.sh s3 positive case");
    assert!(
        ok_out.status.success(),
        "index-channel.sh s3 failed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let recorded = fs::read_to_string(&record_file).expect("read fake invocations");
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(
        lines,
        vec![
            "ARGS=s3 --target-platform noarch -- s3://valid-bucket|EP=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com|REG=auto|STYLE=path|ACC=|AWS=|STOK=",
            "ARGS=s3 --target-platform linux-64 -- s3://valid-bucket|EP=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com|REG=auto|STYLE=path|ACC=|AWS=|STOK=",
            "ARGS=s3 --target-platform linux-aarch64 -- s3://valid-bucket|EP=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com|REG=auto|STYLE=path|ACC=|AWS=|STOK=",
        ]
    );

    fs::remove_file(&record_file).expect("clear invocations log before the patch");
    let out = ok_cmd
        .env("PATCH_STATUS", "200")
        .env("REMOVED", r#""r-demo-1.0-h0_0.conda""#)
        .output()
        .expect("run index-channel.sh s3 with the patch");
    assert!(out.status.success(), "{out:?}");
    let recorded = fs::read_to_string(&record_file).expect("read fake invocations");
    for (line, subdir) in recorded
        .lines()
        .zip(["noarch", "linux-64", "linux-aarch64"])
    {
        let args = format!(
            "ARGS=s3 --target-platform {subdir} --repodata-patch patches/inflexa.conda -- s3://valid-bucket|"
        );
        assert!(line.starts_with(&args), "{line}");
    }
    assert_eq!(recorded.lines().count(), 3);

    fs::remove_file(&record_file).expect("clear invocations log before fs test");
    let dash_dir = tmp.path().join("-chan");
    fs::create_dir(&dash_dir).expect("create leading-dash channel dir");
    let fs_out = Command::new("bash")
        .arg(&index_script)
        .args(["fs", "-chan"])
        .current_dir(tmp.path())
        .env_clear()
        .env("PATH", &path_env)
        .env("RATTLER_INDEX_BIN", &fake_bin)
        .output()
        .expect("run index-channel.sh fs with leading-dash dir");
    assert!(
        fs_out.status.success(),
        "index-channel.sh fs -chan failed: {}",
        String::from_utf8_lossy(&fs_out.stderr)
    );
    let fs_recorded = fs::read_to_string(&record_file).expect("read fs invocations");
    assert!(
        fs_recorded.lines().all(|line| line.contains("-- -chan|")),
        "fs mode must pass `--` before channel dir: {fs_recorded}"
    );

    fs::remove_file(&record_file).expect("clear invocations log before fs refusal");
    fs::create_dir(dash_dir.join("linux-64")).expect("create subdir");
    fs::write(
        dash_dir.join("linux-64/repodata_shards.msgpack.zst"),
        b"shards",
    )
    .expect("write an index of the shards");
    for (args, code, expected_err) in [
        (
            vec!["fs", "-chan"],
            1,
            "error: the channel has an index of the shards: -chan/linux-64/repodata_shards.msgpack.zst",
        ),
        (vec!["s3-check"], 2, "s3-check <s3-uri>"),
        (vec!["s3-uri"], 2, "s3-uri <s3-uri>"),
    ] {
        let out = Command::new("bash")
            .arg(&index_script)
            .args(&args)
            .current_dir(tmp.path())
            .env_clear()
            .env("PATH", &path_env)
            .env("RATTLER_INDEX_BIN", &fake_bin)
            .output()
            .expect("run index-channel.sh");
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(expected_err), "{args:?}: {stderr}");
        assert!(!record_file.exists(), "{args:?} must not index");
    }

    for (label, extra, expected_err) in [
        (
            "relative binary path",
            vec![("RATTLER_INDEX_BIN", "rattler-index")],
            "must be an absolute path",
        ),
        (
            "ambient S3_ENDPOINT_URL rejected in s3 mode",
            vec![("S3_ENDPOINT_URL", "https://attacker.example")],
            "S3_ENDPOINT_URL must not be set",
        ),
        (
            "uppercase account ID rejected",
            vec![("R2_ACCOUNT_ID", "0123456789ABCDEF0123456789ABCDEF")],
            "32-character lowercase hex",
        ),
        (
            "invalid bucket name rejected",
            vec![("R2_BUCKET", "Bad-Bucket-")],
            "not a valid R2 bucket name",
        ),
        (
            "secret with newline rejected",
            vec![("S3_SECRET_ACCESS_KEY", "abc\ndef")],
            "without whitespace or control characters",
        ),
        (
            "index of the shards in the channel",
            vec![("SHARDS", "200")],
            "the channel has an index of the shards: linux-64/repodata_shards.msgpack.zst",
        ),
        (
            "no answer about the index of the shards",
            vec![("SHARDS", "403")],
            "repodata_shards.msgpack.zst failed (HTTP 403)",
        ),
        (
            "marks in the index, and no patch",
            vec![("REMOVED", r#""r-demo-1.0-h0_0.conda""#)],
            "the index of linux-aarch64 has marks of defective builds, and noarch/patches/inflexa.conda is absent",
        ),
        (
            "no answer about the patch",
            vec![("PATCH_STATUS", "403")],
            "noarch/patches/inflexa.conda failed (HTTP 403)",
        ),
        (
            "no answer about the marks",
            vec![("INDEX", "503")],
            "linux-aarch64/repodata.json failed (HTTP 503)",
        ),
    ] {
        if record_file.exists() {
            fs::remove_file(&record_file).expect("clear invocations log before negative case");
        }
        let mut cmd = Command::new("bash");
        cmd.arg(&index_script)
            .arg("s3")
            .env_clear()
            .env("PATH", &path_env);
        for (k, v) in base_index_env {
            cmd.env(k, v);
        }
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("run index-channel.sh negative case");
        assert!(!out.status.success(), "case `{label}` must fail");
        assert!(
            !record_file.exists(),
            "case `{label}` must not invoke rattler-index"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "case `{label}` stderr `{stderr}` missing `{expected_err}`"
        );
        for secret in ["valid-bucket", base_index_env[2].1, base_index_env[4].1] {
            assert!(
                !stderr.contains(secret),
                "case `{label}` shows a secret: {stderr}"
            );
        }
    }

    let smoke_script = root.join("scripts/smoke-channel.sh");
    for (label, arg) in [
        ("empty explicit URL", ""),
        (
            "multiple trailing slashes on https",
            "https://packages.inflexa.dev///",
        ),
        ("double trailing slash on file", "file:///tmp/chan//"),
        ("disallowed external host", "https://example.com"),
        ("plaintext http host", "http://packages.inflexa.dev"),
        ("file traversal", "file:///tmp/../etc"),
    ] {
        let out = Command::new("bash")
            .arg(&smoke_script)
            .arg(arg)
            .output()
            .expect("run smoke-channel.sh negative case");
        assert!(!out.status.success(), "smoke case `{label}` must fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("channel URL must be https://packages.inflexa.dev or file://"),
            "smoke case `{label}` stderr unexpected: `{stderr}`"
        );
    }

    let make_valid_local_channel = |dir: &Path| {
        for subdir in ["noarch", "linux-64", "linux-aarch64"] {
            let sd = dir.join(subdir);
            fs::create_dir_all(&sd).expect("create subdir");
            fs::write(
                sd.join("repodata.json"),
                format!(
                    r#"{{"info":{{"subdir":"{subdir}"}},"packages":{{}},"packages.conda":{{}}}}"#
                ),
            )
            .expect("write repodata.json");
            fs::write(sd.join("repodata.json.zst"), b"zst").expect("write repodata.json.zst");
        }
    };

    let missing_dir = tmp.path().join("smoke-missing");
    make_valid_local_channel(&missing_dir);
    fs::remove_file(missing_dir.join("noarch/repodata.json")).expect("remove repodata.json");
    let out = Command::new("bash")
        .arg(&smoke_script)
        .arg(format!("file://{}", missing_dir.display()))
        .output()
        .expect("run smoke missing repodata");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing ") && stderr.contains("noarch/repodata.json"),
        "unexpected stderr: {stderr}"
    );

    let wrong_subdir_dir = tmp.path().join("smoke-wrong-subdir");
    make_valid_local_channel(&wrong_subdir_dir);
    fs::write(
        wrong_subdir_dir.join("linux-64/repodata.json"),
        r#"{"info":{"subdir":"wrong"},"packages":{},"packages.conda":{}}"#,
    )
    .expect("write wrong subdir repodata");
    let out = Command::new("bash")
        .arg(&smoke_script)
        .arg(format!("file://{}", wrong_subdir_dir.display()))
        .output()
        .expect("run smoke wrong subdir");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("invalid repodata JSON"),
        "unexpected stderr: {stderr}"
    );

    let shards_dir = tmp.path().join("smoke-shards");
    make_valid_local_channel(&shards_dir);
    fs::write(
        shards_dir.join("linux-64/repodata_shards.msgpack.zst"),
        b"shards",
    )
    .expect("write an index of the shards");
    let out = Command::new("bash")
        .arg(&smoke_script)
        .arg(format!("file://{}", shards_dir.display()))
        .output()
        .expect("run smoke with an index of the shards");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("has an index of the shards") && stderr.contains("linux-64"),
        "unexpected stderr: {stderr}"
    );

    let empty_zst_dir = tmp.path().join("smoke-empty-zst");
    make_valid_local_channel(&empty_zst_dir);
    fs::write(empty_zst_dir.join("linux-aarch64/repodata.json.zst"), b"")
        .expect("truncate repodata.json.zst");
    let out = Command::new("bash")
        .arg(&smoke_script)
        .arg(format!("file://{}", empty_zst_dir.display()))
        .output()
        .expect("run smoke empty zst");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing or empty") && stderr.contains("linux-aarch64/repodata.json.zst"),
        "unexpected stderr: {stderr}"
    );
}

fn parse_major_minor_patch(version: &str) -> (u64, u64, u64) {
    let mut parts = version.split('.');
    let major = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("invalid major version in {version:?}"));
    let minor = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("invalid minor version in {version:?}"));
    let patch = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    (major, minor, patch)
}

#[test]
fn scenario_conda_forge_sdist_replacements_and_woff_extras_hold() {
    let root = repo_root();

    // Constrained conda-solved Python packages must declare their bounds in `[dependencies]`.
    let pixi_raw = fs::read_to_string(root.join("pixi.toml")).expect("read pixi.toml");
    let pixi: toml::Value = toml::from_str(&pixi_raw).expect("parse pixi.toml");
    let deps = pixi.get("dependencies").expect("dependencies table");
    let pypi_deps = pixi
        .get("pypi-dependencies")
        .expect("pypi-dependencies table");

    for (name, expected) in [
        ("brotli-python", "*"),
        ("pandas", "<3"),
        ("python-dateutil", "<3"),
        ("mpmath", "<1.4"),
        ("pillow", ">=13"),
        ("statsmodels", ">=0.14.5"),
        ("pyvis", "==0.3.1"),
    ] {
        assert_eq!(
            deps.get(name).and_then(toml::Value::as_str),
            Some(expected),
            "pixi.toml [dependencies] must pin {name} = {expected:?}"
        );
    }
    for moved in ["pandas", "Pillow", "pillow", "statsmodels"] {
        assert!(
            pypi_deps.get(moved).is_none(),
            "pixi.toml [pypi-dependencies] must not duplicate conda-solved bound {moved:?}"
        );
    }

    let lock = rattler_lock::LockFile::from_path(&root.join("pixi.lock")).expect("read pixi.lock");
    let default_env = lock.environment("default").expect("default environment");

    let expected_conda_replacements = [
        "autograd-gamma",
        "blitzgsea",
        "brain-isotopic-distribution",
        "brotli-python",
        "docrep",
        "ecos",
        "fbpca",
        "flowio",
        "loompy",
        "matplotlib-venn",
        "minisom",
        "ms_deisotope",
        "ms_peak_picker",
        "nglview",
        "pims",
        "python-annoy",
        "pyvis",
        "scikit-survival",
    ];

    for plat_name in ["linux-64", "linux-aarch64"] {
        let conda_names: std::collections::BTreeSet<String> = default_env
            .conda_packages_by_platform()
            .find(|(p, _)| p.name().to_string() == plat_name)
            .expect("platform in default conda packages")
            .1
            .filter(|pkg| {
                pkg.location()
                    .as_str()
                    .starts_with("https://conda.anaconda.org/conda-forge/")
            })
            .map(|pkg| pkg.name().as_normalized().to_owned())
            .collect();

        for name in expected_conda_replacements {
            assert!(
                conda_names.contains(name),
                "default ({plat_name}) must lock `{name}` from conda-forge"
            );
        }

        let mut pypi_versions = std::collections::BTreeMap::new();

        let (_, pypi_pkgs) = default_env
            .pypi_packages_by_platform()
            .find(|(p, _)| p.name().to_string() == plat_name)
            .expect("platform in default pypi packages");

        for pkg in pypi_pkgs {
            let name = pkg.name().to_string();
            let version = pkg.version().expect("pypi package version").to_string();
            pypi_versions.insert(name, version);
        }

        assert!(
            pypi_versions.contains_key("zopfli"),
            "default ({plat_name}) must lock `zopfli` for fonttools[woff]"
        );
        assert!(
            parse_major_minor_patch(&pypi_versions["pyro-ppl"]) >= (1, 9, 2)
                || parse_major_minor_patch(&pypi_versions["torch"]) < (2, 16, 0),
            "default ({plat_name}): pyro-ppl before 1.9.2 calls `torch.jit.script`, which torch 2.16.0 does not have"
        );

        let spatialdata = pypi_versions
            .get("spatialdata")
            .expect("spatialdata locked");
        assert!(
            parse_major_minor_patch(spatialdata) >= (0, 9, 0),
            "default ({plat_name}) spatialdata regressed to {spatialdata}"
        );
        let squidpy = pypi_versions.get("squidpy").expect("squidpy locked");
        assert!(
            parse_major_minor_patch(squidpy) >= (1, 8, 3),
            "default ({plat_name}) squidpy regressed to {squidpy}"
        );
        let datamol = pypi_versions.get("datamol").expect("datamol locked");
        assert!(
            parse_major_minor_patch(datamol) >= (0, 13, 0),
            "default ({plat_name}) datamol regressed to {datamol}"
        );
        let sympy = pypi_versions.get("sympy").expect("sympy locked");
        assert_eq!(
            sympy, "1.14.0",
            "default ({plat_name}) sympy must stay on stable 1.14.0, got {sympy}"
        );
    }
}

#[test]
fn scenario_tools_environment_supplies_libx11_for_tk() {
    let root = repo_root();
    let lock = rattler_lock::LockFile::from_path(&root.join("pixi.lock")).expect("read pixi.lock");
    let tools_env = lock.environment("tools").expect("tools environment");

    for plat_name in ["linux-64", "linux-aarch64"] {
        let (_, conda_pkgs) = tools_env
            .conda_packages_by_platform()
            .find(|(p, _)| p.name().to_string() == plat_name)
            .expect("platform in tools conda packages");
        let has_xorg_libx11 = conda_pkgs.into_iter().any(|pkg| {
            pkg.name().as_normalized() == "xorg-libx11"
                && pkg
                    .location()
                    .as_str()
                    .starts_with("https://conda.anaconda.org/conda-forge/")
        });
        assert!(
            has_xorg_libx11,
            "tools ({plat_name}) must lock `xorg-libx11` from conda-forge for tk"
        );
    }

    verify_lock_file(&root.join("pixi.lock")).expect("committed pixi.lock must pass check-lock");
}

#[test]
fn scenario_packages_workflow_and_dag_ci_scripts_enforce_security_and_preconditions() {
    let root = repo_root();

    // 1. Validate SHA-256-locked `scripts/dag-ci/tools/pixi.lock` (`rattler-index`).
    let tools_lock_path = root.join("scripts/dag-ci/tools/pixi.lock");
    let tools_lock = rattler_lock::LockFile::from_path(&tools_lock_path)
        .expect("parse scripts/dag-ci/tools/pixi.lock");
    let default_env = tools_lock
        .environment("default")
        .expect("dag-ci tools lockfile must define default environment");
    for (platform, pypi_pkgs) in default_env.pypi_packages_by_platform() {
        assert_eq!(
            pypi_pkgs.count(),
            0,
            "dag-ci tools lockfile ({}) must contain zero PyPI packages",
            platform.name()
        );
    }
    let mut saw_ri = Vec::new();
    for (platform, conda_pkgs) in default_env.conda_packages_by_platform() {
        for pkg in conda_pkgs {
            let bin = pkg
                .as_binary()
                .expect("dag-ci tools lockfile must contain only binary conda packages");
            assert!(
                bin.package_record.sha256.is_some(),
                "locked tool package {} must carry a sha256 digest",
                bin.package_record.name.as_normalized()
            );
            let url = bin
                .location
                .as_url()
                .expect("locked tool package location must be a URL");
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.host_str(), Some("conda.anaconda.org"));
            assert!(
                url.path().starts_with("/conda-forge/")
                    && !url.as_str().contains("..")
                    && !url.as_str().contains('%'),
                "locked tool package URL must be under conda-forge: {}",
                url.as_str()
            );
            if bin.package_record.name.as_normalized() == "rattler-index" {
                assert_eq!(bin.package_record.version.to_string(), "0.34.12");
                saw_ri.push(platform.name().to_string());
            }
        }
    }
    saw_ri.sort();
    assert_eq!(saw_ri, vec!["linux-64", "linux-aarch64"]);

    // 2. Forbid --disable-precondition-checks, pixi exec, and --force across scripts & workflow.
    for rel in [
        ".github/workflows/packages.yml",
        "scripts/dag-ci/install-publish-tools.sh",
        "scripts/dag-ci/build.sh",
        "scripts/dag-ci/gate.sh",
        "scripts/dag-ci/channel-manifest.sh",
        "scripts/dag-ci/promote.sh",
        "scripts/dag-ci/publish.sh",
        "scripts/dag-ci/smoke-install.sh",
    ] {
        let content = fs::read_to_string(root.join(rel))
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        let stripped = if rel.ends_with(".yml") {
            strip_yaml_comments(&content)
        } else {
            content
                .lines()
                .filter(|l| !l.trim_start().starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(
            !stripped.contains("--disable-precondition-checks"),
            "{rel} must not pass --disable-precondition-checks"
        );
        assert!(
            !stripped.contains("pixi exec"),
            "{rel} must not invoke unpinned pixi exec"
        );
        assert!(
            !stripped.contains("--force"),
            "{rel} must not pass --force to rattler-index"
        );
    }

    // 3. Static security & isolation invariants on `.github/workflows/packages.yml` (D10).
    let workflow_raw =
        fs::read_to_string(root.join(".github/workflows/packages.yml")).expect("read packages.yml");
    let workflow = strip_yaml_comments(&workflow_raw);
    let workflow_lower = workflow.to_ascii_lowercase();
    assert!(
        !workflow_lower.contains("vars.") && !workflow_lower.contains("vars["),
        "packages.yml must not read non-secret vars into public logs"
    );
    assert!(
        !workflow_lower.contains("::add-mask::"),
        "packages.yml must rely on GitHub secrets.* masking instead of ::add-mask::"
    );
    assert!(
        workflow.contains("permissions:\n  contents: read\n"),
        "packages.yml must set top-level permissions: contents: read"
    );

    let mut uses_count = 0usize;
    for line in workflow.lines() {
        let trimmed = line.trim();
        let after_uses = trimmed
            .strip_prefix("- uses:")
            .or_else(|| trimmed.strip_prefix("uses:"));
        if let Some(after) = after_uses {
            uses_count += 1;
            let spec = after.trim();
            // A workflow of this repository has the commit of its caller.
            if spec == "./.github/workflows/acceptance.yml" {
                continue;
            }
            let (_repo, sha) = spec
                .split_once('@')
                .unwrap_or_else(|| panic!("action uses without @SHA pin: {spec}"));
            assert!(
                sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "action {spec} must be pinned to a 40-character lowercase hex SHA"
            );
        }
    }
    assert!(
        uses_count > 0,
        "expected SHA-pinned actions in packages.yml"
    );

    // The second job of each pair takes the steps of the first one through a YAML alias.
    let mut workflow = workflow.to_string();
    for (anchor, next_job) in [
        ("build_arm64_steps", "build-arm64-now"),
        ("catalog_gate_steps", "catalog-gate-arm64"),
    ] {
        let (_, steps) = workflow
            .split_once(&format!("    steps: &{anchor}\n"))
            .expect("the first job of the pair");
        let (steps, _) = steps
            .split_once(&format!("  {next_job}:\n"))
            .expect("the second job of the pair");
        let steps = format!("    steps:\n{steps}");
        workflow = workflow
            .replace(&format!("steps: &{anchor}"), "steps:")
            .replace(&format!("    steps: *{anchor}\n"), &steps);
    }
    let mut jobs = parse_workflow_jobs(&workflow);
    // `publish-dry-run` takes steps of `publish` through YAML aliases.
    let anchors: Vec<(String, String)> = parse_job_steps(&jobs["publish"])
        .into_iter()
        .filter_map(|step| {
            let (anchor, rest) = step.strip_prefix("      - &")?.split_once('\n')?;
            let step = format!("      - {}", rest.trim_start());
            Some((anchor.to_string(), step))
        })
        .collect();
    let dry_run = jobs
        .get_mut("publish-dry-run")
        .expect("publish-dry-run job");
    for (anchor, step) in &anchors {
        *dry_run = dry_run.replace(&format!("      - *{anchor}\n"), step);
    }
    assert!(!dry_run.contains("- *"), "unknown alias: {dry_run}");
    let job_names: Vec<&str> = jobs.keys().map(String::as_str).collect();
    assert_eq!(
        job_names,
        vec![
            "acceptance",
            "build-amd64",
            "build-arm64",
            "build-arm64-now",
            "build-inflexa-pkg-amd64",
            "build-inflexa-pkg-arm64",
            "catalog-gate-amd64",
            "catalog-gate-arm64",
            "changes",
            "passed-gates",
            "plan",
            "precheck",
            "project-install",
            "publish",
            "publish-dry-run",
            "smoke-live",
            "sources",
            "test",
        ],
        "unexpected jobs in packages.yml"
    );

    let plan = jobs.get("plan").expect("plan job");
    assert!(
        plan.contains("--lock r-lock.json"),
        "the plan job must take each R package from the lock"
    );
    for job in ["build-amd64", "build-arm64"] {
        let job = jobs.get(job).expect("builder job");
        assert_eq!(
            job.matches("--lock pixi.lock").count(),
            2,
            "build.sh and gate.sh packages solve against the runtime lock (B2, B5)"
        );
    }

    let gate_calls: Vec<&str> = workflow
        .split("bash scripts/dag-ci/gate.sh ")
        .skip(1)
        .collect();
    assert!(!gate_calls.is_empty(), "packages.yml runs no gate");
    for call in gate_calls {
        let end = call.find("\n\n").unwrap_or(call.len());
        assert!(
            call[..end].contains(" --exceptions check-exceptions.toml "),
            "each gate must accept only the examined failures: gate.sh {}",
            &call[..end]
        );
    }

    // Every container image reference across `scripts/dag-ci/` must be pinned by `@sha256:` (TF5, KF8, KF14),
    // ZERO `chmod 0777` may appear in any DAG CI script (TF9), ZERO `yaml`/`ctypes`/`tarfile`/`zipfile`
    // imports may appear in `scripts/dag-ci/` (C293 Rule 1, C294 Rule 5), and ZERO `built-wheels`/`built-conda`
    // persistent build-output caches may appear in DAG CI production scripts (C295).
    assert!(
        !workflow.contains("python3-yaml"),
        "packages.yml must not install python3-yaml (C294 Rule 5)"
    );
    for rel in [
        "scripts/dag-ci/common.sh",
        "scripts/dag-ci/build.sh",
        "scripts/dag-ci/gate.sh",
        "scripts/dag-ci/channel-manifest.sh",
        "scripts/dag-ci/promote.sh",
        "scripts/dag-ci/publish.sh",
        "scripts/dag-ci/smoke-install.sh",
        "scripts/dag-ci/test.sh",
        "scripts/dag-ci/check-links.py",
        "scripts/dag-ci/compare-ldd.py",
        "scripts/dag-ci/strict_s3_proxy.py",
        "scripts/check-python-imports.py",
    ] {
        let content = fs::read_to_string(root.join(rel))
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                continue;
            }
            assert!(
                !trimmed.contains("chmod 0777") && !trimmed.contains("chmod 777"),
                "{rel} must never use chmod 0777 (TF9): {trimmed}"
            );
            assert!(
                !trimmed.contains("import ctypes")
                    && !trimmed.contains("import tarfile")
                    && !trimmed.contains("import zipfile")
                    && !trimmed.contains("import yaml")
                    && !trimmed.contains("import struct"),
                "{rel} must not import yaml, ctypes, tarfile, zipfile, or struct (C293/C294/KF48): {trimmed}"
            );
            if rel != "scripts/dag-ci/test.sh" {
                assert!(
                    !trimmed.contains("built-wheels/")
                        && !trimmed.contains("/built-wheels")
                        && !trimmed.contains("built-conda/")
                        && !trimmed.contains("/built-conda"),
                    "{rel} must not reference deleted persistent build-output caches (C295): {trimmed}"
                );
            }
            if trimmed.contains("ghcr.io/")
                || trimmed.contains("cgr.dev/")
                || trimmed.contains("python:3.12-slim")
            {
                assert!(
                    trimmed.contains("@sha256:"),
                    "{rel} contains unpinned container image reference: {trimmed}"
                );
            }
        }
    }

    for (name, body) in &jobs {
        // GitHub permits no steps and no time limit in a job that calls a workflow.
        if name == "acceptance" {
            continue;
        }
        let steps = parse_job_steps(body);
        let checkout_steps: Vec<&String> = steps
            .iter()
            .filter(|s| s.contains("actions/checkout@"))
            .collect();
        assert_eq!(
            checkout_steps.len(),
            usize::from(name != "sources"),
            "job `{name}` must have one actions/checkout step, and `sources` needs no file of the repository"
        );
        assert!(
            checkout_steps
                .iter()
                .all(|step| step.contains("persist-credentials: false")),
            "job `{name}` checkout must set persist-credentials: false"
        );
        assert!(
            body.lines()
                .any(|l| l.trim().starts_with("timeout-minutes:")),
            "job `{name}` must declare timeout-minutes"
        );
    }

    // Secret-free jobs: each job except `publish`.
    for (secret_free, body) in &jobs {
        if secret_free == "publish" {
            continue;
        }
        assert!(
            !body.lines().any(|l| l.trim().starts_with("environment:")),
            "job `{secret_free}` must not bind an environment"
        );
        assert!(
            !contains_secret_reference(body),
            "job `{secret_free}` must not reference secrets"
        );
    }

    // The jobs of a pull request must run ONLY on GitHub-hosted runners (never self-hosted).
    for name in ["test", "changes", "project-install"] {
        assert!(
            !jobs.get(name).expect("PR job").contains("self-hosted"),
            "PR job `{name}` must never target self-hosted runners"
        );
    }
    let test_job = jobs.get("test").expect("test job");
    assert!(
        test_job
            .lines()
            .any(|l| l
                == "    if: github.event_name == 'pull_request' || github.event_name == 'push'"),
        "test job must run only on pull_request and push"
    );

    // Self-hosted builder jobs must run ONLY on workflow_dispatch, share per-builder non-canceling
    // concurrency groups, and verify SHA-256 of hosted static musl `inflexa-pkg` artifacts (KF8).
    // `packages_workflow.rs` evaluates the `if` of each job.
    for builder_job in [
        "build-amd64",
        "build-arm64",
        "build-arm64-now",
        "catalog-gate-amd64",
        "catalog-gate-arm64",
    ] {
        let body = jobs.get(builder_job).expect("builder job");
        assert!(
            body.contains("inflexa-builder-") && body.contains("cancel-in-progress: false"),
            "builder job `{builder_job}` must use shared per-builder non-canceling concurrency"
        );
        assert!(
            body.contains("sha256sum --check") && !body.contains("cargo build"),
            "builder job `{builder_job}` must verify hosted inflexa-pkg & inflexa-catalog artifact digests without building rust locally"
        );
        assert!(
            body.contains("bash scripts/dag-ci/gate.sh ")
                && !body.contains("--target base-catalog"),
            "builder job `{builder_job}` must get the base-catalog image for offline check-links.py through gate.sh, not build it itself (Rule 4)"
        );
        assert!(
            body.contains("branch-slug") && body.contains("--branch-slug"),
            "builder job `{builder_job}` must use branch-scoped builder cache directories (C293 Rule 3 / TF13)"
        );
    }
    // `ensure_base_catalog_image` is the one builder of the base-catalog image. The self-hosted
    // builders leave the predefined TARGETARCH empty at a FROM interpolation.
    let common_sh = fs::read_to_string(root.join("scripts/dag-ci/common.sh")).expect("common.sh");
    let gate_sh = fs::read_to_string(root.join("scripts/dag-ci/gate.sh")).expect("gate.sh");
    assert!(
        common_sh.contains("--target base-catalog")
            && common_sh.contains(
                r#"--build-arg "TARGETARCH=$(docker version --format '{{.Server.Arch}}')""#
            ),
        "ensure_base_catalog_image must build the base-catalog stage with the arch of the docker server"
    );
    assert!(
        gate_sh.contains(
            "  ensure_base_catalog_image \"${DEFAULT_BASE_CATALOG_IMAGE}\"\n  docker run --rm \\\n"
        ),
        "run_check_links must build the base-catalog image before it runs check-links.py"
    );
    let precheck_job = jobs.get("precheck").expect("precheck job");
    assert!(
        precheck_job.contains("    runs-on: ubuntu-24.04")
            && precheck_job.contains("scripts/dag-ci/precheck.sh"),
        "the pre-check must run on a hosted runner"
    );
    assert!(
        jobs.get("build-amd64")
            .expect("build-amd64")
            .lines()
            .any(|l| l == "    needs: [plan, precheck, build-inflexa-pkg-amd64]"),
        "build-amd64 must wait for the pre-check"
    );
    for bjob in ["build-amd64", "build-arm64"] {
        let body = jobs.get(bjob).expect("build job");
        assert!(
            body.contains("--lock pixi.lock"),
            "{bjob} must resolve the packages of the runtime from pixi.lock"
        );
        let kept: Vec<(&str, &str)> = body
            .lines()
            .zip(body.lines().skip(1))
            .filter(|(_, line)| line.contains("--kept-outputs"))
            .collect();
        assert!(
            matches!(
                kept.as_slice(),
                [(condition, _)]
                    if condition.trim() == r#"if [[ "${PUBLISH_MODE}" == "dry-run" ]]; then"#
            ),
            "{bjob} must read kept outputs in a dry run only: {kept:?}"
        );
        assert!(
            body.contains("reconciled_manifest_sha256")
                && body.contains("manifest-reconciled.sha256"),
            "{bjob} must export manifest-reconciled.sha256 and its digest (CF55)"
        );
    }
    let publish_job = jobs.get("publish").expect("publish job");
    assert!(
        publish_job.contains("--reconciled-manifest")
            && publish_job.contains("AMD64_RECONCILED_SHA256")
            && publish_job.contains("ARM64_RECONCILED_SHA256"),
        "publish must forward verified --reconciled-manifest specs from both builders (CF55)"
    );
    let cat_gate_job = jobs.get("catalog-gate-amd64").expect("catalog-gate-amd64");
    assert!(
        cat_gate_job.contains("packages-noarch")
            && cat_gate_job.contains("--packages-dir")
            && cat_gate_job.contains("--built-channel")
            && cat_gate_job.contains("--manifest"),
        "catalog-gate-* must receive verified built .conda artifacts with --built-channel (CF16, CF47)"
    );
    assert!(
        !cat_gate_job.contains("--manifest-path"),
        "catalog-gate-* must not pass removed dead --manifest-path flag (KF39)"
    );
    let arm64_job = jobs.get("build-arm64").expect("build-arm64");
    assert!(
        arm64_job
            .lines()
            .any(|l| l == "    needs: [plan, build-amd64, build-inflexa-pkg-arm64]"),
        "build-arm64 must wait for plan, build-amd64, and build-inflexa-pkg-arm64"
    );
    assert!(
        arm64_job.contains("--noarch-manifest"),
        "build-arm64 must verify noarch handoff via --noarch-manifest"
    );
    assert!(
        arm64_job.contains("--plan"),
        "build-arm64 must validate recipes against plan.json (CF02)"
    );

    // `smoke-live` must run on both amd64 and arm64 using the reconciled effective manifest artifact
    // uploaded by `publish` (verified by SHA-256) and skip empty test-prefix (CF07, KF11, KF45, CF49).
    let smoke_job = jobs.get("smoke-live").expect("smoke-live");
    assert!(
        smoke_job.contains("linux-64") && smoke_job.contains("linux-aarch64"),
        "smoke-live must run on both linux-64 and linux-aarch64"
    );
    assert!(
        smoke_job.contains("manifest-effective")
            && smoke_job.contains("EFFECTIVE_MANIFEST_SHA256")
            && !smoke_job.contains("packages-noarch")
            && !smoke_job.contains("packages-linux-64"),
        "smoke-live must download reconciled manifest-effective artifact only, never multi-GB .conda payloads"
    );
    assert!(
        smoke_job.contains("needs.plan.outputs.has_work == 'true'"),
        "smoke-live must skip empty test-prefix dispatches when has_work != true"
    );

    // `publish` job checks: main-only, non-dry-run, r2-publish env, needs catalog-gate-*, non-canceling, tools before secrets, mv staging.
    let publish_job = jobs.get("publish").expect("publish job");
    assert!(
        publish_job.contains("--effective-manifest-out")
            && publish_job.contains("manifest-effective"),
        "publish must emit and upload reconciled manifest-effective for smoke-live (KF45, CF49)"
    );
    assert!(
        publish_job.contains("mv -- \"${src_sd}\"/*.conda"),
        "publish must move (not copy) downloaded .conda archives into staging"
    );
    assert!(
        publish_job.contains("-print -quit") && !publish_job.contains("| grep -q"),
        "publish must use `find -print -quit` instead of `find | grep -q` under pipefail (CF11)"
    );
    assert!(
        publish_job.contains("--plan \"${RUNNER_TEMP}/plan/plan.json\""),
        "publish must pass --plan to verify planned_locked_archives in Phase 1 (CF12)"
    );
    assert!(
        publish_job
            .lines()
            .any(|l| l == "    environment: r2-publish"),
        "publish must bind environment: r2-publish"
    );
    let pub_steps = parse_job_steps(publish_job);
    let tools_idx = pub_steps
        .iter()
        .position(|s| s.contains("scripts/dag-ci/install-publish-tools.sh"))
        .expect("publish must install locked publish tools");
    let first_secret_idx = pub_steps
        .iter()
        .position(|s| contains_secret_reference(s))
        .expect("publish must have a credentialed step");
    assert!(
        tools_idx < first_secret_idx,
        "locked publish tools must be installed before any step referencing secrets"
    );
    for secret in [
        "secrets.R2_BUCKET",
        "secrets.R2_ACCOUNT_ID",
        "secrets.R2_ACCESS_KEY_ID",
        "secrets.R2_SECRET_ACCESS_KEY",
    ] {
        assert!(
            pub_steps[first_secret_idx].contains(secret),
            "publish step must read {secret}"
        );
    }

    // 4. Negative R2 input validation tests on `scripts/dag-ci/publish.sh r2` (no secret leakage, C2).
    let tmp = TempDir::new().expect("tempdir");
    let fake_bin = tmp.path().join("fake-tool");
    let inv_log = tmp.path().join("inv.log");
    fs::write(
        &fake_bin,
        format!("#!/usr/bin/env bash\necho \"$*\" >> {:?}\n", inv_log),
    )
    .expect("write fake bin");
    #[cfg(unix)]
    {
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).expect("chmod fake bin");
    }
    let pkg_dir = tmp.path().join("pkgs");
    fs::create_dir_all(&pkg_dir).expect("create pkgs dir");
    let empty_manifest = tmp.path().join("manifest.sha256");
    fs::write(&empty_manifest, "").expect("write empty manifest");
    let empty_sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let manifest_arg = format!("{empty_sha}:{}", empty_manifest.display());

    let pub_script = root.join("scripts/dag-ci/publish.sh");
    let catalog_bin = env!("CARGO_BIN_EXE_inflexa-catalog");
    let path_env = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
    let base_env = [
        ("R2_BUCKET", "secret-bucket-name"),
        ("R2_ACCOUNT_ID", "0123456789abcdef0123456789abcdef"),
        ("S3_ACCESS_KEY_ID", "secretkeyid"),
        ("S3_SECRET_ACCESS_KEY", "supersecretvalue"),
    ];

    for (label, extra_args, extra_env, needle) in [
        (
            "ambient S3_ENDPOINT_URL rejected in r2 mode",
            vec!["--publish-mode", "production"],
            vec![("S3_ENDPOINT_URL", "https://attacker.example")],
            "S3_ENDPOINT_URL must not be set",
        ),
        (
            "invalid account ID rejected",
            vec!["--publish-mode", "production"],
            vec![("R2_ACCOUNT_ID", "NOT_HEX_ACCOUNT_ID")],
            "32-character lowercase hex",
        ),
        (
            "invalid bucket rejected",
            vec!["--publish-mode", "production"],
            vec![("R2_BUCKET", "Bad_Bucket!")],
            "not a valid bucket name",
        ),
        (
            "whitespace secret rejected",
            vec!["--publish-mode", "production"],
            vec![("S3_SECRET_ACCESS_KEY", "bad\nsecret")],
            "without whitespace or control characters",
        ),
        (
            "test-prefix missing --prefix rejected (C2)",
            vec!["--publish-mode", "test-prefix"],
            vec![],
            "--prefix is required",
        ),
        (
            "production with --prefix rejected (C2)",
            vec!["--publish-mode", "production", "--prefix", "ci/test"],
            vec![],
            "--prefix must be empty",
        ),
        (
            "reserved prefix segment rejected",
            vec!["--publish-mode", "test-prefix", "--prefix", "noarch/sub"],
            vec![],
            "reserved channel segment",
        ),
        (
            "traversal prefix rejected",
            vec!["--publish-mode", "test-prefix", "--prefix", "ci/../escape"],
            vec![],
            "invalid format",
        ),
        (
            "single-dot trailing prefix rejected (KF27)",
            vec!["--publish-mode", "test-prefix", "--prefix", "ci/."],
            vec![],
            "invalid format",
        ),
        (
            "single-dot interior prefix rejected (KF27)",
            vec!["--publish-mode", "test-prefix", "--prefix", "ci/./run1"],
            vec![],
            "invalid format",
        ),
        (
            "missing sources rejected",
            vec!["--publish-mode", "production", "--sources-dir", ""],
            vec![],
            "--sources-dir must be an existing directory",
        ),
        (
            "missing manifest of the sources rejected",
            vec!["--publish-mode", "production", "--sources-manifest", ""],
            vec![],
            "--sources-manifest <sha256>:<path> is required",
        ),
        (
            "missing corrections rejected",
            vec!["--publish-mode", "production", "--corrections", ""],
            vec![],
            "--corrections must be the file corrections.toml",
        ),
    ] {
        let mut cmd = Command::new("bash");
        cmd.arg(&pub_script)
            .arg("r2")
            .arg("--sources-dir")
            .arg(&pkg_dir)
            .args(["--sources-manifest", &manifest_arg])
            .arg("--corrections")
            .arg(root.join("corrections.toml"))
            .args(&extra_args)
            .args(["--packages-dir"])
            .arg(&pkg_dir)
            .args([
                "--manifest",
                &manifest_arg,
                "--inflexa-catalog",
                catalog_bin,
                "--rattler-index",
            ])
            .arg(&fake_bin)
            .env_clear()
            .env("PATH", &path_env);
        for (k, v) in base_env {
            cmd.env(k, v);
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("run publish.sh r2 negative case");
        assert!(!out.status.success(), "case `{label}` must fail");
        assert!(
            !inv_log.exists(),
            "case `{label}` must not invoke rattler-index"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(needle),
            "case `{label}` stderr `{stderr}` missing `{needle}`"
        );
        for secret_val in [
            "secret-bucket-name",
            "0123456789abcdef0123456789abcdef",
            "secretkeyid",
            "supersecretvalue",
            "NOT_HEX_ACCOUNT_ID",
            "Bad_Bucket!",
            "bad\nsecret",
        ] {
            assert!(
                !stderr.contains(secret_val),
                "case `{label}` leaked sensitive value {secret_val:?}: {stderr}"
            );
        }
    }
}

#[test]
fn scenario_ci_rejects_yaml_and_ctypes_imports() {
    let root = repo_root();

    // C294 Rule 5 CI check: `.github/workflows/ci.yml` invokes `scripts/check-python-imports.py`,
    // which passes on the repository and rejects `yaml` and `ctypes` imports (except `yaml` in the
    // files of `YAML_ONLY_EXCEPTIONS`, while still banning `ctypes` even there).
    let ci_yml = fs::read_to_string(root.join(".github/workflows/ci.yml")).expect("read ci.yml");
    assert!(
        ci_yml.contains("python3 -I scripts/check-python-imports.py"),
        "ci.yml must run scripts/check-python-imports.py (C294)"
    );
    let check_py = root.join("scripts/check-python-imports.py");
    let repo_ok = Command::new("python3")
        .args(["-I"])
        .arg(&check_py)
        .args(["--repo-root"])
        .arg(&root)
        .output()
        .expect("run check-python-imports.py on repo");
    assert!(
        repo_ok.status.success(),
        "check-python-imports.py failed on repo: {}",
        String::from_utf8_lossy(&repo_ok.stderr)
    );

    let fake_repo = TempDir::new().expect("fake repo");
    let bad_yaml = fake_repo.path().join("bad_yaml.py");
    fs::write(&bad_yaml, "import yaml\n").expect("write bad_yaml");
    let bad_from_yaml = fake_repo.path().join("bad_from_yaml.py");
    fs::write(&bad_from_yaml, "from yaml.loader import SafeLoader\n").expect("write bad_from_yaml");
    let bad_ctypes = fake_repo.path().join("bad_ctypes.py");
    fs::write(&bad_ctypes, "import ctypes.util\n").expect("write bad_ctypes");
    let bad_dyn = fake_repo.path().join("bad_dyn.py");
    fs::write(&bad_dyn, "m = __import__('ctypes')\n").expect("write bad_dyn");
    let bad_kw = fake_repo.path().join("bad_kw.py");
    fs::write(
        &bad_kw,
        "import importlib\nm = importlib.import_module(name='yaml')\n",
    )
    .expect("write bad_kw");
    let ok_comment = fake_repo.path().join("ok_comment.py");
    fs::write(
        &ok_comment,
        "# import yaml\ns = 'import ctypes'\nimport json\n",
    )
    .expect("write ok_comment");
    let exc_dir = fake_repo.path().join("scripts/base-catalog");
    fs::create_dir_all(&exc_dir).expect("mkdir exc");
    let exc_yaml = exc_dir.join("lock-packages.py");
    fs::write(&exc_yaml, "import yaml\n").expect("write exc_yaml");

    for bad_file in [&bad_yaml, &bad_from_yaml, &bad_ctypes, &bad_dyn, &bad_kw] {
        let res = Command::new("python3")
            .args(["-I"])
            .arg(&check_py)
            .args(["--repo-root"])
            .arg(fake_repo.path())
            .arg(bad_file)
            .output()
            .expect("run check-python-imports negative");
        assert!(
            !res.status.success(),
            "check-python-imports must reject {}",
            bad_file.display()
        );
    }
    for ok_file in [&ok_comment, &exc_yaml] {
        let res = Command::new("python3")
            .args(["-I"])
            .arg(&check_py)
            .args(["--repo-root"])
            .arg(fake_repo.path())
            .arg(ok_file)
            .output()
            .expect("run check-python-imports positive");
        assert!(
            res.status.success(),
            "check-python-imports must allow {}: {}",
            ok_file.display(),
            String::from_utf8_lossy(&res.stderr)
        );
    }
    // Even the sole exception file MUST still be rejected if it imports `ctypes`.
    fs::write(&exc_yaml, "import yaml\nimport ctypes\n").expect("write exc_ctypes");
    let exc_bad = Command::new("python3")
        .args(["-I"])
        .arg(&check_py)
        .args(["--repo-root"])
        .arg(fake_repo.path())
        .arg(&exc_yaml)
        .output()
        .expect("run check-python-imports exc ctypes");
    assert!(
        !exc_bad.status.success(),
        "lock-packages.py must still be rejected for ctypes"
    );
}

fn release_workflow() -> yaml_serde::Value {
    let text = fs::read_to_string(repo_root().join(".github/workflows/release.yml"));
    yaml_serde::from_str(&text.expect("read release.yml")).expect("YAML")
}

fn position_of_run(job: &yaml_serde::Value, script: &str) -> usize {
    let steps = job["steps"].as_sequence().expect("steps");
    steps
        .iter()
        .position(|step| step["run"].as_str().is_some_and(|run| run.contains(script)))
        .unwrap_or_else(|| panic!("no step runs {script}"))
}

#[test]
fn scenario_only_a_job_without_code_of_the_build_can_sign_a_release() {
    let workflow = release_workflow();
    assert_eq!(
        workflow["permissions"],
        yaml_serde::from_str::<yaml_serde::Value>("contents: read").expect("YAML")
    );
    let can_sign = |permissions: &yaml_serde::Value| {
        permissions.is_string()
            || ["id-token", "attestations"]
                .iter()
                .any(|scope| permissions[*scope].as_str() == Some("write"))
    };
    let text = yaml_serde::to_string(&workflow).expect("text");
    assert!(!text.contains("continue-on-error"));
    let mut signers = Vec::new();
    for (name, job) in workflow["jobs"].as_mapping().expect("jobs") {
        if can_sign(&job["permissions"]) {
            signers.push(name.as_str().expect("name"));
        }
        for step in job["steps"].as_sequence().expect("steps") {
            let Some(action) = step["uses"].as_str() else {
                continue;
            };
            let (_, sha) = action.split_once('@').expect("a pin");
            assert!(
                sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "{action}"
            );
        }
    }
    assert_eq!(signers, ["attest"]);

    let actions: Vec<_> = workflow["jobs"]["attest"]["steps"]
        .as_sequence()
        .expect("steps")
        .iter()
        .map(|step| step["uses"].as_str().expect("an action, not a script"))
        .map(|action| action.split('@').next().expect("name"))
        .collect();
    assert_eq!(actions, ["actions/download-artifact", "actions/attest"]);

    let publish = &workflow["jobs"]["publish"];
    let needs = publish["needs"].as_sequence().expect("needs");
    assert!(needs.iter().any(|job| job.as_str() == Some("attest")));
    // `always()` in this condition would start the job after a failed signature.
    assert_eq!(
        publish["if"].as_str(),
        Some("needs.gate.outputs.release == 'true'")
    );
}

const IDENTITY: &str = "--cert-identity https://github.com/inflexa-ai/inflexa-packages/.github/workflows/release.yml@refs/heads/main";

/// Run `script` in a folder with `files` and with the shell code `gh` as the program `gh`. The result
/// is the success of the script and each line of arguments that `gh` got.
fn run_with_gh(flags: &[&str], script: &str, gh: &str, files: &[&str]) -> (bool, String) {
    let bin = tempfile::tempdir().expect("tempdir");
    let program = bin.path().join("gh");
    let log = bin.path().join("log");
    fs::write(&log, "").expect("log");
    fs::write(
        &program,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >>\"${{GH_LOG}}\"\n{gh}\n"),
    )
    .expect("gh");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("mode");
    let dir = tempfile::tempdir().expect("tempdir");
    for file in files {
        fs::write(dir.path().join(file), file).expect("file");
    }
    let path = std::env::var("PATH").expect("PATH");
    let status = Command::new("bash")
        .args(flags)
        .args(["-c", script])
        .current_dir(&dir)
        .env("PATH", format!("{}:{path}", bin.path().display()))
        .env("GH_LOG", &log)
        .env("GITHUB_REPOSITORY", "o/r")
        .env("GITHUB_SHA", "abc")
        .status()
        .expect("bash");
    (status.success(), fs::read_to_string(&log).expect("log"))
}

#[test]
fn scenario_a_failed_signature_stops_the_release() {
    const BINARIES: [&str; 4] = [
        "inflexa-pkg-darwin-arm64",
        "inflexa-pkg-darwin-x64",
        "inflexa-pkg-linux-amd64",
        "inflexa-pkg-linux-arm64",
    ];
    let workflow = release_workflow();
    let publish = &workflow["jobs"]["publish"];
    let check = position_of_run(publish, "gh attestation verify");
    assert!(check < position_of_run(publish, "gh release create"));
    let step = &publish["steps"][check];
    let keys: Vec<_> = step
        .as_mapping()
        .expect("step")
        .keys()
        .map(|key| key.as_str().expect("key"))
        .collect();
    assert_eq!(keys, ["name", "working-directory", "env", "run"]);

    let subjects = &workflow["jobs"]["attest"]["steps"][1]["with"]["subject-path"];
    let subjects: Vec<_> = subjects.as_str().expect("paths").lines().collect();
    assert_eq!(subjects, BINARIES.map(|binary| format!("dist/{binary}")));

    let mut files = BINARIES.to_vec();
    files.extend(["inflexa-pkg-licenses.txt", "SHA256SUMS"]);
    let run_with_refused = |refused: &str| {
        let gh = format!("[ \"$3\" != '{refused}' ]");
        run_with_gh(&["-e"], step["run"].as_str().expect("run"), &gh, &files)
    };
    let expected = BINARIES.map(|binary| {
        format!("attestation verify {binary} --repo o/r {IDENTITY} --source-digest abc\n")
    });
    assert_eq!(run_with_refused("no file"), (true, expected.concat()));
    for binary in BINARIES {
        assert!(!run_with_refused(binary).0, "{binary}");
    }
}

#[test]
fn scenario_the_command_of_the_readme_needs_the_commit_of_the_release() {
    let readme = fs::read_to_string(repo_root().join("README.md")).expect("README.md");
    let part = readme
        .split_once("\n## Examine a binary of a release\n")
        .expect("part")
        .1;
    let command = part.split_once("```bash\n").expect("block").1;
    let command = command.split_once("```\n").expect("end of the block").0;
    let command = command.replace("version=<version>", "version=1.2.3");
    let run = |api: &str, verify: &str| {
        let gh = format!("if [ \"$1\" = api ]; then {api}; else {verify}; fi");
        run_with_gh(&[], &command, &gh, &[])
    };

    let lookup =
        "api repos/inflexa-ai/inflexa-packages/commits/tags/inflexa-pkg-v1.2.3 --jq .sha\n";
    for no_commit in ["exit 1", "exit 0", "echo '{\"status\":\"422\"}'; exit 1"] {
        let result = run(no_commit, "exit 0");
        assert_eq!(result, (false, lookup.to_string()), "{no_commit}");
    }
    let (accepted, log) = run("echo abc", "exit 0");
    let verify = log.strip_prefix(lookup).expect("the lookup comes first");
    let expected = format!(
        "attestation verify inflexa-pkg-linux-amd64 --repo inflexa-ai/inflexa-packages {IDENTITY} --source-digest abc --format json "
    );
    assert!(accepted && verify.starts_with(&expected), "{log}");
    assert!(!run("echo abc", "exit 1").0);
}
