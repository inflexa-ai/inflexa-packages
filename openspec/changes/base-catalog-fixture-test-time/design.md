# Design: Cut the time of the base-catalog fixture test

## Context

Baseline CI measurements on `fix/52-pkg-cache-links` (run `50052608718`):
- `amd64`: 25m 39s total job (`test.sh`: 1500.7s, 191 `ok:` cases); slower runners reached ~39m and timed out at 30m.
- `arm64`: 24m 12s total job (`test.sh`: 1415.4s, 191 `ok:` cases).
- `one defect per check`: 1403.9s on `amd64` (93.5% of `test.sh`) and 1314.8s on `arm64` (92.9% of `test.sh`).
- All other sections combined: 96.8s on `amd64` and 100.6s on `arm64`.

Local probe on arm64 Linux 6.12 (12 vCPU):
- `unsquashfs -processors 1`: 1049 ms (337 MB unpacked).
- `mksquashfs -comp zstd` (default level 15): 3635 ms (94 MB).
- `mksquashfs -comp zstd -Xcompression-level 1`: 275 ms (115 MB, 13.2x faster).
- `overlayfs` over unpacked base tree: preserves identical `(st_dev, st_ino)` and `st_nlink=2` across `pkg-cache/` and `base-env/`; `find -links +1` matches hardlinked files identically.

## Decisions

### 1. Keep `check.sh` unchanged
Every defect case continues to run the full, unmodified `scripts/base-catalog/check.sh` against a real SquashFS image. No `--only` flag or test-only code path is added to `check.sh`.

### 2. Unpack once + per-case `overlayfs` + `zstd -Xcompression-level 1`
After `build "${work}/a" "${fixture}"`, `test.sh` unpacks `work/a/base-catalog-${version}-${arch}.sqfs` once into `${work}/base-tree` using `unsquashfs -quiet -no-progress -no-xattrs -processors 1` (single-processor to prevent hardlink loss), and records `base_fp_before` via `run-defect-cases.py --fingerprint`.

`run-defect-cases.py` creates `${case_dir}/{upper,owork,merged,out,tmp}`, mounts `overlayfs` (`lowerdir=${work}/base-tree,upperdir=${case_dir}/upper,workdir=${case_dir}/owork` at `${case_dir}/merged`), checks the `mount` exit code explicitly, and runs `docker run --rm --init --network none` with only the mount-free `${work}/helpers` directory mounted read-only at `/w`, `${case_dir}/merged` at `/work/x`, and `${case_dir}/out` at `/out`. Inside the container it runs `<mutation>`, packs `/work/x` with `mksquashfs ... -comp zstd -Xcompression-level 1 -all-root -mkfs-time 0 -all-time 0 -no-xattrs`, and writes `<image>.sha256`.

