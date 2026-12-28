# Correct a public package

## Why

A package that is public with a defect cannot get a correction while its upstream version stays the same. The generator always writes the build number 0, and the plan compares only the name and the version. `publish.sh` never writes over a file, and a deletion breaks each lock file with the package. The first base image waits for such a correction. Issue #145.

## What Changes

- `corrections.toml` gives a package a build number and the reason. It has no row now.
- `generate --corrections` writes this number into the recipe. `dag-plan` builds a package whose recipe has a higher number than the channel, and stops when the number goes down.
- `inflexa-catalog check-corrections` compares the file with `r-lock.json` and `python-recipes/`.
- The acceptance suite takes no archive of the channel from `pixi.lock`, because pixi then keeps the old build of a corrected package.
- `README.md` tells how to publish a correction.

## Impact

- Specs: `dag-ci-r2-publish`, `r-recipe-generator`. Code: `crates/inflexa-catalog` (`corrections.rs`, `dag_plan.rs`, `repodata.rs`), `crates/inflexa-r-recipes` (`fetch.rs`, `generate.rs`), `packages.yml`.
- `publish.sh`, `promote.sh`, and `inflexa-pkg install` do not change. No new dependency.
- Not in this change, but in issue #145: the mark of a defective build, and the check that a changed recipe has a new number.
