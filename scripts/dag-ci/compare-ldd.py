#!/usr/bin/env python3
"""Compare `inflexa-pkg elf-audit --json` against `ldd` inside the `runtime` container.

One ELF reader (C301 Point 4, KF48): `inflexa-pkg elf-audit --json` owns all ELF
walking and header parsing on `goblin` and emits `prefixes[].elf_files`. This tool
parses ZERO ELF headers and provides three subcommands:
  1. `targets`: extracts dynamic ELF targets (`dynamic: true`) from `elf-audit.json`
     into a TSV list for `ldd` inside the `runtime` container.
  2. `parse-stream`: decodes the byte-framed `LDD_REC` stdout stream from `ldd`
     into JSONL records.
  3. `compare`: compares `elf-audit --json` output against `ldd` outputs captured
     inside the exact same `runtime` container (`LD_LIBRARY_PATH` and `LD_PRELOAD`
     unset, prefix and `--pkg-cache` as the only extra roots).

Classification for each shared library or executable `T`:
  - Agreement: both pass, or every `ldd` missing SONAME `S` was reported by
    `elf-audit` on `T` (or its canonical target / sibling alias) or on an
    in-root dependency loaded by `ldd` for `T`.
  - Non-failing reported differences:
    * `inherited-rpath` (shared libraries only): standalone `ldd T` reports
      `S => not found` while `elf-audit` passed `T` via inherited `DT_RPATH`
      (`elf_audit.rs:475-495`) AND a distinct executable/loader in the same
      prefix resolves both `T` (or a symlink alias of `T`) and `S` inside
      the prefix or `--pkg-cache` under `ldd`.
    * `system-dir-floor`: `elf-audit` reports unresolved `DT_NEEDED S` on `T`
      while `ldd T` resolves `S` in a system directory outside prefix and cache.
    * `rpath-hygiene`: `elf-audit` reports `unsafe DT_RPATH`/`DT_RUNPATH` on `T`
      while `ldd T` resolves all libraries cleanly (`elf-audit` remains the gate).
  - Failing divergences (non-zero exit):
    * `elf-audit-miss`: `ldd T` reports `S => not found` or an error with no
      matching `elf-audit` finding on `T`/its loaded deps and (for shared
      libraries) no distinct loader in the same prefix resolving `S` via
      inherited `DT_RPATH`.
    * `elf-audit-false-positive`: `elf-audit` reports unresolved `DT_NEEDED S`
      on `T` while `ldd T` resolves `S` inside prefix or `--pkg-cache` (or
      does not report `S` as missing).
"""

from __future__ import annotations

import argparse
import json
import posixpath
import re
import sys
from pathlib import Path
from typing import Any

EA_UNRESOLVED_RE = re.compile(
    r"(?:unresolved DT_NEEDED|invalid bare DT_NEEDED|DT_NEEDED) `([^`]+)`"
)
EA_RPATH_RE = re.compile(
    r"(?:unsafe (?:empty token in |CWD-relative )?DT_(?:RPATH|RUNPATH)|"
    r"DT_(?:RPATH|RUNPATH) exceeds|effective DT_RPATH|failed to resolve DT_(?:RPATH|RUNPATH))"
)
LDD_ARROW_RE = re.compile(r"^\s*(\S+)\s*=>\s*(.+?)\s*$")
LDD_ABS_RE = re.compile(r"^\s*(/\S+)\s+\(0x[0-9a-fA-F]+\)\s*$")
LDD_ADDR_SUFFIX_RE = re.compile(r"\s+\(0x[0-9a-fA-F]+\)\s*$")
LDD_ALWAYS_MISS_DIAG_RE = re.compile(
    r"(?:version\s+[`'][^`']+'\s+not found\b|undefined symbol:)",
    re.IGNORECASE,
)
LDD_LOADER_DIAG_RE = re.compile(
    r"(?:error while loading shared libraries|symbol lookup error|"
    r"undefined symbol:|cannot open shared object file|"
    r"version\s+[`'][^`']+'\s+not found\b)",
    re.IGNORECASE,
)


class DiscoverError(RuntimeError):
    """Fail-closed error raised on malformed elf-audit JSON or ldd stream records."""