### 3. Stdlib-only Python parallel runner (`scripts/base-catalog/run-defect-cases.py`)
Per C294 (stdlib-only Python, Bash as thin glue), all parallel orchestration lives in `scripts/base-catalog/run-defect-cases.py` and `test.sh` has no Bash worker pool:
- `concurrent.futures.ThreadPoolExecutor` with fixed width `min(os.cpu_count() or 4, 4)` (overridable via `--max-workers`).
- `ProcessTracker` spawns every subprocess with `subprocess.Popen(..., start_new_session=True)` while holding a lock (atomic spawn-and-register, zero launch race).
- `SIGINT` and `SIGTERM` handlers write the signal byte to a lock-free non-blocking `os.pipe()` that wakes a pre-started `_cancel_thread` (`ProcessTracker._cancel_loop`). `_cancel_loop` sets `cancelled`, sends `os.killpg(pid, SIGTERM)` to all active work process groups (`_active`), escalates survivors to `SIGKILL` after one shared deadline (`grace_seconds = 4.0`), and bounds active cleanup host helpers (`_cleanup_active`) by a shared cleanup deadline (`_cancel_deadline + min(max(grace_seconds, 0.5), 4.0)`, staying inside GitHub Actions' 10 s cancellation window).
- Per-case `timeout` (120 s for `stops_at`, 300 s default, validated as finite `0 < timeout <= default_timeout` and non-bool) terminates the case's process group via `os.killpg` without an external `timeout` wrapper.
- `try`/`finally` confirms `docker rm -f` container removal on any aborted, timed-out, or non-zero launched repack (catching exceptions and preserving `case_dir` on failure without skipping unmounts), then calls `unmount_tree(case_dir, opts, tracker)` using `default_is_mountpoint` (shared `/proc/self/mountinfo` parser with `os.path.realpath`, octal unescaping, and an `is_symlink()` guard; zero `mountpoint` subprocesses), logging `left mounted: <mnt>: <umount stderr>` on failure, preserving any still-mounted directory without `shutil.rmtree`, and failing closed.
- `validate_cases` and `main()` validate CLI bounds (`1 <= max_workers <= 4`, finite `--grace-seconds >= 0`), JSONL syntax, non-empty batches, duplicate labels, checks, kinds, and per-case `timeout` before checking `shutil.which` for `mount` and `umount`. Results are replayed in submission order with stdout/stderr separated. `# timing:` is emitted only when `BASE_CATALOG_TEST_TIMING == "1"`. Any unrun case, worker exception, timeout, signal cancellation, container removal failure, or unmount failure counts as a failure (exit `1`, `130`, or `143`).
- All setup and synchronous checks in `test.sh` run before `run_defect_batch`. `test.sh` delegates mount detection to `run-defect-cases.py --assert-no-mounts-under` (resolving `os.path.realpath`, parsing `/proc/self/mountinfo` with octal unescaping, printing `no mounts` and exiting `0` only when confirmed clear, exiting `1` if mounts exist, `2` fail-closed on error) and only runs `rm -rf` when `mnt_rc == 0`, stdout equals `no mounts`, and (in `cleanup()`) `${work}/cases` is empty. After `run_defect_batch`, `test.sh` asserts `base_tree_fingerprint` equals `base_fp_before`, `assert_no_mounts_under "${work}"` prints `no mounts` and exits `0`, and `${work}/cases` is empty, then removes `${work}/base-tree`. `on_signal` disarms `INT`/`TERM`, sends `SIGTERM` to `runner_pid`, waits for cleanup, and exits `130` or `143`.

### 4. Shared testing primitives
- `_assert_output`: single shared assertion helper used by both `expect` and `expect_out`.
- `run_once` / `expect_out`: reused for multi-assertion `build` refusal checks.
- `stage_pair`: deduplicates image + `.sha256` staging across `the check`, `one defect per check`, and `the publication`.
- `manifest_keys`: reads `${work}/base-tree/manifest.json` directly with `python3 -I`.

### 5. Workflow timeout
Lower `timeout-minutes` at `.github/workflows/base-catalog.yml:56` to `20` (below the 30-minute target).

## Responsibility Map

| Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- |
| Every subprocess (repack, `check.sh`, and mount/umount/docker-rm helpers) runs in its own session/pgrp with `LC_ALL=C` for host helpers under `ProcessTracker`; lock-free `SIGINT`/`SIGTERM` pipe and timeouts signal `-pgid` with shared cancel and cleanup deadlines, `SIGKILL` escalation, and confirmed `docker rm -f` of batch-unique repack containers on any aborted, timed-out, or non-zero launched repack; `test.sh` `on_signal` disarms traps, sends `SIGTERM` to `runner_pid`, waits, and exits `130`/`143` | `scripts/base-catalog/run-defect-cases.py` (`ProcessTracker`, `_run_host_helper`, `terminate_pgids`, `default_repack_cmd`, `default_remove_container`), `test.sh` (`on_signal`, `run_defect_batch`) | `test.sh` unit tests #3a (2 concurrent stubborn workers, `elapsed < 1.8` for `grace=1.0`, leader-exit + DEVNULL descendant, batch-unique container name), #3b (SIGINT 130), #4 (timeout + fast sh stubborn descendant + tmp mount), #10 (`on_signal` INT/TERM forwarding), #11 (`_run_host_helper` `LC_ALL=C` + timeout + shared cancel deadline for pre/post-cancel helpers), #12 (`remove_container` failure/exception/pre-start cancel/non-zero repack) | F1, 60-02, T1, F17, 60-15, 60-16, 60-17, F26, F27, F29, F31, F32, F33, 60-22, 60-23, 60-42, 60-43, 60-45, 60-52, F42, F43, F46, F48 |
| No container bind-mounts `${work}` while sibling workers hold mounts; repack mounts only `${work}/helpers` read-only; each batch uses a fresh `batch-*` dir and batch-unique container names | `scripts/base-catalog/run-defect-cases.py` (`default_repack_cmd`, `run_one_case`, `run_cases`), `test.sh` (`manifest_keys`) | Parallel `one defect per check` suite + unit test #3a (`-batch-` in container name) + post-drain `assert_no_mounts_under` check | F2, F34, F48 |
| `mount` failure stops the case before repack/check; `default_is_mountpoint` and `has_mounts_under` share `/proc/self/mountinfo` parsing (`_mountinfo_targets`) with `is_symlink()` guard and fail-closed errors; `unmount_tree` always runs in `finally:` even if `remove_container` fails, prints `umount` stderr, never deletes a mounted or failed-cleanup path; `test.sh` guards `rm -rf "${work}/base-tree"` and `cleanup()` with `--assert-no-mounts-under` (`rc == 0` and `"no mounts"`) and non-empty `${work}/cases` check | `scripts/base-catalog/run-defect-cases.py` (`_mountinfo_targets`, `has_mounts_under`, `run_one_case`, `default_is_mountpoint`, `unmount_tree`), `test.sh` (`assert_no_mounts_under`, `cleanup`) | `test.sh` unit tests #1 (failed mount), #2 (busy umount, repack-fail + busy umount, ghost mount), #9 (`has_mounts_under` + `--assert-no-mounts-under` + `cleanup()` fail-closed on crash/mounts/preserved cases), #11 (`default_is_mountpoint` `/proc/self/mountinfo` + `unmount_tree` probe exception), #12 (`remove_container` preserves `case_dir` and still runs `unmount_tree`) | F6, 60-03, T2, F14, 60-14, F15, F20, F24, F25, F28, 60-20, 60-21, 60-26, 60-41, 60-43, 60-46, 60-50, F41, F43, F47, F50, F52 |
| Fail-closed accounting: CLI bounds (`1 <= max_workers <= 4`, finite `--grace-seconds >= 0`), JSONL syntax, non-empty batches, duplicate labels, checks, kinds, and per-case `timeout` (`0 < t <= default_timeout`, finite, non-bool) are validated before `shutil.which` and in `run_cases`; worker crash, exception, timeout, signal, container removal failure, or unmount failure fail closed | `scripts/base-catalog/run-defect-cases.py` (`validate_cases`, `run_one_case`, `run_cases`, `main`) | `test.sh` unit tests #1–#5, #8 (CLI bounds + JSONL validation before `PATH`, exact `probe_target` leak, `stops_at`), #12 | F3, 60-01, T3, F19, F20, F37, F39, 60-24, 60-27, 60-44, F44, F45 |
| Active concurrency never exceeds `max_workers` (`1..4`); synchronous checks do not overlap the batch | `scripts/base-catalog/run-defect-cases.py` (`ThreadPoolExecutor`, `MAX_WORKERS_LIMIT`), `test.sh` (`one defect per check`) | `test.sh` unit tests #6 (`peak == 2` across full case lifecycle, deterministic out-of-order `check_cmd` completion replayed in submission order) and #8 (`--max-workers 0` and `5` exit 2) | F4, 60-04, F19, F39, 60-24, F44, F46, F51 |
| Shared `${work}/base-tree` is never mutated; fingerprint uses `with os.scandir` and covers directory symlinks, timestamps, and hardlink metadata (`st_ino`, `st_nlink`, `st_ctime_ns`) | `scripts/base-catalog/run-defect-cases.py` (`fingerprint_tree`), `test.sh` (post-batch check) | `test.sh` unit test #7 (directory symlink + re-baselined hardlink break) + post-batch assertion | F5, T4, F16, F30, F38 |
| Stdout/stderr stay separated; `# timing:` is emitted only when `BASE_CATALOG_TEST_TIMING == "1"`; Python runs with `-B -I` so no `__pycache__` lands in the repo | `scripts/base-catalog/run-defect-cases.py` (`timing_enabled`, `run_one_case`), `test.sh` (`python3 -B -I`) | `test.sh` unit tests #1, #5, #6 (`timing_enabled` unset/0/1) | F10, F22, 60-19, F30, F35 |
| `check_readable` defect mutates a non-hardlinked file so only `check_readable` fails | `scripts/base-catalog/test.sh` (`install -m 0600 /dev/null base-env/share/unreadable-probe`) | `one defect per check` | F11 |

### Concurrency

| Operation A | Operation B | Result |
| --- | --- | --- |
| Worker `i` overlay mount + repack (`docker run --init`) | Worker `j` overlay mount + repack or `check.sh` | Safe: `base-tree` is read-only `lowerdir`, each worker uses `cases/batch-*/<id>` + `TMPDIR=cases/batch-*/<id>/tmp`, and repack mounts only `${work}/helpers` |
| `SIGINT` / `SIGTERM` to `run-defect-cases.py` | Active worker pool and host helpers | `ProcessTracker.notify_signal_lockfree` wakes `_cancel_loop`, which signals all `_active` `-pgid`s with `SIGTERM`, escalates survivors to `SIGKILL` after one shared 4 s deadline, bounds `_cleanup_active` helpers by the shared cleanup deadline, runs `finally: remove_container` and `unmount_tree`, and exits `130` or `143` |

Questions for the user: none.

## Risks / Trade-offs

- **Overlayfs availability**: Requires Linux `overlayfs` support on `$TMPDIR` (ext4/tmpfs, not overlayfs), `/proc/self/mountinfo`, and `python3`. Standard GitHub-hosted Ubuntu 24.04 runners and self-hosted Linux builders provide these.
- **Peak temporary disk usage**: Bounded at ~1.5 GB by deleting per-case mutant images immediately in `finally`, deleting `${work}/nul` after its check, and deleting `${work}/base-tree` after the post-batch immutability check.
