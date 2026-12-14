# Spec Delta

## MODIFIED Requirements

### Requirement: Rust workspace layout for catalog tooling, orchestrator, and recipe generator
The repository root `Cargo.toml` SHALL define a Rust workspace containing `crates/inflexa-catalog`, `crates/inflexa-pkg`, and `crates/inflexa-r-recipes` with shared `[workspace.lints]` (`unsafe_code = "forbid"` and explicit deny lints for `wildcard_enum_match_arm`, `allow_attributes_without_reason`, `unwrap_used`, `let_underscore_must_use`, `cast_possible_truncation`, `cast_sign_loss`, and `cast_possible_wrap`) inherited via `[lints] workspace = true` in every crate.

#### Scenario: Workspace builds, lints, and passes tests cleanly
- **WHEN** `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `cargo test --locked --workspace` run
- **THEN** all commands succeed with exit code 0

#### Scenario: Placeholder crates for #4 and #6 exist without premature implementation
- **WHEN** `crates/inflexa-pkg` and `crates/inflexa-r-recipes` are inspected
- **THEN** `inflexa-pkg` defines library and binary targets implementing the CLI frame, `solve` (#12), `materialize` (#13), and `sbom` (#15) subcommands with placeholder subcommands for remaining #4 work (`load-check`, `elf-audit`), and `inflexa-r-recipes` remains a placeholder library and binary crate without implementing #6 behavior
