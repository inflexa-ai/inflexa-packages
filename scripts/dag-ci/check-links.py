#!/usr/bin/env python3
"""Single-place kernel link-policy gate on materialized prefixes (C293 Rule 4, KF33).

Runs inside the offline read-only `base-catalog` stage (`FROM runtime` + `python3`)
with `/opt/env`, `/opt/tools`, and `/pkg-cache` mounted `:ro` at their exact contract
container paths, testing every symlink directly against the Linux kernel:

  1. Rejects special files (FIFO, socket, block/char device) and setuid/setgid modes
     in every audited prefix and in `--pkg-cache`.
  2. Resolves every symlink directly via the kernel (`os.path.realpath(path, strict=True)`
     and `os.stat(path)`), catching multi-hop relative symlink chains (`KF33`), symlink
     loops (`ELOOP`), dangling symlinks (`ENOENT`/`ENOTDIR`), and unreadable targets.
  3. Requires every symlink inside a prefix `P` to resolve strictly inside `P` or
     `--pkg-cache` (blocking escapes outside roots and cross-prefix leaks, with zero
     dangling symlinks permitted), and every symlink inside `--pkg-cache` to stay
     strictly inside `--pkg-cache` (relative cross-package conda symlinks such as
     `_openmp_mutex/lib/libgomp.so.1 -> libgomp.so.1.0.0` or
     `python/compiler_compat/ld -> ../bin/*-ld` resolve only after `materialize`
     places them in `P`, so in-root relative `ENOENT` links in `--pkg-cache` are
     deferred to the strict `P` check while escapes, loops, and absolute dangling
     links in `--pkg-cache` still fail closed).
  4. Requires every symlink target to be a regular file or directory with zero
     setuid/setgid bits.
"""

from __future__ import annotations

import argparse
import errno
import json
import os
import stat
import sys
from pathlib import Path
from typing import Any


def _is_within(candidate: Path, roots: list[Path]) -> bool:
    for root in roots:
        try:
            candidate.relative_to(root)
            return True
        except ValueError:
            continue
    return False


def _check_tree(
    root: Path,
    allowed_roots: list[Path],
    label: str,
    failures: list[dict[str, str]],
    *,
    allow_in_root_relative_dangling: bool = False,
) -> tuple[int, int]:
    """Walk `root` without following symlinks and verify every entry against the kernel."""
    entries_checked = 0
    symlinks_checked = 0

    def _on_walk_error(exc: OSError) -> None:
        failures.append(
            {
                "root": label,
                "path": exc.filename or label,
                "kind": "walk-error",
                "detail": exc.strerror or str(exc),
            }
        )

    for dirpath, dirnames, filenames in os.walk(root, followlinks=False, onerror=_on_walk_error):
        dirnames.sort()
        filenames.sort()
        base = Path(dirpath)
        for name in dirnames + filenames:
            p = base / name
            rel = p.relative_to(root).as_posix()
            entries_checked += 1
            try:
                st = os.lstat(p)
            except OSError as exc:
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": "lstat-error",
                        "detail": exc.strerror or str(exc),
                    }
                )
                continue

            mode = st.st_mode
            if mode & 0o6000:
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": "setuid-setgid",
                        "detail": f"disallowed mode {oct(stat.S_IMODE(mode))}",
                    }
                )

            if stat.S_ISREG(mode) or stat.S_ISDIR(mode):
                continue

            if not stat.S_ISLNK(mode):
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": "special-file",
                        "detail": f"disallowed file type mode={oct(mode)}",
                    }
                )
                continue

            symlinks_checked += 1
            try:
                resolved = Path(os.path.realpath(p, strict=True))
                target_st = os.stat(p)
            except OSError as exc:
                # Classify dangling escapes explicitly via `realpath(strict=False)` before
                # reporting a plain dangling link or loop.
                if exc.errno == errno.ELOOP:
                    kind = "symlink-loop"
                    detail = f"kernel ELOOP resolving symlink: {exc.strerror or exc}"
                else:
                    try:
                        loose = Path(os.path.realpath(p, strict=False))
                    except OSError:
                        loose = None
                    if loose is not None and not _is_within(loose, allowed_roots):
                        kind = "symlink-escape"
                        detail = (
                            f"dangling symlink resolves outside allowed roots to {loose.as_posix()}"
                        )
                    else:
                        if allow_in_root_relative_dangling and exc.errno == errno.ENOENT:
                            try:
                                raw_target = os.readlink(p)
                            except OSError:
                                raw_target = ""
                            if (
                                raw_target
                                and not os.path.isabs(raw_target)
                                and loose is not None
                                and _is_within(loose, allowed_roots)
                            ):
                                continue
                        kind = "dangling-symlink"
                        detail = f"symlink target missing or inaccessible: {exc.strerror or exc}"
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": kind,
                        "detail": detail,
                    }
                )
                continue

            if not _is_within(resolved, allowed_roots):
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": "symlink-escape",
                        "detail": (
                            f"kernel resolved symlink outside allowed roots to {resolved.as_posix()}"
                        ),
                    }
                )
                continue

            tmode = target_st.st_mode
            if tmode & 0o6000:
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": "setuid-setgid-target",
                        "detail": f"symlink target has disallowed mode {oct(stat.S_IMODE(tmode))}",
                    }
                )
            elif not (stat.S_ISREG(tmode) or stat.S_ISDIR(tmode)):
                failures.append(
                    {
                        "root": label,
                        "path": rel,
                        "kind": "special-target",
                        "detail": f"symlink target is not regular file or dir (mode={oct(tmode)})",
                    }
                )

    return entries_checked, symlinks_checked


