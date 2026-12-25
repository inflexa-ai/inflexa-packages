# Change: Ship proven Numba and Matplotlib caches in the base catalog

## Why

The first single-cell analysis of a user waits for the compiler of Numba. Measured with the packages of `pixi.lock` on arm64 (12 cores): a `scanpy` analysis of 600 cells takes 201 s with no cache and 13 s with a cache. On a slower sandbox with one thread it takes 20 to 30 minutes. The base catalog has an empty `warm-cache/`.

## What Changes

- `warm/<package>.py` beside `pixi.lock` is the workload of one package. The scripts come from `inflexa` (`matplotlib`, `scanpy`, `scvi-tools`, `pertpy`, `cell2location`).
- `scripts/base-catalog/build.sh` runs each workload at `/opt/env` and packs the caches and their record into `warm-cache/` of the image.
- `scripts/base-catalog/check.sh` replays each workload in the `runtime` image, offline, on a writable copy of the caches. A recorded entry that does not load, or that compiles again, fails the check. Thus an image with a broken cache is never uploaded or published.
- `build.sh --warm-cache-from <image>` takes the caches of another image in place of a new compilation. The workflow uses it for its second build, because Numba writes memory addresses into the entries and two compilations never give the same bytes.
- `NUMBA_CPU_NAME=generic` is in the `runtime` image on `amd64` also. Without it, an entry of the builder loads only on a machine with the same CPU, and the miss is silent.

## Out of Scope

- The seed of the caches in the sandbox (`inflexa`). `design.md` names the steps.
- The proof of `cell2location`: `pixi.lock` has it as a source archive (#48), and `build.sh` refuses the lockfile until it is a wheel.
- `scripts/dag-ci/`.

## Impact

- Affected files: `warm/`, `scripts/base-catalog/` (`build.sh`, `check.sh`, `warm-cache.py`, `test.sh`, `smoke/`), `.github/workflows/base-catalog.yml`, `images/Dockerfile`, `images/check-runtime.sh`, `ARCHITECTURE.md`, `README.md`.
- Affected specs: `warm-caches` (new), `squashfs-base-catalog`, `container-images`.