def targets_from_elf_audit(elf_audit_doc: dict[str, Any]) -> list[dict[str, str]]:
    """Extract dynamic ELF targets for `ldd` directly from `inflexa-pkg elf-audit --json` (KF48)."""
    if not isinstance(elf_audit_doc, dict):
        raise DiscoverError("elf-audit JSON must be an object")
    if elf_audit_doc.get("schema") != 1:
        raise DiscoverError(f"unexpected elf-audit JSON schema: {elf_audit_doc.get('schema')!r}")
    outcome = elf_audit_doc.get("outcome")
    if outcome not in ("passed", "failed"):
        raise DiscoverError(
            f"cannot extract ELF targets from elf-audit outcome {outcome!r}"
        )
    prefixes = elf_audit_doc.get("prefixes")
    if not isinstance(prefixes, list):
        raise DiscoverError("elf-audit JSON is missing `prefixes` list")

    targets: list[dict[str, str]] = []
    for p_entry in prefixes:
        if not isinstance(p_entry, dict):
            raise DiscoverError("malformed entry in elf-audit `prefixes`")
        raw_prefix = p_entry.get("prefix")
        elf_files = p_entry.get("elf_files")
        if not isinstance(raw_prefix, str) or not raw_prefix.startswith("/"):
            raise DiscoverError(f"invalid prefix in elf-audit JSON: {raw_prefix!r}")
        if not isinstance(elf_files, list):
            raise DiscoverError(
                f"elf-audit JSON prefix {raw_prefix!r} is missing `elf_files` list"
            )
        prefix = posixpath.normpath(raw_prefix)
        for ef in elf_files:
            if not isinstance(ef, dict):
                raise DiscoverError(f"malformed elf_files entry under {prefix!r}")
            is_dyn = ef.get("dynamic")
            if not isinstance(is_dyn, bool):
                raise DiscoverError(f"invalid `dynamic` boolean in elf_files entry: {ef!r}")
            if not is_dyn:
                continue
            raw_kind = ef.get("kind")
            if raw_kind == "executable":
                kind = "exe"
            elif raw_kind == "library":
                kind = "lib"
            else:
                raise DiscoverError(f"unknown `kind` in elf_files entry: {raw_kind!r}")
            rel = ef.get("file")
            real_path = ef.get("real_path")
            if not isinstance(rel, str) or not rel or not isinstance(real_path, str) or not real_path:
                raise DiscoverError(f"missing `file` or `real_path` in elf_files entry: {ef!r}")
            for field_val in (prefix, rel, real_path):
                if any(ch in field_val for ch in ("\t", "\n", "\r")):
                    raise DiscoverError(
                        f"forbidden control character in elf_files entry: {field_val!r}"
                    )
            targets.append(
                {
                    "prefix": prefix,
                    "rel": rel,
                    "kind": kind,
                    "real_path": posixpath.normpath(real_path),
                }
            )

    targets.sort(key=lambda t: (t["prefix"], t["rel"]))
    return targets


def parse_ldd_output(text: str, returncode: int) -> dict[str, Any]:
    """Parse `ldd` stdout/stderr into `{resolved, missing, error}`."""
    resolved: dict[str, str] = {}
    missing: set[str] = set()
    diag_lines: list[str] = []
    lines = text.splitlines()
    # Only static-PIE / statically linked binaries without dynamic deps are benign.
    # `"not a dynamic executable"` on a PT_DYNAMIC ELF signals a foreign-arch or corrupt ELF (KF7).
    statically_linked = any("statically linked" in line for line in lines)

    for line in lines:
        m = LDD_ARROW_RE.match(line)
        if m:
            soname = m.group(1)
            rhs = m.group(2).strip()
            if rhs == "not found":
                missing.add(soname)
            else:
                path_part = LDD_ADDR_SUFFIX_RE.sub("", rhs).strip()
                if path_part.startswith("/"):
                    resolved[soname] = posixpath.normpath(path_part)
            continue
        m_abs = LDD_ABS_RE.match(line)
        if m_abs:
            abs_path = posixpath.normpath(m_abs.group(1))
            resolved[posixpath.basename(abs_path)] = abs_path
            continue
        # CF50: Recognize glibc symbol-version and loader error diagnostics regardless of exit status.
        if LDD_LOADER_DIAG_RE.search(line):
            diag_lines.append(line.strip())

    error: str | None = None
    if diag_lines:
        error = "; ".join(diag_lines)
    elif returncode != 0 and not statically_linked and not missing:
        error = text.strip() or f"ldd exited with status {returncode}"

    return {
        "resolved": resolved,
        "missing": sorted(missing),
        "error": error,
    }


