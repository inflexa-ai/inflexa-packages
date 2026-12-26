# Change: A build of a user uses each core

## Why

- `rattler-build` gives a build script a clean environment, and nothing in it tells `make` how many jobs it can run. Thus R compiles one file at a time. `sf` with `units` and `s2` takes 428 seconds on 4 cores.
- After #114, this build is by far the largest part of an install that needs a compiler.

## What Changes

- `install build` starts `rattler-build` with a jobserver of `make` and with `CPU_COUNT`. No recipe changes.
- The number of jobs comes from the cores and the memory of the container. `CPU_COUNT` of the user wins.
- A build that failed with parallel jobs runs one more time with one job.
- `scripts/project-install.sh` starts `inflexa-pkg` with its path. It changes here for `CPU_COUNT`, and a program `bin/inflexa-pkg` of a package came before ours in `PATH`.

## Out of Scope

- The builds of the catalog. A change of their recipes or scripts builds each package again.
- Two builds of one install at the same time. Each one can need the one before it.

## Impact

- Affected files: `crates/inflexa-pkg/src/install/`, `scripts/project-install.sh`, `scripts/project-install/`, `README.md`, `ARCHITECTURE.md`.
- Affected spec: `openspec/specs/pkg-install/spec.md`.
- An install gets this only with a provisioner image that has the new `inflexa-pkg`: a release, and then new pins in `scripts/project-install/images.sh`.
