## MODIFIED Requirements

### Requirement: Direct `pixi.toml` manifest covers migrated conda, CLI, and PyPI packages
`pixi.toml` SHALL be edited directly by contributors, except the generated block at its end, and SHALL migrate all `conda_forge`, `bioconda` CLI tool, and PyPI packages from `inflexa-ai/inflexa` `images/package-store/manifest.yaml` at commit `236c97f41` with only these deliberate deltas: drop `base_image` (`rocker/r-ver`) and `node` (`echarts`), drop `liana` and `ms_deisotope`, because their terms do not let us distribute them, pin `r-base ==4.6.2` and `python 3.12.*`, add `conda-forge` native shared libraries (omitting abandoned `libv8` and Chromium), isolate `bioconda` CLI tools into `[feature.tools]` with `plink2` on both `linux-64` and `linux-aarch64`, `eagle2` on `linux-64`, and `xorg-libx11` (for `tk`'s `libtk8.6.so`) and `setuptools` (for the `distutils` that Python 3.12 does not have) from `conda-forge` on both platforms, take `snapatac2>=2.7` on `linux-64` only, resolve Python packages whose PyPI releases lack Linux wheels from `conda-forge` under `[dependencies]` when a compatible `conda-forge` build exists (with explicit bounds on conda-solved Python packages in `[dependencies]` where required to preserve solver compatibility), take `psims` from `conda-forge`, so that `lxml` and `sqlalchemy` stay conda packages, and add explicit entries (`brotli-python` in `[dependencies]` and `zopfli` in `[pypi-dependencies]`) to preserve PyPI extras lost when a package resolves from `conda-forge`.

#### Scenario: Committed `pixi.toml` defines isolated environments and target runtimes
- **WHEN** `pixi.toml` is inspected and validated by `pixi lock --check`
- **THEN** `[workspace]` declares `channels = ["conda-forge"]` and `platforms = ["linux-64", "linux-aarch64"]`, `[dependencies]` pins `r-base = "==4.6.2"` and `python = "3.12.*"`, `[feature.tools]` attaches `bioconda` with `no-default-feature = true`, and `pixi lock --check` succeeds

#### Scenario: `conda-forge`-available sdist replacements resolve as conda records
- **WHEN** `pixi.lock` is inspected for `default` on `linux-64` and `linux-aarch64`
- **THEN** `python-annoy`, `autograd-gamma`, `blitzgsea`, `docrep`, `ecos`, `fbpca`, `flowio`, `loompy`, `matplotlib-venn`, `minisom`, `nglview`, `pims`, `pyvis`, and `scikit-survival` are locked as `conda-forge` records, `brotli-python` (conda) and `zopfli` (PyPI wheel) are locked to preserve `fonttools[woff]` for `weasyprint`, and `spatialdata` (`>=0.9.0`), `squidpy` (`>=1.8.3`), `datamol` (`>=0.13.0`), and `sympy` (`1.14.0`, not a pre-release) remain on their expected stable versions without regressions

#### Scenario: A package that we cannot distribute and that is not in our channel
- **WHEN** `pixi.lock` is inspected for `default` on `linux-64` and `linux-aarch64`
- **THEN** it has no `liana` and no `ms_deisotope`, from conda or from PyPI

#### Scenario: `tools` environment supplies `libX11.so.6` for `tk`
- **WHEN** `pixi.lock` is inspected for `tools` on `linux-64` and `linux-aarch64`
- **THEN** `xorg-libx11` from `conda-forge` is locked in `tools` on both platforms and `inflexa-catalog check-lock` still passes with zero R packages in `tools`

#### Scenario: `tools` environment supplies `distutils`
- **WHEN** a person installs a tool that imports `distutils` and does not name `setuptools` as a requirement, for example `quast` 5.3.0
- **THEN** `setuptools` from `conda-forge` is locked in `tools` on both platforms, and the program of the tool starts
