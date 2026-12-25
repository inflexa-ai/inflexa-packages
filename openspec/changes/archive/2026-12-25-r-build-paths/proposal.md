# Proposal: no path of the build machine in the compiled R code

## Why

An R package can compute an object from a folder while it installs. R stores the result in the compressed `R/<Package>.rdb`. A conda install corrects the build prefix in text and in binary files, but not in compressed data, thus the object holds a path that no user has (issue #85). `r-azimuth`, `r-rcppparallel`, `r-infercnv`, and `r-processx` have such an object: the page of `r-azimuth` does not start. No check of the gate finds it. It must come before the first publication, because a published archive never changes.

## What Changes

- Add `inflexa-catalog check-build-paths`. It reads the R objects of each built package and reports each object that holds a path of its build.
- `gate.sh packages` runs it, as the check `build-paths`.
- The generator gives a patch to each of the four packages. The patch changes the assignment of the object to a `delayedAssign`: R stores the expression, and computes the object at its first use.
- A package of a user takes the patch only when it applies. Else the package installs without it, and the report says so.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `dag-ci-r2-publish`: the check, and its place in the gate.
- `r-recipe-generator`: the patch of an override.

## Impact

- `crates/inflexa-catalog`: the module `build_paths`, and the new dependencies `lzma-rust2` (R writes some records with LZMA2) and `bzip2` (a package can select it with `LazyDataCompression: bzip2`).
- `crates/inflexa-pkg`: `sanitize_single_line` is public, with no other change.
- `crates/inflexa-r-recipes`: four patch files, the field `patch` of an override, and `patches` of a git source.
- `scripts/dag-ci/gate.sh`, its test, `README.md`, and `ARCHITECTURE.md`.
- The next run builds the four packages and each package that builds against them again. `build.sh` and `common.sh` do not change, thus the other kept outputs stay.

Out of scope: a check in a user install, the paths in `help/*.rdb` and in the namespace record, and the path of the conda-forge machine that built `r-base`.
