# catalog-manifest Specification

## Purpose
Defines the direct `pixi.toml` package manifest and the `r-sources.toml` upstream R package source list, including exact pin validation rules enforced on every pull request.

## Requirements

### Requirement: Direct `pixi.toml` manifest covers migrated conda, CLI, and PyPI packages
`pixi.toml` SHALL be edited directly by contributors and SHALL migrate all `conda_forge`, `bioconda` CLI tool, and PyPI packages from `inflexa-ai/inflexa` `images/package-store/manifest.yaml` at commit `236c97f41` with only these deliberate deltas: drop `base_image` (`rocker/r-ver`) and `node` (`echarts`), pin `r-base ==4.6.2` and `python 3.12.*`, add `conda-forge` native shared libraries (omitting abandoned `libv8` and Chromium), isolate `bioconda` CLI tools into `[feature.tools]` with `plink2` on both `linux-64` and `linux-aarch64`, `eagle2` on `linux-64`, and `xorg-libx11` from `conda-forge` on both platforms (for `tk`'s `libtk8.6.so`), preserve the `linux-64`/`linux-aarch64` PyPI splits (`liana[extras]` and `snapatac2>=2.7` on `linux-64`; `liana` on `linux-aarch64`), resolve Python packages whose PyPI releases lack Linux wheels from `conda-forge` under `[dependencies]` when a compatible `conda-forge` build exists (with explicit bounds on conda-solved Python packages in `[dependencies]` where required to preserve solver compatibility), and add explicit entries (`brotli-python` in `[dependencies]` and `zopfli` in `[pypi-dependencies]`) to preserve PyPI extras lost when a package resolves from `conda-forge`.

#### Scenario: Committed `pixi.toml` defines isolated environments and target runtimes
- **WHEN** `pixi.toml` is inspected and validated by `pixi lock --check`
- **THEN** `[workspace]` declares `channels = ["conda-forge"]` and `platforms = ["linux-64", "linux-aarch64"]`, `[dependencies]` pins `r-base = "==4.6.2"` and `python = "3.12.*"`, `[feature.tools]` attaches `bioconda` with `no-default-feature = true`, and `pixi lock --check` succeeds

#### Scenario: `conda-forge`-available sdist replacements resolve as conda records
- **WHEN** `pixi.lock` is inspected for `default` on `linux-64` and `linux-aarch64`
- **THEN** `python-annoy`, `autograd-gamma`, `blitzgsea`, `brain-isotopic-distribution`, `docrep`, `ecos`, `fbpca`, `flowio`, `loompy`, `matplotlib-venn`, `minisom`, `ms_deisotope`, `ms_peak_picker`, `nglview`, `pims`, `pyvis`, and `scikit-survival` are locked as `conda-forge` records rather than non-wheel PyPI records, `brotli-python` (conda) and `zopfli` (PyPI wheel) are locked to preserve `fonttools[woff]` for `weasyprint`, and `spatialdata` (`>=0.9.0`), `squidpy` (`>=1.8.3`), `datamol` (`>=0.13.0`), and `sympy` (`1.14.0`, not a pre-release) remain on their expected stable versions without regressions

#### Scenario: `tools` environment supplies `libX11.so.6` for `tk`
- **WHEN** `pixi.lock` is inspected for `tools` on `linux-64` and `linux-aarch64`
- **THEN** `xorg-libx11` from `conda-forge` is locked in `tools` on both platforms and `inflexa-catalog check-lock` still passes with zero R packages in `tools`

### Requirement: `r-sources.toml` declares migrated R sources with exact GitHub and git pins
`r-sources.toml` SHALL declare `bioconductor = "3.24"`, the migrated CRAN packages (including `WGCNA`, and excluding interactive R installers `remotes`, `BiocManager`, `devtools`, and `pak` because sandboxes have no egress and #6 resolves `Imports` automatically), all migrated Bioconductor packages (including `GENIE3`), every `[[github]]` entry with `repo` (`owner/repo`), a mandatory 40-character lowercase hex `commit` SHA, and an optional `tag` resolved exclusively under `refs/tags/<tag>`, and every `[[git]]` entry (`DEP` at `RELEASE_3_22` and `cosmosR` at `RELEASE_3_24`) with `name`, an `https://` `url` on an allowlisted git host (`git.bioconductor.org`) with a repository path, and a 40-character lowercase hex `commit`.

#### Scenario: Committed `r-sources.toml` validates cleanly
- **WHEN** `inflexa-catalog check-r-sources --path r-sources.toml` runs
- **THEN** validation succeeds with exit code 0 and `r-sources.toml` does not list `remotes`, `BiocManager`, `devtools`, or `pak`

#### Scenario: Unpinned, tag-only, branch-named, or malformed `[[github]]` entry is rejected
- **WHEN** a `[[github]]` entry omits `commit` (including tag-only entries), sets an unknown field such as `branch`, sets `tag` to a floating name (`HEAD`, `main`, `master`, `devel`, `dev`, `latest`, `nightly`, `stable`, `release`, `canary`, `edge`), an invalid git ref (`..`, trailing `.`, `.lock`), or a slash path, uses a short or uppercase SHA, or uses traversal, leading `-`/`.`, or `.git` in `repo` or `subdir`
- **THEN** `check-r-sources` fails with a non-zero exit code naming the error

#### Scenario: Exact commit SHA and optional `refs/tags/` tag is accepted for `[[github]]`
- **WHEN** a `[[github]]` entry sets a 40-character lowercase hex `commit` (with optional `subdir`, such as `Danko-Lab/BayesPrism` with `subdir = "BayesPrism"`) and optionally an explicit `tag` (such as `v0.7.10`)
- **THEN** `check-r-sources` accepts the entry

#### Scenario: Malformed `[[git]]` entry or duplicate R package is rejected
- **WHEN** a `[[git]]` entry uses a short/uppercase SHA, a non-HTTPS, unallowlisted host (including cluster DNS, IP, wildcard-IP, or arbitrary third-party host), port, host-only, query/fragment, or metacharacter URL, or invalid `subdir`, or when an R package name repeats across `cran`, `bioc`, and `git` (case-insensitively) or a `(repo, subdir)` repeats in `github`
- **THEN** `check-r-sources` fails with a non-zero exit code naming the invalid entry or duplicate

### Requirement: `build` environment pins the provisioner toolchain to `default`
`pixi.toml` SHALL define the `build` environment from `[feature.build]` only (`no-default-feature = true`), with `gcc`, `gxx`, `gfortran`, `cmake`, `make`, `git`, `rattler-build`, and `uv` from `conda-forge`, in the solve group of `default`. Each package that `build` and `default` both lock SHALL have the same record in both environments for each platform.

#### Scenario: The build environment shares the compiler records of default
- **WHEN** `pixi lock --check` passes and `pixi.lock` is read for `linux-64` and `linux-aarch64`
- **THEN** `build` holds `gcc_impl`, `gxx_impl`, `gfortran_impl`, `cmake`, `make`, `git`, `rattler-build`, and `uv` for the platform, and each package name that `default` also holds has the same URL in both environments
