mod common;
mod elf_fixture;
mod json;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::write_file;
use elf_fixture::{Elf64Spec, build_elf64_le, build_elf64_le_dyn, x86_64_elf};
use goblin::elf::dynamic;
use goblin::elf::header;
use inflexa_pkg::error::{EXIT_ERROR, EXIT_OK, EXIT_USAGE};
use tempfile::TempDir;

#[cfg(unix)]
use common::{RestoreMode, running_as_root};

#[cfg(unix)]
fn symlink_path(target: &Path, link: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).expect("create symlink parent dirs");
    }
    std::os::unix::fs::symlink(target, link).expect("create symlink");
}

#[test]
fn scenario_valid_prefix_with_origin_rpath_and_non_elf_files_passes() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    write_file(
        &prefix.join("bin/tool"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libfoo.so.1", "libc.so.6", "ld-linux-x86-64.so.2"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &prefix.join("bin/tool_braces"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libfoo.so.1"],
            rpaths: &[],
            runpaths: &["${ORIGIN}/../lib"],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &prefix.join("lib/libfoo.so.1.2.3"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libbar.so.1", "libm.so.6"],
            rpaths: &["$ORIGIN/.:$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );
    #[cfg(unix)]
    symlink_path(
        Path::new("libfoo.so.1.2.3"),
        &prefix.join("lib/libfoo.so.1"),
    );
    write_file(
        &prefix.join("lib/libbar.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/crt1.o"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_REL,
            e_machine: header::EM_X86_64,
            needed: &[],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(&prefix.join("bin/helper.sh"), b"#!/bin/sh\necho ok\n");

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "expected pass; stdout={stdout}, stderr={stderr}"
    );
    assert!(
        stdout.contains("4 ELF files audited"),
        "unexpected audit count: {stdout}"
    );

    let run = json::run_json("elf-audit", ["--prefix".as_ref(), prefix.as_os_str()]);
    assert_eq!(run.code, i32::from(EXIT_OK), "stderr: {}", run.stderr);
    assert_eq!(run.doc["outcome"], "passed", "{}", run.doc);
    assert_eq!(run.doc["prefixes"][0]["elf_files_audited"], 4);
    assert!(run.doc.get("failures").is_none(), "{}", run.doc);
    assert_eq!(run.stderr, stdout, "--json moves the report to stderr");
}

#[cfg(unix)]
#[test]
fn scenario_symlinked_prefix_with_absolute_rpath_passes() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let real_prefix = tmp.path().join("base-env");
    let link_prefix = tmp.path().join("opt_env");

    write_file(
        &real_prefix.join("lib/libfoo.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    symlink_path(&real_prefix, &link_prefix);

    let abs_link_lib = link_prefix.join("lib");
    let abs_link_lib_str = abs_link_lib.to_str().expect("utf8 path");
    write_file(
        &real_prefix.join("bin/tool"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libfoo.so.1"],
            rpaths: &[abs_link_lib_str],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&link_prefix)
        .output()
        .expect("run elf-audit on symlinked prefix");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "symlinked --prefix with absolute in-prefix RPATH must pass; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scenario_shared_library_linking_absent_soname_rejected_with_file_and_soname() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    write_file(
        &prefix.join("lib/libbroken.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libmissing.so.9", "libc.so.6"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "expected failure; stderr={stderr}"
    );
    assert!(
        stderr.contains("lib/libbroken.so"),
        "stderr missing file path: {stderr}"
    );
    assert!(
        stderr.contains("libmissing.so.9"),
        "stderr missing absent SONAME: {stderr}"
    );

    let run = json::run_json("elf-audit", ["--prefix".as_ref(), prefix.as_os_str()]);
    assert_eq!(run.code, i32::from(EXIT_ERROR));
    assert_eq!(run.doc["outcome"], "failed", "{}", run.doc);
    assert_eq!(run.doc["prefixes"][0]["elf_files_audited"], 1);
    let failures = run.doc["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 1, "{}", run.doc);
    assert_eq!(failures[0]["file"], "lib/libbroken.so");
    assert!(
        failures[0]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("libmissing.so.9")),
        "{}",
        run.doc
    );
    assert_eq!(run.stderr, stderr, "--json keeps the error text on stderr");
}

#[test]
fn scenario_runpath_supersedes_rpath() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    fs::create_dir_all(prefix.join("empty_lib")).expect("create empty_lib");
    write_file(
        &prefix.join("lib/libfoo.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("bin/tool"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libfoo.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &["$ORIGIN/../empty_lib"],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &prefix.join("bin/tool_outside_runpath"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libfoo.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &["/nonexistent/outside"],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr={stderr}"
    );
    assert!(stderr.contains("bin/tool"), "stderr: {stderr}");
    assert!(
        stderr.contains("bin/tool_outside_runpath"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("libfoo.so.1"), "stderr: {stderr}");
}

#[test]
fn scenario_transitive_rpath_inherited_while_runpath_is_not() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    // Executable with DT_RPATH -> libmid (no RPATH) -> libleaf passes.
    let prefix_rpath = tmp.path().join("rpath_env");
    write_file(
        &prefix_rpath.join("bin/tool_rpath"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &prefix_rpath.join("lib/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libleaf.so.1"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_rpath.join("lib/libleaf.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );

    let pass = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix_rpath)
        .output()
        .expect("run elf-audit with transitive DT_RPATH");
    assert_eq!(
        pass.status.code(),
        Some(i32::from(EXIT_OK)),
        "expected pass; stderr={}",
        String::from_utf8_lossy(&pass.stderr)
    );

    // Executable with DT_RUNPATH -> libmid (no RPATH) -> libleaf fails.
    let prefix_runpath = tmp.path().join("runpath_env");
    write_file(
        &prefix_runpath.join("bin/tool_runpath"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &[],
            runpaths: &["$ORIGIN/../lib"],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &prefix_runpath.join("lib/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libleaf.so.1"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_runpath.join("lib/libleaf.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );

    let fail = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix_runpath)
        .output()
        .expect("run elf-audit with non-inherited DT_RUNPATH");
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert_eq!(
        fail.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "expected fail; stderr={stderr}"
    );
    assert!(stderr.contains("lib/libmid.so.1"), "stderr: {stderr}");
    assert!(stderr.contains("libleaf.so.1"), "stderr: {stderr}");
}

#[test]
fn scenario_runpath_object_ignores_the_loader_rpath_chain() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("chain_stop_env");
    fs::create_dir_all(prefix.join("rlib")).expect("create empty rlib dir");
    // Live glibc 2.41 ld.so searches only the RUNPATH of `libmid.so.1`, then the system directories,
    // although `bin/tool_rpath` holds an RPATH that holds `libleaf.so.1`.
    write_file(
        &prefix.join("bin/tool_rpath"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &prefix.join("lib/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libleaf.so.1"],
            rpaths: &[],
            runpaths: &["$ORIGIN/../rlib"],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/libleaf.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit on RUNPATH object that stops the RPATH chain");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "RUNPATH object must stop the loader RPATH chain like ld.so; stderr={stderr}"
    );
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("lib/libmid.so.1") && line.contains("libleaf.so.1")),
        "expected one unresolved finding on libmid for libleaf: {stderr}"
    );
    assert!(!stderr.contains("unsafe"), "stderr: {stderr}");
}

#[test]
fn scenario_pass2_multi_hop_shared_lib_chain_independent_of_filename_order() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    // `lib0_leaf.so` sorts alphabetically before `libtop.so` yet is reached transitively from
    // `libtop.so` through `libmid.so` (which has no own RPATH).
    write_file(
        &prefix.join("lib/libtop.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["lib0_leaf.so"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/lib0_leaf.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libcommon.so.1", "libsub.so.1"],
            rpaths: &["$ORIGIN/sub"],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/libcommon.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/sub/libsub.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit on multi-hop Pass 2 chain");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scenario_mutual_dependency_cycle_and_diamond_dag_terminate_cleanly() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    // Mutual dependency cycle with no executable root (Pass 3).
    write_file(
        &prefix.join("lib/libcycle_a.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libcycle_b.so.1"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/libcycle_b.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libcycle_a.so.1"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );

    // 14-level diamond DAG with distinct RPATH directory per level (would blow up 2^14 without dedup).
    for level in 0..14usize {
        let dir = prefix.join(format!("dag/d{level}"));
        fs::create_dir_all(&dir).expect("create dag dir");
    }
    write_file(
        &prefix.join("dag/d13/libend.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );
    for level in (0..13usize).rev() {
        let next_dir_rpath = format!("$ORIGIN/../d{}", level + 1);
        let needed_names: Vec<String> = if level == 12 {
            vec!["libend.so.1".to_string()]
        } else {
            vec![
                format!("libl{}_a.so.1", level + 1),
                format!("libl{}_b.so.1", level + 1),
            ]
        };
        let needed_refs: Vec<&str> = needed_names.iter().map(String::as_str).collect();
        for side in ["a", "b"] {
            write_file(
                &prefix.join(format!("dag/d{level}/libl{level}_{side}.so.1")),
                build_elf64_le(&Elf64Spec {
                    e_type: header::ET_DYN,
                    e_machine: header::EM_X86_64,
                    needed: &needed_refs,
                    rpaths: &["$ORIGIN", &next_dir_rpath],
                    runpaths: &[],
                    interp: None,
                }),
            );
        }
    }
    write_file(
        &prefix.join("bin/dag_root"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libl0_a.so.1", "libl0_b.so.1"],
            rpaths: &["$ORIGIN/../dag/d0"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit on cycle + diamond DAG");
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scenario_more_than_64_own_rpaths_and_pass3_provider_cycle_order() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    // Library with 65 own DT_RPATH directories (target in dir 65), both standalone and linked
    // by an executable with DT_RPATH, must neither panic nor truncate own_rpaths.
    let prefix65 = tmp.path().join("rpath65");
    let mut rpath_tokens = Vec::with_capacity(65);
    for idx in 0..65usize {
        fs::create_dir_all(prefix65.join(format!("dirs/d{idx:02}"))).expect("create rpath dir");
        rpath_tokens.push(format!("$ORIGIN/../dirs/d{idx:02}"));
    }
    let joined_rpath = rpath_tokens.join(":");
    write_file(
        &prefix65.join("dirs/d64/libdeep.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix65.join("lib/libmany_rpath.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libdeep.so.1"],
            rpaths: &[joined_rpath.as_str()],
            runpaths: &[],
            interp: None,
        }),
    );
    let standalone_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix65)
        .output()
        .expect("run elf-audit on standalone 65-RPATH library");
    assert_eq!(
        standalone_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "standalone >64 RPATH must pass; stderr={}",
        String::from_utf8_lossy(&standalone_ok.stderr)
    );

    // Link it from an executable carrying its own DT_RPATH so inherited_rpaths is non-empty.
    write_file(
        &prefix65.join("bin/caller"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmany_rpath.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let linked_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix65)
        .output()
        .expect("run elf-audit on executable linking 65-RPATH library");
    assert_eq!(
        linked_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "inherited >64 RPATH must pass without panic; stderr={}",
        String::from_utf8_lossy(&linked_ok.stderr)
    );

    // Transitive inheritance of >64 RPATH dirs (caller 65 dirs -> libmid -> libdeep in d64).
    let prefix_inherit65 = tmp.path().join("inherit65");
    let mut caller65_tokens = Vec::with_capacity(65);
    for idx in 0..65usize {
        fs::create_dir_all(prefix_inherit65.join(format!("dirs/d{idx:02}")))
            .expect("create inherit65 dir");
        caller65_tokens.push(format!("$ORIGIN/../dirs/d{idx:02}"));
    }
    let caller65_rpath = caller65_tokens.join(":");
    write_file(
        &prefix_inherit65.join("dirs/d64/libdeep.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_inherit65.join("dirs/d00/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libdeep.so.1"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_inherit65.join("bin/caller"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &[caller65_rpath.as_str()],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let inherit65_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix_inherit65)
        .output()
        .expect("run elf-audit on 65-dir transitive RPATH inheritance");
    assert_eq!(
        inherit65_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "65 transitively inherited RPATH dirs must pass; stderr={}",
        String::from_utf8_lossy(&inherit65_ok.stderr)
    );

    // Exactly 256 unique merged dirs (caller 128 + libmid 128) must pass at the cap.
    let prefix_exact_cap = tmp.path().join("inherit_exact_cap");
    let mut caller_128 = Vec::with_capacity(128);
    let mut mid_128 = Vec::with_capacity(128);
    for idx in 0..128usize {
        fs::create_dir_all(prefix_exact_cap.join(format!("dirs/e{idx:03}")))
            .expect("create exact-cap caller dir");
        fs::create_dir_all(prefix_exact_cap.join(format!("dirs/f{idx:03}")))
            .expect("create exact-cap mid dir");
        caller_128.push(format!("$ORIGIN/../dirs/e{idx:03}"));
        mid_128.push(format!("$ORIGIN/../../dirs/f{idx:03}"));
    }
    write_file(
        &prefix_exact_cap.join("dirs/f127/libleaf.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_exact_cap.join("dirs/e000/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libleaf.so.1"],
            rpaths: &[mid_128.join(":").as_str()],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_exact_cap.join("bin/caller"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &[caller_128.join(":").as_str()],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let exact_cap_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix_exact_cap)
        .output()
        .expect("run elf-audit at exact 256-dir merged RPATH cap");
    assert_eq!(
        exact_cap_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "exactly 256 merged RPATH dirs must pass; stderr={}",
        String::from_utf8_lossy(&exact_cap_ok.stderr)
    );

    // Exceeding the 256-dir inherited RPATH cap must fail loudly with a named error.
    let prefix_over_cap = tmp.path().join("inherit_over_cap");
    let mut caller_dirs = Vec::with_capacity(140);
    let mut mid_dirs = Vec::with_capacity(140);
    for idx in 0..140usize {
        fs::create_dir_all(prefix_over_cap.join(format!("dirs/a{idx:03}")))
            .expect("create caller dir");
        fs::create_dir_all(prefix_over_cap.join(format!("dirs/b{idx:03}")))
            .expect("create mid dir");
        caller_dirs.push(format!("$ORIGIN/../dirs/a{idx:03}"));
        mid_dirs.push(format!("$ORIGIN/../../dirs/b{idx:03}"));
    }
    let caller_over = caller_dirs.join(":");
    let mid_over = mid_dirs.join(":");
    write_file(
        &prefix_over_cap.join("dirs/b000/libleaf.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_over_cap.join("dirs/a000/libmid.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libleaf.so.1"],
            rpaths: &[mid_over.as_str()],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_over_cap.join("bin/caller"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libmid.so.1"],
            rpaths: &[caller_over.as_str()],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let over_cap_out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix_over_cap)
        .output()
        .expect("run elf-audit past 256-dir inherited RPATH cap");
    let over_cap_stderr = String::from_utf8_lossy(&over_cap_out.stderr);
    assert_eq!(over_cap_out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        over_cap_stderr.contains("exceeds limit of 256 unique directories"),
        "expected named RPATH cap failure, got: {over_cap_stderr}"
    );

    // Pass 3 mutual-dependency provider cycle linking an earlier-sorting non-RPATH library.
    let prefix_cycle = tmp.path().join("provider_cycle");
    write_file(
        &prefix_cycle.join("lib/libb_c1.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libb_c2.so", "liba_child.so"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_cycle.join("lib/libb_c2.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libb_c1.so"],
            rpaths: &["$ORIGIN"],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_cycle.join("lib/liba_child.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libz_dep.so"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix_cycle.join("lib/libz_dep.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let cycle_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix_cycle)
        .output()
        .expect("run elf-audit on Pass 3 provider cycle");
    assert_eq!(
        cycle_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "Pass 3 provider cycle linking earlier-sorting child must pass; stderr={}",
        String::from_utf8_lossy(&cycle_ok.stderr)
    );
}

#[test]
fn scenario_unsafe_rpath_tokens_and_ld_library_path_rejected() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    // Even when `$ORIGIN/../lib` resolves `libfoo.so.1`, unsafe empty/relative/outside RPATH tokens fail.
    for (name, rpath, expected_detail) in [
        ("empty_leading", ":$ORIGIN/../lib", "unsafe empty token"),
        ("empty_trailing", "$ORIGIN/../lib:", "unsafe empty token"),
        ("cwd_relative", "lib:$ORIGIN/../lib", "unsafe CWD-relative"),
        (
            "outside_dir",
            "/usr/lib:$ORIGIN/../lib",
            "resolves outside prefix",
        ),
        ("no_rpath_ld_env", "", "unresolved DT_NEEDED `libfoo.so.1`"),
    ] {
        let p = tmp.path().join(format!("case_{name}"));
        write_file(
            &p.join("lib/libfoo.so.1"),
            build_elf64_le(&Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libc.so.6"],
                rpaths: &[],
                runpaths: &[],
                interp: None,
            }),
        );
        let rpaths: &[&str] = if rpath.is_empty() { &[] } else { &[rpath] };
        write_file(
            &p.join("bin/tool"),
            build_elf64_le(&Elf64Spec {
                e_type: header::ET_EXEC,
                e_machine: header::EM_X86_64,
                needed: &["libfoo.so.1"],
                rpaths,
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            }),
        );

        let out = Command::new(bin)
            .args(["elf-audit", "--prefix"])
            .arg(&p)
            .current_dir(&p)
            .env("LD_LIBRARY_PATH", p.join("lib"))
            .output()
            .expect("run elf-audit on unsafe rpath");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_ERROR)),
            "case `{name}` (rpath={rpath:?}) must fail; stderr={stderr}"
        );
        assert!(
            stderr.contains("bin/tool"),
            "case `{name}` stderr: {stderr}"
        );
        assert!(
            stderr.contains(expected_detail),
            "case `{name}` stderr missing {expected_detail:?}: {stderr}"
        );
    }
}

#[test]
fn scenario_abi_mismatch_and_non_elf_target_rejected() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    // Wrong-architecture library (AArch64) and plain text file masquerading as `.so`.
    write_file(
        &prefix.join("lib/libwrongarch.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_AARCH64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("lib/libtext.so.1"),
        b"INPUT ( libreal.so.1 )\n",
    );
    write_file(
        &prefix.join("bin/tool"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libwrongarch.so.1", "libtext.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit on ABI mismatch");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(stderr.contains("incompatible ELF ABI"), "stderr: {stderr}");
    assert!(stderr.contains("libwrongarch.so.1"), "stderr: {stderr}");
    assert!(stderr.contains("libtext.so.1"), "stderr: {stderr}");
    assert!(stderr.contains("invalid ELF header"), "stderr: {stderr}");
}

#[test]
fn scenario_non_elf_first_match_fails_but_multilib_wrong_abi_falls_through() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    fs::create_dir_all(prefix.join("lib64")).expect("create lib64");
    fs::create_dir_all(prefix.join("lib")).expect("create lib");

    // Non-ELF file at first RPATH dir must fail immediately like glibc ld.so (`invalid ELF header`).
    write_file(
        &prefix.join("lib64/libdup.so.1"),
        b"INPUT ( libreal.so.1 ) padded past the ELF header size 0123456789abcdef\n",
    );
    write_file(
        &prefix.join("lib/libdup.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &prefix.join("bin/tool"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libdup.so.1"],
            rpaths: &["$ORIGIN/../lib64:$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let non_elf_out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit with non-ELF first match");
    let non_elf_stderr = String::from_utf8_lossy(&non_elf_out.stderr);
    assert_eq!(non_elf_out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        non_elf_stderr.contains("lib64/libdup.so.1")
            && non_elf_stderr.contains("invalid ELF header"),
        "non-ELF first match must fail immediately: {non_elf_stderr}"
    );

    // Wrong-ABI valid ELF at first RPATH dir skips to compatible ELF in second dir (multilib ld.so).
    write_file(
        &prefix.join("lib64/libdup.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_AARCH64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let multilib_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit with multilib wrong-ABI first match");
    assert_eq!(
        multilib_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "multilib wrong-ABI first match must fall through to compatible ELF: {}",
        String::from_utf8_lossy(&multilib_ok.stderr)
    );

    // Multi-root floor-SONAME interaction. `bin/a_clean` audits `lib/libshared.so.1`
    // first (where `libc.so.6` resolves via glibc floor); `bin/b_corrupt_rpath` then links the same
    // library with a non-ELF `badlib/libc.so.6` ahead of `lib`, which must still fail (`invalid ELF header`).
    let floor_prefix = tmp.path().join("floor_shadow");
    write_file(
        &floor_prefix.join("lib/libshared.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &floor_prefix.join("bin/a_clean"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libshared.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &floor_prefix.join("bin/b_corrupt_rpath"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libshared.so.1"],
            rpaths: &["$ORIGIN/../badlib:$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    write_file(
        &floor_prefix.join("badlib/libc.so.6"),
        b"INPUT ( /lib/x86_64-linux-gnu/libc.so.6 ) non-ELF linker script text\n",
    );
    let shadow_fail = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&floor_prefix)
        .output()
        .expect("run elf-audit on multi-root non-ELF floor shadow");
    let shadow_stderr = String::from_utf8_lossy(&shadow_fail.stderr);
    assert_eq!(shadow_fail.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        shadow_stderr.contains("badlib/libc.so.6") && shadow_stderr.contains("invalid ELF header"),
        "later root with non-ELF libc.so.6 shadow must fail: {shadow_stderr}"
    );

    // Replacing `badlib/libc.so.6` with a wrong-ABI valid ELF falls through to the glibc floor,
    // matching live glibc 2.41 ld.so multilib behavior (`exit 0`).
    write_file(
        &floor_prefix.join("badlib/libc.so.6"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_AARCH64,
            needed: &[],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let floor_abi_ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&floor_prefix)
        .output()
        .expect("run elf-audit on wrong-ABI floor shadow");
    assert_eq!(
        floor_abi_ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "wrong-ABI libc.so.6 in RPATH skips to glibc floor like ld.so: {}",
        String::from_utf8_lossy(&floor_abi_ok.stderr)
    );
}

#[test]
fn scenario_absolute_and_relative_slash_dt_needed() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let outside = tmp.path().join("outside");

    write_file(
        &prefix.join("lib/libabs.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    write_file(
        &outside.join("libout.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );

    let in_prefix_abs = fs::canonicalize(prefix.join("lib/libabs.so.1")).expect("canon");
    let out_prefix_abs = fs::canonicalize(outside.join("libout.so.1")).expect("canon");

    write_file(
        &prefix.join("bin/ok_abs"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &[in_prefix_abs.to_str().expect("utf8")],
            rpaths: &[],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit on in-prefix absolute DT_NEEDED");
    assert_eq!(
        ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );

    // Out-of-prefix absolute, relative-with-slash, and trailing-slash DT_NEEDED must fail.
    let trailing_slash = format!("{}/", in_prefix_abs.display());
    let trailing_dot = format!("{}/.", in_prefix_abs.display());
    write_file(
        &prefix.join("bin/bad_slash"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &[
                out_prefix_abs.to_str().expect("utf8"),
                "lib/libabs.so.1",
                trailing_slash.as_str(),
                trailing_dot.as_str(),
            ],
            rpaths: &[],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let bad = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .current_dir(&prefix)
        .output()
        .expect("run elf-audit on bad slash DT_NEEDED");
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert_eq!(bad.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(stderr.contains("libout.so.1"), "stderr: {stderr}");
    assert!(stderr.contains("lib/libabs.so.1"), "stderr: {stderr}");
    assert!(stderr.contains("libabs.so.1/"), "stderr: {stderr}");
    assert!(stderr.contains("libabs.so.1/."), "stderr: {stderr}");

    // Bare `.` and `..` DT_NEEDED entries must be explicitly rejected in code.
    write_file(
        &prefix.join("bin/bad_dots"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["..", "."],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    let dots = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit with bare dot DT_NEEDED");
    let dots_stderr = String::from_utf8_lossy(&dots.stderr);
    assert_eq!(dots.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        dots_stderr.contains("invalid bare DT_NEEDED `..`")
            && dots_stderr.contains("invalid bare DT_NEEDED `.`"),
        "expected explicit invalid bare DT_NEEDED failure: {dots_stderr}"
    );
}

#[test]
fn scenario_glibc_floor_accepted_and_non_floor_libs_rejected() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    let ok_prefix = tmp.path().join("ok_floor");
    write_file(
        &ok_prefix.join("lib/python3.12/site-packages/numpy/_pocketfft.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &[
                "libc.so.6",
                "libm.so.6",
                "libmvec.so.1",
                "libgcc_s.so.1",
                "libstdc++.so.6",
                "ld-linux-x86-64.so.2",
            ],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let ok = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&ok_prefix)
        .output()
        .expect("run elf-audit on floor-only extension");
    assert_eq!(
        ok.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );

    let bad_prefix = tmp.path().join("bad_floor");
    write_file(
        &bad_prefix.join("lib/libneeds_nonfloor.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_AARCH64,
            needed: &["libz.so.1", "libssl.so.3", "ld-linux-x86-64.so.2"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let bad = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&bad_prefix)
        .output()
        .expect("run elf-audit on non-floor libs");
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert_eq!(
        bad.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr={stderr}"
    );
    for expected in ["libz.so.1", "libssl.so.3", "ld-linux-x86-64.so.2"] {
        assert!(
            stderr.contains(expected),
            "stderr missing {expected}: {stderr}"
        );
    }

    // `debian:bookworm-slim` on arm64 (glibc 2.36) ships no `libmvec.so.1`.
    let arm_prefix = tmp.path().join("arm_mvec");
    write_file(
        &arm_prefix.join("lib/libvector.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_AARCH64,
            needed: &[
                "libc.so.6",
                "libm.so.6",
                "libmvec.so.1",
                "ld-linux-aarch64.so.1",
            ],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let arm = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&arm_prefix)
        .output()
        .expect("run elf-audit on an aarch64 libmvec user");
    let arm_stderr = String::from_utf8_lossy(&arm.stderr);
    assert_eq!(
        arm.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr={arm_stderr}"
    );
    let findings: Vec<&str> = arm_stderr.lines().skip(1).collect();
    assert_eq!(findings.len(), 1, "stderr={arm_stderr}");
    assert!(
        findings[0].contains("lib/libvector.so") && findings[0].contains("libmvec.so.1"),
        "stderr={arm_stderr}"
    );
}

#[test]
fn scenario_corrupt_elf_variants_fail_audit() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("corrupt");

    // 1) Truncated header.
    write_file(&prefix.join("lib/libtrunc.so"), b"\x7fELFtruncated");

    // 2) PT_DYNAMIC p_filesz larger than file size (must fail before huge allocation).
    let mut bad_filesz = build_elf64_le(&Elf64Spec {
        e_type: header::ET_DYN,
        e_machine: header::EM_X86_64,
        needed: &["libc.so.6"],
        rpaths: &[],
        runpaths: &[],
        interp: None,
    });
    // Phdr 1 (PT_DYNAMIC) starts at 64 + 56 = 120; p_filesz is at +32..+40.
    bad_filesz[120 + 32..120 + 40].copy_from_slice(&(8 * 1024 * 1024u64).to_le_bytes());
    write_file(&prefix.join("lib/libbad_filesz.so"), &bad_filesz);

    // 3) Out-of-bounds DT_NEEDED string table offset.
    let mut bad_off = build_elf64_le(&Elf64Spec {
        e_type: header::ET_DYN,
        e_machine: header::EM_X86_64,
        needed: &["libc.so.6"],
        rpaths: &[],
        runpaths: &[],
        interp: None,
    });
    // First Dyn entry (DT_NEEDED) starts at 64 + 2*56 = 176; d_val at +8..+16.
    bad_off[176 + 8..176 + 16].copy_from_slice(&99999u64.to_le_bytes());
    write_file(&prefix.join("lib/libbad_str_off.so"), &bad_off);

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit on corrupt ELFs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "stderr={stderr}"
    );
    for expected in [
        "lib/libtrunc.so",
        "lib/libbad_filesz.so",
        "lib/libbad_str_off.so",
    ] {
        assert!(
            stderr.contains(expected),
            "stderr missing {expected}: {stderr}"
        );
    }
}

#[test]
fn scenario_cross_prefix_rpath_and_escaping_symlinks_rejected() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let env_prefix = tmp.path().join("opt_env");
    let tools_prefix = tmp.path().join("opt_tools");

    write_file(
        &env_prefix.join("lib/libshared.so.1"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );

    let env_lib_abs = fs::canonicalize(env_prefix.join("lib")).expect("canonical env lib");
    let env_lib_str = env_lib_abs.to_str().expect("utf8 path");
    write_file(
        &tools_prefix.join("bin/cross_tool"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libshared.so.1"],
            rpaths: &[env_lib_str],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&env_prefix)
        .arg("--prefix")
        .arg(&tools_prefix)
        .output()
        .expect("run elf-audit across env and tools");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_ERROR)),
        "cross-prefix RPATH must fail; stderr={stderr}"
    );
    assert!(stderr.contains("bin/cross_tool"), "stderr: {stderr}");
    assert!(stderr.contains("libshared.so.1"), "stderr: {stderr}");

    // File symlink escaping prefix into sibling `/opt/env` must fail even in single-prefix mode.
    #[cfg(unix)]
    {
        let tools_symlink_prefix = tmp.path().join("opt_tools_symlink");
        symlink_path(
            &env_prefix.join("lib/libshared.so.1"),
            &tools_symlink_prefix.join("lib/libshared.so.1"),
        );
        write_file(
            &tools_symlink_prefix.join("bin/sym_tool"),
            build_elf64_le(&Elf64Spec {
                e_type: header::ET_EXEC,
                e_machine: header::EM_X86_64,
                needed: &["libshared.so.1"],
                rpaths: &["$ORIGIN/../lib"],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            }),
        );

        let sym_out = Command::new(bin)
            .args(["elf-audit", "--prefix"])
            .arg(&tools_symlink_prefix)
            .output()
            .expect("run single-prefix elf-audit with escaping file symlink");
        let sym_stderr = String::from_utf8_lossy(&sym_out.stderr);
        assert_eq!(
            sym_out.status.code(),
            Some(i32::from(EXIT_ERROR)),
            "escaping file symlink must fail even in single-prefix run; stderr={sym_stderr}"
        );
        assert!(
            sym_stderr.contains("libshared.so.1"),
            "stderr: {sym_stderr}"
        );
        assert!(
            sym_stderr.contains("escapes prefix"),
            "stderr: {sym_stderr}"
        );

        // Escaping directory symlink must fail.
        let escape_dir_prefix = tmp.path().join("escape_dir_env");
        symlink_path(&env_prefix.join("lib"), &escape_dir_prefix.join("lib"));
        write_file(
            &escape_dir_prefix.join("bin/tool"),
            build_elf64_le(&Elf64Spec {
                e_type: header::ET_EXEC,
                e_machine: header::EM_X86_64,
                needed: &["libshared.so.1"],
                rpaths: &["$ORIGIN/../lib"],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            }),
        );
        let dir_out = Command::new(bin)
            .args(["elf-audit", "--prefix"])
            .arg(&escape_dir_prefix)
            .output()
            .expect("run elf-audit with escaping dir symlink");
        let dir_stderr = String::from_utf8_lossy(&dir_out.stderr);
        assert_eq!(
            dir_out.status.code(),
            Some(i32::from(EXIT_ERROR)),
            "escaping dir symlink must fail; stderr={dir_stderr}"
        );
        assert!(dir_stderr.contains("bin/tool"), "stderr: {dir_stderr}");
        assert!(
            dir_stderr.contains("outside prefix"),
            "stderr: {dir_stderr}"
        );
    }
}

#[test]
fn scenario_elf_audit_cli_validation_and_sanitized_diagnostics() {
    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");

    let missing_arg = Command::new(bin)
        .arg("elf-audit")
        .output()
        .expect("run elf-audit without --prefix");
    assert_eq!(missing_arg.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&missing_arg.stderr).contains("--prefix"),
        "stderr: {}",
        String::from_utf8_lossy(&missing_arg.stderr)
    );

    let file_path = tmp.path().join("not-a-dir");
    write_file(&file_path, b"hello");
    let not_dir = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&file_path)
        .output()
        .expect("run elf-audit on regular file");
    assert_eq!(not_dir.status.code(), Some(i32::from(EXIT_USAGE)));
    assert!(
        String::from_utf8_lossy(&not_dir.stderr).contains("is not a directory"),
        "stderr: {}",
        String::from_utf8_lossy(&not_dir.stderr)
    );

    let nonexistent = tmp.path().join("does-not-exist");
    let missing = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&nonexistent)
        .output()
        .expect("run elf-audit on missing dir");
    assert_eq!(missing.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("does-not-exist"),
        "stderr: {}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let ansi_prefix = tmp.path().join("ansi");
    write_file(
        &ansi_prefix.join("lib/libansi.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["lib\x1b[31mfake.so.1"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let ansi_out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&ansi_prefix)
        .output()
        .expect("run elf-audit on ANSI SONAME");
    let stderr = String::from_utf8_lossy(&ansi_out.stderr);
    assert_eq!(ansi_out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(!stderr.contains('\x1b'), "raw ESC leaked: {stderr:?}");
    assert!(stderr.contains("\\u{1b}"), "escaped ESC missing: {stderr}");

    // A newline in a file name or in a DT_NEEDED string must not forge a second finding line.
    let forged_name = ansi_prefix.join("lib/x\n  bin/tool [p]: unresolved DT_NEEDED `libc.so.6`");
    write_file(&forged_name, b"\x7fELFtruncated");
    write_file(
        &ansi_prefix.join("lib/libforged_needed.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["lib\n  bin/forged [x]: y.so"],
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let forged = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&ansi_prefix)
        .output()
        .expect("run elf-audit with newline in names");
    let forged_stderr = String::from_utf8_lossy(&forged.stderr);
    assert_eq!(forged.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        !forged_stderr.contains("\n  bin/tool [p]")
            && !forged_stderr.contains("\n  bin/forged [x]"),
        "newline in a name forged a finding line: {forged_stderr}"
    );
    assert!(
        forged_stderr.contains("lib/x\\n  bin/tool [p]")
            && forged_stderr.contains("lib\\n  bin/forged [x]: y.so"),
        "escaped newline missing: {forged_stderr}"
    );

    // Per-ELF limits fail with a named error at one past the limit, and not at the limit.
    let limit_prefix = tmp.path().join("limits");
    let repeated_rpath = vec!["$ORIGIN/../lib"; 256].join(":");
    write_file(
        &limit_prefix.join("lib/libatsegments.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[repeated_rpath.as_str()],
            runpaths: &[],
            interp: None,
        }),
    );
    let at_segments = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&limit_prefix)
        .output()
        .expect("run elf-audit with 256 RPATH segments");
    assert_eq!(
        at_segments.status.code(),
        Some(i32::from(EXIT_OK)),
        "256 RPATH segments must pass; stderr={}",
        String::from_utf8_lossy(&at_segments.stderr)
    );

    let repeated_rpath = vec!["$ORIGIN/../lib"; 257].join(":");
    write_file(
        &limit_prefix.join("lib/libmany_segments.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libc.so.6"],
            rpaths: &[repeated_rpath.as_str()],
            runpaths: &[],
            interp: None,
        }),
    );
    let segments = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&limit_prefix)
        .output()
        .expect("run elf-audit with 257 RPATH segments");
    let segments_stderr = String::from_utf8_lossy(&segments.stderr);
    assert_eq!(segments.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        segments_stderr.contains("exceeds maximum search path segment limit (256)"),
        "stderr: {segments_stderr}"
    );

    let needed_at_limit: Vec<String> = (0..4096).map(|i| format!("lib{i}.so")).collect();
    let needed_refs: Vec<&str> = needed_at_limit.iter().map(String::as_str).collect();
    fs::remove_file(limit_prefix.join("lib/libmany_segments.so")).expect("remove segment fixture");
    write_file(
        &limit_prefix.join("lib/libatlimit.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &needed_refs,
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let at_limit = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&limit_prefix)
        .output()
        .expect("run elf-audit with 4096 DT_NEEDED entries");
    let at_limit_stderr = String::from_utf8_lossy(&at_limit.stderr);
    assert_eq!(at_limit.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        !at_limit_stderr.contains("exceeds maximum DT_NEEDED entry limit"),
        "4096 DT_NEEDED entries must not hit the limit: {}",
        at_limit_stderr.lines().next().unwrap_or_default()
    );

    let needed_over: Vec<String> = (0..4097).map(|i| format!("lib{i}.so")).collect();
    let needed_over_refs: Vec<&str> = needed_over.iter().map(String::as_str).collect();
    write_file(
        &limit_prefix.join("lib/liboverlimit.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &needed_over_refs,
            rpaths: &[],
            runpaths: &[],
            interp: None,
        }),
    );
    let over_limit = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&limit_prefix)
        .output()
        .expect("run elf-audit with 4097 DT_NEEDED entries");
    let over_limit_stderr = String::from_utf8_lossy(&over_limit.stderr);
    assert_eq!(over_limit.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        over_limit_stderr.contains("exceeds maximum DT_NEEDED entry limit (4096)"),
        "stderr: {}",
        over_limit_stderr
            .lines()
            .take(3)
            .collect::<Vec<_>>()
            .join(" | ")
    );
}

#[cfg(unix)]
#[test]
fn scenario_walk_error_collects_failure_and_completes_graph_audit() {
    use std::os::unix::fs::PermissionsExt;

    // A root user reads a mode 000 directory, so the walk error cannot be provoked as root.
    if running_as_root() {
        eprintln!("skipping: mode 000 directories stay readable for root");
        return;
    }

    let bin = env!("CARGO_BIN_EXE_inflexa-pkg");
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");

    // `aaa_locked` sorts before `bin/` under `WalkDir::sort_by_file_name`, so an early abort on
    // the walk error would skip auditing `bin/broken`.
    let locked_dir = prefix.join("aaa_locked");
    fs::create_dir_all(&locked_dir).expect("create locked dir");
    write_file(
        &prefix.join("bin/broken"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libafter_walk_err.so.1"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );

    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    let _restore = RestoreMode(vec![locked_dir]);

    let out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&prefix)
        .output()
        .expect("run elf-audit with unreadable subdirectory");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        stderr.contains("aaa_locked") && stderr.contains("directory walk failed"),
        "expected walk error for aaa_locked in stderr: {stderr}"
    );
    assert!(
        stderr.contains("bin/broken") && stderr.contains("libafter_walk_err.so.1"),
        "expected graph audit to continue past walk error; stderr: {stderr}"
    );

    // Walk error on the prefix root itself must render `.` rather than an empty file path.
    let locked_root = tmp.path().join("locked_root");
    fs::create_dir_all(&locked_root).expect("create locked root");
    fs::set_permissions(&locked_root, fs::Permissions::from_mode(0o000)).expect("chmod root 000");
    let _restore_root = RestoreMode(vec![locked_root.clone()]);

    let root_out = Command::new(bin)
        .args(["elf-audit", "--prefix"])
        .arg(&locked_root)
        .output()
        .expect("run elf-audit on unreadable prefix root");
    let root_stderr = String::from_utf8_lossy(&root_out.stderr);
    assert_eq!(root_out.status.code(), Some(i32::from(EXIT_ERROR)));
    assert!(
        root_stderr.contains("  . [") && root_stderr.contains("directory walk failed"),
        "prefix root walk error must render `.` as file field: {root_stderr}"
    );
}

// The finding lines of the stderr of a failed run.
fn findings(stderr: &str) -> Vec<&str> {
    stderr.lines().skip(1).collect()
}

fn run_elf_audit(prefixes: &[&Path], pkg_cache: Option<&Path>) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"));
    cmd.arg("elf-audit");
    for prefix in prefixes {
        cmd.arg("--prefix").arg(prefix);
    }
    if let Some(cache) = pkg_cache {
        cmd.arg("--pkg-cache").arg(cache);
    }
    cmd.output().expect("run elf-audit")
}

#[cfg(unix)]
#[test]
fn scenario_a_library_in_the_cache_searches_the_directory_of_its_symlink() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");

    let top = cache.join("b-1.0-0/lib/libtop.so.1");
    write_file(
        &top,
        x86_64_elf(header::ET_DYN, &["libdep.so.1"], &["$ORIGIN"]),
    );
    symlink_path(&top, &prefix.join("lib/libtop.so.1"));
    write_file(
        &prefix.join("lib/libdep.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(stdout.contains("2 ELF files audited"), "stdout: {stdout}");

    let out = run_elf_audit(&[&prefix], None);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let canonical_top = fs::canonicalize(&top).expect("canonical top");
    assert!(
        stderr.contains(&format!(
            "  lib/libtop.so.1 [{}]: ELF file symlink escapes prefix to `{}`",
            fs::canonicalize(&prefix)
                .expect("canonical prefix")
                .display(),
            canonical_top.display()
        )),
        "without the cache root the symlink must fail as on main: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_an_executable_in_the_cache_searches_its_own_cache_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");

    let tool = cache.join("a-1.0-0/bin/tool");
    write_file(
        &tool,
        x86_64_elf(
            header::ET_EXEC,
            &["libown.so.1", "libother.so.1"],
            &["$ORIGIN/../lib"],
        ),
    );
    symlink_path(&tool, &prefix.join("bin/tool"));
    let own = cache.join("a-1.0-0/lib/libown.so.1");
    write_file(
        &own,
        x86_64_elf(header::ET_DYN, &["libc.so.6", "libgone.so.1"], &["$ORIGIN"]),
    );
    symlink_path(&own, &prefix.join("lib/libown.so.1"));
    write_file(
        &prefix.join("lib/libother.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let canonical_prefix = fs::canonicalize(&prefix).expect("canonical prefix");
    let canonical_own = fs::canonicalize(&own).expect("canonical own");
    let findings = findings(&stderr);
    assert_eq!(
        findings,
        [
            format!(
                "  {} [{}]: unresolved DT_NEEDED `libgone.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)",
                canonical_own.display(),
                canonical_prefix.display()
            ),
            format!(
                "  bin/tool [{}]: unresolved DT_NEEDED `libother.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)",
                canonical_prefix.display()
            ),
            format!(
                "  lib/libown.so.1 [{}]: unresolved DT_NEEDED `libgone.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)",
                canonical_prefix.display()
            ),
        ],
        "the executable resolves `libown.so.1` in its cache directory, audits it there, and \
         misses `libother.so.1` of the prefix. The prefix symlink of `libown.so.1` expands its \
         `$ORIGIN` to `lib`, thus it is a second visit: {stderr}"
    );

    let run = json::run_json(
        "elf-audit",
        [
            "--prefix".as_ref(),
            prefix.as_os_str(),
            "--pkg-cache".as_ref(),
            cache.as_os_str(),
        ],
    );
    assert_eq!(run.doc["outcome"], "failed", "{}", run.doc);
    assert!(run.doc.get("notes").is_none(), "{}", run.doc);
    let schema = Command::new(env!("CARGO_BIN_EXE_inflexa-pkg"))
        .args(["elf-audit", "--json-schema"])
        .output()
        .expect("run elf-audit --json-schema");
    assert!(schema.status.success(), "elf-audit --json-schema");
    let schema: serde_json::Value =
        serde_json::from_slice(&schema.stdout).expect("the schema parses as JSON");
    assert!(
        !schema.to_string().contains("\"notes\""),
        "the elf-audit schema has no `notes`: {schema}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_a_library_that_a_root_reaches_in_the_cache_is_not_a_root_again_through_its_symlink() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");

    let tool = cache.join("a-1.0-0/bin/tool");
    write_file(
        &tool,
        x86_64_elf(header::ET_EXEC, &["libmid.so.1"], &["$ORIGIN/../lib"]),
    );
    symlink_path(&tool, &prefix.join("bin/tool"));
    // `libmid.so.1` has no `RPATH`: it finds `libleaf.so.1` only through the `DT_RPATH` that it
    // inherits from `bin/tool`.
    for (name, needed) in [
        ("libmid.so.1", "libleaf.so.1"),
        ("libleaf.so.1", "libc.so.6"),
    ] {
        let lib = cache.join("a-1.0-0/lib").join(name);
        write_file(&lib, x86_64_elf(header::ET_DYN, &[needed], &[]));
        symlink_path(&lib, &prefix.join("lib").join(name));
    }

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
    assert!(stdout.contains("3 ELF files audited"), "stdout: {stdout}");
}

#[cfg(unix)]
#[test]
fn scenario_a_symlink_that_escapes_the_prefix_and_the_cache_root_fails() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");
    let outside = tmp.path().join("host-lib");

    let escaped = outside.join("libesc.so.1");
    write_file(&escaped, x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]));
    symlink_path(&escaped, &prefix.join("lib/libesc.so.1"));
    let outside_rpath = outside.to_str().expect("utf8 path").to_string();
    write_file(
        &prefix.join("bin/tool"),
        x86_64_elf(header::ET_EXEC, &["libc.so.6"], &[&outside_rpath]),
    );
    fs::create_dir_all(&cache).expect("create cache");

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let canonical_prefix = fs::canonicalize(&prefix).expect("canonical prefix");
    let canonical_outside = fs::canonicalize(&outside).expect("canonical outside");
    for expected in [
        format!(
            "  lib/libesc.so.1 [{}]: ELF file symlink escapes prefix to `{}`",
            canonical_prefix.display(),
            canonical_outside.join("libesc.so.1").display()
        ),
        format!(
            "  bin/tool [{}]: unsafe DT_RPATH entry `{outside_rpath}` resolves outside prefix to `{}`",
            canonical_prefix.display(),
            canonical_outside.display()
        ),
    ] {
        assert!(
            stderr.contains(&expected),
            "missing `{expected}` in: {stderr}"
        );
    }
}

#[test]
fn scenario_an_invalid_cache_root_is_an_error_before_the_audit() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    fs::create_dir_all(&prefix).expect("create prefix");
    let missing = tmp.path().join("no-such-cache");
    let file = tmp.path().join("cache-file");
    write_file(&file, b"not a directory");

    let out = run_elf_audit(&[&prefix], Some(&missing));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    assert!(
        stderr.contains(&format!("failed to access `{}`", missing.display())),
        "{stderr}"
    );

    let out = run_elf_audit(&[&prefix], Some(&file));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "--pkg-cache `{}` is not a directory",
            file.display()
        )),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_a_cache_root_that_overlaps_a_prefix_is_a_usage_error() {
    let tmp = TempDir::new().expect("tempdir");
    let first = tmp.path().join("cache/env");
    let other = tmp.path().join("tools");
    // A prefix that the audit would fail proves that the refusal comes before any read of it.
    symlink_path(
        &tmp.path().join("missing"),
        &first.join("lib/libdangling.so.1"),
    );
    write_file(
        &first.join("lib/libbroken.so.1"),
        x86_64_elf(header::ET_DYN, &["libmissing.so.9"], &[]),
    );
    fs::create_dir_all(&other).expect("create other prefix");

    for (prefixes, cache, named_prefix) in [
        (vec![&first], &first, &first),
        (vec![&other, &first], &tmp.path().join("cache"), &first),
        // A cache root inside `first` would let `other` resolve into `first`.
        (vec![&other, &first], &first.join("lib"), &first),
    ] {
        let prefix_refs: Vec<&Path> = prefixes.iter().map(|p| p.as_path()).collect();
        let out = run_elf_audit(&prefix_refs, Some(cache));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(i32::from(EXIT_USAGE)), "{stderr}");
        assert!(
            stderr.contains(&format!(
                "--pkg-cache `{}` overlaps --prefix `{}`",
                cache.display(),
                fs::canonicalize(named_prefix).expect("canonical").display()
            )),
            "{stderr}"
        );
        assert!(!stderr.contains("libmissing.so.9"), "{stderr}");
    }
}

#[cfg(unix)]
#[test]
fn scenario_cache_library_symlinks_in_two_directories_each_expand_their_own_origin() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");

    let liba = cache.join("a-1.0-0/lib/liba.so.1");
    write_file(
        &liba,
        x86_64_elf(header::ET_DYN, &["libdep.so.1"], &["$ORIGIN"]),
    );
    symlink_path(&liba, &prefix.join("lib/liba.so.1"));
    symlink_path(&liba, &prefix.join("lib/other/liba.so"));
    write_file(
        &prefix.join("lib/libdep.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let findings: Vec<&str> = stderr.lines().skip(1).collect();
    assert_eq!(
        findings,
        [format!(
            "  lib/other/liba.so [{}]: unresolved DT_NEEDED `libdep.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)",
            fs::canonicalize(&prefix)
                .expect("canonical prefix")
                .display()
        )],
        "a `dlopen` of `lib/other/liba.so` searches `lib/other`: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_a_cache_lookup_that_escapes_both_roots_fails_and_a_slash_dt_needed_into_the_cache_passes()
 {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");
    let outside = tmp.path().join("host-lib");

    let tool = cache.join("a-1.0-0/bin/tool");
    write_file(
        &tool,
        x86_64_elf(header::ET_EXEC, &["libesc.so.1"], &["$ORIGIN/../lib"]),
    );
    symlink_path(&tool, &prefix.join("bin/tool"));
    let escaped = outside.join("libesc.so.1");
    write_file(&escaped, x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]));
    symlink_path(&escaped, &cache.join("a-1.0-0/lib/libesc.so.1"));

    let slash_target = cache.join("b-1.0-0/lib/libslash.so.1");
    write_file(
        &slash_target,
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    let slash_needed = fs::canonicalize(&slash_target)
        .expect("canonical slash target")
        .to_str()
        .expect("utf8 path")
        .to_string();
    write_file(
        &prefix.join("lib/libuser.so.1"),
        x86_64_elf(header::ET_DYN, &[&slash_needed], &[]),
    );

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let canonical_prefix = fs::canonicalize(&prefix).expect("canonical prefix");
    let canonical_escaped = fs::canonicalize(&escaped).expect("canonical escaped");
    let cache_link = fs::canonicalize(&cache)
        .expect("canonical cache")
        .join("a-1.0-0/lib/libesc.so.1");
    let findings = findings(&stderr);
    assert_eq!(
        findings,
        [
            format!(
                "  {} [{}]: ELF file symlink escapes prefix to `{}`",
                cache_link.display(),
                canonical_prefix.display(),
                canonical_escaped.display()
            ),
            format!(
                "  bin/tool [{}]: DT_NEEDED `libesc.so.1` resolves to symlink escaping prefix (`{}`)",
                canonical_prefix.display(),
                canonical_escaped.display()
            ),
        ],
        "the cache lookup fails closed, and `lib/libuser.so.1` resolves its slash DT_NEEDED in the \
         cache: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_a_shared_library_with_pt_interp_in_the_cache_searches_the_directory_of_its_symlink() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");

    // Such as `libc.so.6` or `libQt5Core.so.5`: `ET_DYN` with `PT_INTERP`, `DT_SONAME`, and no
    // `DF_1_PIE`.
    let lib = cache.join("q-1.0-0/lib/libq.so.5");
    write_file(
        &lib,
        build_elf64_le_dyn(
            &Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libdep.so.1"],
                rpaths: &["$ORIGIN"],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            },
            Some("libq.so.5"),
            0,
        ),
    );
    symlink_path(&lib, &prefix.join("lib/libq.so.5"));
    write_file(
        &prefix.join("lib/libdep.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "stdout={stdout}, stderr={stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_a_position_independent_executable_in_the_cache_searches_its_own_cache_directory() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let cache = tmp.path().join("pkg-cache");

    // `DF_1_PIE` marks a program also with a `DT_SONAME`. Without `DF_1_PIE`, as an older linker
    // writes it, `PT_INTERP` without `DT_SONAME` marks a program.
    for (name, soname, flags_1) in [
        ("pie-flag", Some("libpie.so.1"), dynamic::DF_1_PIE),
        ("pie-old", None, 0),
    ] {
        let tool = cache.join("a-1.0-0/bin").join(name);
        write_file(
            &tool,
            build_elf64_le_dyn(
                &Elf64Spec {
                    e_type: header::ET_DYN,
                    e_machine: header::EM_X86_64,
                    needed: &["libother.so.1"],
                    rpaths: &["$ORIGIN/../lib"],
                    runpaths: &[],
                    interp: Some("/lib64/ld-linux-x86-64.so.2"),
                },
                soname,
                flags_1,
            ),
        );
        symlink_path(&tool, &prefix.join("bin").join(name));
    }
    write_file(
        &prefix.join("lib/libother.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );

    let out = run_elf_audit(&[&prefix], Some(&cache));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let canonical_prefix = fs::canonicalize(&prefix).expect("canonical prefix");
    let findings = findings(&stderr);
    assert_eq!(
        findings,
        ["pie-flag", "pie-old"].map(|name| format!(
            "  bin/{name} [{}]: unresolved DT_NEEDED `libother.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)",
            canonical_prefix.display()
        )),
        "a program in the cache searches `a-1.0-0/lib`, not `lib` of the prefix: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn scenario_inert_absent_build_host_absolute_rpath_is_skipped_while_writable_or_managed_fail() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");

    // 1) Inert absent build-host absolute DT_RPATH (conda-forge perl shape) alongside valid
    // `$ORIGIN/../lib` passes without adding the absent path to search dirs.
    let ok_prefix = tmp.path().join("perl-ok");
    write_file(
        &ok_prefix.join("lib/libdep.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    write_file(
        &ok_prefix.join("lib/libperl.so"),
        x86_64_elf(
            header::ET_DYN,
            &["libdep.so.1", "libc.so.6"],
            &[
                "/home/conda/feedstock_root/build_artifacts/perl_1790377356518/_build_env/lib:$ORIGIN",
            ],
        ),
    );
    let ok_out = run_elf_audit(&[&ok_prefix], None);
    assert_eq!(
        ok_out.status.code(),
        Some(i32::from(EXIT_OK)),
        "inert absent build-host RPATH must pass: stderr={}",
        String::from_utf8_lossy(&ok_out.stderr)
    );

    // 1b) Inert absent build-host absolute DT_RUNPATH passes just like DT_RPATH (KF10).
    let ok_runpath_prefix = tmp.path().join("perl-runpath-ok");
    write_file(
        &ok_runpath_prefix.join("lib/libdep.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    write_file(
        &ok_runpath_prefix.join("lib/libperl_runpath.so"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_DYN,
            e_machine: header::EM_X86_64,
            needed: &["libdep.so.1", "libc.so.6"],
            rpaths: &[],
            runpaths: &[
                "/home/conda/feedstock_root/build_artifacts/perl_1790377356518/_build_env/lib:$ORIGIN",
            ],
            interp: None,
        }),
    );
    let ok_rp_out = run_elf_audit(&[&ok_runpath_prefix], None);
    assert_eq!(
        ok_rp_out.status.code(),
        Some(i32::from(EXIT_OK)),
        "inert absent build-host DT_RUNPATH must pass: stderr={}",
        String::from_utf8_lossy(&ok_rp_out.stderr)
    );

    // 1c) A path below a directory that this user cannot search is not inert, whoever owns the
    // directory.
    if !running_as_root() {
        let hidden = tmp.path().join("hidden");
        fs::create_dir(&hidden).expect("create hidden dir");
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        let _restore = RestoreMode(vec![hidden.clone()]);
        let root_home = Path::new(if cfg!(target_os = "macos") {
            "/private/var/root"
        } else {
            "/root"
        });
        for (name, dir) in [("root-home", root_home), ("user-hidden", hidden.as_path())] {
            let entry = dir.join("inflexa-nonexistent/lib");
            let prefix = tmp.path().join(name);
            let rpath = format!("{}:$ORIGIN", entry.display());
            write_file(
                &prefix.join("lib/libperl.so"),
                x86_64_elf(header::ET_DYN, &["libc.so.6"], &[&rpath]),
            );
            let out = run_elf_audit(&[&prefix], None);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{name}");
            let reason = format!(
                "failed to resolve DT_RPATH entry `{}`: Permission denied",
                entry.display()
            );
            assert!(stderr.contains(&reason), "{name}: {stderr}");
        }
    }

    // 2) Negative cases that MUST still fail:
    // - absent path under world-writable `/tmp`
    // - absent path under a user-owned writable directory (`tmp.path()`)
    // - absent path under managed prefixes (`/opt/env`, `/opt/tools`, `/opt/build`)
    // - `$ORIGIN` traversal to an absent path that the owner of the prefix can make
    // - glibc dynamic string tokens (`$LIB`, `${LIB}`, `$PLATFORM`, `${PLATFORM}`) (CF06)
    // - `..` traversal in an absolute path
    // - existing outside path (`/usr/lib`)
    // Note: `other_prefixes` under root-owned dirs and dangling symlinks under accepted dirs
    // are tested directly in `elf_audit.rs` unit tests so `/tmp` or user ownership never shadows
    // those branches (KF10, KF24, KF30).
    let user_absent = tmp.path().join("user-absent-dir/lib");

    let cases: Vec<(&str, bool, String)> = vec![
        (
            "writable_tmp",
            false,
            "/tmp/inflexa-nonexistent-rpath/lib:$ORIGIN".to_string(),
        ),
        (
            "writable_user_dir",
            false,
            format!("{}:$ORIGIN", user_absent.display()),
        ),
        (
            "managed_opt_env",
            false,
            "/opt/env/inflexa-nonexistent-lib:$ORIGIN".to_string(),
        ),
        (
            "managed_opt_tools",
            false,
            "/opt/tools/inflexa-nonexistent-lib:$ORIGIN".to_string(),
        ),
        (
            "managed_opt_build",
            false,
            "/opt/build/inflexa-nonexistent-lib:$ORIGIN".to_string(),
        ),
        (
            "origin_escape_into_a_writable_dir",
            false,
            "$ORIGIN/../../inflexa-nonexistent-src:$ORIGIN".to_string(),
        ),
        (
            "origin_not_at_the_start",
            false,
            "/home/$ORIGIN/nonexistent:$ORIGIN".to_string(),
        ),
        (
            "origin_escape_dst_lib",
            false,
            format!("$ORIGIN{}/home/conda/$LIB:$ORIGIN", "/..".repeat(40)),
        ),
        (
            "origin_escape_dotdot_after_a_name",
            false,
            format!(
                "$ORIGIN{}/home/conda/../nonexistent:$ORIGIN",
                "/..".repeat(40)
            ),
        ),
        (
            "dst_dollar_lib",
            false,
            "/home/conda/$LIB/nonexistent:$ORIGIN".to_string(),
        ),
        (
            "dst_braced_lib",
            false,
            "/home/conda/${LIB}/nonexistent:$ORIGIN".to_string(),
        ),
        (
            "dst_dollar_platform",
            false,
            "/home/conda/$PLATFORM/nonexistent:$ORIGIN".to_string(),
        ),
        (
            "dst_braced_platform_runpath",
            true,
            "/home/conda/${PLATFORM}/nonexistent:$ORIGIN".to_string(),
        ),
        (
            "dotdot_in_absolute",
            false,
            "/home/conda/../nonexistent:$ORIGIN".to_string(),
        ),
        ("existing_usr_lib", false, "/usr/lib:$ORIGIN".to_string()),
        (
            "writable_tmp_runpath",
            true,
            "/tmp/inflexa-nonexistent-runpath/lib:$ORIGIN".to_string(),
        ),
    ];

    for (label, use_runpath, rpath) in cases {
        let p = tmp.path().join(format!("neg-{label}"));
        write_file(
            &p.join("lib/libdep.so.1"),
            x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
        );
        let elf = if use_runpath {
            build_elf64_le(&Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libdep.so.1", "libc.so.6"],
                rpaths: &[],
                runpaths: &[&rpath],
                interp: None,
            })
        } else {
            x86_64_elf(header::ET_DYN, &["libdep.so.1", "libc.so.6"], &[&rpath])
        };
        write_file(&p.join("lib/libtarget.so"), elf);
        let out = run_elf_audit(&[p.as_path()], None);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_ERROR)),
            "negative case `{label}` (rpath={rpath:?}) must fail; stdout={} stderr={stderr}",
            String::from_utf8_lossy(&out.stdout)
        );
        let expected_tag = if use_runpath {
            "unsafe DT_RUNPATH entry"
        } else {
            "unsafe DT_RPATH entry"
        };
        assert!(
            stderr.contains(expected_tag),
            "negative case `{label}` must report {expected_tag}: {stderr}"
        );
    }
}

#[test]
fn scenario_elf_audit_json_emits_walked_elf_files_on_passed_and_failed_runs_kf48() {
    let tmp = TempDir::new().expect("tempdir");

    // 1) Passed prefix with dynamic executable, dynamic shared library, and static executable.
    let ok_prefix = tmp.path().join("ok-elf-files");
    let pkg_cache = tmp.path().join("pkg-cache");
    write_file(
        &pkg_cache.join("demo-1.0-0/lib/libdemo.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    fs::create_dir_all(ok_prefix.join("lib")).expect("mkdir lib");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        pkg_cache.join("demo-1.0-0/lib/libdemo.so.1"),
        ok_prefix.join("lib/libdemo.so.1"),
    )
    .expect("symlink libdemo");
    write_file(
        &ok_prefix.join("bin/dyn-app"),
        build_elf64_le(&Elf64Spec {
            e_type: header::ET_EXEC,
            e_machine: header::EM_X86_64,
            needed: &["libdemo.so.1", "libc.so.6"],
            rpaths: &["$ORIGIN/../lib"],
            runpaths: &[],
            interp: Some("/lib64/ld-linux-x86-64.so.2"),
        }),
    );
    // Genuine static ET_EXEC ELF64 with one PT_LOAD and no PT_DYNAMIC phdr.
    let mut static_elf = vec![0u8; 64 + 56];
    static_elf[0..4].copy_from_slice(header::ELFMAG);
    static_elf[header::EI_CLASS] = header::ELFCLASS64;
    static_elf[header::EI_DATA] = header::ELFDATA2LSB;
    static_elf[header::EI_VERSION] = header::EV_CURRENT;
    static_elf[16..18].copy_from_slice(&header::ET_EXEC.to_le_bytes());
    static_elf[18..20].copy_from_slice(&header::EM_X86_64.to_le_bytes());
    static_elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    static_elf[32..40].copy_from_slice(&64u64.to_le_bytes());
    static_elf[52..54].copy_from_slice(&64u16.to_le_bytes());
    static_elf[54..56].copy_from_slice(&56u16.to_le_bytes());
    static_elf[56..58].copy_from_slice(&1u16.to_le_bytes());
    static_elf[64..68].copy_from_slice(&goblin::elf::program_header::PT_LOAD.to_le_bytes());
    static_elf[68..72].copy_from_slice(
        &(goblin::elf::program_header::PF_R | goblin::elf::program_header::PF_X).to_le_bytes(),
    );
    static_elf[96..104].copy_from_slice(&120u64.to_le_bytes());
    static_elf[104..112].copy_from_slice(&120u64.to_le_bytes());
    static_elf[112..120].copy_from_slice(&0x1000u64.to_le_bytes());
    write_file(&ok_prefix.join("bin/static-app"), static_elf);

    let pass_run = json::run_json(
        "elf-audit",
        [
            "--prefix".as_ref(),
            ok_prefix.as_os_str(),
            "--pkg-cache".as_ref(),
            pkg_cache.as_os_str(),
        ],
    );
    assert_eq!(
        pass_run.code,
        i32::from(EXIT_OK),
        "doc: {} stderr: {}",
        pass_run.doc,
        pass_run.stderr
    );
    assert_eq!(pass_run.doc["schema"], 1);
    assert_eq!(pass_run.doc["outcome"], "passed");
    let p0 = &pass_run.doc["prefixes"][0];
    let files = p0["elf_files"].as_array().expect("elf_files array");
    assert_eq!(
        p0["elf_files_audited"].as_u64(),
        Some(files.len() as u64),
        "elf_files length must equal elf_files_audited: {}",
        pass_run.doc
    );
    let by_rel: std::collections::BTreeMap<&str, &serde_json::Value> = files
        .iter()
        .map(|v| (v["file"].as_str().expect("file str"), v))
        .collect();
    assert_eq!(by_rel["bin/dyn-app"]["kind"], "executable");
    assert_eq!(by_rel["bin/dyn-app"]["dynamic"], true);
    assert_eq!(by_rel["bin/static-app"]["kind"], "executable");
    assert_eq!(by_rel["bin/static-app"]["dynamic"], false);
    assert_eq!(by_rel["lib/libdemo.so.1"]["kind"], "library");
    assert_eq!(by_rel["lib/libdemo.so.1"]["dynamic"], true);
    assert!(
        by_rel["lib/libdemo.so.1"]["real_path"]
            .as_str()
            .is_some_and(|p| p.ends_with("demo-1.0-0/lib/libdemo.so.1")),
        "real_path must resolve symlink into pkg-cache: {}",
        by_rel["lib/libdemo.so.1"]
    );

    // 2) Failed prefix STILL emits `elf_files` so `compare-ldd.py targets` works on failing runs!
    let fail_prefix = tmp.path().join("fail-elf-files");
    write_file(
        &fail_prefix.join("lib/libbroken.so.1"),
        x86_64_elf(header::ET_DYN, &["libmissing_xyz.so.9", "libc.so.6"], &[]),
    );
    let fail_run = json::run_json("elf-audit", ["--prefix".as_ref(), fail_prefix.as_os_str()]);
    assert_eq!(
        fail_run.code,
        i32::from(EXIT_ERROR),
        "doc: {}",
        fail_run.doc
    );
    assert_eq!(fail_run.doc["schema"], 1);
    assert_eq!(fail_run.doc["outcome"], "failed");
    let fp0 = &fail_run.doc["prefixes"][0];
    let f_files = fp0["elf_files"].as_array().expect("failed elf_files array");
    assert_eq!(f_files.len(), 1, "doc: {}", fail_run.doc);
    assert_eq!(f_files[0]["file"], "lib/libbroken.so.1");
    assert_eq!(f_files[0]["kind"], "library");
    assert_eq!(f_files[0]["dynamic"], true);
}

#[cfg(unix)]
#[test]
fn scenario_elf_audit_emits_intra_prefix_symlink_aliases_kinds_and_unreadable_file_kf54_kf59() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().expect("tempdir");

    // 1. KF54: placeholder-copied regular prefix library `lib/libfoo.so.1.2.3` + same-dir
    //    intra-prefix symlink `lib/libfoo.so.1 -> libfoo.so.1.2.3` + cross-dir intra-prefix
    //    symlink `lib/sub/liborig.so -> ../liborig.so.1` with `$ORIGIN` RPATH + PIE/PT_INTERP
    //    `kind` classification (KF59).
    let prefix = tmp.path().join("kf54-prefix");
    write_file(
        &prefix.join("lib/libfoo.so.1.2.3"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    symlink_path(
        Path::new("libfoo.so.1.2.3"),
        &prefix.join("lib/libfoo.so.1"),
    );
    write_file(
        &prefix.join("lib/libdep.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    // `lib/liborig.so.1` uses `$ORIGIN` to find `libdep.so.1` in `lib/`, while cross-dir alias
    // `lib/sub/liborig.so -> ../liborig.so.1` expands `$ORIGIN` to `lib/sub/` (where `libdep.so.1`
    // is absent -> cross-dir alias must be audited for its own `$ORIGIN` and emitted in `elf_files`).
    write_file(
        &prefix.join("lib/liborig.so.1"),
        x86_64_elf(header::ET_DYN, &["libdep.so.1", "libc.so.6"], &["$ORIGIN"]),
    );
    symlink_path(
        Path::new("../liborig.so.1"),
        &prefix.join("lib/sub/liborig.so"),
    );
    // KF59 `kind` cases:
    //   - `bin/pie-df1`: ET_DYN with DF_1_PIE (and even DT_SONAME) -> `executable`
    //   - `bin/pie-old`: ET_DYN with PT_INTERP and NO DT_SONAME -> `executable`
    //   - `lib/libinterp.so.1`: ET_DYN with PT_INTERP AND DT_SONAME (like libc.so.6) -> `library`
    write_file(
        &prefix.join("bin/pie-df1"),
        build_elf64_le_dyn(
            &Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libfoo.so.1", "libc.so.6"],
                rpaths: &["$ORIGIN/../lib"],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            },
            Some("libpie.so.1"),
            dynamic::DF_1_PIE,
        ),
    );
    write_file(
        &prefix.join("bin/pie-old"),
        build_elf64_le_dyn(
            &Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libc.so.6"],
                rpaths: &[],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            },
            None,
            0,
        ),
    );
    write_file(
        &prefix.join("lib/libinterp.so.1"),
        build_elf64_le_dyn(
            &Elf64Spec {
                e_type: header::ET_DYN,
                e_machine: header::EM_X86_64,
                needed: &["libc.so.6"],
                rpaths: &[],
                runpaths: &[],
                interp: Some("/lib64/ld-linux-x86-64.so.2"),
            },
            Some("libinterp.so.1"),
            0,
        ),
    );

    let run = json::run_json("elf-audit", ["--prefix".as_ref(), prefix.as_os_str()]);
    // Cross-dir alias `lib/sub/liborig.so` fails on `libdep.so.1` because its `$ORIGIN` is `lib/sub`.
    assert_eq!(run.code, i32::from(EXIT_ERROR), "doc={}", run.doc);
    assert_eq!(run.doc["outcome"], "failed");
    let failures = run.doc["failures"].as_array().expect("failures array");
    assert!(
        failures.iter().any(|f| {
            f["file"] == "lib/sub/liborig.so"
                && f["detail"]
                    .as_str()
                    .is_some_and(|d| d.contains("libdep.so.1"))
        }),
        "KF54: cross-dir intra-prefix symlink must be audited for its own $ORIGIN: {}",
        run.doc
    );

    let p0 = &run.doc["prefixes"][0];
    // 6 audited in parsed_elfs: bin/pie-df1, bin/pie-old, lib/libdep.so.1, lib/libfoo.so.1.2.3,
    // lib/libinterp.so.1, lib/liborig.so.1, lib/sub/liborig.so -> 7 parsed_elfs, PLUS 1 same-dir
    // alias `lib/libfoo.so.1` -> 8 entries in `elf_files`!
    assert_eq!(
        p0["elf_files_audited"], 7,
        "elf_files_audited must count parsed_elfs only: {}",
        run.doc
    );
    let files = p0["elf_files"].as_array().expect("elf_files array");
    let by_rel: std::collections::BTreeMap<&str, &serde_json::Value> = files
        .iter()
        .map(|v| (v["file"].as_str().expect("file"), v))
        .collect();
    assert_eq!(
        files.len(),
        8,
        "KF54: elf_files must include same-dir intra-prefix symlink alias lib/libfoo.so.1: {:?}",
        by_rel.keys().collect::<Vec<_>>()
    );
    let canon_foo = fs::canonicalize(prefix.join("lib/libfoo.so.1.2.3"))
        .expect("canon foo")
        .display()
        .to_string();
    assert_eq!(by_rel["lib/libfoo.so.1"]["kind"], "library");
    assert_eq!(by_rel["lib/libfoo.so.1"]["dynamic"], true);
    assert_eq!(
        by_rel["lib/libfoo.so.1"]["real_path"],
        canon_foo.as_str(),
        "KF54: intra-prefix alias must emit target real_path"
    );
    assert_eq!(by_rel["lib/sub/liborig.so"]["kind"], "library");
    assert_eq!(by_rel["bin/pie-df1"]["kind"], "executable");
    assert_eq!(by_rel["bin/pie-old"]["kind"], "executable");
    assert_eq!(by_rel["lib/libinterp.so.1"]["kind"], "library");

    // 2. KF59 / CF18: unreadable 0o000 ELF regular file in prefix must fail closed.
    if !running_as_root() {
        let unread_prefix = tmp.path().join("kf59-unreadable");
        let secret_elf = unread_prefix.join("lib/libunreadable.so.1");
        write_file(&secret_elf, x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]));
        fs::set_permissions(&secret_elf, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        let _restore = RestoreMode(vec![secret_elf.clone()]);

        let unread_run = json::run_json(
            "elf-audit",
            ["--prefix".as_ref(), unread_prefix.as_os_str()],
        );
        assert_eq!(
            unread_run.code,
            i32::from(EXIT_ERROR),
            "KF59/CF18: unreadable 0o000 ELF file must fail closed: {}",
            unread_run.doc
        );
        assert_eq!(unread_run.doc["outcome"], "failed");
        let u_failures = unread_run.doc["failures"]
            .as_array()
            .expect("unreadable failures");
        assert!(
            u_failures
                .iter()
                .any(|f| f["file"] == "lib/libunreadable.so.1"),
            "KF59/CF18: unreadable ELF file must be named in failures: {}",
            unread_run.doc
        );
    }
}

#[test]
fn scenario_cross_dir_intra_prefix_symlink_without_origin_is_audited_separately_kf64() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("kf64-prefix");
    fs::create_dir_all(prefix.join("lib/sub")).expect("mkdir lib/sub");
    fs::create_dir_all(prefix.join("bin")).expect("mkdir bin");

    // 1. Broken library WITHOUT `$ORIGIN` RPATH + cross-dir intra-prefix symlink:
    //    `elf-audit` must report the unresolved SONAME under BOTH `lib/libbroken.so.1` AND
    //    `lib/sub/libbroken.so.1` so `compare-ldd.py` (same-dir KF21) sees a finding for both.
    write_file(
        &prefix.join("lib/libbroken.so.1"),
        x86_64_elf(header::ET_DYN, &["libmissing_kf64.so.9"], &[]),
    );
    std::os::unix::fs::symlink("../libbroken.so.1", prefix.join("lib/sub/libbroken.so.1"))
        .expect("symlink cross-dir broken");

    // 2. Inherited-RPATH library loaded by `bin/app` from `lib/libmid.so.1`, with an unreferenced
    //    cross-dir symlink `lib/sub/libmid.so.1 -> ../libmid.so.1` (no `$ORIGIN`). `lib/libmid.so.1`
    //    passes via `bin/app`'s inherited `DT_RPATH`, while `lib/sub/libmid.so.1` has no loader in
    //    `lib/sub/` and MUST still be audited standalone (reporting `libpriv_kf64.so.1`).
    fs::create_dir_all(prefix.join("lib/priv")).expect("mkdir lib/priv");
    write_file(
        &prefix.join("lib/priv/libpriv_kf64.so.1"),
        x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
    );
    write_file(
        &prefix.join("lib/libmid.so.1"),
        x86_64_elf(header::ET_DYN, &["libpriv_kf64.so.1"], &[]),
    );
    std::os::unix::fs::symlink("../libmid.so.1", prefix.join("lib/sub/libmid.so.1"))
        .expect("symlink cross-dir mid");
    write_file(
        &prefix.join("bin/app"),
        x86_64_elf(
            header::ET_EXEC,
            &["libmid.so.1"],
            &["$ORIGIN/../lib", "$ORIGIN/../lib/priv"],
        ),
    );

    let run = json::run_json("elf-audit", ["--prefix".as_ref(), prefix.as_os_str()]);
    assert_eq!(run.code, i32::from(EXIT_ERROR), "doc={}", run.doc);
    let failures = run.doc["failures"].as_array().expect("failures");
    let failed_files: std::collections::BTreeSet<&str> =
        failures.iter().filter_map(|f| f["file"].as_str()).collect();
    assert!(
        failed_files.contains("lib/libbroken.so.1")
            && failed_files.contains("lib/sub/libbroken.so.1"),
        "KF64: broken library and its cross-dir symlink must both be reported: {:?}",
        failures
    );
    assert!(
        !failed_files.contains("lib/libmid.so.1"),
        "lib/libmid.so.1 should pass via bin/app inherited DT_RPATH: {:?}",
        failures
    );
    assert!(
        failed_files.contains("lib/sub/libmid.so.1"),
        "KF64: unreferenced cross-dir symlink lib/sub/libmid.so.1 must be audited standalone: {:?}",
        failures
    );
}

// `cairo` of conda-forge has `$ORIGIN/../../src`. In `/opt/env` that is `/opt/src`, which only root
// can make. In a project environment it is next to the environment, where its owner can make it.
#[cfg(unix)]
#[test]
fn scenario_an_absent_path_above_origin_passes_only_where_root_alone_can_make_it() {
    let tmp = TempDir::new().expect("tempdir");
    let cairo = |name: &str, rpath: &str| {
        let prefix = tmp.path().join(name);
        write_file(
            &prefix.join("lib/libdep.so.1"),
            x86_64_elf(header::ET_DYN, &["libc.so.6"], &[]),
        );
        write_file(
            &prefix.join("lib/libcairo-gobject.so.2"),
            x86_64_elf(header::ET_DYN, &["libdep.so.1"], &["$ORIGIN", rpath]),
        );
        run_elf_audit(&[&prefix], None)
    };

    for origin in ["$ORIGIN", "${ORIGIN}"] {
        let root_owned = format!("{origin}{}/usr/inflexa-nonexistent-src", "/..".repeat(40));
        let out = cairo(&format!("root-owned-{}", origin.len()), &root_owned);
        assert_eq!(
            out.status.code(),
            Some(i32::from(EXIT_OK)),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let out = cairo("project", "$ORIGIN/../../src");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let root = fs::canonicalize(tmp.path().join("project")).expect("canonical prefix");
    assert_eq!(
        findings(&stderr),
        [format!(
            "  lib/libcairo-gobject.so.2 [{}]: unsafe DT_RPATH entry `$ORIGIN/../../src` points outside prefix",
            root.display()
        )]
    );
}

fn elf(e_type: u16, needed: &[&str], rpaths: &[&str], runpaths: &[&str]) -> Vec<u8> {
    build_elf64_le(&Elf64Spec {
        e_type,
        e_machine: header::EM_X86_64,
        needed,
        rpaths,
        runpaths,
        interp: (e_type == header::ET_EXEC).then_some("/lib64/ld-linux-x86-64.so.2"),
    })
}

// Each result is the one of glibc 2.41 for a `dlopen` of the library in the program.
#[test]
fn scenario_a_library_of_site_packages_searches_the_rpath_of_its_python() {
    let tmp = TempDir::new().expect("tempdir");
    let site_packages = "lib/python3.12/site-packages";
    let audit = |name: &str, python: Option<Vec<u8>>, files: &[(&str, Vec<u8>)]| {
        let prefix = tmp.path().join(name);
        write_file(
            &prefix.join("lib/libz.so.1"),
            elf(header::ET_DYN, &["libc.so.6"], &[], &[]),
        );
        if let Some(python) = python {
            write_file(&prefix.join("bin/python3.12"), python);
        }
        for (path, bytes) in files {
            write_file(&prefix.join(path), bytes);
        }
        let out = run_elf_audit(&[&prefix], None);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let failed: Vec<String> = findings(&stderr)
            .iter()
            .map(|line| {
                line.trim()
                    .split(' ')
                    .next()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        assert_eq!(
            out.status.code(),
            Some(i32::from(if failed.is_empty() {
                EXIT_OK
            } else {
                EXIT_ERROR
            })),
            "{name}: {stderr}"
        );
        assert!(
            findings(&stderr)
                .iter()
                .all(|line| line.contains("unresolved DT_NEEDED `libz.so.1`")),
            "{name}: {stderr}"
        );
        failed
    };
    let python = || {
        Some(elf(
            header::ET_EXEC,
            &["libc.so.6"],
            &["$ORIGIN/../lib"],
            &[],
        ))
    };
    let plain = || elf(header::ET_DYN, &["libz.so.1"], &[], &[]);
    let ext = format!("{site_packages}/pkg/_ext.so");
    let low = format!("{site_packages}/pkg.libs/liblow.so.1");

    assert!(audit("no-search-path", python(), &[(&ext, plain())]).is_empty());
    assert!(
        audit(
            "own-rpath",
            python(),
            &[(&ext, elf(header::ET_DYN, &["libz.so.1"], &["$ORIGIN"], &[]))]
        )
        .is_empty()
    );
    // `liblow.so.1` has no `DT_RUNPATH`, and the one of its loader is not its own.
    assert!(
        audit(
            "below-a-runpath-object",
            python(),
            &[
                (
                    &ext,
                    elf(
                        header::ET_DYN,
                        &["liblow.so.1"],
                        &[],
                        &["$ORIGIN/../pkg.libs"]
                    )
                ),
                (&low, plain()),
            ]
        )
        .is_empty()
    );

    assert_eq!(
        audit(
            "own-runpath",
            python(),
            &[(&ext, elf(header::ET_DYN, &["libz.so.1"], &[], &["$ORIGIN"]))]
        ),
        [ext.as_str()]
    );
    assert_eq!(
        audit(
            "python-with-runpath",
            Some(elf(
                header::ET_EXEC,
                &["libc.so.6"],
                &[],
                &["$ORIGIN/../lib"]
            )),
            &[(&ext, plain())]
        ),
        [ext.as_str()]
    );
    assert_eq!(audit("no-python", None, &[(&ext, plain())]), [ext.as_str()]);
    let other = "lib/python3.11/site-packages/_ext.so";
    assert_eq!(
        audit("other-python", python(), &[(other, plain())]),
        [other]
    );
    let program = format!("{site_packages}/pkg/bin/manager");
    assert_eq!(
        audit(
            "program-in-site-packages",
            python(),
            &[(&program, elf(header::ET_EXEC, &["libz.so.1"], &[], &[]))]
        ),
        [program.as_str()]
    );
    let outside = "lib/plugins/libplugin.so";
    assert_eq!(
        audit("outside-site-packages", python(), &[(outside, plain())]),
        [outside]
    );
}

// The result is the one of glibc 2.41.
#[test]
fn scenario_a_runpath_object_does_not_hide_the_loader_rpath_from_its_dependency() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    let rpath = &["$ORIGIN/../lib"];
    let files = [
        (
            "bin/tool",
            elf(header::ET_EXEC, &["libmid.so.1"], rpath, &[]),
        ),
        (
            "lib/libmid.so.1",
            elf(header::ET_DYN, &["liblow.so.1"], &[], &["$ORIGIN/run"]),
        ),
        (
            "lib/run/liblow.so.1",
            elf(header::ET_DYN, &["libleaf.so.1"], &[], &[]),
        ),
        (
            "lib/libleaf.so.1",
            elf(header::ET_DYN, &["libc.so.6"], &[], &[]),
        ),
    ];
    for (path, bytes) in files {
        write_file(&prefix.join(path), bytes);
    }
    let out = run_elf_audit(&[&prefix], None);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn scenario_the_sysroot_of_a_compiler_is_not_audited_and_resolves_nothing() {
    let tmp = TempDir::new().expect("tempdir");
    let prefix = tmp.path().join("env");
    for triple in ["x86_64-conda-linux-gnu", "aarch64-conda-linux-gnu"] {
        write_file(
            &prefix.join(triple).join("sysroot/usr/bin/makedb"),
            elf(header::ET_EXEC, &["libselinux.so.1"], &[], &[]),
        );
        write_file(
            &prefix.join(triple).join("sysroot/lib64/libsys.so.1"),
            elf(header::ET_DYN, &["libc.so.6"], &[], &[]),
        );
    }
    write_file(
        &prefix.join("lib/libok.so.1"),
        elf(header::ET_DYN, &["libc.so.6"], &[], &[]),
    );
    let out = run_elf_audit(&[&prefix], None);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(i32::from(EXIT_OK)),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("1 ELF files audited"), "stdout: {stdout}");

    let user = elf(
        header::ET_EXEC,
        &["libsys.so.1"],
        &["$ORIGIN/../x86_64-conda-linux-gnu/sysroot/lib64"],
        &[],
    );
    write_file(&prefix.join("bin/tool"), user);
    // Only the two directories of the triples are a sysroot.
    for other in ["sysroot", "lib/sysroot", "x86_64-conda-linux-gnu/lib"] {
        write_file(
            &prefix.join(other).join("libbroken.so"),
            elf(header::ET_DYN, &["libmissing.so.9"], &[], &[]),
        );
    }
    let out = run_elf_audit(&[&prefix], None);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(i32::from(EXIT_ERROR)), "{stderr}");
    let failed: Vec<&str> = findings(&stderr)
        .iter()
        .map(|line| line.trim().split(' ').next().unwrap_or_default())
        .collect();
    assert_eq!(
        failed,
        [
            "bin/tool",
            "lib/sysroot/libbroken.so",
            "sysroot/libbroken.so",
            "x86_64-conda-linux-gnu/lib/libbroken.so"
        ],
        "{stderr}"
    );
    assert!(stderr.contains("`libsys.so.1`"), "{stderr}");
}
