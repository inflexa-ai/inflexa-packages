# A conda package uses the wheel of the base

## Why

The conda solve does not know that the base has wheels (#213, F16). A conda package that needs `docutils` brings the newest conda `docutils` over the wheel that is there, and other wheels of the base then move too. On the real base, `scikit-allel` moves `zarr`, `numcodecs`, and `pyarrow`, and `matchms` goes from 1.0.0 to 0.21.1. `snakemake` moves `sphinx` from 9.1.1 to 3.5.3, and its install stops.

## What Changes

- The conda solve has one package for each wheel of the base and of the project. A conda package that permits the version of the wheel uses it.
- The conda package takes the place of the wheel only when something needs it: a limit of a version, a request, a package that is not a Python package, or a build.
- What a person asks for comes first: when the wheels cost a conda request a newer version, the solution without them is the result. `--conda bioservices` gives 1.16.1, as before.
- The PyPI solve keeps each wheel that a conda package uses, in the limits of its users.

## Impact

- Specs: `pkg-solve`, `pkg-install`. Code: `solve/wheels.rs` (new), `solve/conda.rs`, `solve/mod.rs`, `solve/pypi.rs`, `solve/gives_way.rs`, `solve/replaced.rs`, `install/removed.rs`.
