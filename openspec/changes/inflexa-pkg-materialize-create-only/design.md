# Design

## Context

The archived change `2026-12-14-inflexa-pkg-materialize` holds the path-ownership map of `materialize` (rules O1 to O17). Its rows O4, O8, and O9, and parts of O3, O5, O6, O16, and O17, describe the reconcile of an existing prefix. This change removes that path. This design gives the map as it stands after the change. It replaces the map of the archived change for the code on this branch.

## Goals / Non-Goals

**Goals:**
- `materialize` writes only into an absent `--prefix` or an empty directory.
- One check decides that state, before the lockfile read and before any write.
- Each rule of the map keeps its line and its test, or leaves with its code.

**Non-Goals:**
- An update or repair of an existing prefix. A new generation is a new prefix (`ARCHITECTURE.md`, per-project storage layout).
- A lock against two `materialize` runs on one prefix at the same time (see Concurrency).

## Decisions

### 1. Refuse an existing prefix with exit code `2`

**Decision:** `refuse_existing_prefix` (mod.rs:312) runs right after `resolve_target_prefix` and `resolve_target_platform` (mod.rs:85). It reads `symlink_metadata` of the normalized `--prefix`. An absent path passes. A real directory with no entry passes. A file, a symlink (also to an empty directory), or a directory with an entry fails with `PkgError::Usage` (exit `2`): "`--prefix` `<p>` already exists and is not an empty directory; `materialize` only creates a new prefix".

**Rationale:** The state is operator input, as is `--prefix` itself (O17), so it is a usage error. A symlink fails because a link at the prefix path would let writes land outside the normalized path. An empty directory passes because a build can make the mount point first.

**Alternatives considered:** Remove a non-empty prefix first (rejected: `materialize` must not delete operator data). Exit `1` (rejected: the input is wrong, the packages are not).

### 2. The transaction starts from no installed record

**Decision:** `Transaction::from_current_and_desired` gets `std::iter::empty::<&PrefixRecord>()`. The driver has no prefix records. Each desired conda package is an install operation. `post_process` stays, because two desired conda packages can list one path (O5).

## Path-ownership map

Lines refer to the head of this change. A row that the archived map has and this map does not have left with its code.

### Who writes a path

| Path in the prefix | Written by | Record of the owner |
|---|---|---|
| `conda-meta/<key>.json` | `write_prefix_record` conda.rs:1135 | none: it is the record |
| `__clobbers__/<pkg>/<path>` | `rattler` `ClobberRegistry` during a link; removed by `post_process` mod.rs:222 | the `original_path` of a prefix record entry |
| a conda package file (`paths.json` entry, `noarch: python` remapped by `PythonInfo::get_python_noarch_target_path`) | `rattler` `link_package` conda.rs:516, conda.rs:642, or `link_conda_cross_fs` conda.rs:675 | the prefix record of the package |
| a `noarch: python` entry point `bin/<command>` | `write_unix_python_entry_point` conda.rs:1027 | the prefix record of the package |
| a wheel payload file below `site-packages`, the `.dist-info`, console and gui scripts, `bin/pip3.<minor>` for a `pip3` script, and the `.data` categories at their scheme roots | `uv_install_wheel::install_wheel` through `install_resolved_wheel` pypi.rs:1689 | the marked `RECORD` |
| the transient `site-packages/<stem>.data/` tree | `uv_install_wheel::install_wheel` | none: it does not stay |
| `bin/python3.<minor>`, `bin/python3`, `bin/python` | the `python` package | the `python` prefix record |

### Rules