def check_links(
    prefixes: list[Path],
    pkg_cache: Path | None = None,
) -> dict[str, Any]:
    """Audit all `--prefix` roots (and optional `--pkg-cache`) directly against the OS kernel."""
    failures: list[dict[str, str]] = []
    cache_real: Path | None = None
    if pkg_cache is not None:
        cache_real = Path(os.path.realpath(pkg_cache, strict=True))
        if not cache_real.is_dir():
            raise RuntimeError(f"--pkg-cache is not a directory: {pkg_cache}")

    total_entries = 0
    total_symlinks = 0
    checked_prefixes: list[str] = []

    for pref in prefixes:
        pref_real = Path(os.path.realpath(pref, strict=True))
        if not pref_real.is_dir():
            raise RuntimeError(f"--prefix is not a directory: {pref}")
        allowed = [pref_real] + ([cache_real] if cache_real is not None else [])
        e_cnt, s_cnt = _check_tree(pref_real, allowed, str(pref), failures)
        total_entries += e_cnt
        total_symlinks += s_cnt
        checked_prefixes.append(str(pref))

    if cache_real is not None:
        # Cross-package relative symlinks inside extracted conda package dirs (e.g.
        # `_openmp_mutex/lib/libgomp.so.1 -> libgomp.so.1.0.0`) only resolve once
        # `materialize` places them in the prefix, where `strict=True` checks every link.
        e_cnt, s_cnt = _check_tree(
            cache_real,
            [cache_real],
            str(pkg_cache),
            failures,
            allow_in_root_relative_dangling=True,
        )
        total_entries += e_cnt
        total_symlinks += s_cnt

    return {
        "ok": len(failures) == 0,
        "prefixes": checked_prefixes,
        "pkg_cache": str(pkg_cache) if pkg_cache is not None else None,
        "entries_checked": total_entries,
        "symlinks_checked": total_symlinks,
        "failures": failures,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify materialized prefix and pkg-cache symlink containment against the kernel."
    )
    parser.add_argument("--prefix", action="append", required=True, type=Path)
    parser.add_argument("--pkg-cache", type=Path, default=None)
    parser.add_argument("--json", action="store_true", dest="as_json")
    args = parser.parse_args(argv)

    try:
        report = check_links(args.prefix, args.pkg_cache)
    except (OSError, RuntimeError) as exc:
        print(f"error: check-links failed: {exc}", file=sys.stderr)
        return 1

    if args.as_json:
        print(json.dumps(report, sort_keys=True))
    else:
        print(
            f"check-links: checked {report['entries_checked']} entries "
            f"({report['symlinks_checked']} symlinks), "
            f"{len(report['failures'])} failure(s)"
        )

    for fail in report["failures"]:
        print(
            f"  [FAIL:{fail['kind']}] {fail['root']}/{fail['path']}: {fail['detail']}",
            file=sys.stderr,
        )

    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
