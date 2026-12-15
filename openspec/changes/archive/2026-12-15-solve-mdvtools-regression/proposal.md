# Proposal

## Why

The old package store refused a real plan: an analysis had `scanpy` with `anndata 0.13.2`, and the plan added `inflexa-mdvtools`. The store installed `inflexa-mdvtools` with its own `anndata 0.13.5`, and the launch refused two copies of `anndata` (#42). It is not a real conflict: `inflexa-mdvtools 1.3.0.post1` needs `anndata >=0.12.2,<0.14`. `solve` must keep one `anndata`, the base version.

This change is the bottom of a stack. It gives the fixture and case D of #42. The change of #43 (base packages pinned first, then moves reported) adds cases E and F on top of it.

## What Changes

- The PyPI fixture tree of #40, `crates/inflexa-pkg/tests/fixtures/pypi-scanpy-numpy/`, gets the real metadata and file hashes of `inflexa-mdvtools 1.3.0.post1`, `mdvtools` 1.1, 1.2.4, 1.3.0, and 1.4.0, and of the versions that `mdvtools 1.3.0` and `1.4.0` need: the exact pins `anndata 0.12.2`, `scanpy 1.11.4`, and `pandas 2.3.2`, and `numpy 2.2.6`, the newest `numpy` in their range `<2.3.0`. The tree also gets `anndata 0.13.5`, the second copy of the incident.
- The fixture harness of `crates/inflexa-pkg/tests/solve_local.rs` takes the base catalog as an argument.
- Case D (Tier 1): the base catalog holds `scanpy` and `anndata 0.13.2`, and `project.toml` adds `inflexa-mdvtools`. The lock has one `anndata`, `0.13.2`, although `0.13.5` is in the index.

## Capabilities

### Modified Capabilities

- `pkg-solve`: a new requirement for this regression, with the scenario of case D.

## Impact

- Tests and fixtures only. No change to the solver or to the JSON schema.
- The tests of #40 use the same tree. The new versions do not change their results.
- CI never calls live PyPI.