| Rule | Enforced at | Test | Findings | State |
|---|---|---|---|---|
| O1 A package entry path is relative, has no `..` and no empty form, and its first component is not `conda-meta` or `__clobbers__`. It holds for conda `paths.json`, custom `.conda` entries, wheel zip entries, and wheel `RECORD` entries. | `validate_relative_package_path` conda.rs:1195 (reserved first component conda.rs:1218); callers conda.rs:145, :159, :347; pypi.rs:866, :893, :1243 | `scenario_security_path_traversal_external_symlinks_and_tampered_metadata` | F1, F16 (leading `..` half) | Holds. The installed-record half (F5) left with O4. |
| O2 A file that lands directly in `bin/` has no reserved Python script name, with one owner: the `python` package. | `reject_reserved_script` conda.rs:932; `reject_reserved_bin_entry` conda.rs:945; wheel `.data/scripts` and `entry_points.txt` checks in pypi.rs (`validate_reserved_scripts_in_dir` pypi.rs:1352, `validate_entry_points_txt` pypi.rs:1155) | `scenario_entry_point_reserves_python_and_preserves_pkg_cache_hardlinks`; `scenario_preflight_rejects_wheel_script_paths_data_scripts_and_ini_rules` | F33, F35, KT7-1, F37, KT3-1, KT3-2, KT4-1, KT4-3, F17 | Holds. |
| O3 `conda-meta/` and `__clobbers__/` belong to the installer. No package entry, wheel `.data/data/` subdirectory, or `RECORD` entry targets them, in any ASCII case (O15). | O1 for a first component; `.data/data/<reserved>` of a custom wheel pypi.rs:1079, of a cached wheel pypi.rs:1332, through `RECORD` pypi.rs:1257 | `scenario_reserved_installer_directory_names_ignore_ascii_case`; case 1 of the security test | F1, F4, F41, KT10-7 | Holds. A non-directory `conda-meta` (F34) cannot exist: O17 refuses each non-empty prefix. |
| O5 A path that two desired conda packages list: `rattler` keeps one file. `post_process` calls `unclobber`, which picks the winner by `PackageRecord::sort_topologically` of the records (driver.rs:240-246), not by the link order. The other file moves to `__clobbers__/` and leaves. The result is not reported. | `rattler` `ClobberMode::Rename`; `post_process` mod.rs:222; the cross-FS branch registers in the same registry (conda.rs:675) | `scenario_clobbering_conda_packages_keep_one_file` (`clobber-a` wins over `clobber-b`, neither has a dependency) | none | Holds, silent (C231: keep). |
| O6 A conda destination that another desired package wrote is replaced, not written in place. | `rattler` link.rs:197-212, :559-584, :650; `atomic_replace_path` conda.rs:1085; `create_symlink_replacing_existing` conda.rs:1115 | case 2 of `scenario_entry_point_reserves_python_and_preserves_pkg_cache_hardlinks` (a conda file and an entry point on one path: the `pkg-cache/` file keeps its content) | F9, F17, F30 (rejected) | Holds. Reachable only through O5. |
| O7 A path that a resolved wheel writes does not overlap a path that a desired conda package writes. The check runs before `Prefix::create` and exits `1`. | `refuse_shared_wheel_conda_paths` mod.rs:410 with `first_conda_overlap` mod.rs:448, called at mod.rs:167; `conda_destinations` conda.rs:226; `wheel_destinations` pypi.rs:639 with the `pip3` rule pypi.rs:650-653 | `scenario_wheel_and_conda_package_that_write_the_same_path_fail_before_prefix_exists`; `scenario_wheel_data_categories_land_at_their_scheme_roots` | F38, F-A, KT9-1, KT9-2, F40, KT9-3, KT9-4, F42, F43, KT10-1, KT10-2, KT10-4, KT10-5, KT10-6 | Holds. The case of a populated prefix left: a prefix cannot hold an earlier run (O17). The `__pycache__/` overlap (KT10-3) left too: only `uninstall_wheel` removed a conda `__pycache__/`. A conda `__pycache__/` next to a wheel file now installs (the `conda-pycache` case of the O7 test). |
| O10 The `.dist-info` directory of a wheel is the one such directory of the unpacked wheel. `METADATA` name and version agree with the wheel filename. | `find_single_dist_info_dir` pypi.rs:385; the zip scan of the custom wheel preflight | `scenario_pypi_wheel_tag_filtering_digest_checks_and_preflight`; the `dist-info` case of the O7 test | KT2-3, KT9-1, KT10-8 | Holds. |
| O11 A path that two resolved wheels write: the wheel installed later wins, in lockfile order. | none | none | none | Holds, silent (C231: keep). |
| O12 A script below `bin/` has one writer. Its name obeys O2. Its owner follows O5, O7, and O11. | O2; O5, O7, O11 | as O2, O7 | as O2, O7 | Holds. |
| O13 Prefix-root data and headers have one writer. O3 applies below `.data/data/`. | O3; O5, O7, O11 | the reserved part of the preflight test; the `data-data` and `data-headers` cases of the O7 test | KT5-1, KT5-2 (rejected, follow-up) | Holds. |
| O14 A `.pth` file below `site-packages` is a payload file. Python reads it at interpreter start. `materialize` runs no interpreter. | O5, O7 | `scenario_python_pth_execution_through_site_addsitedir_without_pythonpath` | none | Holds. |
| O15 A reserved name ignores ASCII case. A package path is compared byte for byte. | `is_reserved_name` conda.rs:1188, at conda.rs:965, :1218; pypi.rs:1079, :1085, :1257, :1332, :1338 | `Bin/python3.13` case of the entry point test; `scenario_reserved_installer_directory_names_ignore_ascii_case` | F37, F41, KT10-7, KT10-9 | Holds. The shared-scheme-root site left with O9. |
| O16 Links. A package symlink is relative and stays inside its package root. A cached wheel symlink stays inside the wheel root, and no symlink sits below `.dist-info` or `.data/`. A prefix file that shares the inode with a `pkg-cache/` file is never written in place: `uv` makes a mutable copy of `RECORD` (linker.rs:264-267), and the entry-point writer replaces atomically. Cross-filesystem and read-only caches give symlinks with an absolute canonical target. | `validate_symlink_target_within_root` conda.rs:1271; `ExternalSymlinkPolicy::Deny` conda.rs:512, :638, :877; `empty_python_link_json_override` conda.rs:987; `create_symlink_replacing_existing` conda.rs:1115; `install_readonly_cached_wheel` pypi.rs:1893; `ensure_no_escaping_ancestors` conda.rs:1227 | the security test; `scenario_cross_filesystem_readonly_cache_uses_symlinks_without_exdev`; `scenario_single_fs_hardlink_or_reflink_with_placeholder_softlink_noarch_and_wheels`; the entry point test | F2, F7, F9, F10, F14, F15, F18, F20, F24, F26, F30, F31, KT-10, KT-12, KT2-10 | Holds. The symlinked `site-packages` of an existing prefix (F6) cannot exist: O17. The rejected findings treat the prefix or the cache as attacker input. `ARCHITECTURE.md` says that both are our build output. |
| O17 `--prefix` is operator input: a lexical absolute UTF-8 path with no control character, with no shell quote metacharacter when entry points are written. It is absent or an empty real directory. A file, a symlink, or a directory with an entry exits `2` before the lockfile read and before any write. | `resolve_target_prefix` mod.rs:263; `refuse_existing_prefix` mod.rs:312, called at mod.rs:85; `validate_prefix_for_python_scripts` mod.rs:339; `normalize_lexical_path` lockfile.rs:20 | `scenario_existing_prefix_is_refused_before_any_write`; `scenario_relative_prefix_normalization_and_existing_prefix_refusal` | KT-1, F6, KT3-4, F29 (rejected), F34 | Holds. A mutant that skips the refusal makes both tests fail with exit `0` instead of `2`. |

