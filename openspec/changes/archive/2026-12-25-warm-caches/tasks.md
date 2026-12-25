## 1. The caches

- [x] 1.1 `warm/`: the scripts of `inflexa`.
- [x] 1.2 `scripts/base-catalog/warm-cache.py` with `prepare` and `replay`, and its tests.
- [x] 1.3 `build.sh`: the caches, the record in `manifest.json`, and `--warm-cache-from`.
- [x] 1.4 `check.sh`: the layout, the manifest, and the replay.
- [x] 1.5 `NUMBA_CPU_NAME=generic` on each architecture in `images/Dockerfile`.
- [x] 1.6 The fixture gets `numba` and a workload, and `test.sh` gets the cases of the responsibility map.
- [x] 1.7 `base-catalog.yml`: the second build takes the caches of the first build, the summary shows the time of each workload.

## 2. Proof and documents

- [x] 2.1 Build and check an image with the real `scanpy`, `pertpy`, `scvi-tools`, and `matplotlib` on arm64 from a lockfile with their versions of `pixi.lock` (design, decision 8), and measure the added time.
- [x] 2.2 `ARCHITECTURE.md` and `README.md`, with the recovery of a publication that stopped (design, decision 5).
