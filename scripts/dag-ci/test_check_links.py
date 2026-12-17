#!/usr/bin/env python3
"""Unit and real-kernel regression tests for `scripts/dag-ci/check-links.py` (C293 Rule 4, KF33)."""

from __future__ import annotations

import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("check_links", SCRIPT_DIR / "check-links.py")
assert SPEC is not None and SPEC.loader is not None
cl = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(cl)


class CheckLinksTests(unittest.TestCase):
    def test_healthy_prefix_and_pkg_cache_symlinks_pass(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pref = root / "opt-env"
            cache = root / "pkg-cache"
            (pref / "lib").mkdir(parents=True)
            (cache / "pkg-a" / "lib").mkdir(parents=True)
            target = cache / "pkg-a" / "lib" / "libdemo.so.1"
            target.write_bytes(b"elf")
            os.symlink(target, pref / "lib" / "libdemo.so.1")
            os.symlink("libdemo.so.1", pref / "lib" / "libdemo.so")

            rep = cl.check_links([pref], cache)
            self.assertTrue(rep["ok"], rep)
            self.assertEqual(rep["symlinks_checked"], 2)
            self.assertEqual(rep["failures"], [])

    def test_multi_hop_relative_symlink_chain_escape_rejected_by_kernel_kf33(self) -> None:
        """KF33 reproducer: `a/b/sub -> ../..` and `a/b/escape -> sub/../../secret.txt`."""
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            secret = root / "secret.txt"
            secret.write_text("TOP_SECRET\n", encoding="utf-8")

            pref = root / "opt-env"
            cache = root / "pkg-cache"
            pkg_ab = cache / "evil-1.0-0" / "a" / "b"
            pkg_ab.mkdir(parents=True)
            # Multi-hop chain that defeats lexical os.path.normpath (`sub/..` collapses lexically)
            # while the real kernel dereferences `sub` -> `../..` first and escapes `cache`!
            os.symlink("../..", pkg_ab / "sub")
            os.symlink("sub/../../secret.txt", pkg_ab / "escape")

            (pref / "a" / "b").mkdir(parents=True)
            os.symlink(pkg_ab / "escape", pref / "a" / "b" / "escape")

            rep = cl.check_links([pref], cache)
            self.assertFalse(rep["ok"])
            kinds = {f["kind"] for f in rep["failures"]}
            self.assertIn("symlink-escape", kinds, rep)

    def test_symlink_loop_dangling_and_cross_prefix_escape_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            env1 = root / "opt-env"
            env2 = root / "opt-tools"
            cache = root / "pkg-cache"
            env1.mkdir()
            env2.mkdir()
            cache.mkdir()

            # Kernel ELOOP loop
            os.symlink("b", env1 / "a")
            os.symlink("a", env1 / "b")
            # Dangling link inside prefix
            os.symlink("does-not-exist", env1 / "dangling")
            # Cross-prefix leak (`/opt/env` -> `/opt/tools`)
            (env2 / "tool.txt").write_text("tool\n", encoding="utf-8")
            os.symlink(env2 / "tool.txt", env1 / "cross")

            rep = cl.check_links([env1, env2], cache)
            self.assertFalse(rep["ok"])
            kinds = {f["kind"] for f in rep["failures"]}
            self.assertIn("symlink-loop", kinds, rep)
            self.assertIn("dangling-symlink", kinds, rep)
            self.assertIn("symlink-escape", kinds, rep)

    def test_setuid_setgid_file_symlink_target_and_fifo_rejected(self) -> None:
        """KF50: actually test setuid file, setgid file, symlink to setuid target, and FIFO."""
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pref = root / "opt-env"
            cache = root / "pkg-cache"
            (pref / "bin").mkdir(parents=True)
            (cache / "pkg-a" / "bin").mkdir(parents=True)

            suid_file = pref / "bin" / "suid"
            suid_file.write_bytes(b"#!/bin/sh\n")
            os.chmod(suid_file, 0o4755)
            self.assertNotEqual(os.lstat(suid_file).st_mode & 0o4000, 0)

            sgid_file = pref / "bin" / "sgid"
            sgid_file.write_bytes(b"#!/bin/sh\n")
            os.chmod(sgid_file, 0o2755)
            self.assertNotEqual(os.lstat(sgid_file).st_mode & 0o2000, 0)

            cached_suid = cache / "pkg-a" / "bin" / "cached_suid"
            cached_suid.write_bytes(b"#!/bin/sh\n")
            os.chmod(cached_suid, 0o4755)
            self.assertNotEqual(os.lstat(cached_suid).st_mode & 0o4000, 0)
            os.symlink(cached_suid, pref / "bin" / "link_to_suid")

            fifo = pref / "pipe"
            os.mkfifo(fifo)

            rep = cl.check_links([pref], cache)
            self.assertFalse(rep["ok"], rep)
            by_path = {(f["root"], f["path"]): f["kind"] for f in rep["failures"]}
            self.assertEqual(by_path.get((str(pref), "bin/suid")), "setuid-setgid", rep)
            self.assertEqual(by_path.get((str(pref), "bin/sgid")), "setuid-setgid", rep)
            self.assertEqual(
                by_path.get((str(pref), "bin/link_to_suid")), "setuid-setgid-target", rep
            )
            self.assertEqual(
                by_path.get((str(cache), "pkg-a/bin/cached_suid")), "setuid-setgid", rep
            )
            self.assertEqual(by_path.get((str(pref), "pipe")), "special-file", rep)

    def test_cross_package_relative_pkg_cache_symlink_allowed_while_escapes_and_abs_dangling_fail(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            pref = root / "opt-env"
            cache = root / "pkg-cache"
            (pref / "lib").mkdir(parents=True)
            (cache / "libgomp" / "lib").mkdir(parents=True)
            (cache / "_openmp_mutex" / "lib").mkdir(parents=True)

            # Target lives in sibling conda package `libgomp`, symlink in `_openmp_mutex`.
            real_so = cache / "libgomp" / "lib" / "libgomp.so.1.0.0"
            real_so.write_bytes(b"elf")
            os.symlink("libgomp.so.1.0.0", cache / "_openmp_mutex" / "lib" / "libgomp.so.1")
            os.symlink(real_so, pref / "lib" / "libgomp.so.1.0.0")
            os.symlink("libgomp.so.1.0.0", pref / "lib" / "libgomp.so.1")

            rep_ok = cl.check_links([pref], cache)
            self.assertTrue(rep_ok["ok"], rep_ok)

            # Dangling absolute symlink in pkg-cache MUST still fail closed.
            os.symlink(str(cache / "missing-abs"), cache / "_openmp_mutex" / "abs-dangling")
            # Dangling relative escape in pkg-cache MUST still fail closed as symlink-escape.
            os.symlink("../../../../missing-outside", cache / "_openmp_mutex" / "rel-escape")

            rep_bad = cl.check_links([pref], cache)
            self.assertFalse(rep_bad["ok"])
            by_path = {f["path"]: f["kind"] for f in rep_bad["failures"]}
            self.assertEqual(by_path.get("_openmp_mutex/abs-dangling"), "dangling-symlink", rep_bad)
            self.assertEqual(by_path.get("_openmp_mutex/rel-escape"), "symlink-escape", rep_bad)


if __name__ == "__main__":
    unittest.main()
