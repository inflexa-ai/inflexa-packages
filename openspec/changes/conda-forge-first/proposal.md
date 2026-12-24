# Proposal: a channel gives an R package before we build it

## Why

`--cran <name>` always builds, also when conda-forge has the same version for our R. A build costs minutes, and a user of a small package waits for a compiler. A package with a system library that `generate` does not know fails in its build, with a message of a compiler. This is the last of three changes for #83.

## What Changes

- `install plan` takes an R package of CRAN or Bioconductor from a channel of the configuration when the newest version of the channel is the same for the R and the platform of the base. Else the project builds it. The new flag `--build` turns this off.
- `install plan` solves with one record for each package that it will build, made from the requirements of its recipe. Thus the first solve is the solve of `lock`, and a conflict with a recipe stops before the build. **This replaces the loop in which a kept version gives way.**
- A dependency that the project has in a version that each recipe permits is not built.
- `generate` takes the newest published recipe of conda-forge or bioconda for a compiled package that has no row in the lock.
- A system requirement of a compiled package with no known package stops the install before the build, and the message names the package and the requirement.
- `generate --json` has the requirements and the unknown system requirements of each recipe.
- `generate` and `lock` read the published archives from the sharded index.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-install`: the source of an R package, the first solve, and the stop.
- `r-recipe-generator`: the published recipe of an ad hoc package, and the report.

## Impact

- `crates/inflexa-pkg`: `install/plan.rs`, `install/channels.rs`, and one function that reads the records of some names from a channel.
- `crates/inflexa-r-recipes`: `published.rs`, `fetch.rs`, `generate.rs`.
- `scripts/project-install/test.sh`: `sodium` from source. `README.md`.

No lock of `inflexa-pkg solve` changes, and no row of `r-lock.json` changes.

Out of scope: new rows of the table of system requirements (such as `rust`), `generate --channel`, a release, and each item that #83 puts out of scope.
