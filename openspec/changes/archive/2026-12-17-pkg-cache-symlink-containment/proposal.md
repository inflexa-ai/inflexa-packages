# Proposal: pkg-cache symlink containment in check.sh

## Why

`scripts/base-catalog/check.sh` validates symlink containment inside `base-env/` and `base-tools/` only, not inside `pkg-cache/` (rule B10 of `squashfs-base-catalog`, finding T17 of lane `inflexa-packages-9`, issue #52). A symlink-mode consumer (#7) mounts `/pkg-cache` read-only beside `/opt/env` and `/opt/tools`. Without containment validation on `pkg-cache/`, a symlink inside `pkg-cache/` that resolves outside `/opt/env`, `/opt/tools`, and `/pkg-cache` passes `check.sh`.

## What Changes

- Add `scripts/base-catalog/check-links.py`, a standalone symlink containment checker invoked with `/usr/bin/python3 -I /catalog/check-links.py` inside `--builder` (never `--runtime`, whose `python3` lives in `/opt/env/bin`). It collects links with `os.scandir` and `entry.is_symlink()` without descending into symlinks, checks raw absolute targets against the allowed roots, calls `os.stat(link)` so the kernel judges `ELOOP`, `ENOTDIR`, and `ENOENT`, and after `os.stat` succeeds verifies `os.path.realpath(link, strict=True)` via `os.path.commonpath` against the allowed roots.
- Validate `${mountpoint}/pkg-cache` with host `lstat` (directory, not symlink) before the first container in `scripts/base-catalog/check.sh`, and add `python3` to the start-up tool assertion (`find`, `bash`, `realpath`, `python3`).
- Extend `check_links` in `scripts/base-catalog/check.sh` to run `check-links.py` in two separate `--builder` containers as `--user 1000:1000` with `--env "PATH=${stage_path}"`, `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, and read-only mounts at the contract paths (keeping `/pkg-cache` unmounted during the prefix scan).
- Permit dangling (`ENOENT`) symlinks inside `/pkg-cache` whose `os.path.realpath(link, strict=False)` stays inside `/opt/env`, `/opt/tools`, or `/pkg-cache`.
- Add fast plain-temp-tree unit tests (no Docker) for `check-links.py` and shrunk repack wiring cases (mount paths, exit code, message) in `scripts/base-catalog/test.sh`.
- Update `openspec/specs/squashfs-base-catalog/spec.md` with `pkg-cache/` symlink containment, `pkg-cache` bind-source `lstat`, and `python3` in the start-up tool assertion.

## Capabilities

### Modified Capabilities
- `squashfs-base-catalog`: Adds `check-links.py`, `pkg-cache/` symlink containment in `check.sh`, host `lstat` on `pkg-cache`, `python3` in the start-up tool assertion, plain-temp-tree unit tests, and repack wiring cases in `test.sh`.

## Impact

- `scripts/base-catalog/check-links.py`
- `scripts/base-catalog/check.sh`
- `scripts/base-catalog/test.sh`
- `openspec/specs/squashfs-base-catalog/spec.md`
- No change to `build.sh`, `publish.sh`, or `.github/workflows/`.
