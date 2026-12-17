# Design: pkg-cache symlink containment in check.sh

## Context

Probed on the `scripts/base-catalog/smoke/` fixture built on `linux/arm64` (2026-12-17):
- `pkg-cache/` holds 1225 symlinks, all relative (`abs=0`, `rel=1225`), all resolving inside `/pkg-cache` (`in_cache=1225`, `outside=0`).
- Two symlinks in `pkg-cache/` are legitimately dangling inside `pkg-cache/` alone:
  - `/pkg-cache/_openmp_mutex-4.5-20_gnu/lib/libgomp.so.1 -> libgomp.so.1.0.0` (resolves when materialized into a prefix beside `libgomp`).
  - `/pkg-cache/python-3.12.16-h94ad73b_0_cpython/compiler_compat/ld -> ../bin/aarch64-conda-linux-gnu-ld`.
- Performance measurement on the 1,225-symlink fixture: per-symlink bash subprocess forks (`readlink` + `realpath -m`) took 1.126s per `check.sh` call locally and pushed the GitHub-hosted `Base Catalog` test job past its 30-minute timeout (30m15s). Replacing bash forks with `/usr/bin/python3 -I` in `${builder}` reduced each scan to 0.343s locally and reduced CI time well below 30 minutes.

Card C289 settled the design (Path 1):
1. `scripts/base-catalog/check-links.py` runs in `--builder` with `/usr/bin/python3 -I /catalog/check-links.py` (never in `--runtime`, where `python3` is `/opt/env/bin/python3`, the image under test: T19). `check.sh` adds `python3` to its start-up tool assertion (`find`, `bash`, `realpath`, `python3`).
2. The kernel is the only judge: collect links with `os.scandir` + `entry.is_symlink()` without descending into symlinks; call `os.stat(link)` first and map `ELOOP`, `ENOTDIR`, and `ENOENT` to findings; only after `os.stat` succeeds call `os.path.realpath(link, strict=True)` and verify `os.path.commonpath` against the allowed roots. Drop any custom Python hop budget (Linux `MAXSYMLINKS` is the sole budget).
3. Unit tests run on a plain temp tree with no Docker (roots as arguments: 41-link chain, `link -> file/x`, dangling link, `..` chain across a root, absolute target into another root, unreadable directory). Repack cases in `test.sh` shrink to wiring: mount paths, exit code, and message.

## Goals / Non-Goals

Goals:
- Close rule B10 of `squashfs-base-catalog`: `check_links` fails on any `pkg-cache/` symlink that resolves outside `/opt/env`, `/opt/tools`, and `/pkg-cache`, or fails `os.stat` with `ELOOP` or `ENOTDIR`.
- Keep prefix symlink validation isolated from `/pkg-cache` in a separate `--builder` container running as `--user 1000:1000` with `--env "PATH=${stage_path}"`, `--network none`, `--cap-drop ALL`, and `--security-opt no-new-privileges`.
- Obey C281 rule 1: `lstat` `${mountpoint}/pkg-cache` on the host before the first container, alongside `${mountpoint}`, `${mountpoint}/base-env`, and `${mountpoint}/base-tools`.

Non-Goals:
- Changing `build.sh`, `publish.sh`, or workflows.
- Fixing deferred T20 (`Path.is_dir()` in `check_manifest` touches four call sites, not one line; deferred per brief).
- Refusing dangling (`ENOENT`) symlinks in `pkg-cache/` whose `os.path.realpath(link, strict=False)` stays inside `/opt/env`, `/opt/tools`, or `/pkg-cache`.

## Decisions

### 1. Standalone `scripts/base-catalog/check-links.py` invoked in `--builder`
`check-links.py` accepts `--scan <dir>` (repeatable), `--allow <root>` (repeatable; defaults to each `--scan` root individually when omitted), and `--allow-dangling`:
- **Traversal (`collect_links`):** iterative `os.scandir` loop using `entry.is_symlink()` and `entry.is_dir(follow_symlinks=False)`. Never descends into symlinks, never calls target-following `is_dir()` on symlinks, and lets `OSError` propagate (fail closed).
- **Kernel-first validation (`check_link`):**
  1. Check raw absolute targets against allowed roots via `os.path.commonpath` (`match_root`, handling `/` and normalizing `.` and redundant `/`, without collapsing `..`) so targets starting outside the allowed roots (such as `/etc`, `/opt/env-other/file`, or `/etc/../opt/env/bin/python`) are refused as `is outside ...`.
  2. Call `os.stat(link)` first:
     - `errno.ELOOP` -> `does not resolve (too many levels of symbolic links)`.
     - `errno.ENOTDIR` -> `does not resolve (not a directory)`.
     - `errno.ENOENT`, `errno.EACCES`, `errno.ENAMETOOLONG` -> check both `os.path.realpath(link, strict=False)` and every intermediate target component (`intermediate_contained(..., strict=False)`) against canonical allowed roots (catching `RecursionError` as `too many levels of symbolic links`); if outside, report `resolves outside ...`; else for `ENOENT` permit only when `--allow-dangling` is set, and for `EACCES`/`ENAMETOOLONG` report `does not resolve (<reason>)`.
     - Any other `OSError` propagates and exits non-zero (fail closed).
  3. Only after `os.stat(link)` succeeds, call `os.path.realpath(link, strict=True)` and verify both the final path and every intermediate target component (`intermediate_contained(..., strict=True)`) via `os.path.commonpath` against canonical allowed roots; if any step leaves the allowed roots (including builder-only directories such as `/usr/lib/python3` or sibling roots), report `resolves outside ...`.
  4. Print each finding immediately (`flush=True`) so a later metadata exception never discards earlier findings.
