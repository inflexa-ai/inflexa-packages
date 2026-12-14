# Design

## Context

See `proposal.md` for motivation and scope.

Probing `rattler 0.55.13`, `rattler_package_streaming 0.29.2`, `uv-install-wheel 0.0.107`, `uv-extract 0.0.107`, a real `conda-forge` `python-3.12.16` package record in `.pixi/envs/default/conda-meta/`, and CPython `site.py` established the concrete facts that shape this design:

1. **Matching `rattler` install crate:** `rattler = "=0.55.13"` (`default-features = false, features = ["rustls"]`) pins `rattler_conda_types = "=0.60.0"`, `rattler_package_streaming = "=0.29.2"`, `rattler_cache = "=0.12.8"`, `rattler_digest = "=2.1.1"`, and `rattler_networking = "=0.34.13"` — exact matches with the workspace lockfile. A compiled standalone probe confirmed `cargo tree --target all -i openssl-sys` is empty and `cargo tree --target x86_64-unknown-linux-musl -e normal -i libdbus-sys` is empty.
2. **Why `Installer::install` cannot be used directly for read-only cross-FS caches:** Reading `rattler-0.55.13/src/install/installer/mod.rs` and `src/install/link.rs` revealed three incompatibilities with read-only SquashFS CSI mounts:
   - `Installer::install` calls `package_cache.acquire_global_lock()`, which attempts to create a writable lock file inside `pkg-cache/` and fails on a read-only mount.
   - `Installer::install` constructs a `LazyClient` downloader and calls `populate_cache`, whereas `materialize` must be guaranteed offline.
   - `rattler::install::link::link_file` handles `PathType::HardLink` by trying reflink, then hardlink, then falling back to `copy_to_destination` — never creating symlinks to `pkg-cache/` on `EXDEV`. Copying gigabytes of catalog files into container scratch storage defeats the read-only CSI mount architecture.
   By calling `rattler::install`'s lower-level building blocks directly (`InstallDriver`, `Transaction`, `PythonInfo`, `link_package`, `link_file`, `unlink_package`, `python_entry_point_template`, `Prefix`, and `PrefixRecord`), `materialize` stays 100% offline, never writes to `pkg-cache/`, uses `rattler`'s `link_package` natively on one filesystem, and creates symlinks across filesystems while reusing `rattler::install::link_file` for prefix-placeholder patching and intra-package softlinks.
3. **Cross-filesystem and bind-mount `EXDEV`/`EROFS` detection:** On Linux, two bind mounts of the same superblock share `st_dev` yet `link(2)` returns `EXDEV`, and on macOS a read-only mounted volume returns `EROFS` on `hard_link`. Comparing `st_dev` first (different device -> immediate symlink mode) and, when `st_dev` matches, probing `reflink` and `hard_link` on an existing file inside `package_dir` into a temporary probe path inside `target_prefix` (removing the probe file immediately, never writing inside `pkg-cache/`) detects both cross-device mounts and read-only bind mounts reliably.
4. **Python `.pth` files and `site.addsitedir` with zero runtime interpreter:** Inspecting CPython `site.py` (`addsitedir` / `addpackage`) and `conda-forge` `python-3.12.16` confirmed:
   - `bin/python3.12` carries a binary `prefix_placeholder`, so `rattler::install::link_file` copies and patches it into `<prefix>/bin/python3.12` as a real file (never a symlink into `pkg-cache/`), while `bin/python` and `bin/python3` are intra-prefix relative softlinks to `python3.12`.
   - At interpreter start, CPython computes `sys.prefix = <prefix>` and invokes `site.addsitedir("<prefix>/lib/python<X>.<Y>/site-packages")`.
   - `site.addpackage` opens symlinked `.pth` files transparently, executes `import ...` lines, and resolves relative path entries against `sitedir` (`<prefix>/lib/python<X>.<Y>/site-packages`), not the symlink target.
   - Calling `site.addsitedir` in a subprocess during `materialize` has no persistent on-disk effect. Registering `.pth` files through `site.addsitedir` therefore means placing every Python package and `.pth` file directly in `<prefix>/lib/python<major>.<minor>/site-packages/` and omitting `PYTHONPATH`, keeping `inflexa-pkg materialize` free of any Python interpreter dependency.
5. **PyPI wheels in `project.lock` and `custom-pkgs/`:** `pixi.lock` `default` contains PyPI wheels alongside conda packages, and `ARCHITECTURE.md` specifies that `custom-pkgs/` holds private `.conda` or wheel archives. `uv-install-wheel = "=0.0.107"` and `uv-extract = "=0.0.107"` are already locked in `Cargo.lock` and support `LinkMode::Clone` (reflink with automatic hardlink fallback on one filesystem) and `LinkMode::Symlink` (across filesystems, automatically copying mutable `RECORD` files).

## Goals / Non-Goals

**Goals:**
- Assemble one flat, self-consistent prefix offline from `project.lock`, an immutable `pkg-cache/`, and optional `custom-pkgs/`.
- Share lockfile parsing between `solve` and `materialize` via one internal `lockfile` module.
- Use `rattler = "=0.55.13"` install primitives for conda packages and `uv-install-wheel = "=0.0.107"` for PyPI wheels, with zero HTTP client constructed in `materialize` and zero `openssl-sys` or `libdbus-sys` (musl) in the dependency graph.
- Guarantee zero writes to `pkg-cache/` and zero mutation of `--prefix` when any locked package is absent or invalid.
- Support deterministic testing with real `.conda` and `.whl` fixtures created via libraries (`rattler_package_streaming::write`, `zip`), real cross-filesystem read-only mounts (`/dev/shm` on Linux, read-only `hdiutil` disk image on macOS), and real Python `.pth` execution via `site.addsitedir`.

