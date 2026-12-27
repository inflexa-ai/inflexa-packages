## ADDED Requirements

### Requirement: One generated block takes the packages of our channel
`inflexa-catalog channel-packages` SHALL write the end of `pixi.toml`: the feature `inflexa` of the environment `default`, with each package of `r-lock.json` and of `python-recipes/`. It SHALL keep each line above the block, with one empty line before the block, and a second run with the same input SHALL give the same bytes. The block SHALL have:

- one row for each package with `==<version>` and with our channel as the `channel` of the row. `conda-forge` has some of these names too, and it SHALL NOT give a package in place of an absent one;
- each `run_constraints` of a recipe as a row of `[feature.inflexa.pypi-dependencies]`. When two recipes name one wheel, its row SHALL have the bounds of the two;
- the PyPI name of each package of `python-recipes/` for our channel, in the mode `replace`. Thus an R package SHALL give no PyPI name.

`[workspace] channels` SHALL stay `["conda-forge"]`, and `tools` and `build` SHALL take no package of our channel. `[pypi-options] no-build` SHALL be `true`, thus `pixi lock` SHALL stop at a PyPI package that has no wheel.

#### Scenario: The manifest has each package that we build
- **WHEN** `channel-packages` runs on a manifest that has a block with another channel
- **THEN** each package of `r-lock.json` and of `python-recipes/` has one row with its version and the new channel, the old channel is absent, and each line above the block is the same

#### Scenario: A Python requirement of a recipe is a wheel
- **WHEN** two recipes have the constraints `a >=1,<3` and `a >=2`
- **THEN** the row of `a` has each of the bounds

#### Scenario: `pixi lock` builds no source archive
- **WHEN** the tests of `inflexa-catalog` read the committed `pixi.toml`
- **THEN** `[pypi-options] no-build` is `true`

### Requirement: The base has a torch that pyro-ppl can import
`pixi.toml` SHALL bound `torch` to `<2.16` while it bounds `pyro-ppl` to `<1.9.2`, because `pyro-ppl` 1.9.1 calls `torch.jit.script` at its import and `torch` 2.16.0 does not have it. The bound is for the catalog. It SHALL NOT limit the request of a user.

#### Scenario: The lock has a pair that works
- **WHEN** the tests of `inflexa-catalog` read the committed `pixi.lock`
- **THEN** on each platform, `pyro-ppl` is 1.9.2 or newer, or `torch` is older than 2.16.0

## MODIFIED Requirements

### Requirement: Direct `pixi.toml` manifest covers migrated conda, CLI, and PyPI packages
`pixi.toml` SHALL be edited directly by contributors, except the generated block at its end, and SHALL migrate all `conda_forge`, `bioconda` CLI tool, and PyPI packages from `inflexa-ai/inflexa` `images/package-store/manifest.yaml` at commit `236c97f41` with only these deliberate deltas: drop `base_image` (`rocker/r-ver`) and `node` (`echarts`), pin `r-base ==4.6.2` and `python 3.12.*`, add `conda-forge` native shared libraries (omitting abandoned `libv8` and Chromium), isolate `bioconda` CLI tools into `[feature.tools]` with `plink2` on both `linux-64` and `linux-aarch64`, `eagle2` on `linux-64`, and `xorg-libx11` from `conda-forge` on both platforms (for `tk`'s `libtk8.6.so`), preserve the `linux-64`/`linux-aarch64` PyPI splits (`liana[extras]` and `snapatac2>=2.7` on `linux-64`; `liana` on `linux-aarch64`), resolve Python packages whose PyPI releases lack Linux wheels from `conda-forge` under `[dependencies]` when a compatible `conda-forge` build exists (with explicit bounds on conda-solved Python packages in `[dependencies]` where required to preserve solver compatibility), and add explicit entries (`brotli-python` in `[dependencies]` and `zopfli` in `[pypi-dependencies]`) to preserve PyPI extras lost when a package resolves from `conda-forge`.

#### Scenario: Committed `pixi.toml` defines isolated environments and target runtimes
- **WHEN** `pixi.toml` is inspected and validated by `pixi lock --check`
- **THEN** `[workspace]` declares `channels = ["conda-forge"]` and `platforms = ["linux-64", "linux-aarch64"]`, `[dependencies]` pins `r-base = "==4.6.2"` and `python = "3.12.*"`, `[feature.tools]` attaches `bioconda` with `no-default-feature = true`, and `pixi lock --check` succeeds

#### Scenario: `conda-forge`-available sdist replacements resolve as conda records
- **WHEN** `pixi.lock` is inspected for `default` on `linux-64` and `linux-aarch64`
- **THEN** `python-annoy`, `autograd-gamma`, `blitzgsea`, `brain-isotopic-distribution`, `docrep`, `ecos`, `fbpca`, `flowio`, `loompy`, `matplotlib-venn`, `minisom`, `ms_deisotope`, `ms_peak_picker`, `nglview`, `pims`, `pyvis`, and `scikit-survival` are locked as `conda-forge` records, `brotli-python` (conda) and `zopfli` (PyPI wheel) are locked to preserve `fonttools[woff]` for `weasyprint`, and `spatialdata` (`>=0.9.0`), `squidpy` (`>=1.8.3`), `datamol` (`>=0.13.0`), and `sympy` (`1.14.0`, not a pre-release) remain on their expected stable versions without regressions

#### Scenario: `tools` environment supplies `libX11.so.6` for `tk`
- **WHEN** `pixi.lock` is inspected for `tools` on `linux-64` and `linux-aarch64`
- **THEN** `xorg-libx11` from `conda-forge` is locked in `tools` on both platforms and `inflexa-catalog check-lock` still passes with zero R packages in `tools`
