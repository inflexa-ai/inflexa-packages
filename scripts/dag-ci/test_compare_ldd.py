#!/usr/bin/env python3
"""Unit tests for scripts/dag-ci/compare-ldd.py covering all D5 and Q6 cases."""

from __future__ import annotations

import importlib.util
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "compare-ldd.py"
SPEC = importlib.util.spec_from_file_location("compare_ldd", SCRIPT_PATH)
assert SPEC and SPEC.loader
compare_ldd = importlib.util.module_from_spec(SPEC)
sys.modules["compare_ldd"] = compare_ldd
SPEC.loader.exec_module(compare_ldd)


class CompareLddTests(unittest.TestCase):
    def test_a_clean_and_a_broken_library_agree_and_a_file_that_links_it_does_not(self) -> None:
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/tools",
                    "file": "lib/libtk8.6.so",
                    "detail": (
                        "unresolved DT_NEEDED `libX11.so.6` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/tools",
                "rel": "lib/libclean.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/clean-1.0-0/lib/libclean.so.1",
                "returncode": 0,
                "output": (
                    "\tlibc.so.6 => /lib/aarch64-linux-gnu/libc.so.6 (0x0001)\n"
                ),
            },
            {
                "prefix": "/opt/tools",
                "rel": "lib/libtk8.6.so",
                "kind": "lib",
                "real_path": "/pkg-cache/tk-8.6-0/lib/libtk8.6.so",
                "returncode": 0,
                "output": (
                    "\tlibX11.so.6 => not found\n"
                    "\tlibc.so.6 => /lib/aarch64-linux-gnu/libc.so.6 (0x0001)\n"
                ),
            },
            {
                "prefix": "/opt/tools",
                "rel": "lib/python3.12/lib-dynload/_tkinter.so",
                "kind": "lib",
                "real_path": "/pkg-cache/python-3.12-0/lib/python3.12/lib-dynload/_tkinter.so",
                "returncode": 0,
                "output": (
                    "\tlibtk8.6.so => /opt/tools/lib/libtk8.6.so (0x0002)\n"
                    "\tlibX11.so.6 => not found\n"
                    "\tlibc.so.6 => /lib/aarch64-linux-gnu/libc.so.6 (0x0001)\n"
                ),
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertEqual(report["libraries_compared"], 3)
        self.assertEqual(report["differences"], [])
        self.assertEqual(
            [(d["kind"], d["file"], d["soname"]) for d in report["divergences"]],
            [("elf-audit-miss", "lib/python3.12/lib-dynload/_tkinter.so", "libX11.so.6")],
        )

    def test_executable_inherited_rpath_is_not_an_elf_audit_miss_q6(self) -> None:
        # `lib/libmid.so.1` has no DT_RPATH and needs `libpriv.so.1` in `lib/private/`.
        # `bin/app` has DT_RPATH=$ORIGIN/../lib:$ORIGIN/../lib/private and links `libmid.so.1`.
        # `elf-audit` (Pass 1, elf_audit.rs:475-495) resolves `libpriv.so.1` cleanly.
        # Standalone `ldd lib/libmid.so.1` reports `libpriv.so.1 => not found`, while
        # `ldd bin/app` loads `libmid.so.1` and resolves `libpriv.so.1` inside `/opt/env`.
        ea = {"schema": 1, "outcome": "passed", "prefixes": []}
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "bin/app",
                "kind": "exe",
                "real_path": "/opt/env/bin/app",
                "returncode": 0,
                "output": (
                    "\tlibmid.so.1 => /opt/env/lib/libmid.so.1 (0x0001)\n"
                    "\tlibpriv.so.1 => /opt/env/lib/private/libpriv.so.1 (0x0002)\n"
                    "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0003)\n"
                ),
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libmid.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/mid-1.0-0/lib/libmid.so.1",
                "returncode": 0,
                "output": (
                    "\tlibpriv.so.1 => not found\n"
                    "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0003)\n"
                ),
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["divergences"], [])
        self.assertEqual(len(report["differences"]), 1)
        self.assertEqual(report["differences"][0]["kind"], "inherited-rpath")
        self.assertEqual(report["differences"][0]["soname"], "libpriv.so.1")
        self.assertIn("bin/app", report["differences"][0]["detail"])

        # An unreferenced library with the same missing SONAME is STILL caught as an elf-audit miss!
        ldd_records.append(
            {
                "prefix": "/opt/env",
                "rel": "lib/liborphan.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/orphan-1.0-0/lib/liborphan.so.1",
                "returncode": 0,
                "output": "\tlibpriv.so.1 => not found\n",
            }
        )
        report2 = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertFalse(report2["ok"], report2)
        self.assertEqual(len(report2["divergences"]), 1)
        self.assertEqual(report2["divergences"][0]["kind"], "elf-audit-miss")
        self.assertEqual(report2["divergences"][0]["file"], "lib/liborphan.so.1")

    def test_system_dir_floor_and_rpath_hygiene_are_non_failing_differences(self) -> None:
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libusesz.so",
                    "detail": (
                        "unresolved DT_NEEDED `libz.so.1` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                },
                {
                    "prefix": "/opt/env",
                    "file": "lib/libbadrpath.so",
                    "detail": "unsafe DT_RPATH entry `/usr/lib` resolves outside prefix to `/usr/lib`",
                },
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libusesz.so",
                "kind": "lib",
                "returncode": 0,
                "output": "\tlibz.so.1 => /usr/lib/x86_64-linux-gnu/libz.so.1 (0x0001)\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libbadrpath.so",
                "kind": "lib",
                "returncode": 0,
                "output": "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0001)\n",
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["divergences"], [])
        kinds = sorted(d["kind"] for d in report["differences"])
        self.assertEqual(kinds, ["rpath-hygiene", "system-dir-floor"])

    def test_elf_audit_miss_and_in_prefix_false_positive_fail(self) -> None:
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libfp.so",
                    "detail": (
                        "unresolved DT_NEEDED `libpresent.so.1` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libmissed.so",
                "kind": "lib",
                "returncode": 0,
                "output": "\tlibgone.so.9 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libfp.so",
                "kind": "lib",
                "returncode": 0,
                "output": "\tlibpresent.so.1 => /opt/env/lib/libpresent.so.1 (0x0001)\n",
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertFalse(report["ok"], report)
        by_kind = {d["kind"]: d for d in report["divergences"]}
        self.assertIn("elf-audit-miss", by_kind)
        self.assertEqual(by_kind["elf-audit-miss"]["soname"], "libgone.so.9")
        self.assertIn("elf-audit-false-positive", by_kind)
        self.assertEqual(by_kind["elf-audit-false-positive"]["soname"], "libpresent.so.1")

    def test_targets_from_elf_audit_maps_passed_and_failed_and_skips_static_kf48(self) -> None:
        doc = {
            "schema": 1,
            "outcome": "failed",
            "prefixes": [
                {
                    "prefix": "/opt/env",
                    "elf_files_audited": 3,
                    "elf_files": [
                        {
                            "file": "lib/libfoo.so.1",
                            "kind": "library",
                            "dynamic": True,
                            "real_path": "/pkg-cache/foo-1.0-0/lib/libfoo.so.1",
                        },
                        {
                            "file": "bin/static-tool",
                            "kind": "executable",
                            "dynamic": False,
                            "real_path": "/opt/env/bin/static-tool",
                        },
                        {
                            "file": "bin/app",
                            "kind": "executable",
                            "dynamic": True,
                            "real_path": "/opt/env/bin/app",
                        },
                    ],
                }
            ],
            "failures": [],
        }
        targets = compare_ldd.targets_from_elf_audit(doc)
        self.assertEqual(
            targets,
            [
                {
                    "prefix": "/opt/env",
                    "rel": "bin/app",
                    "kind": "exe",
                    "real_path": "/opt/env/bin/app",
                },
                {
                    "prefix": "/opt/env",
                    "rel": "lib/libfoo.so.1",
                    "kind": "lib",
                    "real_path": "/pkg-cache/foo-1.0-0/lib/libfoo.so.1",
                },
            ],
        )

        # Negative cases must fail closed with DiscoverError.
        for bad in (
            {"schema": 2, "outcome": "passed", "prefixes": []},
            {"schema": 1, "outcome": "error", "error": {"message": "boom"}},
            {"schema": 1, "outcome": "passed", "prefixes": [{"prefix": "/opt/env"}]},
            {
                "schema": 1,
                "outcome": "passed",
                "prefixes": [
                    {
                        "prefix": "/opt/env",
                        "elf_files": [
                            {
                                "file": "bin/bad\tname",
                                "kind": "executable",
                                "dynamic": True,
                                "real_path": "/opt/env/bin/bad",
                            }
                        ],
                    }
                ],
            },
            {
                "schema": 1,
                "outcome": "passed",
                "prefixes": [
                    {
                        "prefix": "/opt/env",
                        "elf_files": [
                            {
                                "file": "bin/app",
                                "kind": "weird",
                                "dynamic": True,
                                "real_path": "/opt/env/bin/app",
                            }
                        ],
                    }
                ],
            },
        ):
            with self.assertRaises(compare_ldd.DiscoverError):
                compare_ldd.targets_from_elf_audit(bad)

    def test_symlink_aliases_resolve_inherited_rpath_and_elf_audit_findings_kf2(self) -> None:
        # KF2(a): `lib/libmid.so -> libmid.so.1 -> /pkg-cache/.../libmid.so.1`.
        # `bin/app` loads `/opt/env/lib/libmid.so.1` and resolves `libpriv.so.1` cleanly.
        # Both `lib/libmid.so.1` AND its sibling symlink alias `lib/libmid.so` MUST be
        # classified as `inherited-rpath`, NOT `elf-audit-miss`.
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libbroken.so.1",
                    "detail": (
                        "unresolved DT_NEEDED `libgone.so.1` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "bin/app",
                "kind": "exe",
                "real_path": "/opt/env/bin/app",
                "returncode": 0,
                "output": (
                    "\tlibmid.so.1 => /opt/env/lib/libmid.so.1 (0x0001)\n"
                    "\tlibpriv.so.1 => /opt/env/lib/private/libpriv.so.1 (0x0002)\n"
                ),
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libmid.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/mid-1.0-0/lib/libmid.so.1",
                "returncode": 0,
                "output": "\tlibpriv.so.1 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libmid.so",
                "kind": "lib",
                "real_path": "/pkg-cache/mid-1.0-0/lib/libmid.so.1",
                "returncode": 0,
                "output": "\tlibpriv.so.1 => not found\n",
            },
            # KF2(b): `elf-audit` skips intra-prefix symlink `lib/libbroken.so` and reports
            # `libgone.so.1` only against `lib/libbroken.so.1`; `compare-ldd` MUST recognize
            # that both aliases share the same canonical target and agree (zero divergences).
            {
                "prefix": "/opt/env",
                "rel": "lib/libbroken.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/broken-1.0-0/lib/libbroken.so.1",
                "returncode": 0,
                "output": "\tlibgone.so.1 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libbroken.so",
                "kind": "lib",
                "real_path": "/pkg-cache/broken-1.0-0/lib/libbroken.so.1",
                "returncode": 0,
                "output": "\tlibgone.so.1 => not found\n",
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["divergences"], [])
        inherited_files = sorted(
            d["file"] for d in report["differences"] if d["kind"] == "inherited-rpath"
        )
        self.assertEqual(inherited_files, ["lib/libmid.so", "lib/libmid.so.1"])

    def test_executables_compared_and_not_a_dynamic_executable_fails_kf7_tf2(self) -> None:
        # TF2: executables are compared just like libraries (no inherited-rpath excuse for exe).
        # KF7: `"not a dynamic executable"` on a PT_DYNAMIC ELF with returncode=1 is an ldd error.
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "bin/exe_fp",
                    "detail": (
                        "unresolved DT_NEEDED `libghost.so.1` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "bin/exe_miss",
                "kind": "exe",
                "real_path": "/opt/env/bin/exe_miss",
                "returncode": 0,
                "output": "\tlibmissing_exe.so.1 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "bin/exe_fp",
                "kind": "exe",
                "real_path": "/opt/env/bin/exe_fp",
                "returncode": 0,
                "output": "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0001)\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libforeign.so",
                "kind": "lib",
                "real_path": "/pkg-cache/foreign-1.0-0/lib/libforeign.so",
                "returncode": 1,
                "output": "\tnot a dynamic executable\n",
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertFalse(report["ok"], report)
        self.assertEqual(report["executables_compared"], 2)
        self.assertEqual(report["libraries_compared"], 1)
        by_file = {d["file"]: d for d in report["divergences"]}
        self.assertEqual(by_file["bin/exe_miss"]["kind"], "elf-audit-miss")
        self.assertEqual(by_file["bin/exe_fp"]["kind"], "elf-audit-false-positive")
        self.assertEqual(by_file["lib/libforeign.so"]["kind"], "elf-audit-miss")
        self.assertIn("not a dynamic executable", by_file["lib/libforeign.so"]["detail"])

    def test_cross_directory_symlink_aliases_preserve_origin_scoping_kf21(self) -> None:
        # KF21(a): `lib/libfoo.so.1` passes both `elf-audit` and `ldd`, while cross-dir alias
        # `lib/sub/libfoo.so` (different `$ORIGIN`) fails both on `libbar.so.1`. Must agree cleanly
        # with ZERO false positive on `lib/libfoo.so.1`.
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/sub/libfoo.so",
                    "detail": (
                        "unresolved DT_NEEDED `libbar.so.1` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libfoo.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/foo-1.0-0/lib/libfoo.so.1",
                "returncode": 0,
                "output": "\tlibbar.so.1 => /opt/env/lib/libbar.so.1 (0x0001)\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/sub/libfoo.so",
                "kind": "lib",
                "real_path": "/pkg-cache/foo-1.0-0/lib/libfoo.so.1",
                "returncode": 0,
                "output": "\tlibbar.so.1 => not found\n",
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["divergences"], [])

        # KF21(b): Symmetrically, if `lib/sub/libfoo.so` has a missing SONAME under `ldd` and
        # `elf-audit` ONLY reported a failure on `lib/libfoo.so.1` (or `bin/app` only loaded
        # `lib/libfoo.so.1`), `lib/sub/libfoo.so` MUST NOT inherit findings or loader identity.
        ea2 = {"schema": 1, "outcome": "passed", "failures": []}
        ldd2 = [
            {
                "prefix": "/opt/env",
                "rel": "bin/app",
                "kind": "exe",
                "real_path": "/opt/env/bin/app",
                "returncode": 0,
                "output": (
                    "\tlibfoo.so.1 => /opt/env/lib/libfoo.so.1 (0x0001)\n"
                    "\tlibbar.so.1 => /opt/env/lib/libbar.so.1 (0x0002)\n"
                ),
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libfoo.so.1",
                "kind": "lib",
                "real_path": "/pkg-cache/foo-1.0-0/lib/libfoo.so.1",
                "returncode": 0,
                "output": "\tlibbar.so.1 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/sub/libfoo.so",
                "kind": "lib",
                "real_path": "/pkg-cache/foo-1.0-0/lib/libfoo.so.1",
                "returncode": 0,
                "output": "\tlibbar.so.1 => not found\n",
            },
        ]
        report2 = compare_ldd.compare_audit_and_ldd(ea2, ldd2, pkg_cache="/pkg-cache")
        self.assertFalse(report2["ok"], report2)
        self.assertEqual([d["file"] for d in report2["divergences"]], ["lib/sub/libfoo.so"])
        self.assertEqual(report2["divergences"][0]["kind"], "elf-audit-miss")

    def test_rpath_hygiene_does_not_mask_ldd_error_tf10(self) -> None:
        # TF10: A non-fatal `rpath-hygiene` finding on a PT_DYNAMIC ELF must NOT hide an `ldd`
        # error (`not a dynamic executable`).
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libforeign_rpath.so",
                    "detail": "unsafe DT_RPATH entry `/usr/lib` resolves outside prefix to `/usr/lib`",
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libforeign_rpath.so",
                "kind": "lib",
                "real_path": "/pkg-cache/foreign-1.0-0/lib/libforeign_rpath.so",
                "returncode": 1,
                "output": "\tnot a dynamic executable\n",
            }
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertFalse(report["ok"], report)
        self.assertEqual(len(report["divergences"]), 1)
        self.assertEqual(report["divergences"][0]["kind"], "elf-audit-miss")
        self.assertEqual(len(report["differences"]), 1)
        self.assertEqual(report["differences"][0]["kind"], "rpath-hygiene")

    def test_symbol_version_not_found_with_exit_zero_fails_cf50(self) -> None:
        """CF50: glibc symbol-version failures must set `error` and fail comparison even when ldd exits 0."""
        ver_output_backtick = (
            "/opt/env/bin/app: /lib/x86_64-linux-gnu/libc.so.6: "
            "version `GLIBC_2.99' not found (required by /opt/env/bin/app)\n"
            "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0001)\n"
        )
        parsed = compare_ldd.parse_ldd_output(ver_output_backtick, 0)
        self.assertIsNotNone(parsed["error"], parsed)
        self.assertIn("GLIBC_2.99", parsed["error"])

        ver_output_quotes = (
            "/opt/env/lib/libfoo.so: /lib/x86_64-linux-gnu/libstdc++.so.6: "
            "version 'GLIBCXX_3.4.99' not found (required by /opt/env/lib/libfoo.so)\n"
            "\tlibstdc++.so.6 => /lib/x86_64-linux-gnu/libstdc++.so.6 (0x0002)\n"
        )
        parsed_q = compare_ldd.parse_ldd_output(ver_output_quotes, 0)
        self.assertIsNotNone(parsed_q["error"], parsed_q)
        self.assertIn("GLIBCXX_3.4.99", parsed_q["error"])

        # Benign "no version information available" warning on exit 0 stays error=None.
        benign = (
            "/opt/env/lib/libok.so: /opt/env/lib/libdep.so: no version information available "
            "(required by /opt/env/lib/libok.so)\n"
            "\tlibdep.so => /opt/env/lib/libdep.so (0x0003)\n"
        )
        self.assertIsNone(compare_ldd.parse_ldd_output(benign, 0)["error"])

        # Even if elf-audit passed OR reported an unrelated DT_NEEDED failure on the file,
        # a missing symbol version is always an elf-audit-miss divergence.
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libfoo.so",
                    "detail": "unresolved DT_NEEDED `libother.so.1`",
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "bin/app",
                "kind": "exe",
                "real_path": "/opt/env/bin/app",
                "returncode": 0,
                "output": ver_output_backtick,
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libfoo.so",
                "kind": "lib",
                "real_path": "/pkg-cache/foo/lib/libfoo.so",
                "returncode": 0,
                "output": ver_output_quotes,
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertFalse(report["ok"], report)
        app_divs = [d for d in report["divergences"] if d["file"] == "bin/app"]
        self.assertEqual(len(app_divs), 1, app_divs)
        self.assertEqual(app_divs[0]["kind"], "elf-audit-miss")
        self.assertIn("GLIBC_2.99", app_divs[0]["detail"])
        foo_divs = [d for d in report["divergences"] if d["file"] == "lib/libfoo.so"]
        foo_misses = [d for d in foo_divs if d["kind"] == "elf-audit-miss"]
        foo_fps = [d for d in foo_divs if d["kind"] == "elf-audit-false-positive"]
        self.assertEqual(len(foo_misses), 1, foo_divs)
        self.assertIn("GLIBCXX_3.4.99", foo_misses[0]["detail"])
        self.assertEqual(len(foo_fps), 1, foo_divs)
        self.assertEqual(foo_fps[0]["soname"], "libother.so.1")

    def test_parse_ldd_stream_valid_and_malformed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            targets = root / "targets.tsv"
            stream = root / "ldd.stream"
            out = root / "ldd.jsonl"
            targets.write_text("/opt/env\tlib/liba.so\tlib\t/opt/env/lib/liba.so\n", encoding="utf-8")
            body = b"\tlibc.so.6 => /lib/libc.so.6 (0x1)\n"
            stream.write_bytes(f"LDD_REC 1 0 {len(body)}\n".encode() + body + b"\n")
            count = compare_ldd.parse_ldd_stream(targets, stream, out)
            self.assertEqual(count, 1)
            lines = out.read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(lines), 1)
            rec = json.loads(lines[0])
            self.assertEqual(rec["rel"], "lib/liba.so")
            self.assertEqual(rec["returncode"], 0)
            self.assertIn("libc.so.6", rec["output"])

            stream.write_bytes(f"LDD_REC 1 0 {len(body)}\n".encode() + body + b"\nEXTRA")
            with self.assertRaises(compare_ldd.DiscoverError):
                compare_ldd.parse_ldd_stream(targets, stream, out)

    def test_simultaneous_symbol_version_and_missing_soname_reports_both_cf56(self) -> None:
        """CF56: a loader diagnostic must NOT skip comparing simultaneous missing SONAMEs."""
        ea = {"schema": 1, "outcome": "passed", "failures": []}
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libdual.so.1",
                "kind": "lib",
                "real_path": "/opt/env/lib/libdual.so.1",
                "returncode": 0,
                "output": (
                    "/opt/env/lib/libdual.so.1: /lib/x86_64-linux-gnu/libstdc++.so.6: "
                    "version 'GLIBCXX_3.4.99' not found (required by /opt/env/lib/libdual.so.1)\n"
                    "\tlibmissing_dual.so.9 => not found\n"
                    "\tlibstdc++.so.6 => /lib/x86_64-linux-gnu/libstdc++.so.6 (0x0001)\n"
                ),
            }
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertFalse(report["ok"], report)
        sonames = [d["soname"] for d in report["divergences"]]
        self.assertIn("", sonames, report)
        self.assertIn("libmissing_dual.so.9", sonames, report)
        self.assertEqual(len(report["divergences"]), 2, report)

    def test_intra_prefix_symlink_to_regular_library_and_inherited_rpath_kf54(self) -> None:
        """KF54: a SONAME symlink to a regular library of the same directory is the same file for a
        finding of elf-audit and for the loader of an inherited DT_RPATH."""
        ea = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libfoo.so.1.2.3",
                    "detail": (
                        "unresolved DT_NEEDED `libmissing.so.9` "
                        "(not found in prefix RPATH/RUNPATH or glibc floor)"
                    ),
                }
            ],
        }
        ldd_records = [
            {
                "prefix": "/opt/env",
                "rel": "bin/app",
                "kind": "exe",
                "real_path": "/opt/env/bin/app",
                "returncode": 0,
                "output": (
                    "\tlibfoo.so.1 => /opt/env/lib/libfoo.so.1 (0x0001)\n"
                    "\tlibmissing.so.9 => not found\n"
                    "\tlibmid.so.1 => /opt/env/lib/libmid.so.1 (0x0002)\n"
                    "\tlibpriv.so.1 => /opt/env/lib/private/libpriv.so.1 (0x0003)\n"
                ),
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libfoo.so.1.2.3",
                "kind": "lib",
                "real_path": "/opt/env/lib/libfoo.so.1.2.3",
                "returncode": 0,
                "output": "\tlibmissing.so.9 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libfoo.so.1",
                "kind": "lib",
                "real_path": "/opt/env/lib/libfoo.so.1.2.3",
                "returncode": 0,
                "output": "\tlibmissing.so.9 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libmid.so.1.0.0",
                "kind": "lib",
                "real_path": "/opt/env/lib/libmid.so.1.0.0",
                "returncode": 0,
                "output": "\tlibpriv.so.1 => not found\n",
            },
            {
                "prefix": "/opt/env",
                "rel": "lib/libmid.so.1",
                "kind": "lib",
                "real_path": "/opt/env/lib/libmid.so.1.0.0",
                "returncode": 0,
                "output": "\tlibpriv.so.1 => not found\n",
            },
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd_records, pkg_cache="/pkg-cache")
        self.assertEqual(
            [(d["kind"], d["file"], d["soname"]) for d in report["divergences"]],
            [("elf-audit-miss", "bin/app", "libmissing.so.9")],
        )
        inherited = sorted(
            d["file"] for d in report["differences"] if d["kind"] == "inherited-rpath"
        )
        self.assertEqual(inherited, ["lib/libmid.so.1", "lib/libmid.so.1.0.0"])

    def test_undefined_symbol_step2_false_positive_and_rpath_hygiene_with_error_and_missing_kf65_cf63_tf22(
        self,
    ) -> None:
        """KF65/CF63/TF22: undefined symbol + explicit resolution + missing SONAME + rpath-hygiene."""
        # 1. KF65 / CF63: `undefined symbol:` alongside resolved `libfake.so` where elf-audit
        #    falsely flagged unresolved `libfake.so` MUST report BOTH `elf-audit-miss` AND
        #    `elf-audit-false-positive` (never silently ok=True).
        ea1 = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "lib/libundef.so",
                    "detail": "unresolved DT_NEEDED `libfake.so`",
                }
            ],
        }
        ldd1 = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libundef.so",
                "kind": "lib",
                "real_path": "/opt/env/lib/libundef.so",
                "returncode": 0,
                "output": (
                    "undefined symbol: bar\t(/opt/env/lib/libundef.so)\n"
                    "\tlibfake.so => /opt/env/lib/libfake.so (0x0001)\n"
                ),
            }
        ]
        rep1 = compare_ldd.compare_audit_and_ldd(ea1, ldd1, pkg_cache="/pkg-cache")
        self.assertFalse(rep1["ok"], rep1)
        kinds1 = sorted(d["kind"] for d in rep1["divergences"])
        self.assertEqual(
            kinds1,
            ["elf-audit-false-positive", "elf-audit-miss"],
            rep1,
        )

        # 2. TF22: loader diagnostic + missing SONAME + rpath-hygiene MUST report both
        #    divergences AND preserve the `rpath-hygiene` difference.
        ea2 = {
            "schema": 1,
            "outcome": "failed",
            "failures": [
                {
                    "prefix": "/opt/env",
                    "file": "bin/app",
                    "detail": "unsafe DT_RPATH entry `/usr/lib` resolves outside prefix to `/usr/lib`",
                }
            ],
        }
        ldd2 = [
            {
                "prefix": "/opt/env",
                "rel": "bin/app",
                "kind": "exe",
                "real_path": "/opt/env/bin/app",
                "returncode": 0,
                "output": (
                    "/opt/env/bin/app: /lib/x86_64-linux-gnu/libc.so.6: "
                    "version `GLIBC_2.99' not found (required by /opt/env/bin/app)\n"
                    "\tlibmissing.so.9 => not found\n"
                ),
            }
        ]
        rep2 = compare_ldd.compare_audit_and_ldd(ea2, ldd2, pkg_cache="/pkg-cache")
        self.assertFalse(rep2["ok"], rep2)
        self.assertEqual(len(rep2["divergences"]), 2, rep2)
        self.assertEqual(
            [d["kind"] for d in rep2["differences"]],
            ["rpath-hygiene"],
            rep2,
        )

    def test_an_accepted_failure_of_the_audit_is_a_finding(self) -> None:
        failure = {
            "prefix": "/opt/env",
            "file": "lib/libplugin.so",
            "detail": "unresolved DT_NEEDED `libcuda.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)",
        }
        ldd = [
            {
                "prefix": "/opt/env",
                "rel": "lib/libplugin.so",
                "kind": "lib",
                "returncode": 0,
                "output": "\tlibcuda.so.1 => not found\n",
            }
        ]
        for accepted, kinds in (([failure], []), ([], ["elf-audit-miss"])):
            ea = {
                "schema": 1,
                "outcome": "passed",
                "prefixes": [{"prefix": "/opt/env", "elf_files": [], "accepted": accepted}],
            }
            report = compare_ldd.compare_audit_and_ldd(ea, ldd, pkg_cache="/pkg-cache")
            self.assertEqual([d["kind"] for d in report["divergences"]], kinds, report)

    def test_a_finding_of_the_audit_covers_one_library_of_one_file(self) -> None:
        plugin = "lib/libplugin.so"
        absent = "unresolved DT_NEEDED `libghost.so.1` (not found in prefix RPATH/RUNPATH or glibc floor)"
        corrupt = "DT_NEEDED `libghost.so.1` matched non-ELF or corrupt file"
        not_found = "\tlibghost.so.1 => not found\n"
        not_preloaded = (
            "ERROR: ld.so: object '/opt/env/lib/libplugin.so' from LD_PRELOAD cannot be preloaded "
            "(ELF load command address/offset not page-aligned): ignored.\n"
        )
        cases = (
            ("the library of the finding", absent, {plugin: (0, not_found)}, []),
            (
                "another error of the file",
                absent,
                {plugin: (1, "\tnot a dynamic executable\n")},
                [(plugin, "")],
            ),
            (
                "another error beside the library of the finding",
                absent,
                {plugin: (0, not_preloaded + not_found)},
                [(plugin, "")],
            ),
            (
                "a second file that links the file of the finding",
                absent,
                {
                    plugin: (0, not_found),
                    "lib/libuser.so": (
                        0,
                        "\tlibplugin.so => /opt/env/lib/libplugin.so (0x0001)\n" + not_found,
                    ),
                },
                [("lib/libuser.so", "libghost.so.1")],
            ),
            (
                "a second absent library of the file",
                absent,
                {plugin: (0, not_found + "\tlibother.so.1 => not found\n")},
                [(plugin, "libother.so.1")],
            ),
            (
                "an exit code beside the library of the finding",
                absent,
                {plugin: (139, not_found)},
                [(plugin, "")],
            ),
            (
                "a corrupt library",
                corrupt,
                {
                    plugin: (
                        1,
                        "error while loading shared libraries: libghost.so.1: file too short\n",
                    )
                },
                [(plugin, "")],
            ),
        )
        for name, detail, outputs, divergences in cases:
            finding = {"prefix": "/opt/env", "file": plugin, "detail": detail}
            ldd = [
                {
                    "prefix": "/opt/env",
                    "rel": rel,
                    "kind": "lib",
                    "returncode": returncode,
                    "output": output,
                }
                for rel, (returncode, output) in outputs.items()
            ]
            for ea in (
                {"failures": [], "prefixes": [{"prefix": "/opt/env", "accepted": [finding]}]},
                {"failures": [finding], "prefixes": [{"prefix": "/opt/env", "accepted": []}]},
            ):
                with self.subTest(name, accepted=not ea["failures"]):
                    report = compare_ldd.compare_audit_and_ldd(ea, ldd, pkg_cache="/pkg-cache")
                    self.assertEqual(
                        [(d["file"], d["soname"]) for d in report["divergences"]], divergences
                    )
                    self.assertEqual(
                        {d["kind"] for d in report["divergences"]},
                        {"elf-audit-miss"} if divergences else set(),
                    )

    def test_a_finding_on_a_file_without_a_record_of_ldd_is_a_divergence(self) -> None:
        finding = {
            "prefix": "/opt/env",
            "file": "lib/libplugin.so",
            "detail": "ELF PT_DYNAMIC segment (2097152 bytes) exceeds limit of 1048576 bytes",
        }
        other = {
            "prefix": "/opt/env",
            "rel": "lib/libother.so",
            "kind": "lib",
            "returncode": 0,
            "output": "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0001)\n",
        }
        for failures, accepted in (([], [finding]), ([finding], [])):
            with self.subTest(accepted=bool(accepted)):
                ea = {
                    "failures": failures,
                    "prefixes": [{"prefix": "/opt/env", "accepted": accepted}],
                }
                report = compare_ldd.compare_audit_and_ldd(ea, [other], pkg_cache="/pkg-cache")
                self.assertEqual(
                    [(d["kind"], d["file"]) for d in report["divergences"]],
                    [("no-ldd-record", "lib/libplugin.so")],
                )
                self.assertIn("PT_DYNAMIC", report["divergences"][0]["detail"])

    def test_a_library_that_the_loader_does_not_preload_is_a_divergence(self) -> None:
        ea = {"schema": 1, "outcome": "passed", "prefixes": []}
        ldd = [
            {
                "prefix": "/opt/env",
                "rel": "lib/python3.12/site-packages/m/_x.so",
                "kind": "lib",
                "returncode": 0,
                "output": (
                    "ERROR: ld.so: object '/opt/env/lib/python3.12/site-packages/m/_x.so' from "
                    "LD_PRELOAD cannot be preloaded (invalid ELF header): ignored.\n"
                    "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x0001)\n"
                ),
            }
        ]
        report = compare_ldd.compare_audit_and_ldd(ea, ldd, pkg_cache="/pkg-cache")
        self.assertEqual([d["kind"] for d in report["divergences"]], ["elf-audit-miss"], report)
        self.assertIn("cannot be preloaded", report["divergences"][0]["detail"])


if __name__ == "__main__":
    unittest.main()
