"""The uses of an installed package, as a session has it: each one in a container of its own, with no network,
a read-only environment, a new home, and a time limit. Runs on the host, thus no code of a package can stop
it, and it needs no Python of the project."""
import csv
import gzip
import json
import os
import random
import re
import shutil
import subprocess as sp
import sys
import time
import uuid
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import causes  # noqa: E402

NOT_RUNNABLE = 90
BUDGET = int(os.environ.get("SURVEY_USE_BUDGET", 300))
AGAIN_BUDGET, NETWORK_BUDGET = BUDGET, 2 * BUDGET
LIMIT, LIMIT_AGAIN, LIMIT_BY_HAND = 60, 180, 900
SAME = 3
PARTS = ["plain", "donttest", "dontrun"]
MAX_LOG = 100_000
# GiB that one use can write. With the network, the examples of `transformers` got models of 60 GB in some minutes.
DISK = float(os.environ.get("SURVEY_USE_DISK", 6))
WORKERS = int(os.environ.get("SURVEY_WORKERS", os.cpu_count() or 2))
# Seconds since 1970, or None. The uses of a package end then, and the page counts the ones that did not run.
DEADLINE = float(os.environ["SURVEY_DEADLINE"]) if os.environ.get("SURVEY_DEADLINE") else None
# A machine can have containers of others, thus each command about running containers asks for this label.
LABEL = os.environ.get("SURVEY_LABEL", "survey=one")
LANGUAGE = {"R": "R", "py": "python", "sh": "program"}


def facts_of(folder, language):
    path = f"{folder}/facts"
    if not os.path.exists(path) or os.path.getsize(path) == 0 or os.path.getsize(path) > 4 * 1024 * 1024:
        return None
    with open(path, errors="replace") as handle:
        if language == "python":
            try:
                return json.load(handle)
            except ValueError:
                return None
        facts = dict(frames=[])
        for line in handle:
            key, *values = (part[1:-1].replace('\\"', '"').replace("\\n", "\n").replace("\\\\", "\\") if part.startswith('"') else part
                            for part in line.rstrip("\n").split("\t"))
            if key == "frame" and len(values) == 3:
                facts["frames"].append(dict(package=values[0], version=values[1], function=values[2]))
            elif values:
                facts[key] = values[0]
        return facts if "message" in facts else None


def written(root):
    """GiB. The use writes at the same time, thus a file can go away."""
    total = 0
    for folder, _, files in os.walk(root):
        for name in files:
            try:
                total += os.lstat(os.path.join(folder, name)).st_blocks * 512
            except OSError:
                continue
    return total / 2**30


def left(seconds):
    return seconds if DEADLINE is None else max(0, min(seconds, DEADLINE - time.time()))


def ours():
    """The arguments of `docker run` that make a container ours: its label, and one limit of memory for all of ours."""
    parent = os.environ.get("SURVEY_CGROUP")
    return ["--label", LABEL, *(["--cgroup-parent", parent] if parent else [])]


def stop_ours():
    names = sp.run(["docker", "ps", "-q", "--filter", f"label={LABEL}"], capture_output=True, text=True, check=True).stdout.split()
    if names:
        sp.run(["docker", "kill", *names], capture_output=True)


