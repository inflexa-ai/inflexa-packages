# Change: Cut the time of the base-catalog fixture test

## Why

The `test` job of `.github/workflows/base-catalog.yml` runs `scripts/base-catalog/test.sh` on `amd64` and `arm64`. Measured on `fix/52-pkg-cache-links` (run `50052608718`), `test.sh` takes 25.0 minutes on `amd64` (reaching ~39 minutes on slower runners, which caused 30-minute timeout cancellations) and 23.6 minutes on `arm64`.

Of the 1500.7 seconds on `amd64`, 1403.9 seconds (93.5%) is spent in the `one defect per check` section: 99 calls to `repack` (45 static calls plus 2x27 manifest key mutations) that each start a container, run `unsquashfs -processors 1` on the 95 MB fixture image, apply a small mutation, repack with default `mksquashfs -comp zstd` (level 15), hash the image, and run `check.sh` sequentially.

## What Changes

- Unpack the good fixture image once into `${work}/base-tree` instead of running `unsquashfs` per defect case.
- Add a stdlib-only Python parallel defect runner `scripts/base-catalog/run-defect-cases.py` (`concurrent.futures.ThreadPoolExecutor` with fixed width up to 4, `subprocess.Popen(..., start_new_session=True)`, `os.killpg` on `SIGINT`/`SIGTERM` and timeout with one shared deadline, `try`/`finally` `mountpoint`-verified unmount cleanup, and fail-closed exit-code accounting), keeping `scripts/base-catalog/test.sh` as thin glue.
- Mount a per-case `overlayfs` over `${work}/base-tree` inside `run-defect-cases.py` (bind-mounting only the mount-free `${work}/helpers` directory at `/w,readonly`) and pack mutant images with `mksquashfs -comp zstd -Xcompression-level 1` (`docker run --init`).
- Add plain temp-tree unit tests for `run-defect-cases.py` covering failed mount, failed umount, `SIGTERM` with `SIGKILL` escalation, timeout, worker crash, concurrency cap, `BASE_CATALOG_TEST_TIMING`, and `fingerprint_tree`.
- Extract shared helpers in `scripts/base-catalog/test.sh`: `_assert_output`, `run_once` / `expect_out`, `stage_pair`, and direct `manifest_keys`.
- Set `timeout-minutes: 20` on the `test` job in `.github/workflows/base-catalog.yml` (below the 30-minute target).

## Out of Scope

- `scripts/base-catalog/check.sh` and its rules (unchanged; every defect case continues to run the full unmodified `check.sh`).
- Published catalog images and the release workflow.
- `scripts/dag-ci/`.

## Impact

- Affected files: `scripts/base-catalog/run-defect-cases.py`, `scripts/base-catalog/test.sh`, `.github/workflows/base-catalog.yml`.
- Affected spec: `openspec/specs/squashfs-base-catalog/spec.md`.
- Every existing test case (191 `ok:` assertions) continues to run and prove the same refusal with the same error assertion.
