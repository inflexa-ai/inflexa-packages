# Tasks

## 1. Placement

- [x] 1.1 Move the header and program-header read of `parse_elf_dynamic_info` to `read_elf_head`, and add `can_be_proc_self_exe` next to M6 in `src/elf_audit.rs` (C2).
- [x] 1.2 Add `executes`, `place_cache_file`, and `copy_to_new_file` to `src/materialize/conda.rs`, and call `place_cache_file` in the `hardlink` arm of `link_conda_cross_fs` with the path type that it gives (C1, C3, C4, C6).
- [x] 1.3 Call `place_cache_file` in the symlink arm of `link_wheel_payload_tree`, and in `copy_linked_wheel_programs` after `uv` installs a cached wheel in symlink mode (C3, C5).

## 2. `elf-audit`

- [x] 2.1 Delete `ISSUE_33_NOTE`, `AuditNote`, the `notes` field, the `is_program` field, and `met_cache_program` (C9).

## 3. Tests and documents

- [x] 3.1 Write the failing done-condition test first: extend the done test of #30 (now `scenario_an_executable_with_a_cross_package_origin_dependency_passes_the_audits`) with a cross-package `$ORIGIN/../lib` dependency, the symlink containment walk, and no note (C8).
- [x] 3.2 Write `scenario_symlink_mode_copies_each_file_that_executes_and_links_each_other_file` and `an_unreadable_cache_file_fails_the_placement_and_names_the_cache_path` (C1, C3 to C6).
- [x] 3.3 Delete the two note tests of `tests/elf_audit.rs`, change the note assertions to no `note:` line, and assert no `notes` in the JSON result and the schema (C9).
- [x] 3.4 Update `README.md` and `ARCHITECTURE.md`, and run `openspec validate materialize-copy-executables --strict` (C10).