def is_in_roots(path: str, prefix: str, pkg_cache: str | None) -> bool:
    """Return True if normalized `path` lies inside `prefix` or `pkg_cache`."""
    norm = posixpath.normpath(path)
    p = posixpath.normpath(prefix)
    if norm == p or norm.startswith(p + "/"):
        return True
    if pkg_cache:
        c = posixpath.normpath(pkg_cache)
        if norm == c or norm.startswith(c + "/"):
            return True
    return False


def compare_audit_and_ldd(
    elf_audit_doc: dict[str, Any],
    ldd_records: list[dict[str, Any]],
    pkg_cache: str | None = None,
) -> dict[str, Any]:
    """Compare `elf-audit --json` output against `ldd` records for one or more prefixes.

    Each item in `ldd_records` has:
      - `prefix`: str (e.g. "/opt/env")
      - `rel`: str (e.g. "lib/libfoo.so.1")
      - `kind`: "lib" | "exe"
      - `real_path`: optional str (canonical path in container, e.g. "/pkg-cache/.../libfoo.so.1")
      - `returncode`: int
      - `output`: str (combined stdout+stderr of `ldd`)
    """
    ea_unresolved: dict[tuple[str, str], set[str]] = {}
    ea_rpath: dict[tuple[str, str], list[str]] = {}
    ea_any_by_prefix_file: dict[tuple[str, str], list[str]] = {}

    for failure in elf_audit_doc.get("failures") or []:
        prefix = posixpath.normpath(str(failure.get("prefix", "")))
        rel = str(failure.get("file", ""))
        detail = str(failure.get("detail", ""))
        key = (prefix, rel)
        ea_any_by_prefix_file.setdefault(key, []).append(detail)
        m_unres = EA_UNRESOLVED_RE.search(detail)
        if m_unres:
            ea_unresolved.setdefault(key, set()).add(m_unres.group(1))
        elif EA_RPATH_RE.search(detail):
            ea_rpath.setdefault(key, []).append(detail)

    parsed_by_prefix: dict[str, list[dict[str, Any]]] = {}
    real_to_rel: dict[tuple[str, str], set[str]] = {}
    full_to_real: dict[tuple[str, str], str] = {}
    for rec in ldd_records:
        prefix = posixpath.normpath(str(rec["prefix"]))
        rel = str(rec["rel"])
        kind = str(rec.get("kind", "lib"))
        full_prefix_path = posixpath.normpath(posixpath.join(prefix, rel))
        real_path = posixpath.normpath(str(rec.get("real_path") or full_prefix_path))
        parsed = parse_ldd_output(str(rec.get("output", "")), int(rec.get("returncode", 0)))
        item = {
            "prefix": prefix,
            "rel": rel,
            "kind": kind,
            "full_path": full_prefix_path,
            "real_path": real_path,
            **parsed,
        }
        parsed_by_prefix.setdefault(prefix, []).append(item)
        real_to_rel.setdefault((prefix, real_path), set()).add(rel)
        real_to_rel.setdefault((prefix, full_prefix_path), set()).add(rel)
        full_to_real[(prefix, full_prefix_path)] = real_path

    # Index ELF loaders per prefix that cleanly resolve SONAMEs inside roots, restricting
    # sibling symlink alias matching strictly to the same parent directory so cross-directory
    # `$ORIGIN` aliases are never pooled (elf_audit.rs:208-221, 475-495; Q6, KF2, KF21).
    loaders_by_prefix: dict[str, list[dict[str, Any]]] = {}
    for prefix, items in parsed_by_prefix.items():
        loaders: list[dict[str, Any]] = []
        for item in items:
            if item["error"] is not None:
                continue
            loaded_identities: set[str] = set()
            resolved_in_roots: dict[str, str] = {}
            missing_set = set(item["missing"])
            for soname, target in item["resolved"].items():
                canon = full_to_real.get((prefix, target), target)
                loaded_identities.add(target)
                if target.startswith(prefix + "/"):
                    t_rel = target[len(prefix) + 1 :]
                    t_dir = posixpath.dirname(t_rel)
                    for dep_rel in real_to_rel.get((prefix, canon), set()):
                        if posixpath.dirname(dep_rel) == t_dir:
                            loaded_identities.add(
                                posixpath.normpath(posixpath.join(prefix, dep_rel))
                            )
                else:
                    loaded_identities.add(canon)
                if soname not in missing_set and is_in_roots(target, prefix, pkg_cache):
                    resolved_in_roots[soname] = target
            loaders.append(
                {
                    "rel": item["rel"],
                    "kind": item["kind"],
                    "real_path": item["real_path"],
                    "loaded": loaded_identities,
                    "resolved_in_roots": resolved_in_roots,
                }
            )
        loaders_by_prefix[prefix] = loaders

    def find_inherited_rpath_loader(
        prefix: str, lib_item: dict[str, Any], soname: str
    ) -> str | None:
        if lib_item["kind"] != "lib":
            return None
        lib_dir = posixpath.dirname(lib_item["rel"])
        identities = {lib_item["full_path"]}
        if not lib_item["real_path"].startswith(prefix + "/"):
            identities.add(lib_item["real_path"])
        elif posixpath.dirname(lib_item["real_path"][len(prefix) + 1 :]) == lib_dir:
            identities.add(lib_item["real_path"])
        for sib_rel in real_to_rel.get((prefix, lib_item["real_path"]), ()):
            if posixpath.dirname(sib_rel) == lib_dir:
                identities.add(posixpath.normpath(posixpath.join(prefix, sib_rel)))
        for loader in loaders_by_prefix.get(prefix, ()):
            if loader["rel"] == lib_item["rel"] or loader["real_path"] == lib_item["real_path"]:
                continue
            if not (identities & loader["loaded"]):
                continue
            if soname in loader["resolved_in_roots"]:
                return loader["rel"]
        return None

    def ea_keys_for_path(
        prefix: str, path_or_rel: str, real_path: str | None = None
    ) -> set[tuple[str, str]]:
        rel = (
            path_or_rel[len(prefix) + 1 :]
            if path_or_rel.startswith(prefix + "/")
            else path_or_rel
        )
        parent_dir = posixpath.dirname(rel)
        keys: set[tuple[str, str]] = {(prefix, rel), (prefix, path_or_rel)}
        canon = full_to_real.get((prefix, path_or_rel), real_path or path_or_rel)
        if canon.startswith(prefix + "/"):
            c_rel = canon[len(prefix) + 1 :]
            if posixpath.dirname(c_rel) == parent_dir:
                keys.add((prefix, c_rel))
                keys.add((prefix, canon))
        for sib_rel in real_to_rel.get((prefix, canon), ()):
            if posixpath.dirname(sib_rel) == parent_dir:
                keys.add((prefix, sib_rel))
        return keys

    def ea_unresolved_for_target(
        prefix: str, target_path: str, real_path: str | None = None
    ) -> set[str]:
        out: set[str] = set()
        for key in ea_keys_for_path(prefix, target_path, real_path):
            out |= ea_unresolved.get(key, set())
        return out

    differences: list[dict[str, str]] = []
    divergences: list[dict[str, str]] = []
    libraries_compared = 0
    executables_compared = 0

    for prefix in sorted(parsed_by_prefix):
        for item in sorted(parsed_by_prefix[prefix], key=lambda x: x["rel"]):
            if item["kind"] == "lib":
                libraries_compared += 1
            else:
                executables_compared += 1
            rel = item["rel"]
            item_keys = ea_keys_for_path(prefix, item["full_path"], item["real_path"]) | {
                (prefix, rel)
            }
            ea_unres: set[str] = set()
            ea_any: list[str] = []
            ea_rp: list[str] = []
            for k in sorted(item_keys):
                ea_unres |= ea_unresolved.get(k, set())
                ea_any.extend(ea_any_by_prefix_file.get(k, []))
                ea_rp.extend(ea_rpath.get(k, []))

            if item["error"] is not None:
                # Non-fatal `rpath-hygiene` findings must NEVER mask an `ldd` error (TF10),
                # and `elf-audit` does not check ELF symbol versions or undefined symbols so
                # those diagnostics are always an `elf-audit-miss` divergence (CF50, KF65).
                is_always_miss = bool(LDD_ALWAYS_MISS_DIAG_RE.search(item["error"]))
                ea_non_rpath = [d for d in ea_any if not EA_RPATH_RE.search(d)]
                if is_always_miss or (not ea_unres and not ea_non_rpath):
                    divergences.append(
                        {
                            "kind": "elf-audit-miss",
                            "prefix": prefix,
                            "file": rel,
                            "soname": "",
                            "detail": f"ldd failed ({item['error']}) while elf-audit reported no dynamic-link error",
                        }
                    )

            # 1) Check every SONAME that `ldd` marked `not found` (CF56: always compare even
            #    when `item["error"]` also carries a loader/symbol-version diagnostic).
            for soname in item["missing"]:
                if soname in ea_unres:
                    continue
                # Transitive ldd report: check if an in-root loaded dependency already owns this
                # unresolved SONAME in elf-audit.
                transitive_owner: str | None = None
                for dep_target in item["resolved"].values():
                    if is_in_roots(dep_target, prefix, pkg_cache) and soname in ea_unresolved_for_target(
                        prefix, dep_target
                    ):
                        transitive_owner = dep_target
                        break
                if transitive_owner is not None:
                    continue

                # Executable/loader inherited DT_RPATH (elf_audit.rs:475-495, Q6; libraries only).
                loader_rel = find_inherited_rpath_loader(prefix, item, soname)
                if loader_rel is not None:
                    differences.append(
                        {
                            "kind": "inherited-rpath",
                            "prefix": prefix,
                            "file": rel,
                            "soname": soname,
                            "detail": (
                                f"standalone ldd missed `{soname}` on `{rel}`, "
                                f"resolved via inherited DT_RPATH of `{loader_rel}`"
                            ),
                        }
                    )
                    continue

                divergences.append(
                    {
                        "kind": "elf-audit-miss",
                        "prefix": prefix,
                        "file": rel,
                        "soname": soname,
                        "detail": (
                            f"ldd reported `{soname} => not found` on `{rel}` "
                            "with no matching elf-audit finding and no resolving loader"
                        ),
                    }
                )

            # 2) Check every unresolved DT_NEEDED that `elf-audit` reported whenever `ldd`
            #    succeeded OR emitted explicit dependency entries alongside a loader diagnostic
            #    (KF65/CF63; skip only when `ldd` aborted before listing any dependencies).
            if item["error"] is None or item["resolved"] or item["missing"]:
                missing_set = set(item["missing"])
                for soname in sorted(ea_unres):
                    if soname in missing_set:
                        continue
                    target = item["resolved"].get(soname)
                    if target is None:
                        divergences.append(
                            {
                                "kind": "elf-audit-false-positive",
                                "prefix": prefix,
                                "file": rel,
                                "soname": soname,
                                "detail": (
                                    f"elf-audit reported unresolved `{soname}` on `{rel}` "
                                    "which did not appear as missing in ldd"
                                ),
                            }
                        )
                    elif is_in_roots(target, prefix, pkg_cache):
                        divergences.append(
                            {
                                "kind": "elf-audit-false-positive",
                                "prefix": prefix,
                                "file": rel,
                                "soname": soname,
                                "detail": (
                                    f"elf-audit reported unresolved `{soname}` on `{rel}` "
                                    f"while ldd resolved it inside roots at `{target}`"
                                ),
                            }
                        )
                    else:
                        differences.append(
                            {
                                "kind": "system-dir-floor",
                                "prefix": prefix,
                                "file": rel,
                                "soname": soname,
                                "detail": (
                                    f"elf-audit rejected `{soname}` under glibc floor "
                                    f"while ldd resolved system path `{target}`"
                                ),
                            }
                        )

            # 3) Report elf-audit RPATH hygiene findings when ldd resolved all deps or emitted
            #    a loader diagnostic alongside missing SONAMEs (TF22).
            if ea_rp and (item["error"] is not None or not item["missing"]):
                for detail in ea_rp:
                    differences.append(
                        {
                            "kind": "rpath-hygiene",
                            "prefix": prefix,
                            "file": rel,
                            "soname": "",
                            "detail": detail,
                        }
                    )

    return {
        "libraries_compared": libraries_compared,
        "executables_compared": executables_compared,
        "targets_compared": libraries_compared + executables_compared,
        "differences": differences,
        "divergences": divergences,
        "ok": len(divergences) == 0,
    }


