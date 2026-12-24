# Change: Shorten the run that adds one R package

## Why

A dispatch that adds one R package took 45 min 40 s (run 51428075363), and the build of the package took less than 41 s. The other time goes to a cold compile of the tools, to `linux-aarch64` that always waits for `linux-64`, and to a catalog gate that runs again on inputs that already passed.

## What Changes

- The jobs that build the same release binaries share one Rust cache, so that a new branch starts from the cache of `main`.
- `linux-aarch64` builds beside `linux-64` when the plan has no new `noarch` package. It waits as before when the plan has one.
- A catalog gate does not run its checks again when a dispatch passed the full gate with the same inputs in the last 30 days. The gate itself does not become smaller.
- `publish` and `smoke-live` name the result of each job that they need, because one of the two `linux-aarch64` jobs is always skipped.

## Out of Scope

- Only the recipes that the plan builds (part 1 of issue #81, a second pull request).
- `build.sh`, `common.sh`, `gate.sh`, and `publish.sh`. The first two are in the key of the kept outputs.
- A gate that loads a new version of a package with the old packages that need it.

## Impact

- Affected files: `.github/workflows/packages.yml`, `crates/inflexa-catalog/tests/packages_workflow.rs`, `crates/inflexa-catalog/tests/catalog_integration.rs`, `scripts/dag-ci/test.sh`, `README.md`, `ARCHITECTURE.md`.
- Affected spec: `openspec/specs/dag-ci-r2-publish/spec.md`.