**Non-Goals:**
- Changing `solve` behavior (only moving the shared `rattler_lock` read helper to `src/lockfile.rs`).
- Executing package `post-link.sh` scripts during materialization (matches `rattler` default `execute_link_scripts(false)` and preserves zero runtime shell/interpreter dependency).
- Implementing `load-check`, `elf-audit` (#14), `sbom`, release builds (#15), or SquashFS image creation (#9).
- Building Python sdists during offline materialization (sdists must be pre-built into wheels or `.conda` archives before `materialize`).
- Free-threaded `python` builds (`*_cp31Xt`, `python_site_packages_path = lib/python3.1Xt/site-packages`): `materialize` derives `cp31X` wheel tags, so it refuses a `python` record whose `python_site_packages_path` differs from the native `lib/python<major>.<minor>/site-packages` with exit code `2`.

## Path-ownership map

This section is the contract of the review. Each rule names the line that enforces it, the test that fails without it, and the findings that it answers. A finding outside the map extends the map or is hygiene. Lines of O3, O7, O8, O9, O10, and O15 refer to the round 11 commit. Other lines refer to `d993e02`.

The root cause of the open findings: `materialize` runs two installers into one prefix, `rattler` for conda packages and `uv-install-wheel` for wheels. Each installer knows its own files. No code holds the fact that both need: which package owns a path in the prefix. Each review round from 7 to 9 found one more spelling of that missing fact (a marked `.dist-info`, a `.dist-info` name, one `RECORD` entry, a payload path, the case of a reserved name). Rule O7 (approved in C231) replaces these patches with one check that runs before the prefix exists.

### Who writes a path

| Path in the prefix | Written by | Record of the owner |
|---|---|---|
| `conda-meta/<key>.json` | `materialize`, `write_prefix_record` conda.rs:1136; removed by `unlink_package` mod.rs:228 | none: it is the record |
| `__clobbers__/<pkg>/<path>` | `rattler` `ClobberRegistry` during a link; removed by `post_process` mod.rs:294 | the `original_path` of a prefix record entry |
| a conda package file, `paths.json` entry, `noarch: python` remapped by `PythonInfo::get_python_noarch_target_path` | `rattler` `link_package` conda.rs:517, or `link_conda_cross_fs` conda.rs:676 | the prefix record of the package |
| a `noarch: python` entry point `bin/<command>` | `write_unix_python_entry_point` conda.rs:1028 | the prefix record of the package |
| a wheel payload file below `site-packages` | `uv_install_wheel::link_wheel_files` | the marked `RECORD` |
| a wheel `.dist-info` (`RECORD`, `METADATA`, `WHEEL`, `INSTALLER`) | `uv_install_wheel::install_wheel` | its own `RECORD` |
| a wheel console or gui script `bin/<name>`, and `bin/pip3.<minor>` when the wheel has a `pip3` console script (`EntryPoints::parse` drops each `pip3.<N>` and adds that launcher, script.rs:88-101) | `uv_install_wheel::write_script_entrypoints` | the marked `RECORD` |
| the transient `site-packages/<stem>.data/` tree: `link_wheel_files` links the whole wheel, `install_data` moves the `.data` files out, then `remove_dir_all` removes the tree (install.rs:129-144) | `uv_install_wheel::install_wheel` | none: it does not stay |
| a wheel `.data/scripts/<x>` to `bin/<x>`, `.data/data/<x>` to `<prefix>/<x>`, `.data/headers/<x>` to `include/python<major>.<minor>/<name>/<x>`, `.data/purelib/<x>` and `.data/platlib/<x>` to `site-packages/<x>` | `uv_install_wheel::install_data` wheel.rs:755-881 | the marked `RECORD` |
| a `.pth` file below `site-packages` | a conda package or a wheel; Python reads it at start | as its package |
| `bin/python3.<minor>` (real file), `bin/python3`, `bin/python` (softlinks) | the `python` package | the `python` prefix record |

### Rules

| Rule | Enforced at | Test | Findings | State |
|---|---|---|---|---|
| O1 A package entry path is relative, has no `..` and no empty form, and its first component is not `conda-meta` or `__clobbers__`. It holds for conda `paths.json`, custom `.conda` entries, installed prefix records, wheel zip entries, and wheel `RECORD` entries. | `validate_relative_package_path` conda.rs:1185-1215 (reserved first component :1208). Callers: conda.rs:309, :144, :158, :413-423; pypi.rs:755, :782, :1121, :1851. | `scenario_security_path_traversal_external_symlinks_and_tampered_metadata` | F1, F5, KT2-2, F16 (leading `..` half) | Holds. |
| O2 A file that lands directly in `bin/` has no reserved Python script name (the set of `uv_install_wheel::reserved_script_name`), with one owner: the `python` package. The rule holds for a conda entry, a `noarch: python` `python-scripts/<x>` entry, a `noarch: python` entry point command, a wheel `.data/scripts/<x>`, a wheel `.data/data/bin/<x>`, and a wheel console or gui script. | `reject_reserved_script` conda.rs:933-943; `reject_reserved_bin_entry` conda.rs:946-972 (`bin` ignores ASCII case :966, `python-scripts/` remap :957-960, `python` :952); `validate_entry_point_command` conda.rs:974-980; wheel `.data` zip entries pypi.rs:949-981; cached wheel `.data/` pypi.rs:1193-1211 through `validate_reserved_scripts_in_dir` pypi.rs:1217; `entry_points.txt` pypi.rs:1035; `uv-install-wheel` at install (wheel.rs:265, :300). | `scenario_entry_point_reserves_python_and_preserves_pkg_cache_hardlinks` (spec: `Package entry with a reserved Python script name fails before prefix mutation`); `scenario_preflight_rejects_wheel_script_paths_data_scripts_and_ini_rules` | F33, F35, KT7-1, F37, KT7-2, KT7-4, KT7-5, KT4-1, KT3-1, KT3-2, KT4-3, F17 | Holds. The `python-scripts/` remap is byte-exact on both sides (`rattler` python.rs:128-136), so `Python-Scripts/x` is not remapped and does not reach `bin/`. |
| O3 `conda-meta/` and `__clobbers__/` belong to the installer. No package entry, wheel `.data/data/` subdirectory, or `RECORD` entry targets them, in any ASCII case (O15). `conda-meta` in the prefix is a real directory. | O1 for a first component (conda.rs:1255); `.data/data/<reserved>` of a custom wheel pypi.rs:1081, of a cached wheel pypi.rs:1334 (a `read_dir`, so that a case-sensitive filesystem also sees `Conda-Meta`), through `RECORD` pypi.rs:1259; `conda-meta` symlink and non-directory refusal mod.rs:128-150. | `scenario_security_path_traversal_external_symlinks_and_tampered_metadata` (case 10); `scenario_reserved_installer_directory_names_ignore_ascii_case` | F1, F4, F34, F41, KT10-7 | Holds. |
| O4 A prefix record read on a later run is valid: its paths obey O1, and a clobbered entry (`original_path` set) sits below `__clobbers__/<pkg>/`. | `validate_existing_prefix_records` conda.rs:394-429 (:409-421 for a clobbered entry); `collect_from_prefix` mod.rs:137. | `scenario_clobbering_conda_packages_re_materialize_cleanly`; `scenario_security_path_traversal_external_symlinks_and_tampered_metadata` | F5, KT2-1, F34 | Holds. |
| O5 A path that two desired conda packages list: the package that the transaction links later wins. The earlier file moves to `__clobbers__/<pkg>/<path>` and `post_process` removes it. The result is not reported. | `rattler` default `ClobberMode::Rename` (clobber_registry.rs:23-38); `unclobber` in `post_process` (driver.rs:244-246); the cross-FS branch registers in the same registry (conda.rs:676-853). `clobbered_paths` is dropped at mod.rs:294. | `scenario_clobbering_conda_packages_re_materialize_cleanly` | none | Holds, silent. Question 2. |
| O6 A path that a new or changed conda package lists and that no staying record owns is replaced, whatever is there. | `rattler` replaces a destination before it writes: `create_new` with `remove_existing_destination` (link.rs:197-212), `hardlink_to_destination` (:559-584), `symlink_to_destination` (:650). The cross-FS branch replaces with a rename (`atomic_replace_path` conda.rs:1086-1114, `create_symlink_replacing_existing` conda.rs:1116-1134). | `scenario_reused_prefix_directory_to_file_upgrade_conda_installer_and_unchanged_mode` | F17 (fixed by O2), F30 (rejected), F9 | Holds. The one in-place writer is `copy_to_destination` (link.rs:668-680, `fs::copy`), which F30 names. It is not reachable on the product path. |
| O7 A path that a resolved wheel writes does not overlap a path that a desired conda package writes (C231: refuse). The check runs before `uninstall_managed_wheels` and `Prefix::create`, and exits `1`. The message names the wheel, the conda package, the conda path, and the wheel path. An overlap is one of these: a conda path at or below a directory that the wheel owns (`.dist-info`, the transient `.data`), a conda path at or below a wheel file, a conda file or softlink above a wheel file (the wheel would write through the softlink, or fail on the file after the prefix changed), and a conda `__pycache__/` path in a directory above a wheel file below `site-packages` (O8). | `refuse_shared_wheel_conda_paths` mod.rs:455 with `first_conda_overlap` mod.rs:496, called at mod.rs:202. Conda destinations with their path type: `conda_destinations` conda.rs:226 (each `paths.json` entry through `get_python_noarch_target_path`, and `bin/<command>` for each `noarch: python` entry point). Wheel destinations: `wheel_destinations` pypi.rs:641 over the files of the preflight walk (cached tree pypi.rs:763, :774; zip pypi.rs:904), with the `.data` mapping of `install_data` (wheel.rs:755-881), each console and gui script (`validate_entry_points_txt` pypi.rs:1157), and the `pip3` launcher rule pypi.rs:649-656. The wheel owns its whole `.dist-info` directory, because `install_wheel` writes `INSTALLER`, `RECORD`, and `REQUESTED` into it. The `.dist-info` name comes from the unpacked wheel, not from the filename (O10). `uv-install-wheel` keeps `EntryPoints::parse` and `parse_scripts` `pub(crate)`, so the destination rules are a copy of version `0.0.107`: a version change of `uv-install-wheel` needs a new check of this row. | `scenario_wheel_and_conda_package_that_write_the_same_path_fail_before_prefix_exists` (`.dist-info` with the PyPI spelling and only `INSTALLER` on the conda side, payload, `.data/scripts`, `.data/data`, `.data/headers`, `.data/purelib`, `.data/platlib`, console script against a `noarch: python` entry point, `pip3` launcher, conda softlink above a wheel path, conda file above a wheel path, conda path below a wheel file, transient `.data` tree, conda `__pycache__`; locked and unmatched custom `.conda`; custom wheel; a populated prefix where the new lock adds the conda package); `scenario_wheel_data_categories_land_at_their_scheme_roots` | F38, F-A, KT9-1, KT9-2, F40, KT9-3, KT9-4, F42, F43, KT10-1, KT10-2, KT10-4, KT10-5, KT10-6 | Holds. |
| O8 A path that a staying installed conda record owns is never deleted by a wheel uninstall: the `INSTALLER` or `RECORD` of a marked `.dist-info`, and each marked `RECORD` entry. A path of a removed record may go, because the transaction unlinks that package. | `uninstall_managed_wheels` pypi.rs:1547; the `conda_owned` map pypi.rs:1613-1624; the owner of a marked `.dist-info` pypi.rs:1732-1745; a `RECORD` entry pypi.rs:1853-1858. | `scenario_conda_owned_dist_info_with_installer_marker_is_never_uninstalled`; `scenario_wheel_record_entry_owned_by_staying_conda_package_is_never_deleted`; the `conda-pycache` case of the O7 test | F36, F39, F-B, KT9-2, KT10-3 | Holds. `uninstall_wheel` also removes `__pycache__` of each `site-packages` directory that held a `RECORD` entry (uninstall.rs:118-130). O7 refuses a wheel file below a directory with a conda `__pycache__/` path, so the uninstall of a wheel that `materialize` installed cannot remove a conda `.pyc` file. With O7, `materialize` cannot make the state that these checks refuse. They stay for a prefix that another tool made, and they fail closed. |
| O9 `uninstall_wheel` deletes only the paths of a validated marked `RECORD`: `RECORD` is a regular file, each entry stays inside the prefix, is not a directory root or a shared scheme root, is not a directory on disk, and no ancestor below `lib` is a symlink. All marked wheels are validated before the first uninstall. | `RECORD` type pypi.rs:1783-1790 and pypi.rs:2064-2081; containment pypi.rs:1816-1847; directory root :1837-1842; shared scheme root `bin`, `lib`, `include`, `share` in any ASCII case (`is_top_level_scheme_root` pypi.rs:2028); directory on disk :1871-1878; symlinked `lib`, `pythonX.Y`, `site-packages`, `.dist-info`, `INSTALLER` pypi.rs:1563-1708; validation before deletion pypi.rs:1601 and :1760-1766. | `scenario_two_pass_wheel_uninstall_and_directory_record_rejection`; `scenario_planted_non_regular_record_in_prefix_fails_before_wheel_links`; `scenario_reused_prefix_reconciles_obsolete_conda_packages_and_wheels` | KT2-2, KT2-4, KT7-7, F-D, F4, F16 (rejected half) | Holds. |
| O10 The `.dist-info` directory of a wheel is the one such directory of the unpacked wheel. `METADATA` name and version agree with the wheel filename. No code compares the `.dist-info` name with the filename, and O7 does not need it, because it reads the name from the tree. | `find_single_dist_info_dir` pypi.rs:370-410; the cached entry pypi.rs:469-485; the zip scan of `preflight_custom_wheel`; `uv-install-wheel` install.rs:72-84. O7 reads `CachedWheelEntry.dist_info_name` and the single directory of the zip. | `scenario_pypi_wheel_tag_filtering_digest_checks_and_preflight`; `scenario_preflight_rejects_wheel_script_paths_data_scripts_and_ini_rules`; the `dist-info` case of the O7 test | KT2-3, KT9-1, KT10-8 | Holds. |
| O11 A path that two resolved wheels write: the wheel installed later wins, in lockfile order. The `uv` warning `InstallState::warn_package_conflicts` (linker.rs:106) needs a preview flag, warns only, and is not called (mod.rs:308). The lockfile names each PyPI package once (pypi.rs:149-155), so the case needs two distributions that ship the same file. | none | none | none raised; the evidence of F40 names the uncalled warning | **Gap in the map.** No reviewer raised it. Question 2. |
| O12 A script below `bin/` has one writer: a conda package file, a `noarch: python` entry point, a wheel `.data/scripts/<x>` file, or a wheel console or gui script. Its name obeys O2. Its owner follows O5, O7, and O11. The `python` package owns `bin/python3.<minor>` (real file, prefix placeholder patched), `bin/python3`, and `bin/python`. | O2 for the name; O5, O7, O11 for the owner. | as O2, O7 | as O2, O7 | O2 holds. O7 and O11 as above. |
| O13 Prefix-root data and headers have one writer: a conda package file, a wheel `.data/data/<x>` file, or a wheel `.data/headers/<x>` file. The reserved directories of O3 apply below `.data/data/`. | O3 for the reserved directories; O5, O7, O11 for the owner. | `scenario_preflight_rejects_wheel_script_paths_data_scripts_and_ini_rules` (reserved part); the `data-data` and `data-headers` cases of the O7 test | KT5-1, KT5-2 (rejected, follow-up) | Holds. |
| O14 A `.pth` file below `site-packages` is a payload file. Python reads it at interpreter start (spec: `Native Python site-packages .pth registration`). `materialize` reads none and runs no interpreter. Its owner follows O5 and O7. | O5, O7. | `scenario_python_pth_execution_through_site_addsitedir_without_pythonpath` | none | Holds. A wheel `.pth` that a conda package also writes is refused by O7. |
| O15 A reserved name ignores ASCII case. A package path is compared byte for byte, as on the product filesystem (Linux). | `is_reserved_name` conda.rs:1225, at each site: conda.rs:1002 (`bin`), :1255; pypi.rs:1081, :1087, :1259, :1334, :1340, :2032 (`is_top_level_scheme_root`). | case `Bin/python3.13` in `scenario_entry_point_reserves_python_and_preserves_pkg_cache_hardlinks`; `scenario_reserved_installer_directory_names_ignore_ascii_case` (with a cached wheel whose `RECORD` omits the `Conda-Meta` file, so only the directory walk sees it) | F37, F41, KT10-7, KT10-9 | Holds. |
| O16 Links. A package symlink is relative and stays inside its package root by depth. A cached wheel symlink stays inside the wheel root, and no symlink sits below `.dist-info` or `.data/`. `uv_extract` makes no symlink from a zip. A prefix file that shares the inode with a `pkg-cache/` file is never written in place: `uv-fs` renames over, `RECORD` gets a mutable copy, the `rattler` entry-point writer is replaced by the atomic writer, and a hardlinked installed `RECORD` is removed before `uv` writes it. Cross-filesystem and read-only caches give symlinks with an absolute canonical target. No ancestor symlink escapes the root. | conda.rs:333-351, `validate_symlink_target_within_root` conda.rs:1261-1312, `ExternalSymlinkPolicy::Deny` conda.rs:513, :639, :878; pypi.rs:603-672; `empty_python_link_json_override` conda.rs:988-999; `unlink_existing_installed_record` pypi.rs:2064-2081; `create_symlink_replacing_existing` conda.rs:1116-1134; `install_readonly_cached_wheel` pypi.rs:2151; `ensure_no_escaping_ancestors` conda.rs:1217-1259; `uv-fs` link.rs:802-870. | `scenario_security_path_traversal_external_symlinks_and_tampered_metadata`; `scenario_cross_filesystem_readonly_cache_uses_symlinks_without_exdev`; `scenario_single_fs_hardlink_or_reflink_with_placeholder_softlink_noarch_and_wheels`; `scenario_entry_point_reserves_python_and_preserves_pkg_cache_hardlinks` | F2, F7, F9, F10, F14, F15, F16, F18, F20, F24, F26, F30, F31, KT-10, KT-12, KT2-10 | Holds. The rejected findings treat the prefix or the cache as attacker input. The threat model (`ARCHITECTURE.md`) says that both are our build output. |
| O17 `--prefix` is operator input: a lexical absolute UTF-8 path with no control character, with no shell quote metacharacter when entry points are written, and its `conda-meta` is a real directory. | `resolve_target_prefix` mod.rs:335-380; `validate_prefix_for_python_scripts` mod.rs:382-395; `normalize_lexical_path` lockfile.rs:20-34. | `scenario_relative_prefix_normalization_and_re_materialization` | KT-1, F6, KT3-4, F29 (rejected) | Holds. |

### Order of the operations

| Step | Operation | Code | It may assume | It must not |
|---|---|---|---|---|
| 0 | `solve` (#12) writes `project.lock`. | `solve/` | the lockfile is generated input | - |
| 1 | Read the lock. Require the environment and the platform. | mod.rs:91-92, lockfile.rs:140, :161 | step 0 | touch the filesystem |
| 2 | Resolve `--prefix` and `--platform`. | mod.rs:81-82, :335-412 | operator input | create the prefix |
| 3 | Index `custom-pkgs/`. | mod.rs:94-105, conda.rs:1314, pypi.rs:55 | `custom-pkgs/` is our build output | extract an archive |
| 4 | Conda preflight: cache directory or custom archive, digests, O1, O2, O3, O16. | mod.rs:107-123, conda.rs:90-222, :248-392 | the cache and `custom-pkgs/` are our build output | write to the cache or to the prefix |
| 5 | Read the installed records. Build the transaction. | mod.rs:127-174, conda.rs:394-429 | the prefix is our output (O4) | unlink a path |
| 6 | `python_info`. | mod.rs:176-190 | step 5 | - |
| 7 | Wheel preflight: tags, digests, O1, O2, O3, O10, O16. | mod.rs:192-198, pypi.rs:92-222, :512-948 | as step 4 | write to the prefix (a custom wheel is read from the zip) |
| 8 | Ownership check of a wheel against a conda package (O7). | mod.rs:200, :453 | steps 4 and 7 are complete, so each destination set is known | touch the prefix |
| 9 | Uninstall the managed wheels. | mod.rs:203-207, pypi.rs:1547-1770 | the prefix is our output; O8 holds for a foreign prefix | delete a conda-owned path |
| 10 | Create the prefix and the driver. | mod.rs:209-222 | steps 1 to 9 passed | - |
| 11 | Unlink the removed conda packages. | mod.rs:224-236 | `conda-meta` agrees with the prefix | - |
| 12 | Remove the empty directories. | mod.rs:238-247 | step 11 | remove a directory that a new package needs |
| 13 | Link the conda packages. | mod.rs:249-292, conda.rs:488-853 | steps 4, 11, 12 | write to the cache |
| 14 | `post_process`. | mod.rs:294-300 | step 13 is complete | - |
| 15 | Install the wheels. | mod.rs:302-322, pypi.rs:1910-2062 | O7: no conda package writes a path of a wheel | write to the cache |

Step 15 writes without a rule of its own for what it replaces: `uv` replaces a file. Step 8 (O7) makes sure that no conda package owns such a file.

### Finding map

Findings of round 9, each fixed in round 10:

| Finding | Row | Kind |
|---|---|---|
| KT9-1 | O7, O10 | gap: the collision check reads the wheel filename |
| KT9-2 | O7, O8 | gap: the payload class is not refused on the install side |
| KT9-3 | O7 | test: the custom `.conda` source has no case |
| KT9-4 | O7 | falls out of the O7 check |
| KT9-5 | none | hygiene: this section and `tasks.md` |
| KT9-6 | none | hygiene: comments in the test file, deleted |
| F40 | O7 | gap: the payload and `.data` classes are not refused |
| F41 | O3, O15 | gap: the reserved-name comparison is case-sensitive |

Findings of round 10, each fixed in round 11 unless marked:

| Finding | Row | Kind |
|---|---|---|
| F42, KT10-2 | O7 | gap: the check compared equal paths only |
| F43 | O7 | gap: the transient `.data` tree |
| KT10-1 | O7, O12 | gap: the `pip3` launcher rule of `uv` |
| KT10-3 | O7, O8 | gap: `uninstall_wheel` removes `__pycache__` |
| KT10-4, KT10-5, KT10-6 | O7 | test |
| KT10-7 | O3, O15 | test |
| KT10-8 | O10 | document |
| KT10-9 | O9, O15 | hygiene: dead names in the shared-root set |
| KT10-10 | none | hygiene: two fixture forms in the test file (rejected, follow-up) |
| KT10-11 | lifecycle table | accepted: an interrupted wheel install leaves an unmarked `.dist-info`. Production promotes a generation only after `materialize` exits `0` (`ARCHITECTURE.md`), so a failed run never reaches a running sandbox. |

Closed findings of this class, by row:

| Row | Findings (rejected where marked) |
|---|---|
| O1 | F1, F5, F16 (leading `..` half) |
| O2 | F17, F33, F35, KT7-1, KT3-1, KT3-2, KT4-1, KT4-3 |
| O3 | F1, F4, F34 |
| O4 | F5, KT2-1, F34 |
| O6 | F9, F17, F30 (rejected) |
| O7 | F38, F-A |
| O8 | F36, F39, F-B |
| O9 | F4, KT2-2, KT2-4, KT7-7, F-D |
| O10 | KT2-3 |
| O13 | KT5-1, KT5-2 (rejected) |
| O15 | F37 |
| O16 | F2, F7, F9, F10 (rejected), F14, F15, F16, F18, F20, F24, F26 (rejected), F31 (rejected), KT-10, KT-12, KT2-10 |
| O17 | KT-1, F6, KT3-4, F29 (rejected) |

Findings with no row: F12 (URL credentials in a message: not a path), KT5-3, KT5-4 (module layout and documents), F-E (comments). Each is hygiene.

Rows with no finding: O5 and O11. A path shared by two conda packages, or by two wheels, is resolved in silence today. No reviewer raised it. It is the remaining gap of the map, and it is a decision (question 2).

### Questions for the user

C231 answered each question: O7 refuse, O5 and O11 keep, O15 one helper, the full PEP 427 destination mapping with a test for each category, and one commit then one review round against the map.


1. **O7.** Approve the refusal. Before the prefix exists, `materialize` exits `1` when a path of a wheel is also a path of a desired conda package. The message names the wheel, the path, and the conda package. The operator then changes the lockfile. The alternative lets one side win and reports it. The recommendation is the refusal. The goal is a flat and self-consistent prefix, and the lockfile alone decides what the prefix holds.
2. **O5 and O11.** Today a path that two conda packages list is resolved in silence (the later package wins, the `conda` behavior), and the same holds for two wheels (the `pip` behavior). Keep both as they are, or refuse them with the O7 rule? The recommendation is to keep both: such overlaps are common in `conda-forge` (license files, namespace `__init__.py`), and a refusal would reject lockfiles that `pixi` and `pip` accept.
3. **O15.** Fix F41 with one helper that compares a reserved name without ASCII case, at each site of O3 and O9. Keep the package path comparison byte-exact. Approve?
4. **O7 destinations.** The wheel destination mapping follows PEP 427 (the `.data` categories of the table) and lives in our code. `uv-install-wheel` gives no function that returns the destinations. Each category gets a test. The alternative limits O7 to `site-packages` and `bin/`. The recommendation is the full mapping: a missing category is the next review round.
5. **Scope of the one commit.** O7 with O10 (the check, its tests for the cached and the custom source of each side), O3 with O15 (the helper and its test), the `KT9-5` documents, and the `KT9-6` comments. O8 and O9 stay as they are. One review round against this map. Approve?

## Decisions

### 1. CLI contract (`inflexa-pkg materialize`)

**Decision:** Define `MaterializeArgs` in `crates/inflexa-pkg/src/cli.rs`:
- `--lock <PATH>` (default `"project.lock"`): solved lockfile in `pixi.lock` format.
- `--pkg-cache <PATH>` (required): directory holding unpacked `<name>-<version>-<build>/` packages.
- `--custom-pkgs <PATH>` (optional): directory holding private `*.conda` (and `*.whl`) archives.
- `--env <NAME>` (default `"default"`): environment in the lockfile to materialize.
- `--prefix <PATH>` (optional): target prefix directory. Defaults to `/opt/env` when `--env default` and `/opt/tools` when `--env tools`; required for any other environment name (missing `--prefix` exits with code `2`).
- `--platform <SUBDIR>` (optional): target platform subdir (`linux-64`, `linux-aarch64`, `osx-64`, `osx-arm64`); defaults to host platform via `Subdir::current()`.

**Rationale:** Directly maps every input in issue #13 without adding unrequested options, keeps `--pkg-cache` required so bare `inflexa-pkg materialize` returns usage code `2` instead of accidentally mutating `/opt/env`, and matches `SolveArgs` conventions.

**Alternatives considered:** Materializing both `default` and `tools` in one invocation (rejected: issue #13 specifies assembling one flat prefix per call and issue #4 states each environment materializes as its own prefix, which also matches SquashFS staging and Tier 3 named environments).

### 2. Shared lockfile reader (`crates/inflexa-pkg/src/lockfile.rs`)

**Decision:** Extract `MAX_LOCK_BYTES`, `read_lockfile(path)`, and `extract_env_records(lock, env_name, subdir)` into `crates/inflexa-pkg/src/lockfile.rs`. `solve` re-exports `MAX_LOCK_BYTES` for source compatibility and calls the shared helpers; `materialize` checks presence of the requested environment and platform explicitly (returning `PkgError::Lock` with exit code `2` when absent) before calling `extract_env_records`.

**Rationale:** Eliminates lockfile parsing duplication between `solve` and `materialize` without changing `solve` behavior.

### 3. Unified offline `rattler` transaction for `pkg-cache/` and `custom-pkgs/*.conda`

**Decision:**
1. Scan optional `--custom-pkgs` in sorted filename order. For each `*.conda` file, read `info/index.json` via `rattler_package_streaming::seek::read_package_file` to obtain its `<name>-<version>-<build>` key without extracting yet. Index `*.whl` files by parsed `WheelFilename`.
2. Resolve and validate every locked conda package up front (before touching `--prefix`):
   - Validate `<name>-<version>-<build>` via `rattler_conda_types::utils::ensure_safe_path_component`.
   - Look up `pkg-cache/<name>-<version>-<build>/`. If present, parse `info/index.json`, `info/paths.json` (via `PathsJson::from_package_directory_with_deprecated_fallback`), and optional `info/link.json` (for `noarch: python`), and verify every non-directory payload path listed in `paths.json` exists on disk (via `symlink_metadata`) and stays inside the package directory. Retain the parsed metadata to pass directly into `InstallOptions` so linking does not re-read it.
   - If absent from `pkg-cache/`, look up a matching `(name, version, build)` in `custom-pkgs/*.conda`.
   - If absent from both (or if the cached directory fails preflight metadata/payload checks), return `PkgError::Materialize` (exit code `1`) naming the absent or incomplete package.
   - If `custom-pkgs/` contains a package with the same normalized name as a locked package but a different version or build, fail with `PkgError::Materialize`.
   - Validate `index_json.subdir` against `expected.subdir` (locked) or `target_platform` / `"noarch"` (unmatched custom), verify locked SHA-256/MD5 digests on `custom-pkgs/*.conda` in preflight and against `ExtractResult` after extraction, reject `_path` traversal or reserved `conda-meta/` / `__clobbers__/` targets, verify payload file types match `PathType`, enforce `ExternalSymlinkPolicy::Deny`, and reject duplicate normalized conda package names.
3. Include any remaining unmatched `custom-pkgs/*.conda` archives (converted to `RepoDataRecord` via `rattler_package_streaming::fs::repodata_record_from_package_archive`) in `desired_records`.
4. Build `Transaction::from_current_and_desired` (after validating existing `conda-meta/*.json` records) to derive `transaction.python_info`, and resolve and validate every locked PyPI distribution up front (before touching `--prefix`):
   - For `--env tools`, reject any PyPI package or forbidden R package (`r`, `r-*`, `_r-*`, `bioconductor-*`) with `PkgError::Lock` (exit code `2`).
   - Validate candidate wheels against target `(Subdir, PythonInfo)` platform/ABI/Python tags via `uv_platform_tags::Tags`, validate `METADATA`, `WHEEL`, `RECORD`, and payload completeness in preflight (using `zip` for `custom-pkgs/*.whl` and bounded metadata reads), verify locked SHA-256/MD5 digests on `custom-pkgs/*.whl`, reject `.data/data/conda-meta/` and `.data/data/__clobbers__/`, and reject duplicate normalized custom wheel names/filenames.
   - Distinguish locked wheel entries (`*.whl` location) from locked source distribution entries (e.g. `*.tar.gz` / `*.zip` in `pixi.lock`):
     - **Locked wheel (`*.whl`):** Look up exact wheel filename/stem first: `pkg-cache/<wheel-stem>/`, `pkg-cache/wheels/<wheel-stem>/`, or `custom-pkgs/<wheel-filename>`. If not found by exact stem, fall back to a unique tag-compatible unpacked wheel directory at `pkg-cache/<normalized-name>-<version>/` (or, when no hash is pinned, a unique tag-compatible `*.whl` in `custom-pkgs/`) matching `(normalized_name, version)` and the locked wheel's tags.
     - **Locked source distribution (`*.tar.gz` / `*.zip`):** Offline `materialize` does not build sdists; it requires a prebuilt wheel for `(normalized_name, version)` produced by the catalog/provisioner. Direct-probe `pkg-cache/<normalized-name>-<version>/` first, then scan `pkg-cache/` and `pkg-cache/wheels/` (skipping unrelated corrupt directories) and `custom-pkgs/*.whl`, keeping only tag-compatible candidates.
     - If multiple compatible candidate wheels match `(normalized_name, version)` without an exact wheel-stem match, fail with `PkgError::Materialize` reporting the ambiguity instead of guessing.
     - If a `custom-pkgs/*.whl` conflicts with a different version of a locked PyPI package, fail with `PkgError::Materialize`.
     - If absent (or only incompatible-tag candidates exist) in both `pkg-cache/` and `custom-pkgs/`, return `PkgError::Materialize` naming the PyPI package and version.
   - Refuse a reserved Python script name in `bin/` (O2), and a reserved installer directory or shared prefix root in any ASCII case (O3, O15).
   - Refuse a path that a resolved wheel and a desired conda package both write (O7), before step 5.
5. Reconcile any previously materialized wheels and conda packages in `--prefix`:
   - Normalize `--prefix` to a clean lexical absolute path (rejecting empty paths, control characters, and shell quote metacharacters when Python entry points are materialized).
   - If `--prefix` already exists, scan `<prefix>/lib/python*/site-packages/*.dist-info/` (rejecting symlinks on `lib`, `pythonX.Y`, `site-packages`, `*.dist-info`, `INSTALLER`, `RECORD`, and unsafe `RECORD` entries) for wheels installed by `inflexa-pkg` (`INSTALLER` equals `"inflexa-pkg"`) and uninstall them via `uv_install_wheel::uninstall_wheel` before modifying conda packages so obsolete wheel files and console scripts never linger across re-materializations or Python minor version changes (conda-managed `.dist-info` directories with `INSTALLER = "conda"` are left to `rattler`).
   - Create `Prefix::create(&prefix)`, build `InstallDriver::builder().execute_link_scripts(false).with_io_concurrency_limit(100)`, unlink any removed/changed packages via `rattler::install::unlink_package`, call `driver.remove_empty_directories(&transaction.operations, transaction.unchanged_packages(), &prefix)` so directory-to-file upgrades succeed, then link each installed package using its resolved source:
   - **Cached conda package, same filesystem (`LinkStrategy::SameFilesystem`):** call `rattler::install::link_package` with `allow_ref_links: Some(prefer_reflink)`, `allow_hard_links: Some(true)`, `allow_symbolic_links: Some(true)`, `external_symlink_policy: ExternalSymlinkPolicy::Deny`, `platform`, `python_info`, and write `PrefixRecord` to `conda-meta/<name>-<version>-<build>.json`.
   - **Cached conda package, cross-filesystem or read-only mount (`LinkStrategy::Symlink`):** canonicalize `package_dir`, compute noarch target paths via `PythonInfo::get_python_noarch_target_path`, register paths with `driver.clobber_registry().register_paths`, create parent directories, then exhaustively dispatch `entry.path_type`:
     - Create directories for `PathType::Directory` (including `no_link: true`).
     - Delegate `PathType::SoftLink` and `PathType::HardLink` (with `prefix_placeholder.is_some() || no_link`) directly to `rattler::install::link_file` (with `allow_hard_links = false, allow_ref_links = false, allow_symbolic_links = true, ExternalSymlinkPolicy::Deny`).
     - Create atomic Unix symlinks to canonical `source_path` for unpatched `PathType::HardLink` entries.
     - Generate `noarch: python` entry point scripts atomically via `NamedTempFile` + `rattler::install::python_entry_point_template` (mode `0o755`).
     - Write `PrefixRecord` to `conda-meta/<name>-<version>-<build>.json` with `LinkType::SoftLink`.
   - **Custom `.conda` archive:** create a temporary staging directory inside `prefix.path()` (guaranteed same filesystem, auto-removed on drop), extract via `rattler_package_streaming::fs::extract_conda`, verify `ExtractResult` digests match preflight, run full package directory validation on staging (`index_json`, `paths_json`, `link_json`, file types, symlinks), link into `prefix` via `rattler::install::link_package` (`ExternalSymlinkPolicy::Deny`), and write `PrefixRecord`.
6. Call `driver.post_process(&transaction, &prefix, None)` to finalize clobber resolution.
7. Install resolved PyPI wheels with `installer: Some("inflexa-pkg")` and `installer_metadata: true` (cached unpacked wheels via `uv_install_wheel::install_wheel` with `LinkMode::Clone`/`LinkMode::Hardlink` on same FS or `LinkMode::Symlink` across FS, or writable staging + `LinkMode::Clone` when cached `.dist-info`/`RECORD`/`.data` lacks write mode bits; `custom-pkgs/*.whl` digest-rechecked, extracted with `uv_extract::unzip_and_hash`, healed via `uv_install_wheel::validate_and_heal_record`, and installed with `LinkMode::Clone`).

### Prefix Lifecycle Behavior Table

| Prefix State | Preflight Failure (missing/corrupt/conflict/digest/tag) | Valid Same-FS Materialize | Valid Cross-FS Read-Only Materialize | Invalid `--prefix` (empty, control char, shell quote w/ Python) | Re-Materialize Removing / Upgrading Packages | Unexpected / Tampered Prefix Metadata (`conda-meta` or symlinked `site-packages`) |
| --- | --- | --- | --- | --- | --- | --- |
| **Prefix absent** | Exit `1` (or `2` on lock/usage); `--prefix` is NOT created. | Creates normalized prefix; hardlinks/reflinks cached files, patches placeholders, reports `reflink/hardlink` or `hardlink`. | Creates normalized prefix; writes nothing to `pkg-cache/`; symlinks cached payloads, patches placeholders, reports `symlink`. | Exit `2` before any FS mutation; `--prefix` is NOT created. | N/A (installs fresh set). | N/A (no existing metadata). |
| **Prefix populated (unchanged lock)** | Exit `1`/`2`; existing prefix files, `conda-meta`, and wheels remain untouched. | No conda unlink/link; re-applies managed wheels if present; reports `unchanged` when zero packages change. | No conda unlink/link; re-applies managed wheels via symlinks; reports `unchanged` when zero packages change. | Exit `2` before reading or mutating prefix. | Zero stale files left; conda-owned `.dist-info` (`INSTALLER = conda`) preserved. | Rejects traversal/symlink with exit `1` before unlinking anything. |
| **Prefix populated (package removed or upgraded, incl. dir -> file)** | Exit `1`/`2`; previous prefix stays intact and unmodified. | Uninstalls managed wheels, unlinks removed conda pkgs, removes empty dirs, links new pkgs (dir -> file succeeds), installs new wheels. | Same reconciliation sequence; obsolete symlinks/scripts removed, new cached payloads symlinked. | Exit `2` before any uninstall/unlink. | Obsolete conda files, empty dirs, `inflexa-pkg` wheels, and scripts removed cleanly; works with relative `--prefix`. | Rejects tampered `conda-meta` / symlinked `lib` / `site-packages` / unsafe `RECORD` with exit `1` before any delete. |
| **Prefix populated (interrupted / restart)** | Preflight still validates existing `conda-meta` and full desired set before mutating. | Re-running `materialize` reconciles from `conda-meta` + managed `inflexa-pkg` `RECORD`s to desired lockfile state. | Same reconciliation against read-only `pkg-cache/`. | Exit `2` immediately. | Converges to the lockfile for conda packages and for each marked wheel; no leftover `.inflexa-*` staging dirs after exit. A wheel install that stops before `uv` writes `INSTALLER` leaves an unmarked `.dist-info` and its payload, which a later run does not remove (accepted, see the finding map). | Tampered records rejected with exit `1`; valid partial records reconciled. |

Ownership of a path (O7, O8) for each prefix state:

| Prefix state | A wheel and a conda package write the same path | No shared path |
| --- | --- | --- |
| Fresh prefix | Exit `1` before `--prefix` exists. | Both install. |
| Unchanged lock | Exit `1` before a change, so a prefix that an earlier `materialize` made cannot hold the overlap. | No conda change; wheels install again. |
| Wheel added | Exit `1` before a change. | The wheel installs. |
| Wheel removed | Not possible: a removed wheel writes nothing. | `uninstall_managed_wheels` deletes its `RECORD` entries, except a path of a staying conda package (O8). |
| Conda package added | Exit `1` before a change, with the earlier wheel still installed. | The package links. |
| Conda package removed | Not possible: a removed package writes nothing. | The transaction unlinks it. |
| Prefix made by another tool | O7 sees only the lockfile. O8 refuses to delete a file of a staying conda package with exit `1`. | As above. |

**Alternatives considered:**
- *Using `rattler::install::Installer` directly:* Rejected because `PackageCache::acquire_global_lock()` fails on read-only mounts and `link_file` falls back to full copy rather than symlink on `EXDEV`.
- *Writing a `sitecustomize.py` during `materialize`:* Rejected because `ghcr.io/inflexa-ai/sandbox` owns `sitecustomize.py` (`ARCHITECTURE.md:12`) and Python already invokes `site.addsitedir` on its native `site-packages` automatically (`ARCHITECTURE.md:47`).

### 4. Cross-filesystem testing strategy on Linux CI and macOS local runs

**Decision:** Build real `.conda` fixtures with `rattler_package_streaming::write::write_conda_package` and real `.whl` fixtures with `zip::ZipWriter` in test helpers. For cross-device and read-only cache coverage:
- On Linux (including non-root `ubuntu-latest` CI): create the cache in a temp dir on `/dev/shm` (`tmpfs`) and the target prefix in `tempfile::TempDir` (`ext4`), assert `cache_dev != prefix_dev` and `fs::hard_link` returns `EXDEV`, remove write permission bits (`chmod a-w`) on the cache tree to verify zero cache writes, run `inflexa-pkg materialize`, and restore write bits in a drop guard for cleanup. (Kernel-enforced read-only mounts require root/container privileges on Linux and are additionally covered in the SquashFS image acceptance tests in #9/#10.)
- On macOS: build a small read-only HFS+ disk image (`hdiutil create -format UDRO`), attach it with `hdiutil attach -readonly -nobrowse -noautoopen -mountpoint`, assert `cache_dev != prefix_dev` and `fs::hard_link` fails (`EROFS`), run `inflexa-pkg materialize`, and detach via `hdiutil detach` in a drop guard.

**Rationale:** Exercises real cross-device `EXDEV` (Linux) and real kernel-enforced cross-device read-only mounts (macOS) with zero root privileges.

## Risks / Trade-offs

- **[Cross-FS symlink dangling if `pkg-cache` path is relative]** Relative `--pkg-cache` paths would produce broken symlinks relative to nested prefix subdirectories. -> Canonicalize `pkg_cache` before creating symlinks so symlink targets are always absolute canonical paths.
- **[Partial prefix on mid-run I/O failure]** While all cache presence, lockfile, and conflict checks complete before touching `--prefix`, an I/O failure partway through linking (for example disk full) could still leave partial files in `--prefix`. -> Document this boundary; production atomic generation promotion swaps `gen-<N>` only after `materialize` exits `0` (`ARCHITECTURE.md:67`).
- **[Cross-FS `rattler` `link_package` parity]** Our cross-FS branch invokes `rattler::install::link_file`, `PythonInfo`, `ClobberRegistry`, and `python_entry_point_template` directly rather than `link_package` because `rattler` lacks a cache-symlink link method. -> Keep the cross-FS branch small, delegate placeholder patching, intra-package softlinks, and `no_link` files to `rattler::install::link_file`, and cover every entry kind (regular file, placeholder file, intra-package softlink, `noarch: python` + entry point + `.pth`) in cross-FS integration tests.