def parse_ldd_stream(targets_tsv: Path, stream_path: Path, out_jsonl: Path) -> int:
    """Parse byte-framed `LDD_REC <idx> <rc> <size>` stdout from container `ldd` into JSONL."""
    targets = [
        line.split("\t")
        for line in targets_tsv.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    hdr_re = re.compile(rb"^LDD_REC (\d+) (\d+) (\d+)\n$")

    records: list[str] = []
    with stream_path.open("rb") as fh:
        for expected_idx, row in enumerate(targets, 1):
            if len(row) != 4:
                raise DiscoverError(f"malformed elf-targets.tsv row {expected_idx}: {row!r}")
            pref, rel, kind, real_path = row
            hdr = fh.readline()
            m = hdr_re.match(hdr)
            if not m:
                raise DiscoverError(
                    f"malformed ldd stream header at record {expected_idx}: {hdr!r}"
                )
            idx, rc, sz = int(m.group(1)), int(m.group(2)), int(m.group(3))
            if idx != expected_idx:
                raise DiscoverError(
                    f"out-of-order ldd record (expected {expected_idx}, got {idx})"
                )
            payload = fh.read(sz)
            if len(payload) != sz:
                raise DiscoverError(f"truncated ldd payload at record {expected_idx}")
            nl = fh.read(1)
            if nl != b"\n":
                raise DiscoverError(f"missing record terminator after ldd record {expected_idx}")
            records.append(
                json.dumps(
                    {
                        "prefix": pref,
                        "rel": rel,
                        "kind": kind,
                        "real_path": real_path,
                        "returncode": rc,
                        "output": payload.decode("utf-8", errors="replace"),
                    },
                    sort_keys=True,
                )
            )
        trailing = fh.read(1)
        if trailing:
            raise DiscoverError(
                f"unexpected trailing bytes in ldd stream after {len(targets)} records"
            )

    out_jsonl.write_text("\n".join(records) + ("\n" if records else ""), encoding="utf-8")
    return len(records)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Extract ldd targets from elf-audit JSON, parse ldd streams, or compare elf-audit vs ldd."
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_tgt = sub.add_parser(
        "targets",
        help="Write TSV of dynamic ELF files from `inflexa-pkg elf-audit --json`.",
    )
    p_tgt.add_argument("--elf-audit-json", required=True, type=Path)
    p_tgt.add_argument("--out", required=True, type=Path)

    p_stream = sub.add_parser(
        "parse-stream", help="Parse byte-framed ldd stdout stream into JSONL."
    )
    p_stream.add_argument("--targets", required=True, type=Path)
    p_stream.add_argument("--stream", required=True, type=Path)
    p_stream.add_argument("--out", required=True, type=Path)

    p_cmp = sub.add_parser("compare", help="Compare elf-audit JSON against ldd JSONL records.")
    p_cmp.add_argument("--elf-audit-json", required=True, type=Path)
    p_cmp.add_argument("--ldd-jsonl", required=True, type=Path)
    p_cmp.add_argument("--pkg-cache", default=None)
    p_cmp.add_argument("--out", type=Path, default=None)

    args = parser.parse_args(argv)

    if args.cmd == "targets":
        try:
            elf_audit_doc = json.loads(args.elf_audit_json.read_text(encoding="utf-8"))
            targets = targets_from_elf_audit(elf_audit_doc)
        except (DiscoverError, OSError, json.JSONDecodeError) as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1
        lines = [
            f"{t['prefix']}\t{t['rel']}\t{t['kind']}\t{t['real_path']}\n" for t in targets
        ]
        args.out.write_text("".join(lines), encoding="utf-8")
        print(f"extracted {len(targets)} dynamic ELF target(s) from elf-audit JSON")
        return 0

    if args.cmd == "parse-stream":
        try:
            count = parse_ldd_stream(args.targets, args.stream, args.out)
        except (DiscoverError, OSError) as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1
        print(f"parsed {count} ldd stream record(s)")
        return 0

    elf_audit_doc = json.loads(args.elf_audit_json.read_text(encoding="utf-8"))
    ldd_records: list[dict[str, Any]] = []
    for line in args.ldd_jsonl.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line:
            ldd_records.append(json.loads(line))

    report = compare_audit_and_ldd(elf_audit_doc, ldd_records, args.pkg_cache)
    if args.out is not None:
        args.out.write_text(
            json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )

    print(
        f"compare-ldd: compared {report['targets_compared']} ELF targets "
        f"({report['libraries_compared']} shared libraries, "
        f"{report['executables_compared']} executables); "
        f"{len(report['differences'])} non-failing difference(s), "
        f"{len(report['divergences'])} failing divergence(s)"
    )
    for diff in report["differences"]:
        print(
            f"  [diff:{diff['kind']}] {diff['prefix']}/{diff['file']}: {diff['detail']}"
        )
    for div in report["divergences"]:
        print(
            f"  [FAIL:{div['kind']}] {div['prefix']}/{div['file']}: {div['detail']}",
            file=sys.stderr,
        )

    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
