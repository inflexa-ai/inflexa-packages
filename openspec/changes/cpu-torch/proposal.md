# Proposal

## Why

The catalog runs in containers without a GPU. The wheel of `torch` on PyPI needs CUDA, thus `pixi.lock` has the CUDA libraries of NVIDIA and `triton`: about 3 GB, a wheel with no license (`cuda-toolkit`) that stops `inflexa-pkg sbom`, and 58 rows in `check-exceptions.toml`. The user decided on 2026-12-25 that the catalog takes `torch` for the CPU (issue #48). A GPU catalog is issue #105.

## What Changes

- `pixi.toml` takes `torch` from the CPU index of PyTorch and `xgboost` from the CPU builds of `conda-forge`. No other package of the lock changes its version.
- `pixi.toml` adds `torchvision` and `torchaudio` from the same index. They link the libraries of `torch`. Without them in the base, a user package that needs one (for example `timm` or `cellpose`) gets its CUDA wheel from PyPI, and the import fails.
- `inflexa-pkg solve` takes a base package that has its own index in the base lockfile only from that index. Without this, each user install with a PyPI request moves `torch 2.15.0+cpu` to the CUDA build of PyPI.
- `inflexa-pkg solve` asks each index of the base packages for one of them before the solve, and stops with the network exit code when the index does not list it. Before this change, a proxy that refused PyPI or gave a login page made an install with only a `--conda` request drop each PyPI package of the base, with exit code 0.
- `check-lock` permits the `+cpu` wheels of the three packages on `download-r2.pytorch.org`, refuses a PyPI record with a different index and an environment with a second index, and `lock-packages.py` permits the `%2B` of their file names.
- `inflexa-catalog gate-requirements` names the index of the CPU wheel, and `inflexa-catalog fetch-cache` takes the `%2B` of its file name. Without the two, the gates of `scripts/dag-ci/gate.sh` stop on the new lock.
- `python-recipes/cell2location/recipe.yaml` requires `libgl`: the wheel of `opencv-python` links `libGL.so.1`, and the package gate refused `cell2location` without it.
- `check-exceptions.toml` loses the rows of the packages that left the lock, and gets the rows of the CPU wheels.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `catalog-lockfile`: the host of the CPU wheels, and the ban of GPU packages.
- `pkg-solve`: a base package of its own index.
- `squashfs-base-catalog`: the `%2B` in a file name.
- `dag-ci-r2-publish`: the index and the file name of the CPU wheel in the gates.

## Impact

- `pixi.toml`, `pixi.lock`, `check-exceptions.toml`, `crates/inflexa-catalog/src/lock.rs`, `crates/inflexa-catalog/src/dag_common.rs`, `python-recipes/cell2location/recipe.yaml`, `crates/inflexa-pkg/src/solve/`, `scripts/base-catalog/lock-packages.py`, `ARCHITECTURE.md`, `README.md`.
- The order is: this change, a release of `inflexa-pkg`, then the new pin in `images/Dockerfile`. A base catalog image with this lock and an older `inflexa-pkg` moves `torch` to CUDA at the first PyPI request of a user.
- Each install with a `--pypi` request, or with a request that changes a Python package, must reach `download.pytorch.org` and `download-r2.pytorch.org`, also when `torch` does not move, and also with a mirror of PyPI in the configuration. The mirror must have the versions of the base.
- `inflexa-pkg sbom` still stops on `pixi.lock`, because `celltypist`, `kneed`, `mofax`, `rsrc`, and `sparsecca` name no license in their metadata. `lock-packages.py` still refuses the ten Python source archives of `pixi.lock`, until the recipes of PR #102 are published and the lock takes them. The two come before the base catalog image.
- No runtime variable and no secret changes.
