# Proposal

## Why

`hdbscan` has no wheel for `linux-aarch64` on PyPI, and conda-forge has the package. A PyPI request for it ends with a conflict, and `hint` is null, because `solve` looks for the conda package only in the base. The user gets no way out, but one exists: the same request in `[dependencies]` solves with no move and no drop.

## What Changes

- When the base has no conda package that gives the requested PyPI package, `solve` tries the conda package of the same name. The hint names it only when a complete solve with this request gives a Python package of that name and drops no package of the base.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-solve`: the hint of a PyPI conflict also names a conda package that the base does not have.

## Impact

- Code: `crates/inflexa-pkg/src/solve/hint.rs`.
- No new dependency, no new flag, no new field.
- A PyPI conflict with one request costs one more trial. It stops before the search for the packages to drop, thus it takes about 2 s for `rdkit ==2022.9.5`, and not 66 s.
