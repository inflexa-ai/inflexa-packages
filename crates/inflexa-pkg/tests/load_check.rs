mod common;
mod json;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::write_file;
use inflexa_pkg::error::{EXIT_ERROR, EXIT_OK, EXIT_USAGE, PkgError};
use inflexa_pkg::load_check::{LoadCheckRequest, run_load_check};
use serde_json::json;
use tempfile::TempDir;

#[cfg(unix)]
use common::{RestoreMode, running_as_root, write_executable};

fn write_prefix_record(prefix: &Path, name: &str, version: &str, build: &str, paths: &[&str]) {
    let entries: Vec<serde_json::Value> = paths
        .iter()
        .map(|p| {
            json!({
                "_path": p,
                "path_type": "hardlink"
            })
        })
        .collect();
    let record = json!({
        "name": name,
        "version": version,
        "build": build,
        "build_number": 0,
        "fn": format!("{name}-{version}-{build}.conda"),
        "url": format!("https://conda.anaconda.org/bioconda/linux-64/{name}-{version}-{build}.conda"),
        "files": paths,
        "paths_data": {
            "paths_version": 1,
            "paths": entries
        }
    });
    let file_name = format!("{name}-{version}-{build}.json");
    write_file(
        &prefix.join("conda-meta").join(file_name),
        serde_json::to_string_pretty(&record).expect("serialize prefix record"),
    );
}

/// The record of `google-cloud-sdk` 582.0.0 has 46490 files and about 20 MB.
#[test]
fn scenario_a_package_with_very_many_files_has_its_record_read() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let paths: Vec<String> = (0..80_000)
        .map(|number| format!("share/many/{number:0>100}"))
        .collect();
    let mut paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    paths.push("bin/many");
    write_executable(&prefix.join("bin/many"), "#!/bin/sh\nexit 0\n");
    write_prefix_record(&prefix, "many", "1.0", "0", &paths);
    let record = prefix.join("conda-meta/many-1.0-0.json");
    let size = fs::metadata(record).expect("stat the record").len();
    assert!(size > 20 * 1024 * 1024, "{size}");
    let run = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run load-check");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{stderr}");
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("cli: 1)"), "{stdout}{stderr}");
}

#[cfg(unix)]
#[test]
fn scenario_parallel_python_discovery_env_isolation_and_imports_succeed() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let caller_cwd = tmp.path().join("caller-cwd");
    let log_dir = tmp.path().join("py-logs");
    fs::create_dir_all(&caller_cwd).expect("create caller cwd");
    fs::create_dir_all(&log_dir).expect("create log dir");
    // Decoy file in caller CWD must never be visible in child CWD.
    write_file(
        &caller_cwd.join("alpha.py"),
        "raise RuntimeError('cwd leak')\n",
    );

    let sp = prefix.join("lib/python3.12/site-packages");
    write_file(&sp.join("alpha/__init__.py"), "");
    write_file(&sp.join("beta.py"), "X = 1\n");
    write_file(&sp.join("gamma.cpython-312-x86_64-linux-gnu.so"), "fake");
    // PEP 420 namespace package containing direct `.py`, direct `.so`, and a nested subpackage.
    write_file(&sp.join("google/protobuf/__init__.py"), "");
    write_file(&sp.join("google/helper.py"), "Y = 2\n");
    write_file(
        &sp.join("google/_upb.cpython-312-x86_64-linux-gnu.so"),
        "fake",
    );
    write_file(
        &sp.join("delta-1.0.dist-info/top_level.txt"),
        "delta_mod\nns/sub\n",
    );
    write_file(&sp.join("__pycache__/beta.cpython-312.pyc"), "");
    write_file(&sp.join("sitecustomize.py"), "");
    write_file(&sp.join("numpy.libs/libopenblas.so"), "");

    let fake_python = format!(
        r#"#!/bin/sh
set -eu
for var in LD_LIBRARY_PATH LD_PRELOAD LD_AUDIT PYTHONPATH AWS_SECRET_ACCESS_KEY GITHUB_TOKEN PYTHONUTF8; do
  eval "val=\${{$var:-}}"
  if [ -n "$val" ]; then
    echo "ambient env var leaked: $var=$val" >&2
    exit 99
  fi
done
if [ -f "./alpha.py" ]; then
  echo "child inherited caller CWD" >&2
  exit 98
fi
if [ "$1" != "-c" ]; then
  # Python 2.7 does not know `-I`.
  echo "Unknown option: $1" >&2
  exit 97
fi
mod="$3"
printf '%s\t%s\t%s\n' "$mod" "${{NUMBA_CACHE_DIR:-}}" "${{NUMBA_CPU_NAME:-}}" > "{}/$mod.log"
"#,
        log_dir.display()
    );
    write_executable(&prefix.join("bin/python"), &fake_python);

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .args(["--jobs", "4"])
        .current_dir(&caller_cwd)
        .env("LD_LIBRARY_PATH", "/should/be/stripped")
        .env("LD_AUDIT", "/should/be/stripped")
        .env("PYTHONPATH", "/should/be/stripped")
        .env("AWS_SECRET_ACCESS_KEY", "secret-must-not-leak")
        .env("GITHUB_TOKEN", "ghp_secret")
        .output()
        .expect("run load-check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(stdout.contains("python: 8"), "stdout: {stdout}");

    let mut imported = BTreeSet::new();
    let mut numba_dirs = BTreeSet::new();
    for entry in fs::read_dir(&log_dir).expect("read log dir") {
        let content = fs::read_to_string(entry.expect("entry").path()).expect("read log");
        let parts: Vec<&str> = content.trim_end_matches('\n').split('\t').collect();
        assert_eq!(parts.len(), 3, "unexpected log format: {content:?}");
        imported.insert(parts[0].to_string());
        assert!(!parts[1].is_empty(), "NUMBA_CACHE_DIR must be set");
        numba_dirs.insert(parts[1].to_string());
        #[cfg(target_arch = "aarch64")]
        assert_eq!(
            parts[2], "generic",
            "NUMBA_CPU_NAME must be pinned to generic on aarch64"
        );
    }
    let expected: BTreeSet<String> = [
        "alpha",
        "beta",
        "delta_mod",
        "gamma",
        "google._upb",
        "google.helper",
        "google.protobuf",
        "ns.sub",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(imported, expected);
    assert_eq!(
        numba_dirs.len(),
        expected.len(),
        "each Python worker must receive its own isolated NUMBA_CACHE_DIR"
    );
}

#[cfg(unix)]
#[test]
fn scenario_each_process_writes_into_an_empty_working_directory_of_its_own() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let log_dir = tmp.path().join("logs");
    fs::create_dir_all(&log_dir).expect("create log dir");

    // `requests_cache.install_cache(".pybiomart")` of pybiomart makes such a file at its import.
    let writes = format!(
        r#"#!/bin/sh
set -eu
found="$(ls -A)"
if [ -n "$found" ]; then
  echo "the working directory has files of another process: $found" >&2
  exit 1
fi
echo x > .cache.sqlite
pwd -P > "$(mktemp "{}/cwd.XXXXXX")"
"#,
        log_dir.display()
    );
    let site_packages = prefix.join("lib/python3.12/site-packages");
    write_file(&site_packages.join("alpha.py"), "");
    write_file(&site_packages.join("beta.py"), "");
    write_executable(&prefix.join("bin/python"), &writes);
    for package in ["pkga", "pkgb"] {
        let dir = prefix.join("lib/R/library").join(package);
        write_file(&dir.join("DESCRIPTION"), "Package: x\n");
        write_file(&dir.join("NAMESPACE"), "exportPattern('.')\n");
    }
    write_executable(
        &prefix.join("bin/Rscript"),
        &format!("{writes}cat > /dev/null\nprintf '\\nLOAD_CHECK_R_DONE\\t1\\n' >&2\n"),
    );
    write_prefix_record(&prefix, "tools", "1.0", "0", &["bin/one", "bin/two"]);
    write_executable(&prefix.join("bin/one"), &writes);
    write_executable(&prefix.join("bin/two"), &writes);

    let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .args(["--r-batch-size", "1"])
        .output()
        .expect("run load-check");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_OK)), "{stderr}");

    // The check of a program accepts its exit code 1, thus only the log shows that it wrote.
    let working_dirs: BTreeSet<String> = fs::read_dir(&log_dir)
        .expect("read log dir")
        .map(|entry| fs::read_to_string(entry.expect("entry").path()).expect("read log"))
        .collect();
    assert_eq!(working_dirs.len(), 6, "{working_dirs:?}");
    for dir in &working_dirs {
        assert!(!Path::new(dir.trim_end()).exists(), "{dir} stays");
    }
}

#[cfg(unix)]
#[test]
fn scenario_broken_python_extension_and_bad_top_level_report_failures() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let sp = prefix.join("lib/python3.12/site-packages");
    write_file(&sp.join("healthy/__init__.py"), "");
    write_file(
        &sp.join("broken_ext.cpython-312-x86_64-linux-gnu.so"),
        "fake",
    );
    // Non-UTF-8 top_level.txt must record a CheckFailure (exit 1) without aborting other checks.
    fs::create_dir_all(sp.join("badmeta-1.0.dist-info")).expect("create dist-info");
    fs::write(
        sp.join("badmeta-1.0.dist-info/top_level.txt"),
        [0xffu8, 0xfe, 0x00],
    )
    .expect("write invalid utf8");
    write_file(
        &sp.join("big-1.0.dist-info/top_level.txt"),
        vec![b'a'; 1024 * 1024 + 1],
    );
    // Escaping symlink inside a PEP 420 namespace package must fail containment.
    let outside_pkg = tmp.path().join("outside_pkg");
    write_file(&outside_pkg.join("__init__.py"), "");
    fs::create_dir_all(sp.join("myns")).expect("create myns dir");
    std::os::unix::fs::symlink(&outside_pkg, sp.join("myns/escaped"))
        .expect("create escaping namespace symlink");

    let fake_python = r#"#!/bin/sh
