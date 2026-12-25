# Python packages of our channel

## Why

`pixi.lock` holds ten packages as source archives of PyPI, and `scripts/base-catalog/lock-packages.py` refuses them. Thus the real base catalog cannot be built (issue #48). PyPI has no Linux wheel of them for one or both platforms, and `conda-forge` has none for Python 3.12 and R 4.6.

## What Changes

- `python-recipes/` holds one `rattler-build` recipe for each of the ten packages: airr, cell2location, cooltools, csscompressor, macs3, ncls, pybigwig, pywgcna, rpy2-rinterface, sorted_nearest.
- The `plan` job adds these recipes to the generated R recipes. The skip rule, the pre-check, the builds, the sources, and the publication need no change.
- A built package can hold module files in `site-packages`.
- The package gate installs the wheels that a built package needs, with the versions of `pixi.lock`.

Out of scope: `pixi.lock` takes the packages in a second change, after the publication. That change also deletes the source builds of `gate.sh catalog`, the rows of `ncls` and `sorted-nearest` in `check-exceptions.toml`, and `gate-exceptions`, which has no use without these rows.

## Capabilities

### Modified Capabilities

- `dag-ci-r2-publish`: recipes of Python packages, the permitted places of a built package, and the wheels of the package gate.

## Impact

`python-recipes/`, `.github/workflows/packages.yml`, `crates/inflexa-catalog` (`cache_prep.rs`, `lock.rs`, `main.rs`), `scripts/dag-ci/gate.sh`, `README.md`, `ARCHITECTURE.md`. `build.sh` and `common.sh` do not change, thus the kept outputs of the R packages stay valid.
