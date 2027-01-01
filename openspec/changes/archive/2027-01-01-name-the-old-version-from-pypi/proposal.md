# The result names an old version from PyPI

## Why

A PyPI request without a version can give a very old version, and no result tells it (#213, F15). `--pypi starfish` gives 0.0.0a0, a placeholder, because each newer version needs a package with no wheel. Only the conda solve fills `older`. 6 of 66 packages of PyPI in the survey on linux-64 have this: `starfish`, `fmriprep`, `pybids`, `combat`, `antspyx`, and `popv`.

## What Changes

- `older` has the PyPI requests too, with the field `ecosystem`.
- A new field, `searched`, says that a search for a newer version ran. Without a request, it found none that fits. It counts for conda requests too. It is no proof that there is none.
- A new field, `hint`, names a request for conda and its version when only conda has a newer version that fits, for example `pybids` 0.22.0.
- The line of `older` is the first one of the report of `solve`, `plan`, and `activate`, and it says in one sentence that the solve found no newer version that fits.

## Impact

- Specs: `pkg-solve`, `pkg-json-results`, `pkg-install`. Code: `solve/pypi.rs`, `solve/older.rs`, `solve/result.rs`, `install/plan.rs`, `install/activate.rs`.
