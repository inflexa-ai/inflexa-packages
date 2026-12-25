mod json;

use std::fs;
use std::process::Command;

use inflexa_pkg::config::ChannelConfig;
use inflexa_pkg::error::{EXIT_CONFLICT, EXIT_ERROR, EXIT_NETWORK, EXIT_OK, EXIT_USAGE, PkgError};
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
        "fetch",
        "materialize",
        "extract",
        "load-check",
        "elf-audit",
        "sbom",
        "install",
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
    assert!(stdout.contains("--pkg-cache"), "got: {stdout}");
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
    assert!(
        stderr.contains("invalid TOML at line 1, column 1"),
        "a TOML error gives its position only: {stderr}"
    );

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
    assert!(
        err.to_string().contains("invalid TOML at line 1, column 1"),
        "got: {err}"
    );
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
        assert_eq!(err.code(), EXIT_USAGE);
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
        assert_eq!(err.code(), EXIT_USAGE);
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
        assert_eq!(err.code(), EXIT_USAGE);
    }

    // Documented exit code constants stay stable across PkgError variants.
    assert_eq!(
        PkgError::Conflict(Box::new(inflexa_pkg::solve::SolveConflict::new(
            inflexa_pkg::solve::ConflictRoot {
                environment: "default".to_string(),
                platform: "linux-64".to_string(),
                ecosystem: inflexa_pkg::solve::Ecosystem::Conda,
                requested: Vec::new(),
            },
            Vec::new(),
            "x".to_string(),
        )))
        .code(),
        EXIT_CONFLICT
    );
    assert_eq!(
        PkgError::Network {
            target: "r2".to_string(),
            detail: "500".to_string(),
        }
        .code(),
        EXIT_NETWORK
    );
    assert_eq!(PkgError::Solve("boom".to_string()).code(), EXIT_ERROR);
}

const SUBCOMMANDS: [&str; 12] = [
    "solve",
    "fetch",
    "materialize",
    "extract",
    "load-check",
    "elf-audit",
    "sbom",
    "install plan",
    "install build",
    "install lock",
    "install check",
    "install activate",
];

#[test]
fn scenario_schema_without_the_required_arguments() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    for subcommand in SUBCOMMANDS {
        // No required argument and no input file: `--project` names a path that does not exist.
        let mut cmd = Command::new(bin);
        cmd.args(subcommand.split(' ')).arg("--json-schema");
        if subcommand == "solve" {
            cmd.args(["--project", "/nonexistent/project.toml"]);
        }
        let out = cmd.output().expect("run --json-schema");
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_OK)),
            "{subcommand} --json-schema stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let schema: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("schema parses as JSON");
        assert_eq!(
            schema["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{subcommand}: {schema}"
        );
        jsonschema::validator_for(&schema).expect("schema compiles");
        assert_eq!(
            schema["title"].as_str().map(str::to_lowercase),
            subcommand
                .split(' ')
                .next()
                .map(|command| command.replace('-', "") + "result"),
            "{subcommand}: the schema title names the result type"
        );
        let outcomes: Vec<&str> = schema["oneOf"]
            .as_array()
            .expect("oneOf")
            .iter()
            .filter_map(|branch| branch["properties"]["outcome"]["const"].as_str())
            .collect();
        assert!(
            outcomes.contains(&"error"),
            "{subcommand} schema lacks the error outcome: {outcomes:?}"
        );
    }

    // The schema of `solve` is closed, and a conflict always holds `suggestion` and `hint`.
    let out = Command::new(bin)
        .args(["solve", "--json-schema"])
        .output()
        .expect("run solve --json-schema");
    let schema: serde_json::Value = serde_json::from_slice(&out.stdout).expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    let conflict = serde_json::json!({
        "schema": 1,
        "outcome": "conflict",
        "conflict": {
            "root": { "environment": "default", "platform": "linux-64", "ecosystem": "pypi", "requested": [] },
            "solver": "pubgrub",
            "chain": [],
            "reason": "r",
            "suggestion": null,
            "hint": null,
        },
    });
    json::assert_valid("solve", &conflict);
    let mut extra = conflict.clone();
    extra["lock"] = "project.lock".into();
    assert!(
        !validator.is_valid(&extra),
        "a conflict with `lock` must not validate"
    );
    for field in ["suggestion", "hint"] {
        let mut missing = conflict.clone();
        missing["conflict"]
            .as_object_mut()
            .expect("conflict object")
            .remove(field);
        assert!(
            !validator.is_valid(&missing),
            "a conflict without `{field}` must not validate"
        );
    }

    let pin = &schema["$defs"]["Moved"]["properties"]["pin"]["description"];
    let pin = pin.as_str().expect("the schema describes `pin`");
    for limit in ["post-release", "local version"] {
        assert!(pin.contains(limit), "{pin}");
    }
}