Rows that left with the reconcile path: O4 (validation of installed prefix records), O8 (a wheel uninstall never deletes a path of a staying conda record), and O9 (`uninstall_wheel` deletes only the paths of a validated `RECORD`). Their findings (F5, KT2-1, F36, F39, F-B, KT2-2, KT2-4, KT7-7, KT10-3, F-D, F16 rejected half) describe code that does not exist on this branch.

### Order of the operations

| Step | Operation | Code | It may assume | It must not |
|---|---|---|---|---|
| 1 | Resolve `--prefix` and `--platform`. | mod.rs:83-84 | operator input | create the prefix |
| 2 | Refuse an existing prefix (O17). | mod.rs:85, :312 | step 1 | read or write a file in the prefix |
| 3 | Require `--pkg-cache` to be a directory. Read the lock. Require the environment and the platform. | mod.rs:87-95 | the lockfile is generated input | touch the prefix |
| 4 | Index `custom-pkgs/`. Conda preflight: O1, O2, O3, O16, digests. | mod.rs:97-126 | the cache and `custom-pkgs/` are our build output | write to the cache or to the prefix |
| 5 | Build the transaction from no installed record. `python_info`. | mod.rs:128-157 | step 4 | - |
| 6 | Wheel preflight: tags, digests, O1, O2, O3, O10, O16. | mod.rs:159-166 | as step 4 | write to the prefix |
| 7 | Ownership check of a wheel against a conda package (O7). | mod.rs:167 | steps 4 and 6 are complete | touch the prefix |
| 8 | Create the prefix and the driver. | mod.rs:169-177 | steps 1 to 7 passed; the prefix is absent or empty | - |
| 9 | Link the conda packages. | mod.rs:179-219 | step 8 | write to the cache |
| 10 | `post_process` (O5). | mod.rs:222 | step 9 is complete | - |
| 11 | Install the wheels. | mod.rs:230-249 | O7: no conda package writes a path of a wheel | write to the cache |

### Prefix states

| Prefix state before the run | Preflight failure | Valid run |
| --- | --- | --- |
| Absent | Exit `1` or `2`. `--prefix` is not created. | `--prefix` is created and holds the lockfile environment. |
| Empty real directory | Exit `1` or `2`. The directory stays empty. | As absent. |
| A file, a symlink, or a directory with an entry | Exit `2` from O17 before the lockfile read. | Not possible: exit `2`. |

A run that fails after step 8 (for example a full disk) leaves a partial prefix. A second run on it exits `2`. Production promotes a generation only after `materialize` exits `0` (`ARCHITECTURE.md`), so a partial prefix never reaches a sandbox. KT10-11 is this case.

### Concurrency

| Operations at the same time | Result |
| --- | --- |
| Two `materialize` runs on one absent `--prefix` | Both can pass step 2 before either creates the prefix. The files then mix. Accepted: a provisioner writes each `gen-<N>` once (`ARCHITECTURE.md`), and no lock is in the scope of issue #13. |
| `materialize` and a reader of `pkg-cache/` | No conflict: `materialize` never writes to `pkg-cache/` (O16). |

### Questions for the user

None. The outside review of 2026-12-14 decided the scope: create-only, delete the reconcile path, keep O1, O2, O3, O7, and O16.
