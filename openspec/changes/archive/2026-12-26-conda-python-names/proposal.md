# Proposal

## Why

A conda request can put the same Python package into an environment two times: from conda and as a wheel. `solve` reports success, and `materialize` then refuses the environment after the download. Measured on the real `pixi.lock`, on the two platforms:

| `--conda` request | From conda | The wheel beside it |
| --- | --- | --- |
| `librosa` | `msgpack-python` | `msgpack` |
| `leidenalg` | `python-igraph` | `igraph` |
| `distributed`, `napari` | `dask-core`, `msgpack-python` | `dask`, `msgpack` |
| `albumentations` | `py-opencv` | `opencv-python` |
| `squidpy` | `pytorch`, `msgpack-python`, `seaborn-base` | `torch`, `msgpack`, `seaborn` |
| `pytorch`, `timm`, `lightning` | `pytorch` | `torch` |

The repodata of conda has no PyPI name. `solve` takes the conda name for it, and that is false for these packages.

The correct names alone open a second hole. `pytorch`, `timm`, `lightning`, and `squidpy` also change `libopenblas` from its pthreads build to its OpenMP build. The version is equal, thus `moved` is empty. A forked R process (`parallel::mclapply`) then crashes after a BLAS call, and R exits with code 0 (measured on `linux-aarch64`: 0 of 8 results in 3 of 3 runs, and 8 of 8 with the pthreads build). Today `materialize` refuses these environments only because of the double package.

## What Changes

- The repository gets a list of the conda packages whose Python packages have another name, with the date of its source. `solve`, the hint of a conflict, and the check of an install read it when a conda record has no PyPI names of its own.
- `inflexa-catalog conda-names` writes the list from the name data of `prefix-dev/parselmouth`. A test compares it with the PyPI names of the base packages in `pixi.lock`.
- `solve` stops with a conflict when a request changes `libopenblas` of the base from the pthreads build to the OpenMP build. The reason names the request, the package that wants the build, and the PyPI package that can replace a conda package on its path.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-solve`: the PyPI names of a conda package, and the stop for the OpenMP build of `libopenblas`.

## Impact

- Code: `crates/inflexa-pkg/src/solve/` (`pypi.rs`, `mod.rs`, a new `openblas.rs`, and the list in `conda_names/`), and a new module and subcommand of `crates/inflexa-catalog`.
- A user install reaches no new host. Only the command reads `conda-mapping.prefix.dev`, `raw.githubusercontent.com`, and `conda.anaconda.org`.
- `NOTICE` names parselmouth (BSD-3-Clause), and its license is beside the list.
- No new crate, no new flag, no new field in the JSON.
