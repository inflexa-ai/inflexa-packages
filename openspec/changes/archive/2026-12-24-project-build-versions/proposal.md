# Proposal: a build sees the versions of the project

## Why

An install could compile a package with another version of a dependency than the one that the project gets, with no message. In the same case, a possible install could stop in `build`. The cause: `plan` predicted the packages of a build from the recipes, and the solver of `rattler-build` decided them from the records of the channels. The reviews of `conda-forge-first` and of this change found a new case of it in each round.

## What Changes

- `plan` solves `host` of each build. The versions of the project stay when a solution has them, and the build gets exactly the packages of this solution first. The rules that predicted the solution from the recipes are deleted.
- The order of the builds comes from these solutions.
- A `host` with no solution stops `plan`, before a build. Before, it stopped `build`.
- `lock` compares the packages that each archive says it was built with to the new generation, after its own solve. A difference is an error that names the build, the package, and the two versions. The only exception is a version that `host` does not permit.
- `plan` stops when a build permits the version that the project keeps and the install builds another one, because `rattler-build` gives each build the package that the install builds.
- `lock` names each package that goes below its version in the active generation.
- No channel replaces a package that the project built with the same version or an older one, unless a request names the package. The install stops with a conflict, and its hint names the `--conda` request when that request solves the conflict. Before, a dependency from CRAN could go to an older version with no message.
- `check` keeps the failure of a package also when the code of the package causes an error after it, and it deletes nothing when that code replaced the prefix.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-install`: the packages and the order of the builds, the comparison of an archive with the new generation, the packages that go to a lower version, the packages that a channel can replace, and the result of the check.

## Impact

`crates/inflexa-pkg`: `install/`, `solve/conda.rs`, the new `solve/host.rs`, and `load_check.rs`. The reader of `rendered_recipe.yaml` moves from `inflexa-catalog` to `inflexa-pkg`, which gets the dependency `yaml_serde` of the workspace. An install takes some seconds longer for each build. No lock of `inflexa-pkg solve` changes: only an install gives the solver a package that the project built.
