"""trial.py <list.tsv> <shard> <shards> <work> <out>

If we build the Python packages that have only source, how many then install and load? For each line (`id`, `kind`,
`spec`): `archive` builds the wheel of this one version and then installs it, and `request` installs what a person asks
for, and pip can build each part of it. The place is the provisioner image on our base, and the import runs in the
runtime image with no network. pip decides, thus nothing here says that the solver of our product finds the same.
"""
import json
import os
import re
import shutil
import subprocess as sp
import sys
import time
import uuid

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# The daemon reads this path, and this program does not.
BASE = os.environ["TRIAL_BASE"]
MEMORY, MORE = os.environ.get("TRIAL_MEMORY", "13g"), os.environ.get("TRIAL_DOCKER_ARGS", "").split()
NETWORK = re.compile(r"Temporary failure|Connection (?:reset|refused|aborted|broken)|Read timed out|ReadTimeout|Max retries|SSLError|HTTP error 5\d\d|IncompleteRead")
LIMITS = dict(build=2400, install=1800, load=1200, test=900)


def container(work, step, spec, *more, network=True, tests=None):
    """(exit code, None at the time limit, the output)."""
    name, image = f"trial-{uuid.uuid4().hex}", os.environ["RUNTIME_IMAGE" if step in ("load", "test") else "PROVISIONER_IMAGE"]
    command = ["docker", "run", "--rm", "--init", "--name", name, "--label", "survey=source-trial", *MORE, "--user", f"{os.getuid()}:{os.getgid()}", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
               "--read-only", "--pids-limit", "4096", "--memory", MEMORY, "--memory-swap", MEMORY, *([] if network else ["--network", "none"]), "-v", "/tmp", "-e", f"SPEC={spec}", "-e", "MAKEFLAGS=-j4",
               "-v", f"{BASE}/base-env:/opt/env:ro", "-v", f"{HERE}:/survey:ro", "-v", f"{work}:/work", "-w", "/work", image]
    command += ["/work/venv/bin/python", "-I", tests] if step == "test" else ["bash", "/survey/source/inside.sh", step, *more]
    try:
        done = sp.run(command, stdout=sp.PIPE, stderr=sp.STDOUT, text=True, errors="replace", timeout=LIMITS[step])
        return done.returncode, done.stdout
    except sp.TimeoutExpired as late:
        sp.run(["docker", "kill", name], capture_output=True)
        return None, (late.stdout or b"").decode(errors="replace")


def plain(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def what_moved(work):
    """(the packages of the base that got another version, the packages that pip built from source)."""
    with open(f"{work}/base.txt") as handle:
        base = {plain(n): v for n, _, v in (line.strip().partition("==") for line in handle)}
    with open(f"{work}/report.json") as handle:
        new = [(plain(i["metadata"]["name"]), i["metadata"]["version"], i["download_info"]["url"]) for i in json.load(handle)["install"]]
    return [f"{n} {base[n]} -> {v}" for n, v, _ in new if n in base], [f"{n} {v}" for n, v, url in new if not url.endswith(".whl")]


def verdict(answer):
    """The top modules decide, as in the run of 1000."""
    modules = answer["modules"]
    top = [m for m in modules if "." not in m] or list(modules)
    if not top:
        return "no module"
    return "loads" if all(modules[m] is None for m in top) else "does not load"


def measure(one, kind, spec, work, out):
    record = dict(id=one, kind=kind, spec=spec, result=None, steps=[])

    def step(name, *more, **options):
        # A second try only for the network: a failed compile fails again, and can take long.
        for turn in (1, 2):
            start = time.time()
            rc, text = container(work, name, spec, *more, **options)
            log = f"{one}-{name}{''.join(f'-{m}' for m in more)}-{turn}.log"
            with open(f"{out}/{log}", "w") as handle:
                handle.write(text[-2_000_000:])
            record["steps"].append(dict(step=name, more=more, rc=rc, seconds=round(time.time() - start, 1), log=log, end=None if rc == 0 else text[-1500:]))
            if rc == 0 or not NETWORK.search(text):
                break
        return rc == 0

    if kind == "archive" and not step("build"):
        return record | dict(result="does not build")
    if step("install", "base"):
        record["fits"] = "with each version of the base"
    elif step("install", "free"):
        record["fits"] = "only when the base moves"
    else:
        return record | dict(result="does not install")
    record["moved"], record["built"] = what_moved(work)
    if not step("load", network=False):
        return record | dict(result="not measured")
    with open(f"{work}/load.json") as handle:
        record["load"] = json.load(handle)
    record["result"] = verdict(record["load"])
    test = f"{HERE}/tests/{one}.py"
    if os.path.exists(test):
        record["test_by_hand"] = step("test", network=False, tests=f"/survey/tests/{one}.py")
    return record


def main(path, shard, shards, work, out):
    os.makedirs(out, exist_ok=True)
    with open(path) as handle:
        lines = [line.rstrip("\n").split("\t") for line in handle if line.strip()]
    for one, kind, spec in lines[int(shard)::int(shards)]:
        here = f"{os.path.abspath(work)}/{one}"
        os.makedirs(here)
        record = measure(one, kind, spec, here, out)
        with open(f"{out}/{one}.json", "w") as handle:
            json.dump(record, handle, indent=1)
        print(one, record["result"], record.get("fits"), record.get("moved"), flush=True)
        shutil.rmtree(here, ignore_errors=True)


if __name__ == "__main__":
    main(*sys.argv[1:])