mod="$3"
if [ "$mod" = "broken_ext" ]; then
  echo "ImportError: libmissing_py.so.9: cannot open shared object file: No such file or directory" >&2
  exit 1
fi
exit 0
"#;
    write_executable(&prefix.join("bin/python"), fake_python);

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run load-check");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(stderr.contains("broken_ext"), "stderr: {stderr}");
    assert!(stderr.contains("libmissing_py.so.9"), "stderr: {stderr}");
    let root = fs::canonicalize(&prefix).expect("canonical prefix");
    let line = |target: &str| {
        let start = format!("  [python] {target} ({}): ", root.display());
        stderr
            .lines()
            .find(|line| line.starts_with(&start))
            .unwrap_or_default()
            .to_string()
    };
    let bad_utf8 = line("lib/python3.12/site-packages/badmeta-1.0.dist-info/top_level.txt");
    assert!(
        bad_utf8.ends_with("): read file: invalid utf-8 sequence of 1 bytes from index 0"),
        "stderr: {stderr}"
    );
    assert_eq!(bad_utf8.matches("top_level.txt").count(), 1, "{bad_utf8}");
    assert!(
        line("lib/python3.12/site-packages/big-1.0.dist-info/top_level.txt")
            .ends_with("): read file: larger than 1048576 bytes"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("myns/escaped") && stderr.contains("escapes prefix"),
        "escaping namespace symlink must fail: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_r_more_than_48_namespaces_passes_in_batches_over_stdin() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let log_dir = tmp.path().join("r-batches");
    fs::create_dir_all(&log_dir).expect("create r-batches dir");

    let r_lib = prefix.join("lib/R/library");
    for idx in 1..=100 {
        let pkg = format!("pkg{idx:03}");
        write_file(&r_lib.join(&pkg).join("DESCRIPTION"), "Package: x\n");
        write_file(&r_lib.join(&pkg).join("NAMESPACE"), "exportPattern('.')\n");
    }
    write_file(&r_lib.join("base/DESCRIPTION"), "Package: base\n");
    write_file(
        &r_lib.join("translations/DESCRIPTION"),
        "Package: translations\n",
    );

    let fake_rscript = format!(
        r#"#!/bin/sh
set -eu
for arg in "$@"; do
  if [ "$arg" = "-e" ]; then
    echo "forbidden -e argument passed to Rscript" >&2
    exit 90
  fi
done
if [ "${{R_MAX_NUM_DLLS:-}}" != "1000" ]; then
  echo "missing R_MAX_NUM_DLLS=1000" >&2
  exit 91
fi
if [ -n "${{LD_LIBRARY_PATH:-}}" ] || [ -n "${{AWS_SECRET_ACCESS_KEY:-}}" ]; then
  echo "forbidden env leaked into Rscript" >&2
  exit 92
fi
if [ -z "${{R_LIBS_USER:-}}" ] || [ -e "${{R_LIBS_USER}}" ]; then
  echo "R_LIBS_USER must point to a nonexistent path to block host user libs" >&2
  exit 93
fi
if [ "$(uname -m)" = "arm64" ] || [ "$(uname -m)" = "aarch64" ]; then
  if [ "${{NUMBA_CPU_NAME:-}}" != "generic" ]; then
    echo "NUMBA_CPU_NAME must be generic on arm64/aarch64, got '${{NUMBA_CPU_NAME:-}}'" >&2
    exit 98
  fi
fi
if [ "$1" != "--vanilla" ]; then
  echo "expected --vanilla as first Rscript arg, got $1" >&2
  exit 94
fi
script="$2"
if ! grep -q "loadNamespace(p)" "$script" || ! grep -q "conditionMessage" "$script" || ! grep -q "LOAD_CHECK_R_DONE" "$script"; then
  echo "R driver script missing required hooks" >&2
  exit 95
fi
if grep -q "quietly" "$script"; then
  echo "R driver script must not pass quietly = TRUE" >&2
  exit 96
fi

count=0
batch_file=$(mktemp "{}/batch.XXXXXX")
while IFS= read -r pkg; do
  [ -z "$pkg" ] && continue
  if [ "$pkg" = "translations" ]; then
    echo "translations must not be passed to loadNamespace" >&2
    exit 97
  fi
  count=$((count + 1))
  printf '%s\n' "$pkg" >> "$batch_file"
done

if [ "$count" -gt 48 ]; then
  echo "maximal number of DLLs reached: batch had $count packages (> 48)" >&2
  exit 1
fi
printf '\nLOAD_CHECK_R_DONE\t%d\n' "$count" >&2
"#,
        log_dir.display()
    );
    write_executable(&prefix.join("bin/Rscript"), &fake_rscript);

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .args(["--jobs", "2"])
        .env("LD_LIBRARY_PATH", "/must/be/cleared")
        .env("AWS_SECRET_ACCESS_KEY", "secret")
        .output()
        .expect("run load-check on 101 R namespaces");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(
        stdout.contains("r: 101 in 3 batches"),
        "expected 101 namespaces in 3 batches: {stdout}"
    );

    let mut seen = BTreeSet::new();
    let mut batch_sizes = Vec::new();
    for entry in fs::read_dir(&log_dir).expect("read r batch logs") {
        let content = fs::read_to_string(entry.expect("entry").path()).expect("read batch log");
        let pkgs: Vec<&str> = content.lines().filter(|l| !l.is_empty()).collect();
        assert!(pkgs.len() <= 48, "batch exceeded 48: {}", pkgs.len());
        batch_sizes.push(pkgs.len());
        for pkg in pkgs {
            assert!(seen.insert(pkg.to_string()), "duplicate R package {pkg}");
        }
    }
    batch_sizes.sort_unstable();
    assert_eq!(batch_sizes, vec![5, 48, 48]);
    assert_eq!(seen.len(), 101);
    assert!(seen.contains("base"));
    assert!(!seen.contains("translations"));
}

#[cfg(unix)]
#[test]
fn scenario_r_broken_soname_non_newline_stderr_mid_batch_abort_and_custom_batch_size() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    // 1) Non-newline stderr right before `\nLOAD_CHECK_R_FAIL` + completion sentinel + custom batch size.
    let prefix = tmp.path().join("r_fail");
    let r_lib = prefix.join("lib/R/library");
    for pkg in ["goodA", "goodB", "goodC", "brokenR", "goodD"] {
        write_file(&r_lib.join(pkg).join("DESCRIPTION"), "Package: x\n");
        write_file(&r_lib.join(pkg).join("NAMESPACE"), "exportPattern('.')\n");
    }
    // Invalid R package directory name must fail discovery cleanly.
    write_file(&r_lib.join("bad pkg/DESCRIPTION"), "Package: bad\n");
    write_file(&r_lib.join("bad pkg/NAMESPACE"), "exportPattern('.')\n");

    let batch_log_dir = tmp.path().join("custom-batch-logs");
    fs::create_dir_all(&batch_log_dir).expect("create custom batch log dir");

    let fake_rscript = format!(
        r#"#!/bin/sh
failed=0
count=0
batch_file=$(mktemp "{}/batch.XXXXXX")
while IFS= read -r pkg; do
  [ -z "$pkg" ] && continue
  count=$((count + 1))
  printf '%s\n' "$pkg" >> "$batch_file"
  if [ "$pkg" = "brokenR" ]; then
    printf 'partial C warning with no newline' >&2
    printf '\nLOAD_CHECK_R_FAIL\tbrokenR\tunable to load shared object /opt/env/lib/R/library/brokenR/libs/brokenR.so: libmissing_r.so.4: cannot open shared object file: No such file or directory\n' >&2
    failed=1
  fi
done
printf '\nLOAD_CHECK_R_DONE\t%d\n' "$count" >&2
exit "$failed"
"#,
        batch_log_dir.display()
    );
    write_executable(&prefix.join("bin/Rscript"), &fake_rscript);

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .args(["--r-batch-size", "2"])
        .output()
        .expect("run load-check");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(stderr.contains("brokenR"), "stderr: {stderr}");
    assert!(stderr.contains("libmissing_r.so.4"), "stderr: {stderr}");
    assert!(stderr.contains("bad pkg"), "stderr: {stderr}");

    let mut sizes: Vec<usize> = fs::read_dir(&batch_log_dir)
        .expect("read batch log dir")
        .map(|entry| {
            fs::read_to_string(entry.expect("entry").path())
                .expect("read batch")
                .lines()
                .filter(|l| !l.is_empty())
                .count()
        })
        .collect();
    sizes.sort_unstable();
    assert_eq!(
        sizes,
        vec![1, 2, 2],
        "--r-batch-size 2 must split 5 valid R packages into [1, 2, 2]"
    );

    // 2) Mid-batch `exit 0` (without LOAD_CHECK_R_DONE) must fail the batch.
    let abort_prefix = tmp.path().join("r_abort");
    let abort_lib = abort_prefix.join("lib/R/library");
    for pkg in ["pkgA", "pkgB"] {
        write_file(&abort_lib.join(pkg).join("DESCRIPTION"), "Package: x\n");
        write_file(
            &abort_lib.join(pkg).join("NAMESPACE"),
            "exportPattern('.')\n",
        );
    }
    write_executable(&abort_prefix.join("bin/Rscript"), "#!/bin/sh\nexit 0\n");

    let abort_out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&abort_prefix)
        .output()
        .expect("run load-check on silently aborting Rscript");
    let abort_stderr = String::from_utf8_lossy(&abort_out.stderr);
    assert_eq!(abort_out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        abort_stderr.contains("did not finish all 2 namespaces"),
        "stderr: {abort_stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_cli_checks_use_conda_paths_json_metadata_for_eagle2_and_files_fallback() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("tools");

    write_prefix_record(&prefix, "eagle2", "2.4.1", "h6a68c12_0", &["bin/eagle"]);
    // Conda lifecycle hook scripts (`bin/.*-post-link.sh`, `bin/.*-pre-unlink.sh`) must be skipped.
    write_prefix_record(
        &prefix,
        "gdk-pixbuf",
        "2.42.12",
        "0",
        &[
            "bin/.gdk-pixbuf-post-link.sh",
            "bin/.gdk-pixbuf-pre-unlink.sh",
        ],
    );
    let hook_marker = tmp.path().join("hook-ran");
    write_executable(
        &prefix.join("bin/.gdk-pixbuf-post-link.sh"),
        &format!("#!/bin/sh\ntouch '{}'\nexit 127\n", hook_marker.display()),
    );
    write_executable(
        &prefix.join("bin/.gdk-pixbuf-pre-unlink.sh"),
        &format!("#!/bin/sh\ntouch '{}'\nexit 127\n", hook_marker.display()),
    );
    write_prefix_record(
        &prefix,
        "samtools",
        "1.22.1",
        "h0b41a95_0",
        &[
            "bin/samtools",
            "bin/wgsim",
            "bin/exit2tool",
            "share/man/man1/samtools.1",
        ],
    );
    // Legacy record with empty paths_data.paths falls back to `files`, and Directory entry is skipped.
    let legacy_record = json!({
        "name": "legacytool",
        "version": "1.0",
        "build": "0",
        "build_number": 0,
        "fn": "legacytool-1.0-0.conda",
        "url": "https://conda.anaconda.org/bioconda/linux-64/legacytool-1.0-0.conda",
        "files": ["bin/from_files_fallback"],
        "paths_data": {
            "paths_version": 1,
            "paths": []
        }
    });
    write_file(
        &prefix.join("conda-meta/legacytool-1.0-0.json"),
        serde_json::to_string_pretty(&legacy_record).expect("json"),
    );
    let dir_entry_record = json!({
        "name": "dirpkg",
        "version": "1.0",
        "build": "0",
        "build_number": 0,
        "fn": "dirpkg-1.0-0.conda",
        "url": "https://conda.anaconda.org/bioconda/linux-64/dirpkg-1.0-0.conda",
        "files": ["bin/subdir"],
        "paths_data": {
            "paths_version": 1,
            "paths": [{"_path": "bin/subdir", "path_type": "directory"}]
        }
    });
    write_file(
        &prefix.join("conda-meta/dirpkg-1.0-0.json"),
        serde_json::to_string_pretty(&dir_entry_record).expect("json"),
    );

    write_executable(
        &prefix.join("bin/eagle"),
        r#"#!/bin/sh
if [ -n "${LD_LIBRARY_PATH:-}" ] || [ -n "${PYTHONPATH:-}" ] || [ -n "${AWS_SECRET_ACCESS_KEY:-}" ]; then
  echo "eagle: error while loading shared libraries: env-leaked.so: env leaked into CLI" >&2
  exit 127
fi
echo "Eagle v2.4.1"
exit 0
"#,
    );
    write_executable(
        &prefix.join("bin/samtools"),
        "#!/bin/sh\necho 'samtools 1.22.1'\nexit 0\n",
    );
    write_executable(
        &prefix.join("bin/wgsim"),
        "#!/bin/sh\necho 'Usage: wgsim [options] <in.ref.fa>' >&2\nexit 1\n",
    );
    write_executable(
        &prefix.join("bin/exit2tool"),
        "#!/bin/sh\necho 'usage: exit2tool' >&2\nexit 2\n",
    );
    write_executable(
        &prefix.join("bin/from_files_fallback"),
        "#!/bin/sh\necho 'ok'\nexit 0\n",
    );

    let ok = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .env("LD_LIBRARY_PATH", "/must/be/stripped")
        .env("PYTHONPATH", "/must/be/stripped")
        .env("AWS_SECRET_ACCESS_KEY", "secret")
        .output()
        .expect("run load-check on tools prefix");
    let stdout = String::from_utf8_lossy(&ok.stdout);
    let stderr = String::from_utf8_lossy(&ok.stderr);
    assert_eq!(
        ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(stdout.contains("cli: 5"), "stdout: {stdout}");
    assert!(
        !hook_marker.exists(),
        "conda lifecycle hook scripts under bin/.* must never be executed"
    );

    let run = json::run_json("load-check", ["--prefix".as_ref(), prefix.as_os_str()]);
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "passed", "{}", run.doc);
    assert_eq!(run.doc["prefixes"][0]["cli_binaries_checked"], 5);
    assert_eq!(run.stderr, stdout, "--json moves the report to stderr");

    // Removing `bin/eagle` (even with decoy `bin/eagle2`) fails naming `eagle2` and `bin/eagle`.
    fs::remove_file(prefix.join("bin/eagle")).expect("remove bin/eagle");
    write_executable(&prefix.join("bin/eagle2"), "#!/bin/sh\nexit 0\n");

    let missing = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run load-check with missing bin/eagle");
    let miss_stderr = String::from_utf8_lossy(&missing.stderr);
    assert_eq!(missing.status.code(), Some(i32::from(EXIT_ERROR)));
    let root = fs::canonicalize(&prefix).expect("canonical prefix");
    assert!(
        miss_stderr.lines().any(|line| line
            == format!(
                "  [cli] bin/eagle (package `eagle2`) ({}): installed executable does not exist",
                root.display()
            )),
        "stderr: {miss_stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_broken_cli_soname_long_output_signal_stdout_and_escaping_symlink() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("tools");

    write_prefix_record(
        &prefix,
        "brokenpkg",
        "1.0.0",
        "0",
        &[
            "bin/broken_elf",
            "bin/huge_output_cli",
            "bin/stdout_loader_err",
            "bin/stdout_symbol_err",
            "bin/signal_crash",
            "bin/redacted_loader_err",
            "bin/nonexec_skipped",
            "bin/exit3_passes",
            "bin/escape_link",
        ],
    );
    // Corrupt conda-meta JSON must be recorded as a failure alongside binary failures.
    write_file(&prefix.join("conda-meta/corrupt.json"), "{ not valid json");

    write_executable(
        &prefix.join("bin/broken_elf"),
        r#"#!/bin/sh
echo "broken_elf: error while loading shared libraries: libmissing_cli.so.3: cannot open shared object file: No such file or directory" >&2
exit 127
"#,
    );
    // Banner at byte 0 followed by >140 KiB of output before final loader SONAME error.
    write_executable(
        &prefix.join("bin/huge_output_cli"),
        r#"#!/bin/sh
printf 'Traceback (most recent call last):\n' >&2
dd if=/dev/zero bs=1024 count=150 2>/dev/null | tr '\0' 'A' >&2
printf '\nhuge_output_cli: error while loading shared libraries: liblate_cli.so.8: cannot open shared object file: No such file or directory\n' >&2
exit 1
"#,
    );
    write_executable(
        &prefix.join("bin/stdout_loader_err"),
        "#!/bin/sh\necho 'usage: tool [options]' >&2\necho 'tool: error while loading shared libraries: libstdout.so.2: cannot open shared object file'\nexit 127\n",
    );
    write_executable(
        &prefix.join("bin/stdout_symbol_err"),
        "#!/bin/sh\necho 'tool: symbol lookup error: libstdout1.so.3: undefined symbol: missing_fn'\nexit 1\n",
    );
    write_executable(&prefix.join("bin/signal_crash"), "#!/bin/sh\nkill -9 $$\n");
    write_executable(
        &prefix.join("bin/redacted_loader_err"),
        "#!/bin/sh\necho 'error while loading shared libraries: libcred.so.1 (https://alice:s3cret@index.example/simple)' >&2\nexit 127\n",
    );
    write_file(
        &prefix.join("bin/nonexec_skipped"),
        "#!/bin/sh\nkill -9 $$\n",
    );
    write_executable(
        &prefix.join("bin/exit3_passes"),
        "#!/bin/sh\necho 'usage: exit3_passes' >&2\nexit 3\n",
    );
    std::os::unix::fs::symlink(Path::new("/bin/sh"), prefix.join("bin/escape_link"))
        .expect("create escaping symlink");

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run load-check on broken CLI tools");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));

    let run = json::run_json("load-check", ["--prefix".as_ref(), prefix.as_os_str()]);
    assert_eq!(run.code, i32::from(EXIT_ERROR));
    assert_eq!(run.doc["outcome"], "failed", "{}", run.doc);
    assert_eq!(run.stderr, stderr, "--json keeps the error text on stderr");
    let doc = run.doc.to_string();
    assert!(
        doc.contains("index.example") && !doc.contains("s3cret") && !stderr.contains("s3cret"),
        "the URL credentials of a child process leak: {doc}\nstderr: {stderr}"
    );
    let failures = run.doc["failures"].as_array().expect("failures");
    let broken = failures
        .iter()
        .find(|failure| {
            failure["target"]
                .as_str()
                .is_some_and(|target| target.starts_with("bin/broken_elf"))
        })
        .unwrap_or_else(|| panic!("no failure for bin/broken_elf: {}", run.doc));
    assert_eq!(broken["category"], "cli");
    assert!(
        broken["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("libmissing_cli.so.3")),
        "{broken}"
    );
    for expected in [
        "brokenpkg",
        "bin/broken_elf",
        "libmissing_cli.so.3",
        "bin/huge_output_cli",
        "liblate_cli.so.8",
        "bin/stdout_loader_err",
        "libstdout.so.2",
        "bin/stdout_symbol_err",
        "libstdout1.so.3",
        "bin/signal_crash",
        "terminated by signal",
        "bin/redacted_loader_err",
        "libcred.so.1",
        "bin/escape_link",
        "escapes prefix",
        "corrupt.json",
    ] {
        assert!(
            stderr.contains(expected),
            "stderr missing {expected:?}: {stderr}"
        );
    }
    assert!(
        !stderr.contains("bin/nonexec_skipped"),
        "non-executable bin/* regular file must be skipped: {stderr}"
    );
    assert!(
        !stderr.contains("bin/exit3_passes"),
        "non-zero exit without loader error must pass: {stderr}"
    );

    // Each stderr line after the header is a finding line or an indented child-output line.
    for line in stderr.lines().skip(1) {
        assert!(
            line.starts_with("  [") || line.starts_with("      | "),
            "unexpected stderr line {line:?}: {stderr}"
        );
    }

    // Both streams are reported, and stdout stays on an indented child-output line.
    let indented: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("      | "))
        .collect();
    assert!(
        indented.iter().any(|line| line.contains("libstdout.so.2")),
        "no indented child-output line holds the stdout loader error: {stderr}"
    );
    // A symbol lookup error on stdout with an empty stderr fails.
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("bin/stdout_symbol_err") && line.contains("libstdout1.so.3")),
        "no finding line holds the stdout-only symbol lookup error: {stderr}"
    );
    // Child output stays visible: one indented line holds the truncation marker of the long
    // output, and another holds the late loader error with the absent SONAME.
    assert!(
        indented
            .iter()
            .any(|line| line.contains("...(truncated)...")),
        "no indented child-output line holds the truncation marker: {stderr}"
    );
    assert!(
        indented
            .iter()
            .any(|line| line.contains("error while loading shared libraries: liblate_cli.so.8")),
        "no indented child-output line holds the late loader error: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_unreadable_site_packages_with_newline_name_reports_one_finding_line() {
    use std::os::unix::fs::PermissionsExt;

    // A root user reads a mode 000 directory, so the read error cannot be provoked as root.
    if running_as_root() {
        eprintln!("skipping: mode 000 directories stay readable for root");
        return;
    }

    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let site_packages = prefix.join("lib/python3.12\n  [python] forged/site-packages");
    fs::create_dir_all(&site_packages).expect("create site-packages");
    fs::set_permissions(&site_packages, fs::Permissions::from_mode(0o000))
        .expect("chmod site-packages 000");
    let _restore = RestoreMode(vec![site_packages.clone()]);

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run load-check with unreadable site-packages");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert_eq!(
        stderr.lines().count(),
        2,
        "expected the header and one finding line: {stderr}"
    );
    let finding = stderr.lines().nth(1).expect("finding line");
    assert!(
        finding.starts_with("  [python] lib/python3.12\\n  [python] forged/site-packages (")
            && finding.contains("): list directory: Permission denied"),
        "expected one escaped finding for the unreadable site-packages: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_unreadable_prefix_directory_is_a_finding_and_the_other_prefixes_still_run() {
    use std::os::unix::fs::PermissionsExt;

    if running_as_root() {
        eprintln!("skipping: mode 000 directories stay readable for root");
        return;
    }

    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let locked_prefix = tmp.path().join("locked");
    fs::create_dir_all(locked_prefix.join("lib/python3.12/site-packages")).expect("create lib");
    fs::set_permissions(locked_prefix.join("lib"), fs::Permissions::from_mode(0o000))
        .expect("chmod lib 000");
    let mut _restore = RestoreMode(vec![locked_prefix.join("lib")]);

    let broken_prefix = tmp.path().join("broken");
    write_file(&broken_prefix.join("conda-meta/bad-1.0-0.json"), "{");

    // A listable directory whose entries cannot be stat'ed reaches `PrefixReader::metadata` of an entry.
    let unstatable_prefix = tmp.path().join("unstatable");
    write_file(&unstatable_prefix.join("conda-meta/x-1.0-0.json"), "{}");
    fs::set_permissions(
        unstatable_prefix.join("conda-meta"),
        fs::Permissions::from_mode(0o0444),
    )
    .expect("chmod conda-meta 0444");
    _restore.0.push(unstatable_prefix.join("conda-meta"));

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&locked_prefix)
        .arg("--prefix")
        .arg(&broken_prefix)
        .arg("--prefix")
        .arg(&unstatable_prefix)
        .output()
        .expect("run load-check on a locked, a broken, and an unstatable prefix");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    let line = |category: &str, target: &str, root: &Path| {
        let start = format!("  [{category}] {target} ({})", root.display());
        stderr
            .lines()
            .find(|line| line.starts_with(&start))
            .unwrap_or_default()
            .to_string()
    };
    let locked = fs::canonicalize(&locked_prefix).expect("canonical locked prefix");
    let broken = fs::canonicalize(&broken_prefix).expect("canonical broken prefix");
    let unstatable = fs::canonicalize(&unstatable_prefix).expect("canonical unstatable prefix");

    // The unreadable `lib` is a finding in each category that reads it.
    assert!(
        line("python", "lib", &locked).contains("): list directory: Permission denied"),
        "the unreadable directory must be a finding of `python`: {stderr}"
    );
    let r_line = line("r", "lib/R/library", &locked);
    assert!(
        r_line.contains("): read metadata: Permission denied"),
        "the unreadable directory must be a finding of `r`: {stderr}"
    );
    // The target holds the path, thus the detail does not name it a second time.
    assert_eq!(r_line.matches("lib/R/library").count(), 1, "{r_line}");

    assert!(
        line("cli", "conda-meta/bad-1.0-0.json", &broken).contains("): parse conda PrefixRecord: "),
        "the second prefix must still be checked: {stderr}"
    );
    assert!(
        line("cli", "conda-meta/x-1.0-0.json", &unstatable)
            .contains("): read metadata: Permission denied"),
        "the entry read error must be a finding: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_symlink_loop_in_prefix_directory_is_a_finding_per_category() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    // A symlink loop on a top-level directory fails `metadata` with ELOOP for root too. The loop
    // on `lib` also fails the inspection of `lib/R/library` under the same prefix.
    let loop_lib = tmp.path().join("loop_lib");
    fs::create_dir_all(&loop_lib).expect("create loop_lib");
    std::os::unix::fs::symlink("lib", loop_lib.join("lib")).expect("create lib loop");
    let loop_meta = tmp.path().join("loop_meta");
    fs::create_dir_all(&loop_meta).expect("create loop_meta");
    std::os::unix::fs::symlink("conda-meta", loop_meta.join("conda-meta"))
        .expect("create conda-meta loop");

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&loop_lib)
        .arg("--prefix")
        .arg(&loop_meta)
        .output()
        .expect("run load-check with symlink loops");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert_eq!(
        stderr.lines().count(),
        4,
        "expected the header and three findings: {stderr}"
    );
    for expected in [
        "  [python] lib (",
        "  [r] lib/R/library (",
        "  [cli] conda-meta (",
    ] {
        assert!(
            stderr.contains(expected),
            "stderr missing {expected:?}: {stderr}"
        );
    }
    for expected in [
        "[python] lib (",
        "[r] lib/R/library (",
        "[cli] conda-meta (",
    ] {
        assert!(
            stderr
                .lines()
                .any(|line| line.contains(expected) && line.contains("read metadata")),
            "no finding with `read metadata` for {expected:?}: {stderr}"
        );
    }

    // Within one prefix, the findings keep the order of the text report: cli, python, r.
    let loop_both = tmp.path().join("loop_both");
    fs::create_dir_all(&loop_both).expect("create loop_both");
    std::os::unix::fs::symlink("lib", loop_both.join("lib")).expect("create lib loop");
    std::os::unix::fs::symlink("conda-meta", loop_both.join("conda-meta"))
        .expect("create conda-meta loop");
    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&loop_both)
        .output()
        .expect("run load-check with both loops");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let categories: Vec<&str> = stderr
        .lines()
        .skip(1)
        .filter_map(|line| line.trim_start().split(']').next())
        .collect();
    assert_eq!(
        categories,
        ["[cli", "[python", "[r"],
        "the findings of one prefix are in the order cli, python, r: {stderr}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn scenario_cli_timeout_and_missing_interpreters_fail_with_clear_diagnostics() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    // Python module without bin/python, R namespace without bin/Rscript, and slow CLI binary.
    write_file(&prefix.join("lib/python3.12/site-packages/orphan.py"), "");
    write_file(
        &prefix.join("lib/R/library/orphanR/DESCRIPTION"),
        "Package: orphanR\n",
    );
    write_file(
        &prefix.join("lib/R/library/orphanR/NAMESPACE"),
        "exportPattern('.')\n",
    );
    write_prefix_record(&prefix, "slowpkg", "1.0", "0", &["bin/slow_cli"]);
    write_executable(&prefix.join("bin/slow_cli"), "#!/bin/sh\nexec sleep 10\n");

    // An interpreter and an installed `bin/*` entry that are directories are findings.
    let odd = tmp.path().join("odd");
    write_file(
        &odd.join("lib/R/library/oddR/DESCRIPTION"),
        "Package: oddR\n",
    );
    write_file(
        &odd.join("lib/R/library/oddR/NAMESPACE"),
        "exportPattern('.')\n",
    );
    fs::create_dir_all(odd.join("bin/Rscript")).expect("create bin/Rscript dir");
    write_prefix_record(&odd, "dirpkg", "1.0", "0", &["bin/subdir"]);
    fs::create_dir_all(odd.join("bin/subdir")).expect("create bin/subdir dir");
    let root = fs::canonicalize(&prefix).expect("canonical prefix");
    let odd_root = fs::canonicalize(&odd).expect("canonical odd prefix");

    let mut req =
        LoadCheckRequest::new(vec![prefix, odd], None, 48, Some(2)).expect("valid request");
    req.cli_timeout = Duration::from_millis(200);

    let err = run_load_check(req)
        .await
        .expect_err("expected missing interpreters and timeout to fail");
    assert!(matches!(err, PkgError::LoadCheck(_)), "got: {err}");
    let msg = err.to_string();
    assert!(
        msg.contains("no `bin/python` or `bin/python3` is a regular file inside the prefix"),
        "msg: {msg}"
    );
    let expected_lines = [
        format!(
            "  [r] bin/Rscript ({}): discovered 1 R namespace(s) in `lib/R/library`, but the interpreter does not exist",
            root.display()
        ),
        format!(
            "  [r] bin/Rscript ({}): the interpreter is not a regular file",
            odd_root.display()
        ),
        format!(
            "  [cli] bin/subdir (package `dirpkg`) ({}): installed `bin/*` entry is not a regular file",
            odd_root.display()
        ),
    ];
    for expected in &expected_lines {
        assert!(
            msg.lines().any(|line| line == expected),
            "missing {expected:?}: {msg}"
        );
    }
    assert!(msg.contains("timed out after 200ms"), "msg: {msg}");

    // Hanging R batch must hit `r_batch_timeout` and report the batch label.
    let r_timeout_prefix = tmp.path().join("r_timeout");
    write_file(
        &r_timeout_prefix.join("lib/R/library/hangR/DESCRIPTION"),
        "Package: hangR\n",
    );
    write_file(
        &r_timeout_prefix.join("lib/R/library/hangR/NAMESPACE"),
        "exportPattern('.')\n",
    );
    write_executable(
        &r_timeout_prefix.join("bin/Rscript"),
        "#!/bin/sh\nexec sleep 10\n",
    );
    let mut r_req = LoadCheckRequest::new(vec![r_timeout_prefix], None, 48, Some(1))
        .expect("valid r timeout req");
    r_req.r_batch_timeout = Duration::from_millis(200);
    let r_err = run_load_check(r_req)
        .await
        .expect_err("expected hanging R batch to time out");
    assert!(matches!(r_err, PkgError::LoadCheck(_)), "got: {r_err}");
    let r_msg = r_err.to_string();
    assert!(
        r_msg.contains("batch-1 (hangR..hangR)") && r_msg.contains("timed out after 200ms"),
        "r timeout msg: {r_msg}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_newline_in_file_name_or_recorded_path_cannot_forge_a_finding_line() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("forged");

    // Recorded `bin/*` path, file names of invalid metadata, record values, and an escaping
    // symlink target each hold a newline followed by the text of a finding line.
    write_prefix_record(
        &prefix,
        "evil",
        "1.0",
        "0",
        &["bin/x\n  [cli] eagle (package `eagle2`)"],
    );
    write_file(&prefix.join("conda-meta/bad\n  [cli] meta.json"), "{}");
    fs::write(
        prefix.join("conda-meta/bad_utf8\n  [cli] utf8.json"),
        [0xffu8, 0xfe, 0x00],
    )
    .expect("write invalid utf8 json");
    write_file(
        &prefix.join("conda-meta/variant-1.0-0.json"),
        concat!(
            "{\"paths_data\":{\"paths_version\":1,\"paths\":[{\"_path\":\"bin/x\",",
            "\"path_type\":\"evil\\n  [cli] variant\"}]}}"
        ),
    );
    let sp = prefix.join("lib/python3.12/site-packages");
    fs::create_dir_all(sp.join("evil\n  [python] top.dist-info")).expect("create dist-info dir");
    fs::write(
        sp.join("evil\n  [python] top.dist-info/top_level.txt"),
        [0xffu8, 0xfe, 0x00],
    )
    .expect("write invalid utf8 top_level");
    let outside = tmp.path().join("outside\n  [python] link");
    write_file(&outside.join("__init__.py"), "");
    fs::create_dir_all(sp.join("escaped")).expect("create escaped dir");
    std::os::unix::fs::symlink(&outside, sp.join("escaped/link")).expect("create escaping symlink");

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run load-check with newlines in names, paths, and record values");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    for forged in [
        "\n  [cli] eagle",
        "\n  [cli] meta",
        "\n  [cli] utf8",
        "\n  [cli] variant",
        "\n  [python] top",
        "\n  [python] link",
    ] {
        assert!(
            !stderr.contains(forged),
            "forged finding line {forged:?}: {stderr}"
        );
    }
    for escaped in [
        "bin/x\\n  [cli] eagle",
        "bad\\n  [cli] meta.json",
        "bad_utf8\\n  [cli] utf8.json",
        "evil\\n  [cli] variant",
        "evil\\n  [python] top.dist-info",
        "outside\\n  [python] link",
    ] {
        assert!(
            stderr.contains(escaped),
            "escaped {escaped:?} missing: {stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn scenario_multi_prefix_isolation_and_cli_arg_validation() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let env_prefix = tmp.path().join("opt_env");
    let tools_prefix = tmp.path().join("opt_tools");

    // Each child of each prefix gets the production PATH: the first prefix in the place of
    // `/opt/env`, and the later prefixes in the place of `/opt/tools`, last.
    let env_path = tmp.path().join("env-path");
    let tools_path = tmp.path().join("tools-path");
    write_prefix_record(&env_prefix, "envpkg", "1.0", "0", &["bin/env_tool"]);
    write_executable(
        &env_prefix.join("bin/env_tool"),
        &format!(
            "#!/bin/sh\nprintf '%s' \"$PATH\" > '{}'\n",
            env_path.display()
        ),
    );
    write_prefix_record(&tools_prefix, "toolspkg", "1.0", "0", &["bin/tools_bin"]);
    write_executable(
        &tools_prefix.join("bin/tools_bin"),
        &format!(
            "#!/bin/sh\nprintf '%s' \"$PATH\" > '{}'\n",
            tools_path.display()
        ),
    );

    let ok = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&env_prefix)
        .arg("--prefix")
        .arg(&tools_prefix)
        .output()
        .expect("run multi-prefix load-check");
    let stdout = String::from_utf8_lossy(&ok.stdout);
    let stderr = String::from_utf8_lossy(&ok.stderr);
    assert_eq!(
        ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(stdout.contains("opt_env"), "stdout: {stdout}");
    assert!(stdout.contains("opt_tools"), "stdout: {stdout}");
    let production_path = format!(
        "{}/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:{}/bin",
        fs::canonicalize(&env_prefix)
            .expect("canonical env")
            .display(),
        fs::canonicalize(&tools_prefix)
            .expect("canonical tools")
            .display(),
    );
    for marker in [&env_path, &tools_path] {
        assert_eq!(
            fs::read_to_string(marker).expect("read the PATH of a child"),
            production_path
        );
    }

    // A prefix path with the PATH separator cannot go into the PATH of a child.
    let colon_prefix = tmp.path().join("has:colon");
    fs::create_dir_all(&colon_prefix).expect("create colon prefix");
    let colon = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&env_prefix)
        .arg("--prefix")
        .arg(&colon_prefix)
        .output()
        .expect("run load-check with a colon in a prefix path");
    let colon_err = String::from_utf8_lossy(&colon.stderr);
    assert_eq!(
        colon.status.code(),
        Some(i32::from(EXIT_USAGE)),
        "{colon_err}"
    );
    assert!(colon_err.contains("cannot hold `:`"), "{colon_err}");

    for (bad_args, expected_fragment) in [
        (vec!["load-check".to_string()], "--prefix"),
        (
            vec![
                "load-check".to_string(),
                "--prefix".to_string(),
                env_prefix.display().to_string(),
                "--r-batch-size".to_string(),
                "0".to_string(),
            ],
            "--r-batch-size",
        ),
        (
            vec![
                "load-check".to_string(),
                "--prefix".to_string(),
                env_prefix.display().to_string(),
                "--jobs".to_string(),
                "0".to_string(),
            ],
            "--jobs",
        ),
        (
            vec![
                "load-check".to_string(),
                "--prefix".to_string(),
                env_prefix.display().to_string(),
                "--jobs".to_string(),
                "999999".to_string(),
            ],
            "at most",
        ),
    ] {
        let out = Command::new(bin)
            .args(&bad_args)
            .output()
            .expect("run invalid load-check args");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_USAGE)),
            "args {bad_args:?} expected EXIT_USAGE; stderr={err}"
        );
        assert!(
            err.contains(expected_fragment),
            "args {bad_args:?} stderr missing {expected_fragment:?}: {err}"
        );
    }

    let file_path = tmp.path().join("regular-file");
    write_file(&file_path, "x");
    let not_dir = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&file_path)
        .output()
        .expect("run load-check on regular file");
    assert_eq!(not_dir.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&not_dir.stderr).contains("is not a directory"),
        "stderr: {}",
        String::from_utf8_lossy(&not_dir.stderr)
    );

    let missing = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(tmp.path().join("missing"))
        .output()
        .expect("run load-check on missing dir");
    assert_eq!(missing.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("No such file or directory"),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

#[cfg(unix)]
#[test]
fn scenario_dangling_symlinks_are_findings_and_not_silent_skips() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let absent = tmp.path().join("absent");
    let dangling = |link: &Path| {
        std::os::unix::fs::symlink(&absent, link).expect("create dangling symlink");
    };

    // The healthy module and tool pass, so the findings are the dangling symlinks only.
    let env_root = tmp.path().join("env");
    let sp = env_root.join("lib/python3.12/site-packages");
    write_file(&sp.join("good/__init__.py"), "");
    write_file(&sp.join("y-1.0.dist-info/top_level.txt"), "good\n");
    // A dangling interpreter is a finding, and the search goes on to the next name.
    let python3_ran = tmp.path().join("python3-ran");
    write_executable(
        &env_root.join("bin/python3"),
        &format!("#!/bin/sh\n: > '{}'\nexit 0\n", python3_ran.display()),
    );
    write_prefix_record(&env_root, "toolpkg", "1.0", "0", &["bin/tool"]);
    write_executable(&env_root.join("bin/tool"), "#!/bin/sh\nexit 0\n");
    dangling(&env_root.join("bin/python"));
    dangling(&env_root.join("conda-meta/dangling-1.0-0.json"));
    fs::create_dir_all(sp.join("pkg")).expect("create package dir");
    dangling(&sp.join("pkg/__init__.py"));
    dangling(&sp.join("foo.cpython-312-x86_64-linux-gnu.so"));
    dangling(&sp.join("bar.py"));
    fs::create_dir_all(sp.join("x-1.0.dist-info")).expect("create dist-info dir");
    dangling(&sp.join("x-1.0.dist-info/top_level.txt"));
    fs::create_dir_all(env_root.join("lib/python3.13")).expect("create lib/python3.13");
    dangling(&env_root.join("lib/python3.13/site-packages"));
    let r_lib = env_root.join("lib/R/library");
    write_file(&r_lib.join("pkgd/NAMESPACE"), "exportPattern('.')\n");
    dangling(&r_lib.join("pkgd/DESCRIPTION"));
    write_file(&r_lib.join("pkgn/DESCRIPTION"), "Package: pkgn\n");
    dangling(&r_lib.join("pkgn/NAMESPACE"));
    dangling(&r_lib.join("danglingpkg"));
    write_file(&r_lib.join("goodR/DESCRIPTION"), "Package: goodR\n");
    write_file(&r_lib.join("goodR/NAMESPACE"), "exportPattern('.')\n");
    dangling(&env_root.join("bin/Rscript"));

    // A dangling directory of a prefix is a finding in each category that reads it.
    let broken_root = tmp.path().join("broken");
    fs::create_dir_all(&broken_root).expect("create broken prefix");
    dangling(&broken_root.join("lib"));
    dangling(&broken_root.join("conda-meta"));

    let env = fs::canonicalize(&env_root).expect("canonical env prefix");
    let broken = fs::canonicalize(&broken_root).expect("canonical broken prefix");
    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&env)
        .arg("--prefix")
        .arg(&broken)
        .output()
        .expect("run load-check on dangling symlinks");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let findings: BTreeSet<String> = stderr.lines().skip(1).map(str::to_string).collect();
    let finding = |category: &str, root: &Path, target: &str| {
        format!(
            "  [{category}] {target} ({}): read metadata: dangling symlink on the path",
            root.display()
        )
    };
    let expected: BTreeSet<String> = [
        finding("python", &env, "bin/python"),
        finding("python", &env, "lib/python3.12/site-packages/bar.py"),
        finding(
            "python",
            &env,
            "lib/python3.12/site-packages/foo.cpython-312-x86_64-linux-gnu.so",
        ),
        finding(
            "python",
            &env,
            "lib/python3.12/site-packages/pkg/__init__.py",
        ),
        finding(
            "python",
            &env,
            "lib/python3.12/site-packages/x-1.0.dist-info/top_level.txt",
        ),
        finding("python", &env, "lib/python3.13/site-packages"),
        finding("r", &env, "bin/Rscript"),
        finding("r", &env, "lib/R/library/danglingpkg"),
        finding("r", &env, "lib/R/library/pkgd/DESCRIPTION"),
        finding("r", &env, "lib/R/library/pkgn/NAMESPACE"),
        finding("cli", &env, "conda-meta/dangling-1.0-0.json"),
        finding("cli", &broken, "conda-meta"),
        finding("python", &broken, "lib"),
        finding("r", &broken, "lib/R/library"),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        findings,
        expected,
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr: {stderr}"
    );
    assert!(
        python3_ran.exists(),
        "`bin/python3` must run after the dangling `bin/python`"
    );
}

