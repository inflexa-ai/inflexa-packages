# Proposal

## Why

The old package store refused a real plan: an analysis had `pandas 2.3.3` with `numpy 2.5.5`, and the plan added `scanpy`, `anndata 0.13.2`, `h5py`, `contourpy`, and `matplotlib`, which needed `numpy 2.5.2`. The store gave "two store directories claim the name f2py". `solve` must solve such a request, or explain it before a download (#36). A regression test proves it, and asserts on the JSON result of #35.

## What Changes

- A static PyPI fixture tree, `crates/inflexa-pkg/tests/fixtures/pypi-scanpy-numpy/`: PEP 691 Simple API pages and PEP 658 wheel metadata of the real names, versions, file names, and file hashes. A server of the tree must serve `simple/<name>/index.json` at `/simple/<name>/` with the PEP 691 media type, and `files/<file>` at `/files/<file>`. Thus #10 can use it.
- Three integration tests in `crates/inflexa-pkg/tests/solve_local.rs`, served through the local HTTP server of #12:
  - Case A (Tier 1): the plan solves onto one `numpy` and one `matplotlib`. The lock has one owner of `f2py`.
  - Case B (Tier 4): `project.toml` pins `numpy ==2.5.5`. `solve` exits `3`, writes no file, downloads no archive, and `conflict.chain` names the chain.
  - Case C (re-solve): a solve over an existing `project.lock` gives the same lock as a solve with no earlier lock.

## Capabilities

### Modified Capabilities

- `pkg-solve`: a new requirement for this regression, with a scenario for each case.

## Impact

- Tests and fixtures only. No change to the solver or to the JSON schema.
- CI never calls live PyPI.
