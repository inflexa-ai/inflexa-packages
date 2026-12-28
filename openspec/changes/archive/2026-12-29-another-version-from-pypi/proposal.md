# Take another version of a base package from PyPI

## Why

When a conda package of the base gives a Python name, `solve` holds its version for the wheels. A request for another version from PyPI then stops with exit code 3, for example `pyBigWig ==0.3.24` and `hmmlearn ==0.3.2`. The person has no way to get this version. Issue #150.

## What Changes

- A PyPI request that excludes the version of a conda package now replaces this package with the wheel. The report names the conda package (`moved`, from `conda` to `pypi`).
- The other packages of the environment set the limits. The requirement of another Python package on the conda package is a bound of the wheel: `macs3` of the base needs `hmmlearn >=0.3.2`, thus the wheel 0.3.2 solves, and 0.3.0 stops. The conflict names `macs3`.
- The request stops, as today, when something needs the conda package itself: a package that is not a Python package (`r-nloptr` needs the library in `nlopt`), a requirement on a build, or a conda request. It also stops when the conda package gives more than one Python package, because the others would be lost. The conflict names the reason.
- A request with no version, or with one that the base satisfies, moves nothing, as today.

## Impact

- Specs: `pkg-solve`. Code: `crates/inflexa-pkg/src/solve/` (a new `gives_way.rs`, `pypi.rs`, `hint.rs`, `mod.rs`).
- `install` uses the same solve. `install check` already loads each package that needs a package from a new source.
- No new flag, no new field in the JSON, no new dependency.
- `pyBigWig` 0.3.24 has no wheel for `linux-aarch64`, and `solve` builds no source. Thus this request still stops there.
