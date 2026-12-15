# Proposal

## Why

An agent drives `inflexa-pkg` (#35). Today each subcommand gives only text, and a Tier 2 drop gives only a package name, with no reason. Thus the agent cannot read why a solve failed or why a catalog package left the lock, and it gives the problem to the user. The callers in inflexa (#1026) and cortex (#489), and the regression test of #36, need a stable machine contract.

## What Changes

- Each subcommand (`solve`, `materialize`, `load-check`, `elf-audit`, `sbom`) gets `--json` and `--json-schema`.
  - With `--json`, stdout holds exactly one JSON document, the result of the subcommand, and the human text goes to stderr.
  - `--json-schema` prints the JSON Schema of the result of that subcommand and exits `0`, with no other argument necessary.
  - Each result has `"schema": 1` and an `outcome`. Each error, also a usage error, is a result with the outcome `error` and the class `usage`, `io`, or `network`.
- `solve --json` gives the outcome `solved` (the lock, the platforms, the named environment locks, the dropped packages) or `conflict` (the root of the failed solve, the solver, the chain, the solver derivation, a suggestion, and an older lock at `--output` as `stale_lock`).
- Each Tier 2 drop gives its base version, the solver derivation that proves the drop (`reason`), and the minimal set of direct requirements (from the project or from the base lockfile) that force it (`needed_by`).
- A Tier 4 conflict gives the minimal set of project requirements that cannot solve together, as data (`chain`), the solver derivation, and a suggestion (`relax-pin`, `replace-or-remove`, `named-environment`, or null).
- `load-check --json` and `elf-audit --json` give each failure as data, also when the check fails (exit `1`).
- The exit codes do not change. Without `--json`, stdout does not change. The error text on stderr changes only as follows:
  - A Tier 4 conflict prints the derivation of the minimal conflict set, not of the full request.
  - The R ban of `tools` adds the version of the R package.
  - A configuration error names the position of an entry (`default.pypi_indexes[0]`), not its text, and a TOML error of the channel configuration gives only its line and column. Before this change, a configuration error printed a PyPI index URL with its credentials.
  - Each error text redacts the user information of a URL in the text of a third party, as a best effort.

## Capabilities

### New Capabilities

- `pkg-json-results`: the `--json` and `--json-schema` contract of each `inflexa-pkg` subcommand, the result shapes, and the stream and exit-code rules.

### Modified Capabilities

- `pkg-solve`: the Tier 2 report gives the reason and the requirements that force each drop. The Tier 4 report gives the conflict chain as data and a suggestion.

## Impact

- Code: `crates/inflexa-pkg` (`cli.rs`, `lib.rs`, `main.rs`, `error.rs`, `solve/`, `load_check.rs`, `elf_audit.rs`, `materialize/mod.rs`, `sbom/mod.rs`).
- A Tier 2 drop and a Tier 4 conflict cost more solver runs: O(k log n) solves for each dropped package and for each conflict, with n the direct requirements and k the size of the set. The runs read only metadata, so a failed solve still downloads no archive. A PyPI run can fetch the metadata of a version that the first solve did not read, from the same indexes with the same credentials.
- New dependency: `schemars` (derive) in `inflexa-pkg`, so that the Rust result types own both the JSON and its schema. `schemars` 1.2.3 is already in `Cargo.lock`. New dev-dependency: a JSON Schema validator for the tests.
- Out of scope: the callers in inflexa and cortex. #36 (the scanpy, anndata, and numpy regression test) reads this contract.
