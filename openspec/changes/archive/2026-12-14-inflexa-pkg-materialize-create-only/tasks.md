## 1. Create-only prefix

- [x] 1.1 Add `refuse_existing_prefix` to `crates/inflexa-pkg/src/materialize/mod.rs` and call it after `resolve_target_platform`; verify with `scenario_existing_prefix_is_refused_before_any_write` and a mutant that skips the refusal
- [x] 1.2 Delete the reconcile path: the `conda-meta` read, `validate_existing_prefix_records`, `uninstall_managed_wheels` and its helpers, the unlink loop, `remove_empty_directories`, the installed `RECORD` unlink, and the `__pycache__/` overlap of O7; verify with `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [x] 1.3 Rename the report mode `unchanged` to `none`

## 2. Tests and documents

- [x] 2.1 Delete the tests of the reconcile path, and run each preflight case of the remaining tests against a prefix that never exists; verify with `cargo test --locked -p inflexa-pkg --test cli_and_config --test solve_local --test materialize`
- [x] 2.2 Write the path-ownership map after the change in `design.md`, and correct O5 to the topological rule of `unclobber`
- [x] 2.3 Add the create-only rule to `README.md`
- [x] 2.4 Pass `openspec validate inflexa-pkg-materialize-create-only --strict`
