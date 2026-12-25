#!/usr/bin/env python3
"""Run each library test of a folder, and print the results as one JSON document.

A test is one `<library>.py` or `<library>.R`. Its last line is its result:

    PASS: all <library> smoke tests passed
    FAIL: package '<library>' is not installed
    FAIL: <n> test(s) failed

Exit code 0: each library passed. A library that is absent fails the run. With `--python-waits`, an
absent Python library is a row with the status `WAITS`, because the base has no PyPI package. A
library whose distribution is there and whose import fails is no absent library, and it fails the run.
A library that the catalog has on another architecture only is a row with the status `SKIP`.
"""

import argparse
import concurrent.futures
import importlib.metadata
import json
import os
import platform
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

# `pixi.toml` has these on one architecture only.
MACHINE_OF = {"snapatac2": "x86_64"}
# It loads two annotation packages of a whole array.
SLOW = {"missMethyl": 3}

PASSED = re.compile(r"PASS: all .* smoke tests passed")
ABSENT = re.compile(r"FAIL: package '.*' is not installed")
FAILED = re.compile(r"FAIL: \d+ test\(s\) failed")
VERSION = re.compile(r"version: *(.+)$", re.IGNORECASE | re.MULTILINE)


def is_installed(name):
    try:
        importlib.metadata.distribution(name)
    except importlib.metadata.PackageNotFoundError:
        return False
    return True


def row(path, status, version="", passed=0, seconds=0, detail=""):
    print(f"{status:6} {path.stem} ({seconds} s) {detail}", file=sys.stderr, flush=True)
    return {
        "name": path.stem,
        "language": "Python" if path.suffix == ".py" else "R",
        "status": status,
        "version": version,
        "passed": passed,
        "seconds": seconds,
        "detail": detail,
    }


def run(path, seconds, python_waits):
    is_python = path.suffix == ".py"
    interpreter = sys.executable if is_python else "Rscript"
    machine = MACHINE_OF.get(path.stem, platform.machine())
    if machine != platform.machine():
        return row(path, "SKIP", detail=f"only on {machine}")
    start = time.monotonic()
    # Without PYTHONSAFEPATH, a test with the name of its library shadows the library.
    env = {**os.environ, "PYTHONSAFEPATH": "1"}
    child = subprocess.Popen(
        [interpreter, path],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        errors="replace",
        env=env,
        start_new_session=True,
    )
    timed_out = False
    try:
        out, err = child.communicate(timeout=seconds)
    except subprocess.TimeoutExpired:
        timed_out = True
        # A worker of the test holds the pipes open, thus the test alone is not sufficient.
        os.killpg(child.pid, signal.SIGKILL)
        out, err = child.communicate()
    code = child.returncode
    lines = [line for line in out.splitlines() if line.strip()] or [""]
    detail = ""
    if timed_out:
        status, detail = "ERROR", f"no result after {seconds} s"
    elif PASSED.fullmatch(lines[-1]) and code == 0:
        status = "PASS"
    elif ABSENT.fullmatch(lines[-1]):
        if is_python and is_installed(path.stem):
            status, detail = "ERROR", "the package is installed, but its import fails"
        else:
            status = "WAITS" if python_waits and is_python else "ABSENT"
    elif FAILED.fullmatch(lines[-1]):
        status = "FAIL"
        detail = "; ".join(line.strip() for line in lines if line.startswith("  FAIL "))
    else:
        status = "ERROR"
        detail = f"exit {code}: " + " / ".join([line for line in err.splitlines() if line.strip()][-3:] or lines[-1:])
    if status in ("FAIL", "ERROR"):
        # A compiler gives its message only here.
        print("\n".join(err.splitlines()[-40:]), file=sys.stderr, flush=True)
    version = VERSION.search(out)
    return row(
        path,
        status,
        version=version[1].strip() if version else "",
        passed=sum(line.startswith("  ok ") for line in lines),
        seconds=round(time.monotonic() - start),
        detail=detail,
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--tests", type=Path, required=True)
    parser.add_argument("--python-waits", action="store_true")
    parser.add_argument("--jobs", type=int, default=min(4, os.cpu_count() or 4))
    parser.add_argument("--timeout", type=int, default=600)
    args = parser.parse_args()
    paths = sorted(path for path in args.tests.iterdir() if path.suffix in (".py", ".R"))
    if not paths:
        sys.exit(f"no test in {args.tests}")
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        results = list(pool.map(lambda p: run(p, args.timeout * SLOW.get(p.stem, 1), args.python_waits), paths))
    results.sort(key=lambda result: result["name"].lower())
    print(json.dumps(results, indent=1))
    return 0 if all(result["status"] in ("PASS", "WAITS", "SKIP") for result in results) else 1


if __name__ == "__main__":
    sys.exit(main())
