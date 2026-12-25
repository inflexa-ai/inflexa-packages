# Tasks

- [x] 1. `pixi.toml` and `pixi.lock`: `torch` from the CPU index, `xgboost` from conda-forge, and the test of the committed lock
- [x] 2. `inflexa-pkg solve`: a base package of its own index, test first
- [x] 3. `check-lock` permits the CPU wheels of `torch`
- [x] 4. `lock-packages.py` permits `%2B`, with the parity test
- [x] 5. `check-exceptions.toml`: the rows of the packages that left the lock go, and the rows of the CPU wheel come
- [x] 6. `ARCHITECTURE.md` and `README.md`
- [x] 7. Proof: scvi-tools trains in `runtime` with the wheel, and `inflexa-pkg solve` of this change (not the released v0.3.0) keeps `+cpu` for real requests against the new `pixi.lock` on the two platforms
- [x] 8. `torchvision` and `torchaudio` for the CPU: lock, `check-lock`, rows, and a real install of `timm` and `cellpose` that runs a function of each one
- [x] 9. `solve` asks each index for one base package before the solve, and stops when the index does not list it, test first
- [x] 10. `check-lock` refuses a PyPI record with a different index and an environment with a second index, test first
- [x] 11. The gates of `dag-ci` take the CPU wheel: its index in `gate-requirements`, its file name in `fetch-cache`, test first, and the gate steps for `cell2location` on linux-aarch64