#[test]
fn scenario_usage_error_as_a_result() {
    for (args, fragment) in [
        (vec!["solve", "--json", "--no-such-flag"], "--no-such-flag"),
        (vec!["load-check", "--json"], "--prefix"),
        (vec!["materialize", "--json"], "--pkg-cache"),
        (vec!["extract", "--json"], "--out"),
        (vec!["fetch", "--json"], "--out"),
        (vec!["install", "plan", "--json"], "--project"),
        (vec!["install", "activate", "--json"], "--check"),
        (vec!["solve", "--json", "--json-schema"], "--json-schema"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
            .args(&args)
            .output()
            .expect("run usage error");
        assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(fragment), "{args:?} stderr: {stderr}");
        let doc: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("stdout parses as JSON");
        assert_eq!(doc["schema"], 1);
        assert_eq!(doc["outcome"], "error", "{doc}");
        assert_eq!(doc["error"]["class"], "usage", "{doc}");
        assert_eq!(
            doc["error"]["message"].as_str().map(|m| format!("{m}\n")),
            Some(stderr.to_string()),
            "message must equal the stderr text"
        );
        for subcommand in SUBCOMMANDS {
            json::assert_valid(subcommand, &doc);
        }
    }

    // Without `--json`, a usage error keeps an empty stdout.
    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["solve", "--no-such-flag"])
        .output()
        .expect("run usage error");
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(out.stdout.is_empty());
}

#[test]
fn scenario_io_error_as_a_result() {
    let tmp = TempDir::new().expect("tempdir");
    let project = tmp.path().join("project.toml");
    fs::write(&project, "").expect("write project.toml");
    let missing = tmp.path().join("missing.lock");
    let run = json::run_json(
        "solve",
        [
            "--project".as_ref(),
            project.as_os_str(),
            "--base-lock".as_ref(),
            missing.as_os_str(),
            "--output".as_ref(),
            tmp.path().join("project.lock").as_os_str(),
        ],
    );
    assert_eq!(run.code, i32::from(EXIT_ERROR), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "error");
    assert_eq!(run.doc["error"]["class"], "io");
    assert_eq!(run.doc["error"]["target"], missing.display().to_string());
    assert_eq!(
        run.doc["error"]["message"]
            .as_str()
            .map(|m| format!("{m}\n")),
        Some(run.stderr.clone())
    );
}

#[test]
fn scenario_credentials_stay_out_of_an_error_result() {
    // A configuration error names the position of an entry, never its text: a password can
    // hold each character, and an entry without `://` has no URL form to redact.
    let pypi = |entry: &str| format!("[default]\npypi_indexes = [\"{entry}\"]\n");
    for (config_text, position) in [
        (
            pypi("ftp://alice:s3cret@index.example/simple"),
            "`default.pypi_indexes[0]`",
        ),
        (
            pypi("https://alice:s3c/ret@index.example/simple"),
            "`default.pypi_indexes[0]`",
        ),
        (
            pypi("https://alice:s3c#ret@index.example/simple"),
            "`default.pypi_indexes[0]`",
        ),
        (
            pypi("ftp://alice:s3c(ret@index.example/simple"),
            "`default.pypi_indexes[0]`",
        ),
        (
            pypi("ftp://alice:s3c\\\"ret@index.example/simple"),
            "`default.pypi_indexes[0]`",
        ),
        (
            pypi("alice:s3cret@index.example/simple"),
            "`default.pypi_indexes[0]`",
        ),
        (
            "[default]\nconda_channels = [\"alice:s3cret@host/ch\"]\n".to_string(),
            "`default.conda_channels[0]`",
        ),
        (
            "[default]\nconda_channels = [\"alices3cret@host/bioconda\"]\n".to_string(),
            "`default.conda_channels[0]`",
        ),
        (
            "[default]\nr2_channel = \"alice:s3cret@r2.example/ch\"\n".to_string(),
            "`default.r2_channel`",
        ),
        (
            "[tools]\nconda_channels = [\"alice:s3cret@host/bioconda\"]\n".to_string(),
            "`tools.conda_channels[0]`",
        ),
        // The parser quotes a value of a wrong type, and a source line of a syntax error.
        (
            "[default]\npypi_indexes = \"alice:s3cret@index.example/simple\"\n".to_string(),
            "line 2, column 16",
        ),
        (
            "[default]\npypi_indexes = [\"https://alice:s3cret@a.example/simple\",\n".to_string(),
            "line 2, column 57",
        ),
    ] {
        let tmp = TempDir::new().expect("tempdir");
        let project = tmp.path().join("project.toml");
        fs::write(&project, "").expect("write project.toml");
        let config = tmp.path().join("channels.toml");
        fs::write(&config, &config_text).expect("write channels.toml");
        let args = [
            "--project".as_ref(),
            project.as_os_str(),
            "--config".as_ref(),
            config.as_os_str(),
        ];

        let text = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
            .arg("solve")
            .args(args)
            .output()
            .expect("run solve");
        let stderr = String::from_utf8_lossy(&text.stderr);
        assert_eq!(
            text.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "{config_text}: {stderr}"
        );
        assert!(stderr.contains(position), "{config_text}: {stderr}");
        assert!(
            !stderr.contains("s3c") && !stderr.contains("alice"),
            "{config_text}: stderr leaks the credentials: {stderr}"
        );

        let run = json::run_json("solve", args);
        assert_eq!(run.code, i32::from(EXIT_USAGE));
        assert_eq!(run.doc["error"]["class"], "usage");
        let doc = run.doc.to_string();
        assert!(
            !doc.contains("s3c") && !doc.contains("alice"),
            "{config_text}: the result leaks the credentials: {doc}"
        );
    }
}
