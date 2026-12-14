use std::fs;
use std::process::Command;

use inflexa_pkg::config::ChannelConfig;
use inflexa_pkg::error::{
    EXIT_CONFLICT, EXIT_ERROR, EXIT_NETWORK, EXIT_NOT_IMPLEMENTED, EXIT_OK, EXIT_USAGE, PkgError,
};
use inflexa_pkg::project::ProjectManifest;
use tempfile::TempDir;

#[test]
fn scenario_version_and_help_succeed() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");

    let ver = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run inflexa-pkg --version");
    assert_eq!(ver.status.code(), Some(i32::from(EXIT_OK)));
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.contains("inflexa-pkg"), "got: {stdout}");

    let help = Command::new(bin)
        .arg("--help")
        .output()
        .expect("run inflexa-pkg --help");
    assert_eq!(help.status.code(), Some(i32::from(EXIT_OK)));
    let stdout = String::from_utf8_lossy(&help.stdout);
    for expected in [
        "solve",
        "materialize",
        "load-check",
        "elf-audit",
        "sbom",
        "Exit codes:",
    ] {
        assert!(
            stdout.contains(expected),
            "help missing {expected:?}: {stdout}"
        );
    }

    let solve_help = Command::new(bin)
        .args(["solve", "--help"])
        .output()
        .expect("run inflexa-pkg solve --help");
    assert_eq!(solve_help.status.code(), Some(i32::from(EXIT_OK)));
    let stdout = String::from_utf8_lossy(&solve_help.stdout);
    assert!(stdout.contains("--base-lock"), "got: {stdout}");
    assert!(stdout.contains("--project"), "got: {stdout}");
    assert!(stdout.contains("--config"), "got: {stdout}");

    let mat_help = Command::new(bin)
        .args(["materialize", "--help"])
        .output()
        .expect("run inflexa-pkg materialize --help");
    assert_eq!(mat_help.status.code(), Some(i32::from(EXIT_OK)));
    let stdout = String::from_utf8_lossy(&mat_help.stdout);
    assert!(stdout.contains("--lock"), "got: {stdout}");
    assert!(stdout.contains("--pkg-cache"), "got: {stdout}");
    assert!(stdout.contains("--custom-pkgs"), "got: {stdout}");
    assert!(stdout.contains("--env"), "got: {stdout}");
    assert!(stdout.contains("--prefix"), "got: {stdout}");

    let sbom_help = Command::new(bin)
        .args(["sbom", "--help"])
        .output()
        .expect("run inflexa-pkg sbom --help");
    assert_eq!(sbom_help.status.code(), Some(i32::from(EXIT_OK)));
    let stdout = String::from_utf8_lossy(&sbom_help.stdout);
    assert!(stdout.contains("--lockfile"), "got: {stdout}");
    assert!(stdout.contains("--output"), "got: {stdout}");
    assert!(stdout.contains("--platform"), "got: {stdout}");
    assert!(stdout.contains("--environment"), "got: {stdout}");
}

#[test]
fn scenario_reserved_subcommands_exit_with_not_implemented_status() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");

    for (cmd, issue) in [("load-check", "#14"), ("elf-audit", "#14")] {
        let out = Command::new(bin)
            .arg(cmd)
            .output()
            .expect("run reserved subcommand");
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_NOT_IMPLEMENTED)),
            "subcommand {cmd} expected exit code {EXIT_NOT_IMPLEMENTED}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(cmd), "stderr missing {cmd}: {stderr}");
        assert!(stderr.contains(issue), "stderr missing {issue}: {stderr}");
    }
}

