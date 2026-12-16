## Why

`pixi.lock` holds 27 non-wheel PyPI source distribution (`.tar.gz`) records across `linux-64` and `linux-aarch64` in `default`. `scripts/base-catalog/lock-packages.py` refuses every non-wheel PyPI record before `pixi install`, and `inflexa-pkg materialize` expects unpacked wheels in `pkg-cache/`. Moving every affected package that `conda-forge` already ships for `python 3.12.*` and `r-base ==4.6.2` from PyPI to `[dependencies]` removes 17 of the 27 non-wheel records immediately (Part 1 of #48), leaving only the 10 packages that require wheel or `.conda` builds in #7 (Part 2).

## What Changes

- Move direct PyPI dependencies that `conda-forge` ships (`matplotlib-venn`, `ms-deisotope` as `ms_deisotope`, `scikit-survival`) from `[pypi-dependencies]` to `[dependencies]` in `pixi.toml`.
- Add `conda-forge` `[dependencies]` entries for transitive PyPI sdist dependencies that `conda-forge` ships (`python-annoy`, `autograd-gamma`, `blitzgsea`, `docrep`, `fbpca`, `flowio`, `loompy`, `minisom`, `nglview`, `pims`, `pyvis = "==0.3.1"`). `ms_deisotope` and `scikit-survival` pull `brain-isotopic-distribution`, `ms_peak_picker`, and `ecos` from `conda-forge` automatically.
- Move constrained conda-solved Python packages (`pandas = "<3"`, `pillow = ">=13"`, `statsmodels = ">=0.14.5"`) from `[pypi-dependencies]` to `[dependencies]`, and cap `python-dateutil = "<3"` and `mpmath = "<1.4"` in `[dependencies]` so the conda solve enforces every bound in one stage and keeps PyPI callers on their stable versions.
- Add `brotli-python = "*"` in `[dependencies]` and `zopfli = "*"` in `[pypi-dependencies]` so `weasyprint`'s `fonttools[woff]` extra (WOFF2 and WOFF 1.0) remains fully satisfied after `fonttools` resolves from `conda-forge`.
- Add `xorg-libx11` from `conda-forge` to `[feature.tools.dependencies]` (user scope addition, 2026-12-17) so `libtk8.6.so` (from `tk`, required by `python`) resolves `libX11.so.6` in `tools`.
- Regenerate `pixi.lock` for `linux-64` and `linux-aarch64` with `pixi 0.86.0` (`pixi lock`).
- Update `ARCHITECTURE.md` package-sources table and add integration tests in `crates/inflexa-catalog/tests/catalog_integration.rs` covering the new `catalog-manifest` spec scenarios.
- Document the lockfile version diff and the remaining 10 non-wheel PyPI records (`airr`, `cell2location`, `cooltools`, `csscompressor`, `macs3`, `ncls`, `pybigwig`, `pywgcna`, `rpy2-rinterface`, `sorted-nearest`) with their Part 2 reasons in `design.md` and the PR body.

## Capabilities

### Modified Capabilities
- `catalog-manifest`: Allow migrated Python packages whose PyPI distributions lack Linux wheels to be resolved from `conda-forge` in `[dependencies]` instead of `[pypi-dependencies]`, with explicit bounds on conda-solved transitive Python packages, explicit entries preserving lost extras (`brotli-python`, `zopfli`), and `xorg-libx11` in `[feature.tools.dependencies]`.

## Impact

- Modified files: `pixi.toml`, `pixi.lock`, `ARCHITECTURE.md`, `crates/inflexa-catalog/tests/catalog_integration.rs`.
- `build` environment in `pixi.lock` remains unchanged; `tools` adds `xorg-libx11` and its `conda-forge` X11 library dependencies (zero R packages).
- Out of scope: `scripts/base-catalog/`, the CI build pipeline in #7, `inflexa-pkg solve`, and building wheels/`.conda` archives for the remaining 10 packages.
