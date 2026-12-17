#!/usr/bin/env python3
"""Validate symlink containment inside SquashFS base catalog roots.

    check-links.py --scan /opt/env --scan /opt/tools
    check-links.py --scan /pkg-cache --allow /opt/env --allow /opt/tools --allow /pkg-cache --allow-dangling

Streams symlinks under each `--scan` directory using `os.scandir` without
descending into symlinks. For each symlink, checks raw absolute targets against
the allowed roots with `os.path.commonpath`, calls `os.stat(link)` so the kernel
judges `ELOOP`, `ENOTDIR`, and `ENOENT`, and verifies that both the final
`os.path.realpath` and every intermediate component of the target stay inside
the allowed roots. With `--allow-dangling`, an `ENOENT` symlink is permitted
when `os.path.realpath(link, strict=False)` and every intermediate component stay
inside the allowed roots. Prints each finding immediately and exits 0 when every
symlink is valid, 1 when one or more symlinks fail, and non-zero on traversal or
metadata errors.
"""
import argparse
import errno
import os
import sys
from collections.abc import Iterator


def in_roots(path: str, canonical_roots: tuple[str, ...]) -> bool:
    for root in canonical_roots:
        try:
            if os.path.commonpath([path, root]) == root:
                return True
        except ValueError:
            continue
    return False


def match_root(
    target: str, norm_raw_roots: tuple[str, ...], canonical_roots: tuple[str, ...]
) -> tuple[str, str] | None:
    for norm_raw, canonical in zip(norm_raw_roots, canonical_roots):
        try:
            if os.path.commonpath([target, norm_raw]) == norm_raw:
                return (norm_raw, canonical)
        except ValueError:
            pass
        if norm_raw != canonical:
            try:
                if os.path.commonpath([target, canonical]) == canonical:
                    return (canonical, canonical)
            except ValueError:
                pass
    return None


def intermediate_contained(
    link: str,
    target: str,
    matched: tuple[str, str] | None,
    canonical_roots: tuple[str, ...],
    strict: bool,
) -> bool:
    if target.startswith("/"):
        if matched is None:
            return False
        matched_raw, cur = matched
        rparts = [p for p in matched_raw.split("/") if p and p != "."]
        parts = [p for p in target.split("/") if p and p != "."]
        rest = parts[len(rparts) :]
    else:
        cur = os.path.realpath(os.path.dirname(link), strict=True)
        rest = [p for p in target.split("/") if p and p != "."]

    for part in rest:
        cur = os.path.realpath(os.path.join(cur, part), strict=strict)
        if not in_roots(cur, canonical_roots):
            return False
    return True


def format_roots(roots: tuple[str, ...]) -> str:
    if len(roots) == 1:
        return roots[0]
    if len(roots) == 2:
        return f"{roots[0]} and {roots[1]}"
    return ", ".join(roots[:-1]) + f", and {roots[-1]}"


def iter_links(scan_root: str) -> Iterator[str]:
    stack = [scan_root]
    while stack:
        directory = stack.pop()
        with os.scandir(directory) as handle:
            entries = sorted(handle, key=lambda e: e.name)
        subdirs: list[str] = []
        for entry in entries:
            if entry.is_symlink():
                yield entry.path
            elif entry.is_dir(follow_symlinks=False):
                subdirs.append(entry.path)
        for subdir in reversed(subdirs):
            stack.append(subdir)


def check_link(
    scan_label: str,
    link: str,
    raw_roots: tuple[str, ...],
    norm_raw_roots: tuple[str, ...],
    canonical_roots: tuple[str, ...],
    allow_dangling: bool,
) -> str | None:
    target = os.readlink(link)
    roots_label = format_roots(raw_roots)
    escape_label = "the prefix" if len(raw_roots) == 1 else roots_label

    matched: tuple[str, str] | None = None
    if target.startswith("/"):
        matched = match_root(target, norm_raw_roots, canonical_roots)
        if matched is None:
            return f"{scan_label}: {link} -> {target} is outside {roots_label}"

    try:
        os.stat(link)
    except OSError as exc:
        if exc.errno == errno.ELOOP:
            return f"{scan_label}: {link} -> {target} does not resolve (too many levels of symbolic links)"
        if exc.errno == errno.ENOTDIR:
            return f"{scan_label}: {link} -> {target} does not resolve (not a directory)"
        if exc.errno in (errno.ENOENT, errno.EACCES, errno.ENAMETOOLONG):
            try:
                resolved = os.path.realpath(link, strict=False)
                contained = in_roots(resolved, canonical_roots) and intermediate_contained(
                    link, target, matched, canonical_roots, strict=False
                )
            except RecursionError:
                return f"{scan_label}: {link} -> {target} does not resolve (too many levels of symbolic links)"
            if not contained:
                return f"{scan_label}: {link} -> {target} resolves outside {escape_label}"
            if exc.errno == errno.ENOENT:
                if not allow_dangling:
                    return f"{scan_label}: {link} -> {target} does not resolve in {escape_label}"
                return None
            reason = (exc.strerror or os.strerror(exc.errno)).lower()
            return f"{scan_label}: {link} -> {target} does not resolve ({reason})"
        raise

    resolved = os.path.realpath(link, strict=True)
    if not in_roots(resolved, canonical_roots) or not intermediate_contained(
        link, target, matched, canonical_roots, strict=True
    ):
        return f"{scan_label}: {link} -> {target} resolves outside {escape_label}"
    return None


def main(argv: list[str]) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="backslashreplace")
    parser = argparse.ArgumentParser(
        description="Validate symlink containment inside SquashFS base catalog roots."
    )
    parser.add_argument(
        "--scan",
        action="append",
        required=True,
        help="Directory to scan for symlinks (repeatable).",
    )
    parser.add_argument(
        "--allow",
        action="append",
        default=[],
        help="Allowed containment root (repeatable). Defaults to each --scan root individually.",
    )
    parser.add_argument(
        "--allow-dangling",
        action="store_true",
        help="Permit ENOENT symlinks whose realpath(strict=False) and intermediate components stay inside the allowed roots.",
    )
    args = parser.parse_args(argv)

    shared_raw = tuple(args.allow)
    shared_norm = tuple(os.path.normpath(r) for r in shared_raw)
    shared_canonical = tuple(os.path.realpath(r, strict=True) for r in shared_raw)

    failed = False
    for scan_dir in args.scan:
        if shared_raw:
            raw_roots = shared_raw
            norm_raw_roots = shared_norm
            canonical_roots = shared_canonical
        else:
            raw_roots = (scan_dir,)
            norm_raw_roots = (os.path.normpath(scan_dir),)
            canonical_roots = (os.path.realpath(scan_dir, strict=True),)
        for link in iter_links(scan_dir):
            finding = check_link(
                scan_dir,
                link,
                raw_roots,
                norm_raw_roots,
                canonical_roots,
                args.allow_dangling,
            )
            if finding is not None:
                print(finding, flush=True)
                failed = True

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
