# Proposal

## Why

An install of one small package makes the complete environment again only to load that package: 187,324 paths of 1210 conda packages and 324 wheels. `lubridate` waits 27 to 57 s for it on a hosted runner with a cold cache, and its load takes 1 s. The base image already has this environment, ready at the same prefix, in `base-env/`.

## What Changes

- `inflexa-pkg materialize --base <base>` writes only the files that `base-env/` (or `base-tools/`) does not have, when the complete environment is exactly the ready one plus these files. Else it makes the complete environment, as today.
- `inflexa-pkg install layer` is a new step between `lock` and `check`. It writes this layer for each environment that `check` loads, and it runs no code of a package.
- `inflexa-pkg install check --ready <environment>` loads the packages in a prefix that is already complete and read-only, after it compares the prefix with the lockfile.
- `scripts/project-install.sh` lets the Docker daemon show the layer and `base-env/` as one `/opt/env`, and checks there first. This way can only pass. After each other result, the check of today decides.
- `ARCHITECTURE.md` has the contract of the mount for an analysis. No other repository changes.

An install that moves or removes a package of the base takes the time of today.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-materialize`: a layer on the ready environment of the base.
- `pkg-install`: the step `layer`, `check --ready`, and the order of the two checks in the script.
- `pkg-json-results`: the result of `layer`, and the fields that name a layer.

## Impact

- Code: `crates/inflexa-pkg/src/materialize/`, `crates/inflexa-pkg/src/install/`, `crates/inflexa-pkg/src/cli.rs`, `scripts/project-install.sh`, `scripts/project-install/`.
- No new dependency, and no new right for a container.
- The pinned images of `scripts/project-install/images.sh` get the step with the next release. Until then, the script uses the check of today after one failed start of a container.
