# An install with --conda keeps the wheels of the base

## Why

The conda solve does not know that the base has wheels (#213, F16). A conda package that needs `docutils` brings the newest conda `docutils` over the wheel that is there, and other wheels of the base then move too. The packages and the numbers are in the pull request.

## What Changes

- The first solve stays as it is. When it puts conda packages over wheels of the environment, `solve` judges each of these packages, and solves one more time with the wheels that can stay.
- The second solution is the result only when it is not worse: each request keeps its version or gets a newer one, no package is dropped, and each package of the base that the first solution keeps stays. Else, after each failure, and in a case that no rule can judge, the first solution is the result.
- A wheel that is too new for a package gives way to the conda package. A wheel that is too old stays, and a package that nobody requested gets an older version. The result names each such package.

## Impact

- Specs: `pkg-solve`, `pkg-install`, `pkg-json-results`. Code: `solve/wheels.rs` (new), `solve/conda.rs`, `solve/mod.rs`, `solve/pypi.rs`, `solve/gives_way.rs`, `solve/replaced.rs`, `solve/result.rs`, `install/removed.rs`.