- **Two isolated `--builder` containers in `check_links`:**
  - Container 1 (prefixes): mounts `base-env` at `/opt/env`, `base-tools` at `/opt/tools`, and `${here}` at `/catalog` read-only (no `/pkg-cache` mount). Runs `/usr/bin/python3 -I /catalog/check-links.py --scan /opt/env --scan /opt/tools` as `--user 1000:1000`.
  - Container 2 (`pkg-cache`): mounts `base-env` at `/opt/env`, `base-tools` at `/opt/tools`, `pkg-cache` at `/pkg-cache`, and `${here}` at `/catalog` read-only. Runs `/usr/bin/python3 -I /catalog/check-links.py --scan /pkg-cache --allow /opt/env --allow /opt/tools --allow /pkg-cache --allow-dangling` as `--user 1000:1000`.
  - Both containers always run and any non-empty outputs or non-zero exit codes are combined, so container 2 failures never discard container 1 findings.

### 2. Host `lstat` on `${mountpoint}/pkg-cache` and start-up tool assertion
- Add `"${mountpoint}/pkg-cache"` to the host `lstat` bind-source loop in `check.sh` before the first container (C281 rule 1).
- Add `python3` to the start-up tool assertion in `check.sh` (`for tool in find bash realpath python3`).

### 3. Plain-temp-tree unit tests + shrunk repack wiring cases in `test.sh`
- **Unit tests (no Docker, <0.2s):** run `python3 -I scripts/base-catalog/check-links.py` on a `TemporaryDirectory` with roots as arguments covering clean positive links (including dangling in cache), a 41-link chain (`ELOOP`), `link -> file/x` (`ENOTDIR`), dangling link in prefix (`ENOENT`) and dangling escape in cache, `..` chain across a root, absolute target into another root, and unreadable `0000` directory (`PermissionError`).
- **Repack wiring cases:** `pkg-cache` as a link (`stops_at` before mounts), clean-prefix `pkg-cache/`-only negative mutant (`/etc`, `/opt/env-other/file`, `../../../../etc/passwd`, `dir-0005/escape-0005`), separate `base-env/` bounce mutant (`../../../pkg-cache/...`), positive `pkg-cache/` mutant (links inside `/opt/env`, `/opt/tools`, `/pkg-cache`, plus dangling link inside `/pkg-cache`), and `check_layout` PATH-shadowing.

## Responsibility map

| Id | Rule | Code | Test | Findings |
| --- | --- | --- | --- | --- |
| B5 (extension) | `${mountpoint}/pkg-cache` is `lstat`-checked as a non-symlink directory on the host before the first container starts, and `python3` is in the start-up tool assertion. | `check.sh` tool loop and bind-source `lstat` loop | `a pkg-cache that is a link fails the check before its mounts`, `check.sh refuses a PATH that resolves python3 inside /opt/env`, `python3 not on the PATH stops the check` | C281 rule 1, C289 (1), K25 |
| B10 | `check-links.py` collects links with `os.scandir` + `is_symlink()` (never descending into symlinks, failing closed on `OSError`), checks raw absolute targets with `os.path.commonpath`, calls `os.stat(link)` first (`ELOOP`, `ENOTDIR`, `ENOENT`, `EACCES`, `ENAMETOOLONG`), verifies both `os.path.realpath` and every intermediate target component stay inside the allowed roots (no dependence on builder-only or external directories; `RecursionError` on `strict=False` maps to `ELOOP`), and streams findings immediately. `--allow-dangling` permits `ENOENT` links whose resolution and intermediate components stay inside `/opt/env`, `/opt/tools`, or `/pkg-cache`. | `check-links.py` (`collect_links`, `check_link`, `intermediate_contained`), `check.sh` `check_links` | `check-links.py unit tests pass on a plain temp tree`, `a pkg-cache symlink to /etc fails`, `an absolute pkg-cache symlink outside the three roots fails`, `a relative pkg-cache symlink with .. that resolves outside fails`, `a pkg-cache symlink inside a mode 0005 directory fails`, `pkg-cache symlinks inside /opt/env, /opt/tools, and /pkg-cache pass each check` | Theo T17, T6, T7, T8; Ken Q19, K4, K6, K14, K15, K17, K23, K24, K26, K27, K29, K30, K31; Codex 52-4..52-7, 52-9..52-11; C289 (2), (3) |
| B10-iso | Prefix symlink validation runs in a separate `--builder` container without `/pkg-cache` mounted and rejects mid-path traversal through sibling roots or builder-only directories. | `check.sh` `check_links` (container 1), `check-links.py` (`intermediate_contained`) | `a prefix symlink that bounces through pkg-cache fails`, `a prefix symlink that bounces through pkg-cache reports prefix escape`, `check-links.py unit tests pass on a plain temp tree` | Codex C1, 52-8, 52-9; Ken K5, K16, K23, K28 |
| B10-priv | Both `check_links` containers run in `--builder` (never `--runtime`: T19) via `/usr/bin/python3 -I /catalog/check-links.py` as `--user 1000:1000` with `--env "PATH=${stage_path}"`, `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, and preserve findings across both containers. | `check.sh` `check_links`, `check_layout` | `a pkg-cache symlink inside a mode 0005 directory fails`, `a program of the prefix with the name of a tool of the check does not hide a layout defect`, `check-links.py unit tests pass on a plain temp tree` | Codex 52-1; Theo T1, T19; Ken K1, K2, K3, K13, K18, K20; C289 (1) |
| B10-docs | OpenSpec proposal, design, delta spec, and tests agree with the code and pass `openspec validate --strict`. | `proposal.md`, `design.md`, `specs/squashfs-base-catalog/spec.md`, `tasks.md` | `openspec validate pkg-cache-symlink-containment --strict` | Ken K9, K10, K21 |