/// The code of a module can shut the folder for temporary files, and the next phase of the check needs
/// it. The error of that phase is a failure of the package only beside another failure.
#[cfg(unix)]
#[test]
fn a_failed_module_stays_when_the_phase_after_it_cannot_start() {
    if running_as_root() {
        eprintln!("skipping: mode 000 directories stay writable for root");
        return;
    }
    let phase = "<load-check-r-script>";
    for (exit, expected, absent) in [
        (
            1,
            &["[python] broken ", "[r] bin/Rscript ", phase][..],
            None,
        ),
        (0, &[phase][..], Some("[r] bin/Rscript ")),
    ] {
        let tmp = TempDir::new().expect("tempdir");
        let (prefix, shut) = (tmp.path().join("env"), tmp.path().join("shut"));
        fs::create_dir(&shut).expect("create shut");
        write_file(
            &prefix.join("lib/python3.12/site-packages/broken/__init__.py"),
            "",
        );
        let library = prefix.join("lib/R/library/demo");
        write_file(&library.join("DESCRIPTION"), "Package: demo\n");
        write_file(&library.join("NAMESPACE"), "");
        let python = format!("#!/bin/sh\nchmod 0000 '{}'\nexit {exit}\n", shut.display());
        write_executable(&prefix.join("bin/python"), &python);
        write_executable(&prefix.join("bin/Rscript"), "#!/bin/sh\nexit 0\n");
        let _restore = RestoreMode(vec![shut.clone()]);

        let out = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
            .args(["load-check", "--prefix"])
            .arg(&prefix)
            .env("TMPDIR", &shut)
            .output()
            .expect("run load-check");
        let stderr = String::from_utf8_lossy(&out.stderr);
        for part in expected {
            assert!(stderr.contains(part), "{exit}, {part}: {stderr}");
        }
        if let Some(part) = absent {
            assert!(!stderr.contains(part), "{exit}, {part}: {stderr}");
        }
    }
}