class Place:
    """A generation of a project, with its prefixes. `run` starts one container on it."""

    def __init__(self, work, base, generation, runtime, who):
        self.work, self.base, self.generation, self.runtime, self.who = work, base, generation, runtime, who
        self.prefix, self.repair = {}, []

    def show_python_to_r(self):
        """The repair of F1: a link to the Python of the base outside of its prefix. In the prefix, `reticulate` sees
        `conda-meta` and then needs a program `conda`."""
        folder = f"{self.work}/python-for-r"
        os.makedirs(f"{folder}/bin", exist_ok=True)
        if not os.path.islink(f"{folder}/bin/python"):
            os.symlink("/opt/env/bin/python", f"{folder}/bin/python")
        self.repair = ["-v", f"{folder}:/usr/local/python:ro", "-e", "RETICULATE_PYTHON=/usr/local/python/bin/python"]

    def locked(self, network, memory):
        return ["docker", "run", *ours(), "--init", "--user", self.who, "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--read-only",
                "--pids-limit", "4096", "--memory", memory, "--memory-swap", memory, *([] if network else ["--network", "none"]),
                "-e", "HOME=/work", "-v", "/tmp",
                "-v", f"{self.base}:/base:ro", "-v", f"{self.generation}:/gen:ro", "-v", f"{HERE}:/survey:ro"]

    def materialize(self):
        at = {"default": "/opt/env", "tools": "/opt/tools"}
        script, mounts = "", []
        for name in at:
            self.prefix[name] = f"{self.work}/prefix-{name}-{uuid.uuid4().hex[:8]}"
            os.mkdir(self.prefix[name])
            mounts += ["-v", f"{self.prefix[name]}:{at[name]}"]
            custom = f" --custom-pkgs /gen/custom-pkgs/{name}" if os.path.isdir(f"{self.generation}/custom-pkgs/{name}") else ""
            script += f"/usr/local/bin/inflexa-pkg materialize --lock /gen/project.lock --env {name} --prefix {at[name]} --pkg-cache /base/pkg-cache{custom}; "
        done = sp.run(self.locked(False, "8g") + ["--rm", "--tmpfs", "/work:mode=1777", *mounts, self.runtime, "bash", "-euo", "pipefail", "-c", script], stdout=sp.PIPE, stderr=sp.STDOUT, text=True, errors="replace")
        if done.returncode != 0:
            raise RuntimeError(f"materialize ends with {done.returncode}: {done.stdout[-2000:]}")
        self.mounts = [part for name in at for part in ("-v", f"{self.prefix[name]}:{at[name]}:ro")]

    def remove(self):
        for prefix in self.prefix.values():
            sp.run(["chmod", "-R", "u+w", prefix])
            shutil.rmtree(prefix, ignore_errors=True)

    def run(self, command, limit, network=False, memory="3500m", mounts=()):
        """(rc, signal, timeout, disk, oom, seconds, output). The host has the clock."""
        name = f"survey-{uuid.uuid4().hex}"
        # On the disk, because the files of a tmpfs count as memory.
        home = f"{self.work}/{name}"
        os.mkdir(home)
        full = self.locked(network, memory) + ["--name", name, "-v", f"{home}:/work", *self.mounts, *self.repair, *mounts, self.runtime, "bash", "-euo", "pipefail", "-c",
                                               '[ ! -d /opt/env/share/inflexa/home ] || cp -Rn /opt/env/share/inflexa/home/. "$HOME/"; cd /work; ' + command]
        start, timeout, disk, log = time.time(), None, None, f"{self.work}/{name}.log"
        with open(log, "wb") as out:
            process = sp.Popen(full, stdout=out, stderr=sp.STDOUT, stdin=sp.DEVNULL)
            while not timeout and not disk:
                try:
                    process.wait(max(0.01, min(3, start + limit - time.time())))
                    break
                except sp.TimeoutExpired:
                    if time.time() - start >= limit:
                        timeout = limit
                    elif written(home) > DISK:
                        disk = DISK
            if timeout or disk:
                sp.run(["docker", "kill", name], capture_output=True)
                process.wait(120)
        seconds = round(time.time() - start, 1)
        state = sp.run(["docker", "inspect", "--format", "{{.State.OOMKilled}}", name], capture_output=True, text=True).stdout.strip()
        sp.run(["docker", "rm", "-fv", name], capture_output=True)
        with open(log, "rb") as handle:
            size = os.path.getsize(log)
            head = handle.read(MAX_LOG // 5) if size > MAX_LOG else b""
            handle.seek(max(0, size - (MAX_LOG if not head else MAX_LOG * 4 // 5)))
            output = (head + b"\n[...]\n" if head else b"") + handle.read()
        os.remove(log)
        sp.run(["chmod", "-R", "u+rwX", home], capture_output=True)
        shutil.rmtree(home, ignore_errors=True)
        rc = process.returncode
        if rc in (125, 126, 127) and output.lstrip().startswith(b"docker:"):
            raise RuntimeError(f"docker ends with {rc}: {output[:500]!r}")
        # bash gives a signal of its child as 128 + n.
        signal = rc - 128 if not timeout and not disk and 128 < rc < 160 else None
        return dict(rc=rc, signal=signal, timeout=timeout, disk=disk, oom_kills=int(state == "true"), seconds=seconds), output.decode(errors="replace")


def list_uses(place, kind, name, folder):
    """(uses, about). `name` is the namespace of R, the distribution of Python, or the programs of a tool."""
    os.makedirs(folder, exist_ok=True)
    if kind == "program":
        return [dict(name=f"program {p}", what="program", language="program", program=p) for p in name], {}
    script = f"Rscript --vanilla /survey/examples.R {name} /uses" if kind == "R" else f"python /survey/modules.py {name} /uses"
    state, output = place.run(script, 300, mounts=["-v", f"{folder}:/uses"])
    if state["rc"] != 0:
        return [], dict(list_error=output[-2000:])
    if kind == "R":
        with open(f"{folder}/index.tsv") as handle:
            uses = [dict(name=f"example {page}" + ("" if part == "plain" else f" ({part})"), what="example", language="R", file=file, page=page, part=part) for file, page, part in csv.reader(handle, delimiter="\t", quoting=csv.QUOTE_NONE)]
        with open(f"{folder}/description.tsv") as handle:
            about = dict(line.rstrip("\n").split("\t", 1) for line in handle)
        about["pages"] = int(about["pages"])
        suggests = {re.split(r"[\s(]", part.strip())[0] for part in (about.get("Suggests") or "").split(",")} - {""}
        for use in uses:
            with open(f"{folder}/{use['file']}", errors="replace") as handle:
                use["suggests"] = sorted(suggests & set(re.findall(r"[A-Za-z][\w.]*", handle.read())))
        return uses + [dict(name=f"library {name}", what="import", language="R", module=name)], about
    with open(f"{folder}/index.json") as handle:
        about = json.load(handle)
    uses = [dict(name=f"example {what}", what="docstring", language="python", file=file) for file, what in about.pop("examples")]
    uses += [dict(name=f"import {m}", what="import", language="python", module=m) for m in about["modules"]]
    uses += [dict(name=f"program {p}", what="program", language="program", program=p) for p in about["programs"]]
    return uses, about


def command_of(use):
    if use["what"] == "by hand":
        run = {"R": "Rscript --vanilla /facts/script.R", "python": "python /survey/recorder.py /by-hand/{file}", "program": "bash -euo pipefail /by-hand/{file}"}
        return run[use["language"]].format(file=use["file"])
    if use["what"] == "import" and use["language"] == "R":
        return f"Rscript --vanilla -e 'library({use['module']})'"
    if use["what"] == "import":
        return f"python /survey/recorder.py --import {use['module']}"
    if use["what"] == "program":
        return f"bash /survey/program.sh {use['program']}"
    return "Rscript --vanilla /facts/script.R" if use["language"] == "R" else f"python /survey/recorder.py /uses/{use['file']}"


def says_ok(output):
    """A progress bar on the other stream can stand before the word in the same line."""
    return re.search(r"(?:^|[^\w\s])OK\b", output, re.M) is not None


def run_use(place, use, folder, limit, network=False, memory="3500m"):
    facts = f"{place.work}/facts-{uuid.uuid4().hex}"
    os.mkdir(facts)
    mounts = ["-v", f"{facts}:/facts", "-e", "SURVEY_FACTS=/facts/facts", "-v", f"{folder}:/uses:ro"]
    if use["what"] == "by hand":
        mounts += ["-v", f"{HERE}/tests:/by-hand:ro"]
    if use["language"] == "R" and use["what"] != "import":
        source = f"{HERE}/tests/{use['file']}" if use["what"] == "by hand" else f"{folder}/{use['file']}"
        with open(f"{facts}/script.R", "wb") as out:
            for path in (f"{HERE}/recorder.R", source):
                with open(path, "rb") as part:
                    out.write(part.read() + b"\n")
    state, output = place.run(command_of(use), limit, network, memory, mounts)
    ok = state["rc"] == 0 and not state["timeout"]
    if use["what"] == "by hand":
        ok = ok and says_ok(output)
    result = state | dict(ok=ok, runnable=state["rc"] != NOT_RUNNABLE, out=output, facts=None if ok else facts_of(facts, use["language"]))
    shutil.rmtree(facts, ignore_errors=True)
    return result


def run_all(place, uses, folder, budget, limit, workers=WORKERS, **more):
    """Each result, or None for a use that did not start before the end of the budget."""
    end = time.time() + left(budget)

    def one(use):
        return run_use(place, use, folder, limit, **more) if time.time() < end else None
    with ThreadPoolExecutor(workers) as pool:
        return list(pool.map(one, uses))


def is_real(use):
    return use["what"] in ("by hand", "example", "docstring")


def ordered(uses, seed):
    """The import of each top module and the programs first, then the examples in the order of their proof: plain,
    `donttest`, `dontrun`. The other modules of Python and its docstrings take turns, because each of the two can use
    all the time. The order in each kind is random."""
    uses = sorted(uses, key=lambda use: use["name"])
    random.Random(seed).shuffle(uses)

    def place(use):
        if use["what"] == "import" and (use["language"] == "R" or "." not in use["module"]):
            return 0
        return {"program": 1}.get(use["what"], 2 + PARTS.index(use.get("part") or "plain"))
    seen, keys = {}, []
    for use in uses:
        kind = place(use), use["what"]
        seen[kind] = seen.get(kind, 0) + 1
        keys.append((kind[0], seen[kind]))
    return [use for _, use in sorted(zip(keys, uses), key=lambda pair: pair[0])]


def message_of(run):
    lines = run["out"].strip().splitlines()
    return causes.plain((run.get("facts") or {}).get("message") or "\n".join(lines[-2:]))


def experiment_of(d):
    """What a run with the network can show. One message can stand for many services, thus the host is a part of it,
    and a use with no name of a host stands for itself."""
    run = d["first"]
    host = causes.host_of(message_of(run)) or causes.host_of(run["out"])
    return message_of(run), host or (d["use"]["name"] if causes.NETWORK.search(run["out"]) else None)


def tried(done, key, run, group_of=lambda d: message_of(d["first"])):
    """Fills `key` of the failed uses with `run(uses)`. Many uses can have one failure, thus some of them stand for all.
    When one of those has another result, each other use of the group runs too. One use of each group comes first,
    because the time can end."""
    groups = {}
    for d in done:
        groups.setdefault(group_of(d), []).append(d)
    some = [group[i] for i in range(SAME) for group in groups.values() if len(group) > i]
    for d, result in zip(some, run(some)):
        d[key] = result
    others = [d for group in groups.values() if any(d[key] and d[key]["ok"] for d in group[:SAME]) for d in group[SAME:]]
    for d, result in zip(others, run(others) if others else []):
        d[key] = result


def heaviest(done):
    """The one use that gets the whole machine: of a package whose own examples stop at a limit two times, the first
    in the order of the parts. Without it, a package with only heavy examples has no proof."""
    def stopped(run):
        return run and (run["timeout"] or run.get("disk") or run["oom_kills"])
    some = [d for d in done if d["use"].get("part") in PARTS and stopped(d["first"]) and (not d["again"] or stopped(d["again"]))]
    return min(some, key=lambda d: PARTS.index(d["use"]["part"]), default=None)


def in_public_order(place, folder):
    """{page: (ok, message)} of the plain examples under the conditions of the public check: in its order, in
    one process, and with the network."""
    if left(1) == 0:
        return dict(pages={}, state=None)
    facts = f"{place.work}/facts-{uuid.uuid4().hex}"
    os.mkdir(facts)
    state, _ = place.run("Rscript --vanilla /survey/in-order.R /uses", left(2 * AGAIN_BUDGET), True, "12g",
                         ["-v", f"{facts}:/facts", "-e", "SURVEY_FACTS=/facts/facts", "-v", f"{folder}:/uses:ro"])
    pages = {}
    if os.path.exists(f"{facts}/facts"):
        with open(f"{facts}/facts", errors="replace") as handle:
            for line in handle:
                page, result, message = (line.rstrip("\n").split("\t", 2) + ["", ""])[:3]
                pages[page] = (result == "ok", message[:2000])
    shutil.rmtree(facts, ignore_errors=True)
    return dict(pages=pages, state=state)


def use_package(place, kind, name, tests, seed, folder):
    """Each use one time. Each that fails, one more time. Each that fails again, one time with the network. The
    plain examples of R that still fail, one time as the public check runs them."""
    uses, about = list_uses(place, kind, name, folder)
    by_hand = [dict(name=f"by hand {file}", what="by hand", language=LANGUAGE[file.rsplit(".", 1)[1]], file=file) for file in tests]
    uses = ordered(uses, seed)
    results = [run_use(place, use, folder, LIMIT_BY_HAND, memory="12g") for use in by_hand] + run_all(place, uses, folder, BUDGET, LIMIT)
    done = [dict(use=use, first=first, again=None, with_network=None, in_order=None) for use, first in zip(by_hand + uses, results) if first]
    failed = [d for d in done if not d["first"]["ok"] and d["first"]["runnable"]]
    # More time and memory, thus a slow machine is no reason of a failure.
    tried(failed, "again", lambda some: run_all(place, [d["use"] for d in some], folder, AGAIN_BUDGET, LIMIT_AGAIN, 2, memory="6g"))
    waiting = [d for d in failed if not (d["again"] and d["again"]["ok"])]
    # As the first run, thus only the network is different. No other step of the survey can give this fact later.
    tried(waiting, "with_network", lambda some: run_all(place, [d["use"] for d in some], folder, NETWORK_BUDGET, LIMIT_AGAIN, network=True), experiment_of)
    waiting = [d for d in failed if d["use"].get("part") == "plain" and not (d["again"] and d["again"]["ok"])]
    if waiting:
        order = in_public_order(place, folder)
        about["in_order"] = order["state"]
        for d in waiting:
            d["in_order"] = order["pages"].get(d["use"]["page"])
    if left(LIMIT_BY_HAND) == LIMIT_BY_HAND and (heavy := heaviest(done)):
        heavy["again"] = run_use(place, heavy["use"], folder, LIMIT_BY_HAND, memory="12g")
    calls = f"{folder}/calls.tsv"
    if os.path.exists(calls):
        with open(calls, "rb") as source, gzip.open(f"{folder}/calls.tsv.gz", "wb") as copy:
            shutil.copyfileobj(source, copy)
    parts = {}
    for use in by_hand + uses:
        what = use.get("part") or use["what"]
        parts[what] = parts.get(what, 0) + 1
    return done, about | dict(uses=len(by_hand) + len(uses), ran=len(done), parts=parts)
