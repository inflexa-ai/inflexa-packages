## 1. Stdlib Python parallel defect runner and unit tests

- [x] 1.1 Add `scripts/base-catalog/run-defect-cases.py` (stdlib-only: `ThreadPoolExecutor` up to 4 workers, `Popen(..., start_new_session=True)`, `os.killpg` on `SIGINT`/`SIGTERM` and timeout with one shared deadline, `try`/`finally` `mountpoint`-verified `umount`, `fingerprint_tree`, and fail-closed exit-code accounting).
- [x] 1.2 Add plain temp-tree unit tests in `scripts/base-catalog/test.sh` covering failed mount, failed umount preserving mounted dir, `SIGTERM` with `SIGKILL` escalation, timeout, worker crash, concurrency cap, `BASE_CATALOG_TEST_TIMING`, and `fingerprint_tree`.

## 2. Thin Bash glue and workflow timeout

- [x] 2.1 Delete the Bash worker pool from `scripts/base-catalog/test.sh`, keep `unpack_base`, `_assert_output`, `run_once`, `stage_pair`, direct `manifest_keys`, and `check_readable` non-hardlinked probe, and invoke `run-defect-cases.py` for repacks and defect cases.
- [x] 2.2 Set `timeout-minutes: 20` on the `test` job in `.github/workflows/base-catalog.yml`.

## 3. Verification and measurement

- [x] 3.1 Verify `run-defect-cases.py` unit tests (10 runs), `bash -n`, `shellcheck`, and `openspec validate base-catalog-fixture-test-time --strict` locally.
- [x] 3.2 Run CI on both `amd64` and `arm64`, verify all cases pass and `amd64` finishes under 15 minutes, record before/after measurements in the report and PR, and complete panel recheck.
