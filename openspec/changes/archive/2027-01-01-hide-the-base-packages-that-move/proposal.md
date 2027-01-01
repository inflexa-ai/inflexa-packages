# A layer for a base package that moves

## Why

One conda package of the base with another version refuses the whole ready base (#213, F7). Then the check of each later install of this project makes the complete environment, which is 29 to 95 seconds slower (measured in the pilot of 50 packages).

## What Changes

- The layer hides the files of the old archive with whiteouts of overlayfs, and has the files of the new one. No container gets a new right.
- A package that leaves, another wheel, another `python`, and a package that shares a path still give the complete environment.
- A place that takes no whiteout (a folder of macOS) gives the complete environment, as before.

## Impact

- Specs: `pkg-materialize`, `pkg-install`. Code: `crates/inflexa-pkg/src/materialize/layer.rs`.
- `rustix` is a direct dependency on Linux. It is in the lockfile already, and it has the safe call for `mknod`.
- The files of a complete environment do not change, thus `FILES_SINCE` stays.
