## Context

`pixi.toml` previously resolved all Python analysis packages from PyPI under `[pypi-dependencies]`, while `[dependencies]` held `r-base ==4.6.2`, `python 3.12.*`, and native C/C++/Fortran libraries from `conda-forge`. On `linux-64` and `linux-aarch64`, 27 PyPI packages in `pixi.lock` resolved to `.tar.gz` source distributions instead of `.whl` wheels. `scripts/base-catalog/lock-packages.py` (in #9) rejects every non-wheel PyPI record because `inflexa-pkg materialize` unpacks prebuilt wheels and conda archives without running source builds.

## Goals / Non-Goals

**Goals:**
- Move every affected package that `conda-forge` ships (compatible with `python 3.12.*` and `r-base ==4.6.2` on both `linux-64` and `linux-aarch64`) from PyPI to `conda-forge` in `pixi.toml`.
- Keep `pixi lock --check` and `inflexa-catalog check-lock` passing.
- Prevent unintended PyPI downgrades, prerelease jumps, or dropped PyPI extras (`fonttools[woff]`) caused by conda-solved transitive Python packages.
- Leave `build` unchanged and satisfy `tk`'s `libX11.so.6` runtime link in `tools` by adding `xorg-libx11` from `conda-forge` (user scope addition, 2026-12-17).
- Record every lockfile version change and list every remaining non-wheel PyPI record with its exact reason for Part 2 (#7).

**Non-Goals:**
- Building wheels or `.conda` archives for packages absent from `conda-forge` or incompatible with `r-base ==4.6.2` (Part 2, #7).
- Changing `scripts/base-catalog/`, `inflexa-catalog` CLI logic, or `inflexa-pkg`.
- Changing `r-base ==4.6.2` or `python 3.12.*`.

## Decisions

### 1. Explicit `[dependencies]` entries for direct and transitive `conda-forge` replacements
When `pixi` solves `default`, conda packages in `[dependencies]` satisfy matching PyPI requirements during the subsequent `uv` solve.
- Direct moves from `[pypi-dependencies]` to `[dependencies]`: `matplotlib-venn`, `ms_deisotope` (replaces `ms-deisotope` and transitively pulls `brain-isotopic-distribution` and `ms_peak_picker` from `conda-forge`), and `scikit-survival` (transitively pulls `ecos` from `conda-forge`).
- Transitive additions to `[dependencies]`: `python-annoy` (satisfies `annoy` for `scanorama`), `autograd-gamma` (`lifelines`), `blitzgsea` (`pertpy`), `docrep` (`cellrank`/`decoupler`/`omnipath`/`pygpcca`/`scvi-tools`/`squidpy`), `fbpca` (`geosketch`/`scanorama`), `flowio` (`readfcs`), `loompy` (`scvelo`), `minisom` (`pytometry`), `nglview` (`datamol`), `pims` (`dask-image`), and `pyvis = "==0.3.1"` (`pywgcna` pins `pyvis==0.3.1`).
- Alternative considered: listing `brain-isotopic-distribution`, `ms_peak_picker`, and `ecos` explicitly in `[dependencies]`. Rejected to keep `pixi.toml` minimal because `ms_deisotope` and `scikit-survival` already pull them as conda dependencies on both platforms.

### 2. Guardrails and single-stage constraints on conda-solved Python dependencies
Moving Python packages into `[dependencies]` pulls shared Python libraries into the conda solve, which pins them before the PyPI solve:
- `pandas = "<3"` (moved from `[pypi-dependencies]`): `conda-forge` otherwise resolves `pandas 3.1.2`, which conflicts with `snapatac2` (`>=2.7`, locked at `2.10.0`, requiring `pandas<3.0.0`) and `lifelines` (`0.30.3`, requiring `pandas>=2.1,<3.0`) on `linux-64`. Applying the cap globally brings `linux-aarch64` from `pandas 3.1.2` to `2.3.3` so both Linux architectures share the same pandas 2.x major version and avoid pandas 3.0 breaking behavior divergence.
- `python-dateutil = "<3"`: `conda-forge` otherwise resolves `python-dateutil 4.0.0`, which conflicts with `botocore` (`<3.0.0`) and forces `s3fs` out, causing `datamol` (`0.13.0 -> 0.12.5`), `spatialdata` (`0.9.0 -> 0.0.1`), `spatialdata-io`, `spatialdata-plot`, and `squidpy` to collapse to legacy versions.
- `mpmath = "<1.4"`: `conda-forge/blitzgsea` otherwise pulls `mpmath 1.4.1`, which forces `sympy` from stable `1.14.0` to prerelease `1.15.0rc3`.
- `pillow = ">=13"` and `statsmodels = ">=0.14.5"` (moved from `[pypi-dependencies]`): both now resolve from `conda-forge`, so keeping their version floors in `[dependencies]` enforces them in the conda solver stage rather than failing downstream in `uv`.
- `brotli-python = "*"` in `[dependencies]` + `zopfli = "*"` in `[pypi-dependencies]`: `conda-forge`'s `fonttools` does not advertise the PyPI `[woff]` extra, and `conda-forge`'s `brotli` metapackage only provides the C library and CLI (`brotli-bin`/`libbrotli*`), not the Python `brotli` module. Adding `brotli-python` (conda-forge) alongside `zopfli` (PyPI manylinux wheels) preserves full `fonttools[woff]` WOFF2 and WOFF 1.0 support for `weasyprint`.

### 3. Packages deferred to Part 2 (#7)
Part 1 accepts only `conda-forge` builds compatible with `python 3.12.*` and `r-base ==4.6.2` or stable PyPI Linux wheels compatible with the current dependency stack (excluding legacy pre-releases such as `cell2location 0.6a0`, which predates the `0.1.x` series after an upstream version reset and is incompatible with the current stack). 10 non-wheel PyPI records cannot be resolved under these criteria:
- `rpy2-rinterface==3.6.7` (both arches): `conda-forge/rpy2` latest builds require `r-base >=4.5,<4.6.0a0`, incompatible with `r-base ==4.6.2`; PyPI has no Linux wheels.
- `airr==2.0.0`, `cell2location==0.1.5`, `cooltools==0.7.1`, `csscompressor==0.9.5`, `pywgcna==2.2.1` (both arches): absent from `conda-forge`; no PyPI Linux wheel for the locked stable version.
- `macs3==3.0.5` (`linux-64` only, via `snapatac2`): absent from `conda-forge`; no PyPI Linux wheel.
- `ncls==0.0.71`, `pybigwig==0.3.30`, `sorted-nearest==0.0.42` (`linux-aarch64` only): absent from `conda-forge`; PyPI ships `linux_x86_64` wheels only, no `linux_aarch64` wheels.

### 4. `xorg-libx11` in `[feature.tools.dependencies]`
Per user scope addition (2026-12-17): in `tools`, `python` (required by `mageck`) depends on `tk >=8.6.13,<8.7.0a0`. `conda-forge`'s `tk-8.6.13-noxft_*` ships `lib/libtk8.6.so` linked against `libX11.so.6` while listing `xorg-libx11` only under `constrains` rather than `depends`, causing `elf-audit` and `ldd` to fail in `tools`. Because `tk` cannot be dropped without removing `python`/`mageck`, we add `xorg-libx11 = { version = "*", channel = "conda-forge" }` to `[feature.tools.dependencies]`.

### 5. Lockfile version changes (`default`)
Compared to `origin/main`, the lockfile version changes in `default` are:
- Both `linux-64` and `linux-aarch64`: `blitzgsea` (`1.3.54 -> 1.3.40`, satisfies unpinned `pertpy` requirement), `interface-meta` (`2.0.1 -> conda interface_meta 1.3.0`, satisfies `formulaic >=1.2.0`), `jupyterlab` (`4.6.7 -> 4.7.0`, switches `httpx`/`httpcore` to `conda-forge` `httpx2`/`httpcore2 2.18.1`), `notebook` (`7.6.6 -> 7.7.0`), `platformdirs` (`4.14.10 -> 4.15.1`), `prometheus-client` (`0.26.0 -> 0.27.0`), `pyparsing` (`3.3.3 -> 3.3.4`), `pyyaml` (`6.0.4 -> 6.0.5`), `tifffile` (`2026.11.26 -> 2026.12.12`), `tqdm` (`4.70.1 -> 4.70.2`), `turbohtml` (`1.17.1 -> 1.17.3`), `urllib3` (`2.8.0 -> 2.8.1`).
- `linux-aarch64` only: `charset-normalizer` (`3.5.3 -> 3.5.1` noarch), `pandas` (`3.1.2 -> 2.3.3`, aligned with `linux-64`).
- `build`: byte-for-byte identical on both platforms.
- `tools`: adds `xorg-libx11`, `libxcb`, `pthread-stubs`, `xorg-libxau`, `xorg-libxdmcp` on both platforms (zero R packages).

## Responsibility Map

| Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- |
| Every `conda-forge`-available sdist replacement resolves as a `conda-forge` record on `linux-64` and `linux-aarch64`, and non-wheel PyPI records are limited to the 10 Part 2 packages | `pixi.toml:79-96`, `pixi.lock` | `scenario_conda_forge_sdist_replacements_and_woff_extras_hold` (`crates/inflexa-catalog/tests/catalog_integration.rs`) | `[48-1]`, `[4]` |
| Every PyPI extra requested on a conda-solved package (`fonttools[woff]` -> `brotli-python` + `zopfli`, `pandas[parquet]` -> `pyarrow`, `narwhals[pandas]` -> `pandas`) has its runtime packages locked in `default` on both platforms | `pixi.toml:82,99,226`, `pixi.lock` | `scenario_conda_forge_sdist_replacements_and_woff_extras_hold` (`crates/inflexa-catalog/tests/catalog_integration.rs`) | `[48-2]`, `[48-T1]`, `[1]` |
| Every constrained Python package that resolves from `conda-forge` declares its bound in `[dependencies]` (`pandas <3`, `python-dateutil <3`, `mpmath <1.4`, `pillow >=13`, `statsmodels >=0.14.5`, `pyvis ==0.3.1`), keeping `spatialdata >=0.9.0`, `squidpy >=1.8.3`, `datamol >=0.13.0`, and stable `sympy 1.14.0` | `pixi.toml:94-105`, `pixi.lock` | `scenario_conda_forge_sdist_replacements_and_woff_extras_hold` (`crates/inflexa-catalog/tests/catalog_integration.rs`) | `[5]`, `[7]` |
| `tools` locks `xorg-libx11` from `conda-forge` on both platforms for `tk`'s `libtk8.6.so`, with zero R packages and `build` sharing `default` compiler records | `pixi.toml:260-261`, `pixi.lock` | `scenario_tools_environment_supplies_libx11_for_tk` (`crates/inflexa-catalog/tests/catalog_integration.rs`) | `[3]`, `[8]` |
| Manifest comments, `ARCHITECTURE.md`, and OpenSpec artifacts accurately reflect hybrid `conda-forge`/PyPI Python resolution and lockfile trade-offs without referencing untracked files | `pixi.toml:107`, `ARCHITECTURE.md:19`, `openspec/changes/catalog-no-sdists/` | `openspec validate catalog-no-sdists --strict` + review | `[48-T2]`, `[48-T3]`, `[5]`, `[6]`, `[8]`, `[9]` |

Questions for the user: none (Part 1 vs Part 2 split and `xorg-libx11` scope addition are already settled).

## Risks / Trade-offs

- **PyPI extras on conda-solved packages**: `conda-forge` packages do not advertise PyPI extras (`fonttools[woff]` for `weasyprint`, `pandas[parquet]` for `marsilea`, `narwhals[pandas]` for `annsel`). All three are explicitly satisfied: `brotli-python` (conda-forge) + `zopfli` (PyPI wheel) satisfy `fonttools[woff]`, `pyarrow` satisfies `pandas[parquet]`, and `pandas` satisfies `narwhals[pandas]`.
- **`inflexa-pkg solve` conda-pin immutability**: In `inflexa-pkg solve`, conda packages with PyPI PURLs become fixed `==version` constraints for `solve_pypi`. Moving core Python packages (`numpy`, `scipy`, `pandas`, `scikit-learn`, `matplotlib`, `pillow`, `h5py`, `numba`, etc.) into `conda-forge` means project-level PyPI-only solves cannot override those base versions via Tier-1 moves or Tier-2 drops; projects needing different versions must declare conda dependencies or wait for Part 2 wheels if we later want fewer conda-pinned Python libraries.
- **Jupyter stack in `default`**: Both `origin/main` (via PyPI `nglview`) and this change (via `conda-forge` `nglview`) include `notebook`, `jupyterlab`, `jupyter_server`, `debugpy`, `argon2-cffi`, and `prometheus_client` in `default` (`datamol` requires `nglview>=3.1`). Moving `nglview` to `conda-forge` upgrades `jupyterlab` (`4.6.7 -> 4.7.0`) and `notebook` (`7.6.6 -> 7.7.0`) without adding a new package family that was not already present on `origin/main`.
- **`pixi` version parity**: Regenerate `pixi.lock` with `pixi 0.86.0` (matching `.github/workflows/ci.yml`) so `pixi lock --check` passes deterministically in CI.
