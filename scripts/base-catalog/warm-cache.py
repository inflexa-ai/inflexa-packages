#!/usr/bin/env python3
"""Makes and replays the Numba and Matplotlib caches of the catalog (openspec spec `warm-caches`).

    /opt/env/bin/python3 -I warm-cache.py prepare --scripts <warm> --cache <empty directory>
    /opt/env/bin/python3 -I warm-cache.py replay --scripts <warm> --cache <warm-cache of an image>

`<warm>/<package>.py` is the workload of one package. It runs when its
package is installed. `prepare` fills the caches, and writes `record.json`:
for each workload, the SHA-256 of its script and the entries that a second run
loads. `replay` runs each workload again and compares it with the record.
"""
import argparse
import hashlib
import importlib.metadata
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time

NUMBA = "numba-cache"
MATPLOTLIB = "matplotlib_config"
RECORD = "record.json"
LIMIT = 10

# Numba prints the first two lines with NUMBA_DEBUG_CACHE=1. The workload of
# matplotlib turns on the third one.
# A warning of another package can continue a line of Numba, thus a path ends at its quote.
LOADED = re.compile(r"(?:\[cache\] data loaded from '|Using fontManager instance from )([^'\n]+)")
SAVED = re.compile(r"\[cache\] data saved to '([^'\n]+)")


def log(text):
    print(f"warm-cache: {text}", flush=True)


def show(entries):
    names = sorted(entries)
    more = f" and {len(names) - LIMIT} more" if len(names) > LIMIT else ""
    return ", ".join(names[:LIMIT]) + more


def installed(package):
    try:
        importlib.metadata.distribution(package)
    except importlib.metadata.PackageNotFoundError:
        return False
    return True


def workloads(directory):
    scripts = {}
    for script in sorted(directory.glob("*.py")):
        if installed(script.stem):
            scripts[script.stem] = script
        else:
            log(f"{script.stem}: not run, the package is not installed")
    if not scripts:
        sys.exit(f"warm-cache: {directory} has no workload of an installed package")
    return scripts


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(name, script, cache):
    """Run one workload on the writable `cache`: the entries that it loaded, those that it saved, and its time."""
    env = {
        **os.environ,
        # The PATH of a sandbox: matplotlib asks `fc-list` of the catalog for its fonts.
        "PATH": f"{sys.prefix}/bin:{os.environ['PATH']}",
        "NUMBA_CACHE_DIR": str(cache / NUMBA),
        "MPLCONFIGDIR": str(cache / MATPLOTLIB),
        "NUMBA_DEBUG_CACHE": "1",
    }
    start = time.monotonic()
    with tempfile.TemporaryDirectory() as cwd:
        # -I also keeps the directory of the script off sys.path: the script has the name of the package that it imports.
        process = subprocess.run([sys.executable, "-I", str(script)], cwd=cwd, env=env, text=True,
                                 errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    seconds = time.monotonic() - start
    if process.returncode != 0:
        print("\n".join(process.stdout.splitlines()[-20:]), flush=True)
        sys.exit(f"warm-cache: the workload of {name} exited {process.returncode}")

    def entries(pattern):
        return {os.path.relpath(path, cache) for path in pattern.findall(process.stdout)}

    return entries(LOADED), entries(SAVED), seconds


def replay(name, script, cache):
    """Run one workload on a new copy of `cache`: an entry that another workload writes cannot hide a miss."""
    with tempfile.TemporaryDirectory() as directory:
        copy = pathlib.Path(directory)
        for kind in (NUMBA, MATPLOTLIB):
            shutil.copytree(cache / kind, copy / kind)
        return run(name, script, copy)


def prepare(scripts, cache):
    # Without this value, an entry has the CPU of this machine in its key, and it loads on no other CPU.
    if os.environ.get("NUMBA_CPU_NAME") != "generic":
        sys.exit(f"warm-cache: NUMBA_CPU_NAME is {os.environ.get('NUMBA_CPU_NAME')!r}, not 'generic'")
    for kind in (NUMBA, MATPLOTLIB):
        (cache / kind).mkdir()
    compiled = {}
    for name, script in scripts.items():
        _loaded, compiled[name], seconds = run(name, script, cache)
        log(f"{name}: {len(compiled[name])} compiled in {seconds:.1f} s")
    record = {}
    for name, script in scripts.items():
        loaded, saved, seconds = replay(name, script, cache)
        entries = loaded - saved
        log(f"{name}: {len(entries)} loaded in {seconds:.1f} s")
        if saved:
            log(f"{name}: {len(saved)} not recorded, each run compiles them: {show(saved)}")
        if compiled[name] and not entries:
            sys.exit(f"warm-cache: {name} compiled {len(compiled[name])} entries, and a second run loads none")
        record[name] = {"script_sha256": sha256(script), "entries": sorted(entries)}
    recorded = {entry.split("/")[0] for row in record.values() for entry in row["entries"]}
    for kind in (NUMBA, MATPLOTLIB):
        if any((cache / kind).iterdir()) and kind not in recorded:
            sys.exit(f"warm-cache: {kind} holds files, and no workload loads one of them")
    (cache / RECORD).write_text(json.dumps(record, indent=1, sort_keys=True) + "\n")


def check(scripts, cache):
    record = json.loads((cache / RECORD).read_text())
    problems = [f"the record has no workload {name}" for name in sorted(scripts.keys() - record.keys())]
    problems += [f"the record has the workload {name}, which does not run here"
                 for name in sorted(record.keys() - scripts.keys())]
    for name in sorted(scripts.keys() & record.keys()):
        if record[name]["script_sha256"] != sha256(scripts[name]):
            problems.append(f"the script of {name} is not the script of the record")
            continue
        loaded, saved, seconds = replay(name, scripts[name], cache)
        recorded = set(record[name]["entries"])
        again = recorded & saved
        missed = recorded - loaded - saved
        log(f"{name}: {len(recorded)} recorded, {len(again)} compiled again, {len(missed)} not loaded, {seconds:.1f} s")
        if again:
            problems.append(f"{name} compiled again: {show(again)}")
        if missed:
            problems.append(f"{name} did not load: {show(missed)}")
    if problems:
        sys.exit("\n".join(f"warm-cache: {problem}" for problem in problems))
    log("replay ok")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("mode", choices=("prepare", "replay"))
    parser.add_argument("--scripts", required=True, type=pathlib.Path)
    parser.add_argument("--cache", required=True, type=pathlib.Path)
    args = parser.parse_args()
    (prepare if args.mode == "prepare" else check)(workloads(args.scripts.resolve()), args.cache.resolve())


if __name__ == "__main__":
    main()