#[test]
fn scenario_invalid_cli_usage_and_escaped_diagnostics() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    for (args, expected_fragment) in [
        (vec!["bogus-subcommand"], "Usage:"),
        (vec!["solve", "--unknown-flag"], "Usage:"),
        (
            vec!["solve", "--platform", "not-a-platform"],
            "invalid --platform",
        ),
        (vec!["solve", "--platform", "noarch"], "unsupported"),
        (vec!["solve", "--platform", "win-64"], "unsupported"),
        (vec!["materialize"], "--pkg-cache"),
        (
            vec![
                "materialize",
                "--pkg-cache",
                "cache",
                "--platform",
                "not-a-platform",
            ],
            "invalid --platform",
        ),
        (
            vec![
                "materialize",
                "--pkg-cache",
                "cache",
                "--platform",
                "noarch",
            ],
            "unsupported",
        ),
        (
            vec![
                "materialize",
                "--pkg-cache",
                "cache",
                "--platform",
                "win-64",
            ],
            "unsupported",
        ),
        (
            vec!["materialize", "--pkg-cache", "cache", "--prefix", ""],
            "--prefix",
        ),
        (
            vec![
                "materialize",
                "--pkg-cache",
                "cache",
                "--prefix",
                "/tmp/bad\nprefix",
            ],
            "--prefix",
        ),
    ] {
        let out = Command::new(bin)
            .args(&args)
            .current_dir(tmp.path())
            .output()
            .expect("run invalid CLI args");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "args {args:?} expected exit code {EXIT_USAGE}, stderr: {stderr}"
        );
        assert!(
            stderr.contains(expected_fragment),
            "args {args:?} stderr missing {expected_fragment:?}: {stderr}"
        );
    }

    // Missing input file exits with EXIT_ERROR (1) and formats path without double-escaping.
    let missing = tmp.path().join("missing-project.toml");
    let out = Command::new(bin)
        .args(["solve", "--project"])
        .arg(&missing)
        .output()
        .expect("run solve with missing project");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing-project.toml"),
        "stderr missing path: {stderr}"
    );
    assert!(
        !stderr.contains("\\u{1b}"),
        "path must not be double-escaped: {stderr}"
    );

    // ANSI escape bytes in invalid `--platform` usage errors must be escaped in stderr.
    let out = Command::new(bin)
        .args(["solve", "--platform", "\x1b[31mFAKE\x1b[0m"])
        .current_dir(tmp.path())
        .output()
        .expect("run solve with ANSI platform");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains('\x1b'), "raw ESC leaked: {stderr:?}");
    assert!(stderr.contains("\\u{1b}"), "escaped ESC missing: {stderr}");

    // ANSI escape bytes in malformed config TOML must be escaped in stderr.
    let bad_cfg = tmp.path().join("bad-config.toml");
    fs::write(&bad_cfg, "\"\\u001b[31mFAKE\\u001b[0m\" = 1\n").expect("write bad config");
    let proj = tmp.path().join("project.toml");
    fs::write(&proj, "").expect("write empty project");
    let out = Command::new(bin)
        .args(["solve", "--config"])
        .arg(&bad_cfg)
        .arg("--project")
        .arg(&proj)
        .output()
        .expect("run solve with bad config");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains('\x1b'), "raw ESC leaked: {stderr:?}");
    assert!(stderr.contains("\\u{1b}"), "escaped ESC missing: {stderr}");

    // ANSI escape bytes in malformed project TOML must be escaped in stderr.
    let bad_proj = tmp.path().join("bad-project.toml");
    fs::write(&bad_proj, "\"\\u001b[31mFAKE\\u001b[0m\" = 1\n").expect("write bad project");
    let out = Command::new(bin)
        .args(["solve", "--project"])
        .arg(&bad_proj)
        .output()
        .expect("run solve with bad project");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains('\x1b'), "raw ESC leaked: {stderr:?}");
    assert!(stderr.contains("\\u{1b}"), "escaped ESC missing: {stderr}");

    // ANSI escape bytes in malformed `--base-lock` must be escaped in stderr.
    let bad_lock = tmp.path().join("bad.lock");
    fs::write(
        &bad_lock,
        "version: 7\nplatforms:\n  - name: \"\\x1b[31mFAKE\\x1b[0m\"\nenvironments: {}\npackages: []\n",
    )
    .expect("write bad lock");
    let out = Command::new(bin)
        .args(["solve", "--base-lock"])
        .arg(&bad_lock)
        .arg("--project")
        .arg(&proj)
        .output()
        .expect("run solve with bad lock");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains('\x1b'), "raw ESC leaked: {stderr:?}");
    assert!(stderr.contains("\\u{1b}"), "escaped ESC missing: {stderr}");
}

