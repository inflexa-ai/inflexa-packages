use std::error::Error as StdError;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use inflexa_catalog::CatalogError;
use inflexa_catalog::lock::{verify_lock_file, verify_lock_str};
use inflexa_catalog::r_sources::{
    MAX_R_SOURCES_BYTES, validate_r_sources_file, validate_r_sources_str,
};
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

fn minimal_valid_tools_lock() -> String {
    format!(
        r#"
version: 7
platforms:
  - name: linux-64
  - name: linux-aarch64
environments:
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
"#
    )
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

    // Spec scenario: Committed `r-sources.toml` validates cleanly.
    let sources = validate_r_sources_file(&root.join("r-sources.toml"))
        .expect("committed r-sources.toml must validate");
    assert_eq!(sources.bioconductor, "3.24");
    assert!(sources.cran.iter().any(|n| n == "WGCNA"));
    assert!(sources.bioc.iter().any(|n| n == "GENIE3"));
    assert!(!sources.bioc.iter().any(|n| n == "WGCNA"));
    assert!(!sources.bioc.iter().any(|n| n == "cosmosR"));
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
    let base = minimal_valid_tools_lock();
    verify_lock_str(&base).expect("minimal valid tools lock must pass");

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

    // Missing `tools` environment is rejected (V7 lockfile).
    let missing_tools = "version: 7\nplatforms: []\nenvironments: {}\npackages: []\n";
    let err = verify_lock_str(missing_tools).expect_err("missing tools environment must fail");
    assert!(matches!(err, CatalogError::Validation(_)), "got: {err}");
    assert!(
        err.to_string()
            .contains("missing required environment `tools`"),
        "got: {err}"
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
        | CatalogError::Usage(_)) => {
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
