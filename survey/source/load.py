"""load.py: imports each public module of the package, each one in a process of its own, and writes `/work/load.json`."""
import json
import subprocess as sp
import sys
import time
from concurrent.futures import ThreadPoolExecutor

LIMIT, END = 120, time.time() + 900
with open("/work/uses/index.json") as handle:
    index = json.load(handle)


def load(module):
    if time.time() > END:
        return module, "not measured"
    try:
        done = sp.run([sys.executable, "-c", f"import {module}"], capture_output=True, text=True, errors="replace", timeout=LIMIT, cwd="/work/home")
    except sp.TimeoutExpired:
        return module, f"more than {LIMIT} seconds"
    return module, None if done.returncode == 0 else (done.stderr.strip().splitlines() or [f"exit code {done.returncode}"])[-1][:400]


# The top modules first, because they decide.
modules = sorted(index["modules"], key=lambda m: (m.count("."), m))
with ThreadPoolExecutor(2) as pool:
    answers = dict(pool.map(load, modules))
with open("/work/load.json", "w") as out:
    json.dump(dict(version=index["version"], programs=index["programs"], modules=answers), out)
