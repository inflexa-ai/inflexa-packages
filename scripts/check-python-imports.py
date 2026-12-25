#!/usr/bin/env python3
"""CI boundary check banning `yaml` and `ctypes` imports in Python files (C294 Rule 5).

Rust (`inflexa-pkg`, `inflexa-catalog`, `inflexa-r-recipes`) owns all package-system
format parsing, planning, verification, and archive extraction. Python is stdlib-only
and permitted only for standalone ops, CI, or test tools against external APIs or
OS/tool output.

Two files can import `yaml`, but not `ctypes`: `scripts/base-catalog/lock-packages.py` until its
migration issue lands, and `scripts/acceptance/tests/pyyaml.py`, because `yaml` is the library that it
tests.
"""

from __future__ import annotations

import argparse
import ast
import subprocess
import sys
from pathlib import Path

BANNED_MODULES = frozenset({"yaml", "ctypes"})
YAML_ONLY_EXCEPTIONS = frozenset(
    {"scripts/base-catalog/lock-packages.py", "scripts/acceptance/tests/pyyaml.py"}
)


def _is_banned_name(name: str, allowed_yaml: bool) -> str | None:
    top = name.split(".", 1)[0]
    if top == "ctypes":
        return "ctypes"
    if top == "yaml" and not allowed_yaml:
        return "yaml"
    return None


def _string_literal(node: ast.AST) -> str | None:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    return None


def check_file(path: Path, rel_posix: str) -> list[str]:
    """Return a list of violation messages for one Python source file."""
    allowed_yaml = rel_posix in YAML_ONLY_EXCEPTIONS
    try:
        source = path.read_text(encoding="utf-8")
        tree = ast.parse(source, filename=rel_posix)
    except (OSError, SyntaxError, UnicodeDecodeError) as exc:
        return [f"{rel_posix}: failed to parse Python source: {exc}"]

    violations: list[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                banned = _is_banned_name(alias.name, allowed_yaml)
                if banned is not None:
                    violations.append(
                        f"{rel_posix}:{node.lineno}: disallowed import `{alias.name}` "
                        f"(banned module `{banned}`, C294 Rule 5)"
                    )
        elif isinstance(node, ast.ImportFrom):
            if node.level == 0 and node.module:
                banned = _is_banned_name(node.module, allowed_yaml)
                if banned is not None:
                    violations.append(
                        f"{rel_posix}:{node.lineno}: disallowed `from {node.module} import ...` "
                        f"(banned module `{banned}`, C294 Rule 5)"
                    )
        elif isinstance(node, ast.Call):
            fn_name = ""
            if isinstance(node.func, ast.Name):
                fn_name = node.func.id
            elif isinstance(node.func, ast.Attribute):
                fn_name = node.func.attr
            if fn_name in ("__import__", "import_module"):
                name_node: ast.AST | None = node.args[0] if node.args else None
                if name_node is None:
                    for kw in node.keywords:
                        if kw.arg == "name":
                            name_node = kw.value
                            break
                arg0 = _string_literal(name_node) if name_node is not None else None
                if arg0 is not None:
                    banned = _is_banned_name(arg0, allowed_yaml)
                    if banned is not None:
                        violations.append(
                            f"{rel_posix}:{node.lineno}: disallowed dynamic import `{arg0}` "
                            f"(banned module `{banned}`, C294 Rule 5)"
                        )
    return violations


def list_tracked_python_files(repo_root: Path) -> list[tuple[Path, str]]:
    proc = subprocess.run(
        ["git", "ls-files", "-z", "*.py"],
        cwd=repo_root,
        capture_output=True,
        check=True,
    )
    items: list[tuple[Path, str]] = []
    for raw in proc.stdout.split(b"\x00"):
        if not raw:
            continue
        rel = raw.decode("utf-8")
        full = repo_root / rel
        if full.is_file():
            items.append((full, rel))
    items.sort(key=lambda pair: pair[1])
    return items


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Reject yaml and ctypes imports in Python files (C294 Rule 5)."
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="Repository root for git ls-files discovery when no explicit files are passed.",
    )
    parser.add_argument(
        "files",
        nargs="*",
        type=Path,
        help="Optional explicit .py files to check (defaults to all git-tracked .py files).",
    )
    args = parser.parse_args(argv)

    repo_root = args.repo_root.resolve()
    targets: list[tuple[Path, str]] = []
    if args.files:
        for p in args.files:
            resolved = p.resolve()
            try:
                rel = resolved.relative_to(repo_root).as_posix()
            except ValueError:
                rel = p.as_posix()
            targets.append((resolved, rel))
    else:
        targets = list_tracked_python_files(repo_root)

    violations: list[str] = []
    for full, rel in targets:
        violations.extend(check_file(full, rel))

    if violations:
        for v in violations:
            print(f"error: {v}", file=sys.stderr)
        return 1

    print(f"check-python-imports: OK ({len(targets)} file(s) checked)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