#[cfg(unix)]
fn run_load_check_cli(prefixes: &[&Path], pkg_cache: Option<&Path>) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"));
    cmd.arg("load-check");
    for prefix in prefixes {
        cmd.arg("--prefix").arg(prefix);
    }
    if let Some(cache) = pkg_cache {
        cmd.arg("--pkg-cache").arg(cache);
    }
    cmd.output().expect("run load-check")
}

// A prefix whose interpreter, module, and `bin/*` entry are symlinks into a separate package
// cache, and whose `conda-meta` record is a regular file, as `materialize` makes them in symlink
// mode.
#[cfg(unix)]
fn prefix_linked_into_cache(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let prefix = root.join("env");
    let cache = root.join("pkg-cache");
    write_prefix_record(&prefix, "toolpkg", "1.0", "0", &["bin/tool"]);
    let entries = [
        ("bin/python", "python-3.12-0/bin/python"),
        (
            "lib/python3.12/site-packages/alpha.py",
            "alpha-1.0-0/lib/python3.12/site-packages/alpha.py",
        ),
        ("bin/tool", "toolpkg-1.0-0/bin/tool"),
    ];
    for (rel, cached) in entries {
        let target = cache.join(cached);
        match rel {
            "bin/python" | "bin/tool" => write_executable(&target, "#!/bin/sh\nexit 0\n"),
            _ => write_file(&target, "X = 1\n"),
        }
        let link = prefix.join(rel);
        fs::create_dir_all(link.parent().expect("parent")).expect("create parent");
        std::os::unix::fs::symlink(&target, &link).expect("symlink into cache");
    }
    (prefix, cache)
}