#[test]
fn scenario_channel_config_isolation_and_optional_r2() {
    // Default config omits R2 and isolates bioconda to tools.
    let default_cfg = ChannelConfig::default();
    assert!(default_cfg.default.r2_channel.is_none());
    assert_eq!(default_cfg.default.conda_channels.len(), 1);
    assert_eq!(default_cfg.tools.conda_channels.len(), 2);

    // Omitted or empty r2_channel adds no channel.
    for toml_str in [
        "[default]\nconda_channels = [\"https://conda.anaconda.org/conda-forge\"]\n",
        "[default]\nconda_channels = [\"https://conda.anaconda.org/conda-forge\"]\nr2_channel = \"\"\n",
        "[default]\nconda_channels = [\"https://conda.anaconda.org/conda-forge\"]\nr2_channel = \"   \"\n",
    ] {
        let cfg = ChannelConfig::from_toml_str(toml_str).expect("valid config");
        assert!(cfg.default.r2_channel.is_none());
    }

    // Non-empty r2_channel parses cleanly.
    let with_r2 =
        ChannelConfig::from_toml_str("[default]\nr2_channel = \"https://packages.inflexa.dev\"\n")
            .expect("valid R2 config");
    assert!(with_r2.default.r2_channel.is_some());

    // `bioconda` in `[default]` is rejected before network access.
    for bad in [
        "[default]\nconda_channels = [\"https://conda.anaconda.org/bioconda\"]\n",
        "[default]\nconda_channels = [\"https://conda.anaconda.org/conda-forge/../bioconda\"]\n",
        "[default]\nconda_channels = [\"bioconda\"]\n",
        "[default]\nr2_channel = \"https://conda.anaconda.org/bioconda\"\n",
    ] {
        let err = ChannelConfig::from_toml_str(bad).expect_err(&format!("config must fail: {bad}"));
        assert!(matches!(err, PkgError::Config(_)), "got: {err}");
        assert!(
            err.to_string().contains("bioconda"),
            "error missing \"bioconda\": {err}"
        );
    }

    // Unsupported URL schemes are rejected.
    for bad in [
        "[default]\nconda_channels = [\"ftp://conda.anaconda.org/conda-forge\"]\n",
        "[default]\npypi_indexes = [\"ftp://pypi.org/simple\"]\n",
    ] {
        let err = ChannelConfig::from_toml_str(bad).expect_err(&format!("must fail: {bad}"));
        assert!(matches!(err, PkgError::Config(_)), "got: {err}");
        assert!(
            err.to_string().contains("unsupported"),
            "error missing \"unsupported\": {err}"
        );
    }

    // Unknown fields in config are rejected.
    let err = ChannelConfig::from_toml_str("extra = 1\n").expect_err("unknown field must fail");
    assert!(matches!(err, PkgError::Config(_)), "got: {err}");
    assert!(err.to_string().contains("unknown field"), "got: {err}");
}

