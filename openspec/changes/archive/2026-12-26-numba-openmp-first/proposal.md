# Change: Numba takes OpenMP first

## Why

- `tbb` is in the base, because `r-rcppparallel` needs it. Numba takes TBB first when it is there, and no one chose this.
- With TBB and a CPU limit of 1, a Python process hangs at its end when a second thread ran the first parallel loop (numba 10556). This occurred in 10 of 10 runs on each platform. With OpenMP, 10 of 10 runs end.
- The TBB of the base can also lose a wake-up on aarch64 (oneTBB PR 2136). The correction is in 2023.3.0, and the base has 2023.2.0.
- With TBB, a parallel sum gives other last digits from call to call. With OpenMP and one count of threads, it gives equal digits.

## What Changes

- The `runtime` image sets `NUMBA_THREADING_LAYER_PRIORITY="omp tbb workqueue"`. The `provisioner` image gets it from `runtime`.
- `ARCHITECTURE.md` says who sets `NUMBA_NUM_THREADS` when a container has a CPU limit.
- `README.md` tells what a forked worker does with OpenMP, and the ways out.

## Out of Scope

- New digests of the images in `scripts/dag-ci/common.sh`. They are an input of each package build, thus a change builds all packages again.
- The deadlock of oneTBB for R packages. This variable is read only by Numba.

## Impact

- Affected files: `images/Dockerfile`, `images/check-runtime.sh`, `ARCHITECTURE.md`, `README.md`, `scripts/base-catalog/smoke/warm/numba.py`.
- Affected spec: `openspec/specs/container-images/spec.md`.
- Each caller of the `runtime` image in another repository must set `NUMBA_NUM_THREADS` when it sets a CPU limit, in the change that takes the new digest. Without it, a parallel loop can take 2 times as long as with TBB.
