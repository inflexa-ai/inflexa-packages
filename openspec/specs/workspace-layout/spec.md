# workspace-layout Specification

## Purpose
Defines the initial Rust workspace layout for `inflexa-ai/inflexa-packages` and the public `ARCHITECTURE.md` contract document shared across downstream issues and repositories.

## Requirements

### Requirement: Rust workspace layout for catalog tooling, orchestrator, and recipe generator
The repository root `Cargo.toml` SHALL define a Rust workspace containing `crates/inflexa-catalog`, `crates/inflexa-pkg`, and `crates/inflexa-r-recipes` with shared `[workspace.lints]` (`unsafe_code = "forbid"` and explicit deny lints for `wildcard_enum_match_arm`, `allow_attributes_without_reason`, `unwrap_used`, `let_underscore_must_use`, `cast_possible_truncation`, `cast_sign_loss`, and `cast_possible_wrap`) inherited via `[lints] workspace = true` in every crate.

#### Scenario: Workspace builds, lints, and passes tests cleanly
- **WHEN** `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `cargo test --locked --workspace` run
- **THEN** all commands succeed with exit code 0

#### Scenario: Placeholder crates for #4 and #6 exist without premature implementation
- **WHEN** `crates/inflexa-pkg` and `crates/inflexa-r-recipes` are inspected
- **THEN** `inflexa-pkg` defines library and binary targets implementing the CLI frame, `solve` (#12), `materialize` (#13), `load-check` and `elf-audit` (#14), and `sbom` (#15) subcommands, and `inflexa-r-recipes` defines the library and binary of the recipe generator (#6) with no placeholder target

### Requirement: Public architecture document records settled contracts without private internals
`ARCHITECTURE.md` SHALL document the settled architecture decisions, shared interface contracts (including `/opt/env` and `/opt/tools` invariants, sandbox-owned Debian Chromium for `kaleido`, SquashFS `/base-env/` and `/base-tools/` layout, per-project storage layout, Tier 1 through Tier 4 conflict ladder, and static `libv8` recipe guidance for #6), and critical traps in Simplified Technical English, while excluding all private cloud identifiers and private repository internals.

#### Scenario: Public security hygiene check passes
- **WHEN** `ARCHITECTURE.md`, code, workflows, and manifests are inspected
- **THEN** none contain cloud account IDs, network filesystem IDs, internal bucket names, VPC CIDRs, or private repository internals (internal service routes, private database or code rules, workflow serialization details, or private infrastructure file names and policy gates)

### Requirement: The required checks run in the merge queue
`ci.yml`, `dco.yml`, and `version-guard.yml` SHALL run on `merge_group`, and no other workflow SHALL. None of the three SHALL have a secret, an environment, a write permission, or a self-hosted runner. In the queue, `ci.yml` SHALL run each of its steps. The checks of `dco.yml` and `version-guard.yml` are about the author of a pull request. They SHALL run on `pull_request` only, and their jobs SHALL pass in the queue.

#### Scenario: A pull request in the queue
- **WHEN** GitHub asks for the checks of a merge group
- **THEN** the jobs of `ci.yml` test the commit of the group, `dco` and `version-guard` pass, and no job publishes or uses a builder

#### Scenario: A pull request before the queue
- **WHEN** a pull request has a commit without a sign-off, or an author who is no maintainer changes the version of `inflexa-pkg` from a fork
- **THEN** `dco` or `version-guard` fails on the pull request, thus it does not go into the queue