#[test]
fn scenario_project_manifest_validates_env_names_and_specs() {
    let valid = ProjectManifest::from_toml_str(
        r#"
platforms = ["linux-64"]

[dependencies]
r-base = "==4.6.2"

[pypi-dependencies]
polars = ">=1.0"
dask = { version = "*", extras = ["array"] }

[tools.dependencies]
samtools = "==1.22.1"

[envs.legacy_v1]
[envs.legacy_v1.pypi-dependencies]
numpy = "<2.2"
"#,
    )
    .expect("valid project.toml");
    assert_eq!(valid.default_conda.len(), 1);
    assert_eq!(valid.default_pypi.len(), 2);
    assert_eq!(valid.tools_conda.len(), 1);
    assert!(valid.envs.contains_key("legacy_v1"));

    // Unsupported platforms in project.toml fail with exit code 2.
    for bad_plat in ["noarch", "win-64"] {
        let err = ProjectManifest::from_toml_str(&format!("platforms = [\"{bad_plat}\"]\n"))
            .expect_err(&format!("platform {bad_plat} must fail"));
        assert!(matches!(err, PkgError::Project(_)), "got: {err}");
        assert_eq!(err.exit_code(), std::process::ExitCode::from(EXIT_USAGE));
    }

    // Unsafe, reserved (case-insensitive), or case-colliding named environment names fail with exit code 2.
    for bad_name in [
        "../escape",
        "default",
        "Default",
        "tools",
        "TOOLS",
        "a/b",
        "-leading",
        "a..b",
    ] {
        let content = format!("[envs.\"{bad_name}\"]\n");
        let err = ProjectManifest::from_toml_str(&content)
            .expect_err(&format!("env name {bad_name:?} must fail"));
        assert!(matches!(err, PkgError::Project(_)), "got: {err}");
        assert_eq!(err.exit_code(), std::process::ExitCode::from(EXIT_USAGE));
    }
    let colliding = "[envs.legacy]\n[envs.Legacy]\n";
    let err = ProjectManifest::from_toml_str(colliding).expect_err("case collision must fail");
    assert!(matches!(err, PkgError::Project(_)), "got: {err}");
    assert!(err.to_string().contains("collides"), "got: {err}");

    // Unknown fields in detailed PyPI spec are rejected.
    let bad_detail = "[pypi-dependencies]\ndask = { version = \"*\", bogus = true }\n";
    let err = ProjectManifest::from_toml_str(bad_detail).expect_err("unknown field must fail");
    assert!(matches!(err, PkgError::Project(_)), "got: {err}");

    // R packages in `[tools.dependencies]` are rejected at manifest validation time.
    for bad_r in ["r", "r-base", "_r-mutex", "bioconductor-limma"] {
        let manifest = format!("[tools.dependencies]\n{bad_r} = \"*\"\n");
        let err = ProjectManifest::from_toml_str(&manifest)
            .expect_err(&format!("R package {bad_r} in tools must fail"));
        assert!(matches!(err, PkgError::Project(_)), "got: {err}");
        assert!(err.to_string().contains("forbidden"), "got: {err}");
    }

    // Parser-injection attempts, conda channel/URL/subdir/namespace overrides, and PyPI direct URLs/markers fail.
    for bad_manifest in [
        "[dependencies]\nsamtools = \"* [channel=bioconda]\"\n",
        "[dependencies]\nfoo = \"* [url=https://evil.example/linux-64/foo-1.0-0.conda]\"\n",
        "[dependencies]\nfoo = \"* [subdir=noarch]\"\n",
        "[dependencies]\npython = \":evil >=1.0\"\n",
        "[pypi-dependencies]\nnumpy = \"-evil>=1.0\"\n",
        "[pypi-dependencies]\nnumpy = \"[extra]>=1.0; python_version < '2.0'\"\n",
        "[pypi-dependencies]\ndask = { version = \"@ https://evil.example/dask-1.0-py3-none-any.whl\", extras = [\"array\"] }\n",
    ] {
        let err = ProjectManifest::from_toml_str(bad_manifest)
            .expect_err(&format!("injection/bypass must fail: {bad_manifest}"));
        assert!(matches!(err, PkgError::Project(_)), "got: {err}");
        assert_eq!(err.exit_code(), std::process::ExitCode::from(EXIT_USAGE));
    }

    // Documented exit code constants stay stable across PkgError variants.
    assert_eq!(
        PkgError::Conflict {
            environment: "default".to_string(),
            platform: "linux-64".to_string(),
            detail: "x".to_string(),
        }
        .exit_code(),
        std::process::ExitCode::from(EXIT_CONFLICT)
    );
    assert_eq!(
        PkgError::Network {
            target: "r2".to_string(),
            detail: "500".to_string(),
        }
        .exit_code(),
        std::process::ExitCode::from(EXIT_NETWORK)
    );
    assert_eq!(
        PkgError::Solve("boom".to_string()).exit_code(),
        std::process::ExitCode::from(EXIT_ERROR)
    );
}
