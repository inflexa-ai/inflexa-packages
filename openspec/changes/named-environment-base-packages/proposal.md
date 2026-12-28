# Proposal

## Why

A named environment is a copy of the whole catalog. On the real base image, `--env legacy --conda 'pandas ==1.5.3'` moves about 70 packages that nobody asked for to old versions, and about 30 of them do not import. `pandas` itself loads, but `install check` refuses the install (issue #10, run 52300000718). `solve` gives a named environment as the way out of a conflict, thus the way out does not work.

## What Changes

- In a named environment, a package of the base that no request names can fail to load, also one of the Inflexa channel. It gives a warning, as a dependency does.
- The text has one line for all these packages. The JSON result keeps one entry for each failure.
- In `default` and in `tools`, the same packages must load as before. Only the text of a warning says "a package that no request names" in place of "a dependency".

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-install`: which package must load in a named environment, and the text of its warnings.

## Impact

- `crates/inflexa-pkg/src/install/check.rs`, `README.md`, `ARCHITECTURE.md`.
- A user gets it with the next release of `inflexa-pkg` and the next images.