#[cfg(unix)]
#[test]
fn scenario_load_check_passes_with_the_cache_root_and_fails_without_it() {
    let tmp = TempDir::new().expect("tempdir");
    let (prefix, cache) = prefix_linked_into_cache(tmp.path());

    let out = run_load_check_cli(&[&prefix], Some(&cache));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(
        stdout.contains("(python: 1, r: 0 in 0 batches, cli: 1)"),
        "stdout: {stdout}"
    );

    let out = run_load_check_cli(&[&prefix], None);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let canonical_cache = fs::canonicalize(&cache).expect("canonical cache");
    for (category, target, cached) in [
        (
            "python",
            "lib/python3.12/site-packages/alpha.py",
            "alpha-1.0-0/lib/python3.12/site-packages/alpha.py",
        ),
        (
            "cli",
            "bin/tool (package `toolpkg`)",
            "toolpkg-1.0-0/bin/tool",
        ),
    ] {
        let expected = format!(
            "  [{category}] {target} ({}): resolve path: symlink escapes prefix to `{}`",
            fs::canonicalize(&prefix)
                .expect("canonical prefix")
                .display(),
            canonical_cache.join(cached).display()
        );
        assert!(
            stderr.contains(&expected),
            "missing `{expected}` in: {stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn scenario_load_check_symlink_that_escapes_the_prefix_and_the_cache_root_fails() {
    let tmp = TempDir::new().expect("tempdir");
    let (prefix, cache) = prefix_linked_into_cache(tmp.path());
    let outside = tmp.path().join("host-bin/tool");
    write_executable(&outside, "#!/bin/sh\nexit 0\n");
    fs::remove_file(prefix.join("bin/tool")).expect("remove cache link");
    std::os::unix::fs::symlink(&outside, prefix.join("bin/tool")).expect("escaping symlink");

    let out = run_load_check_cli(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let expected = format!(
        "  [cli] bin/tool (package `toolpkg`) ({}): resolve path: symlink escapes prefix to `{}`",
        fs::canonicalize(&prefix)
            .expect("canonical prefix")
            .display(),
        fs::canonicalize(&outside)
            .expect("canonical outside")
            .display()
    );
    assert!(
        stderr.contains(&expected),
        "missing `{expected}` in: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_load_check_invalid_or_overlapping_cache_root_is_an_error_before_the_checks() {
    let tmp = TempDir::new().expect("tempdir");
    let (prefix, _cache) = prefix_linked_into_cache(tmp.path());
    let other = tmp.path().join("tools");
    fs::create_dir_all(&other).expect("create other prefix");
    let file = tmp.path().join("cache-file");
    write_file(&file, "not a directory");
    let missing = tmp.path().join("no-such-cache");

    let out = run_load_check_cli(&[&prefix], Some(&missing));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(
        stderr.contains(&format!("failed to access `{}`", missing.display())),
        "{stderr}"
    );

    let out = run_load_check_cli(&[&prefix], Some(&file));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "--pkg-cache `{}` is not a directory",
            file.display()
        )),
        "{stderr}"
    );

    // Without the overlap check, `tmp` as the cache root permits each symlink and the run passes.
    let out = run_load_check_cli(&[&other, &prefix], Some(tmp.path()));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "--pkg-cache `{}` overlaps --prefix `{}`",
            tmp.path().display(),
            fs::canonicalize(&other).expect("canonical other").display()
        )),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_load_check_dangling_symlink_in_a_cache_directory_is_a_finding() {
    let tmp = TempDir::new().expect("tempdir");
    let (prefix, cache) = prefix_linked_into_cache(tmp.path());
    let cached_lib = cache.join("py313-1.0-0/lib/python3.13");
    fs::create_dir_all(cached_lib.join("site-packages")).expect("create cache site-packages");
    std::os::unix::fs::symlink(
        tmp.path().join("absent"),
        cached_lib.join("site-packages/ghost.py"),
    )
    .expect("create dangling symlink");
    std::os::unix::fs::symlink(&cached_lib, prefix.join("lib/python3.13"))
        .expect("symlink a directory into the cache");

    let out = run_load_check_cli(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let findings: Vec<&str> = stderr.lines().skip(1).collect();
    assert_eq!(
        findings,
        [format!(
            "  [python] {} ({}): read metadata: dangling symlink on the path",
            fs::canonicalize(&cached_lib)
                .expect("canonical cache dir")
                .join("site-packages/ghost.py")
                .display(),
            fs::canonicalize(&prefix)
                .expect("canonical prefix")
                .display()
        )],
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_cli_non_exec_skipped_and_only_loader_errors_signals_fail() {
    use std::os::unix::fs::PermissionsExt;

    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    // Passing prefix: non-executable regular file `bin/ksu` (0644) is skipped and excluded from
    // `cli_binaries_checked`, and healthy binaries exiting 1, 3, 127, or 255 without dynamic-loader
    // errors or signals pass.
    let ok_prefix = tmp.path().join("ok-tools");
    write_prefix_record(
        &ok_prefix,
        "krb5",
        "1.21",
        "0",
        &[
            "bin/ksu",
            "bin/rra_exit255",
            "bin/compile_et_exit127",
            "bin/cpan_exit25",
            "bin/usage_exit3",
        ],
    );
    write_file(&ok_prefix.join("bin/ksu"), "#!/bin/sh\nkill -9 $$\n");
    fs::set_permissions(ok_prefix.join("bin/ksu"), fs::Permissions::from_mode(0o644))
        .expect("chmod 0644 ksu");
    write_executable(
        &ok_prefix.join("bin/rra_exit255"),
        "#!/bin/sh\necho 'usage: RRA' >&2\nexit 255\n",
    );
    write_executable(
        &ok_prefix.join("bin/compile_et_exit127"),
        "#!/bin/sh\necho 'compile_et: gawk: not found' >&2\nexit 127\n",
    );
    write_executable(
        &ok_prefix.join("bin/cpan_exit25"),
        "#!/bin/sh\necho 'CPAN requires configuration' >&2\nexit 25\n",
    );
    write_executable(
        &ok_prefix.join("bin/usage_exit3"),
        "#!/bin/sh\necho 'ImportError: optional extra missing' >&2\nexit 3\n",
    );

    let ok_run = json::run_json("load-check", ["--prefix".as_ref(), ok_prefix.as_os_str()]);
    assert_eq!(
        ok_run.code,
        i32::from(EXIT_OK),
        "non-exec skip and non-zero exits without loader error must pass: stderr={}\ndoc={}",
        ok_run.stderr,
        ok_run.doc
    );
    assert_eq!(ok_run.doc["outcome"], "passed", "{}", ok_run.doc);
    assert_eq!(
        ok_run.doc["prefixes"][0]["cli_binaries_checked"], 4,
        "skipped non-executable bin/ksu must be excluded from cli_binaries_checked: {}",
        ok_run.doc
    );

    // Failing prefix: dynamic-loader errors on any exit status (including 0 and >128 KiB late),
    // symbol lookup errors on stdout, signals, and escaping symlinks even to non-exec targets fail.
    let bad_prefix = tmp.path().join("bad-tools");
    write_prefix_record(
        &bad_prefix,
        "badpkg",
        "1.0",
        "0",
        &[
            "bin/exit0_loader_err",
            "bin/symbol_err_stdout",
            "bin/late_loader_err",
            "bin/escape_nonexec",
            "bin/signal_die",
        ],
    );
    write_executable(
        &bad_prefix.join("bin/exit0_loader_err"),
        "#!/bin/sh\necho 'wrapper: error while loading shared libraries: libzero.so.1: cannot open shared object file (https://alice:s3cret@index.example/simple)' >&2\nexit 0\n",
    );
    write_executable(
        &bad_prefix.join("bin/symbol_err_stdout"),
        "#!/bin/sh\necho 'tool: symbol lookup error: tool: undefined symbol: missing_sym_v2'\nexit 0\n",
    );
    write_executable(
        &bad_prefix.join("bin/late_loader_err"),
        r#"#!/bin/sh
printf 'banner start\n' >&2
dd if=/dev/zero bs=1024 count=150 2>/dev/null | tr '\0' 'A' >&2
printf '\ntool: error while loading shared libraries: liblate_cli.so.8: cannot open shared object file\n' >&2
exit 127
"#,
    );
    let outside_nonexec = tmp.path().join("outside-nonexec");
    write_file(&outside_nonexec, "not executable\n");
    fs::set_permissions(&outside_nonexec, fs::Permissions::from_mode(0o644))
        .expect("chmod 0644 outside");
    std::os::unix::fs::symlink(&outside_nonexec, bad_prefix.join("bin/escape_nonexec"))
        .expect("symlink outside nonexec");
    write_executable(
        &bad_prefix.join("bin/signal_die"),
        "#!/bin/sh\nkill -9 $$\n",
    );

    let out = Command::new(bin)
        .args(["load-check", "--prefix"])
        .arg(&bad_prefix)
        .output()
        .expect("run load-check on bad-tools");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    for expected in [
        "bin/exit0_loader_err",
        "libzero.so.1",
        "index.example",
        "bin/symbol_err_stdout",
        "missing_sym_v2",
        "bin/late_loader_err",
        "liblate_cli.so.8",
        "bin/escape_nonexec",
        "escapes prefix",
        "bin/signal_die",
        "terminated by signal",
    ] {
        assert!(
            stderr.contains(expected),
            "stderr missing {expected:?}: {stderr}"
        );
    }
    assert!(
        !stderr.contains("s3cret"),
        "URL credentials must be redacted: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_cli_failed_spawn_is_not_counted_in_cli_binaries_checked_cf51() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("spawn-fail");
    write_prefix_record(
        &prefix,
        "spawnpkg",
        "1.0",
        "0",
        &["bin/ok_tool", "bin/bad_shebang"],
    );
    write_executable(&prefix.join("bin/ok_tool"), "#!/bin/sh\nexit 0\n");
    write_executable(
        &prefix.join("bin/bad_shebang"),
        "#!/nonexistent/inflexa-missing-interp\n",
    );

    let run = json::run_json("load-check", ["--prefix".as_ref(), prefix.as_os_str()]);
    assert_eq!(run.code, i32::from(EXIT_ERROR), "doc: {}", run.doc);
    assert_eq!(run.doc["outcome"], "failed", "doc: {}", run.doc);
    assert_eq!(
        run.doc["prefixes"][0]["cli_binaries_checked"], 1,
        "failed spawn must NOT increment cli_binaries_checked (CF51): {}",
        run.doc
    );
    let failures = run.doc["failures"].as_array().expect("failures array");
    assert_eq!(failures.len(), 1, "doc: {}", run.doc);
    assert!(
        failures[0]["target"]
            .as_str()
            .is_some_and(|t| t.contains("bin/bad_shebang")),
        "doc: {}",
        run.doc
    );
    assert!(
        failures[0]["detail"]
            .as_str()
            .is_some_and(|d| d.contains("failed to spawn process")),
        "doc: {}",
        run.doc
    );
}

// The interpreter of the machine, with the `site-packages` of the prefix: the check reads the
// attributes of the exception of CPython, thus a shell script cannot take its place.
#[cfg(unix)]
fn write_real_python(prefix: &Path) {
    write_executable(
        &prefix.join("bin/python"),
        &format!(
            r#"#!/bin/sh
exec python3 -I -c 'import sys
sys.path.insert(0, "{}")
code, sys.argv = sys.argv[2], ["-c", *sys.argv[3:]]
exec(code)' "$@"
"#,
            prefix.join("lib/python3.12/site-packages").display()
        ),
    );
}

// `cargo test` needs the C compiler as its linker, thus each machine of these tests has it.
#[cfg(unix)]
fn write_c_library(path: &Path) {
    let source = path.with_extension("c");
    write_file(&source, "int inflexa_library;\n");
    let status = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(path)
        .arg(&source)
        .status()
        .expect("run cc");
    assert!(status.success(), "cc {}", path.display());
}

#[cfg(unix)]
fn failed_targets(prefix: &Path) -> (serde_json::Value, Vec<String>) {
    let run = json::run_json("load-check", ["--prefix".as_ref(), prefix.as_os_str()]);
    let targets = run.doc["failures"]
        .as_array()
        .map(|failures| {
            failures
                .iter()
                .map(|failure| failure["target"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    (run.doc, targets)
}

#[cfg(unix)]
#[test]
fn scenario_a_library_that_is_no_python_module_passes_after_the_loader_opened_it() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let sp = prefix.join("lib/python3.12/site-packages");
    write_real_python(&prefix);
    let raise = |message: &str, name: &str| {
        format!("raise ImportError({message:?}, name={name:?}, path='/opt/env/{name}.so')\n")
    };
    let no_export = "dynamic module does not define module export function";
    write_c_library(&sp.join("nvidia/lib/libcheckpoint.so"));
    write_file(&sp.join("healthy.py"), "");
    let (doc, failed) = failed_targets(&prefix);
    assert_eq!(doc["outcome"], "passed", "{doc}");
    assert_eq!(failed, [""; 0]);
    assert_eq!(doc["prefixes"][0]["python_modules_checked"], 2, "{doc}");

    // The module that the check asks for is a package, and its extension is broken.
    write_file(
        &sp.join("broken/__init__.py"),
        "from broken import broken\n",
    );
    write_c_library(&sp.join("broken/broken.so"));
    // The ABI tag says that this file is an extension.
    write_c_library(&sp.join("tagged.abi3.so"));
    write_file(
        &sp.join("longer.py"),
        raise(&format!("{no_export} (PyInit_longer) of x"), "longer"),
    );
    write_file(
        &sp.join("not_opened.py"),
        raise(
            "libmissing.so.9: cannot open shared object file: No such file or directory",
            "not_opened",
        ),
    );
    write_file(
        &sp.join("other_type.py"),
        format!("raise RuntimeError('{no_export} (PyInit_other_type)')\n"),
    );
    let (doc, failed) = failed_targets(&prefix);
    assert_eq!(
        failed,
        ["broken", "longer", "not_opened", "other_type", "tagged"],
        "{doc}"
    );
}

// An `ImportError` of Python 2.7 has no `name` and no `path`.
#[cfg(unix)]
#[test]
fn scenario_a_tool_with_python_2_7() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let sp = prefix.join("lib/python3.12/site-packages");
    write_real_python(&prefix);
    write_file(&sp.join("healthy.py"), "");
    write_file(
        &sp.join("old.py"),
        "class Old(ImportError):\n    name = path = property()\nraise Old('No module named absent')\n",
    );
    let (doc, failed) = failed_targets(&prefix);
    assert_eq!(failed, ["old"], "{doc}");
    let detail = doc["failures"][0]["detail"].as_str().expect("a detail");
    // An error of the driver comes after the one of the module.
    assert!(
        detail.trim_end().ends_with("Old: No module named absent"),
        "{detail}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_a_top_level_name_without_a_file_is_no_module_unless_no_name_has_one() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let sp = prefix.join("lib/python3.12/site-packages");
    write_real_python(&prefix);
    write_file(&sp.join("biom/__init__.py"), "");
    write_file(&sp.join("_single.py"), "");
    write_file(
        &sp.join("biom_format-2.1.18.dist-info/top_level.txt"),
        "_single\nbiom\nbuild\nci\nwheelhouse/x\n",
    );
    write_file(
        &sp.join("biom_format-2.1.18.dist-info/RECORD"),
        "biom/__init__.py,,\n_single.py,,\n",
    );
    let (doc, failed) = failed_targets(&prefix);
    assert_eq!(doc["outcome"], "passed", "{doc}");
    assert_eq!(failed, [""; 0]);
    assert_eq!(doc["prefixes"][0]["python_modules_checked"], 2, "{doc}");

    write_file(
        &sp.join("empty-1.0.dist-info/top_level.txt"),
        "gone\ngone_too\n",
    );
    // The first component has a file, thus a part that is gone is a failure.
    write_file(
        &sp.join("part-1.0.dist-info/top_level.txt"),
        "biom/gone_part\n",
    );
    // `RECORD` has the file of the name, thus the module is gone.
    write_file(
        &sp.join("cffi-2.0.dist-info/top_level.txt"),
        "_inflexa_gone\nbiom\nci\n",
    );
    write_file(
        &sp.join("cffi-2.0.dist-info/RECORD"),
        "biom/__init__.py,,\n_inflexa_gone.cpython-312-x86_64-linux-gnu.so,,\n",
    );
    write_file(
        &sp.join("no_record-1.0.dist-info/top_level.txt"),
        "biom\nci\n",
    );
    let (doc, failed) = failed_targets(&prefix);
    assert_eq!(
        failed,
        [
            "_inflexa_gone",
            "biom.gone_part",
            "gone",
            "gone_too",
            "lib/python3.12/site-packages/no_record-1.0.dist-info/RECORD",
        ],
        "{doc}"
    );
}

// `ensembl-vep` has the link `bin/modules` beside its programs, which load their code through it.
#[cfg(unix)]
#[test]
fn scenario_a_link_to_a_folder_in_bin_is_no_program() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let paths = ["bin/modules", "bin/tool"];
    write_prefix_record(&prefix, "ensembl-vep", "116.3", "0", &paths);
    write_file(&prefix.join("share/vep/modules/VEP.pm"), "1;\n");
    write_executable(&prefix.join("bin/tool"), "#!/bin/sh\nexit 0\n");
    let link = |target: &Path| {
        std::os::unix::fs::symlink(target, prefix.join("bin/modules")).expect("link");
    };
    link(Path::new("../share/vep/modules"));
    let (doc, failed) = failed_targets(&prefix);
    assert!(failed.is_empty(), "{doc}");
    assert_eq!(doc["prefixes"][0]["cli_binaries_checked"], 1, "{doc}");

    fs::remove_file(prefix.join("bin/modules")).expect("delete the link");
    fs::create_dir(tmp.path().join("outside")).expect("a folder");
    link(&tmp.path().join("outside"));
    let (doc, failed) = failed_targets(&prefix);
    assert_eq!(failed, ["bin/modules (package `ensembl-vep`)"], "{doc}");
}

#[cfg(unix)]
#[test]
fn scenario_an_executable_text_file_without_an_interpreter_line_is_no_program() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    write_prefix_record(
        &prefix,
        "sysroot_linux-aarch64",
        "2.28",
        "0",
        &[
            "bin/aarch64-conda-linux-gnu.cfg",
            "bin/empty",
            "bin/tool",
            "bin/bad_elf",
            "bin/bad_script",
        ],
    );
    write_executable(
        &prefix.join("bin/aarch64-conda-linux-gnu.cfg"),
        "--sysroot=<CFGDIR>/../aarch64-conda-linux-gnu/sysroot\n",
    );
    write_executable(&prefix.join("bin/empty"), "");
    write_executable(&prefix.join("bin/tool"), "#!/bin/sh\nexit 0\n");
    // Each of these two has the mark of a program, thus it must start.
    write_executable(&prefix.join("bin/bad_elf"), "\u{7f}ELF is not enough");
    write_executable(
        &prefix.join("bin/bad_script"),
        "#!/nonexistent/inflexa-missing-interp\n",
    );
    let (doc, failed) = failed_targets(&prefix);
    assert!(
        failed.contains(&"bin/bad_script (package `sysroot_linux-aarch64`)".to_string()),
        "{doc}"
    );
    assert!(
        failed.contains(&"bin/empty (package `sysroot_linux-aarch64`)".to_string()),
        "the content of the program is gone: {doc}"
    );
    // `execvp` of some systems gives a file with a bad format to `/bin/sh`, thus `bad_elf` is a
    // failure or a started program. It is never skipped.
    let started = doc["prefixes"][0]["cli_binaries_checked"].as_u64();
    let not_skipped =
        started.map(|started| usize::try_from(started).expect("small") + failed.len());
    assert_eq!(not_skipped, Some(4), "{doc}");
}
