# Take a package with no wheel from conda

## Why

`--pypi hnswlib` stops on each platform, because PyPI has only its source archives (#196). On linux-aarch64, `hdbscan`, `biotite`, and `openmm` stop too. conda-forge has each of them, and the hint of the stop says so. A person asked for the package, and not for a wheel, thus the install must do what its hint says.

## What Changes

- When PyPI gives no solution for a new `--pypi` request on the platform, `install plan` takes the conda package of the same project, and the project gets a conda request.
- `plan` proves that it is the same project before it takes the package. An equal name is no proof: `tango`, `knot`, `mess`, and `bertha` are other projects in conda than on PyPI. With no proof, the install stops as today.
- The results of `plan` and `activate` name each such package, with the version of conda and the newest one of PyPI.

## Impact

- Spec: `pkg-install`. Code: `crates/inflexa-pkg/src/install/` (`plan.rs`, `lock.rs`, `activate.rs`, a new `from_conda.rs`), `solve/pypi.rs`, `solve/result.rs`, `archive.rs`.
- `inflexa-pkg solve` does not change: it solves the `project.toml` that it gets.
- `mappy` and `edlib` come with the next change, because only bioconda has them.
