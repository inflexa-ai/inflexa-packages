"""large.py <list.tsv> <count> <status file> <folder> [--workers <n>] [--alone-only]

Installs each of the first <count> packages of the list into an empty project, <n> at the same time, and after that into
one large project, one after the other. Runs on macOS, and `large_step.py` does each part in Docker.

The volume has the only record of what is done: `alone/<id>/record.json` and `state.json`. A file `stop` in <folder>
ends the run after the packages that run now. `curve.jsonl` there is a copy of the numbers for the page.
"""
import argparse
import fcntl
import json
import os
import re
import subprocess as sp
import sys
import threading
import time
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, nullcontext

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import causes  # noqa: E402

VOLUME = "inflexa-packages-1000-large"
ROOT = f"/var/lib/docker/volumes/{VOLUME}/_data"
DRIVER = "inflexa-packages-1000-large-driver"
# One limit of memory for all containers of the survey, thus the kernel never stops a container of another lane for us.
CGROUP = "/inflexa-packages-1000"
# GiB. The user keeps 30, thus a package does not start when it can go below that.
TELL, STOP, STOP_IN_STEP = 40, 33, 30
EVERY = 100
MAX_USES = 6
MAX_FAULTS = 3
# GiB. A known peak gets a part more, because it is of another run. 8 of 10 packages of the calibration stay below 2.6.
MORE, LEAST, UNKNOWN = 1.15, 0.5, 2.6
# GiB for a check, which has three uses at the same time.
CHECK = 5
# The levels of `kern.memorystatus_vm_pressure_level`. The used swap says nothing, because pages stay in it for days.
WARNING, CRITICAL = 2, 4
# Seconds until a stop shows in the level, and how often the pressure can stop one package before it has no result.
REST, MAX_STOPS = 30, 2
# Waits for a new hour of GitHub for one package. One package can need more than the requests of an hour.
MAX_LIMITS = 1
# Requests to GitHub that one install can need.
GITHUB_LEAST = 20
PRESSED = "stopped by the pressure"
LIMIT_OF_THE_MAC = ("memory", "time", "machine", "harness", "disk")
REAL = ("example", "docstring")


def decide(free_gb, in_step=False):
    """go, tell, or stop."""
    if free_gb < (STOP_IN_STEP if in_step else STOP):
        return "stop"
    return "tell" if free_gb < TELL and not in_step else "go"


def wanted(alone):
    """The names of the uses that passed alone: the test by hand, then examples, then imports and programs."""
    good = [u for u in (alone or {}).get("uses", []) if u["state"] == "ok" and not u.get("met")]
    good.sort(key=lambda u: 0 if u["what"] == "by hand" else 1 if u["what"] in REAL else 2)
    return [u["name"] for u in good[:MAX_USES]]


def outcome(alone, here):
    if here["state"] != "installs":
        if (here["cause"] or {}).get("kind") in LIMIT_OF_THE_MAC:
            return "not measured"
        if not alone or alone["state"] == "not measured":
            return "no result alone"
        return "cannot join" if alone["state"] == "installs" else "does not install alone too"
    if not alone or alone["state"] == "not measured":
        return "no result alone"
    if alone["state"] != "installs":
        return "installs only here"
    same = alone["installed"]["version"] == here["version"]
    if here["failed"]:
        return "fails only here" if same else "another version, and it fails"
    if not here["ran"]:
        return "installs, and no use passed alone"
    return "works" if same else "works, in another version"


def plain(name):
    return re.sub(r"[-_.]+", "-", name.removeprefix("pypi:")).lower()


def moves(old, new, result):
    """Each package with another version or with none, and if the result of the install names it."""
    named = {plain(p["to"]["name"]) for p in result.get("changed") or []} | {plain(p["name"]) for p in result.get("left") or []}
    return [dict(name=n, before=v, after=new.get(n), silent=plain(n) not in named) for n, v in sorted(old.items()) if new.get(n) != v]


def first_bad(good, bad, is_bad):
    """The first bad step after `good`, when `bad` is a bad one."""
    while bad - good > 1:
        middle = (good + bad) // 2
        if is_bad(middle):
            bad = middle
        else:
            good = middle
    return bad


def is_check(done, count):
    return done % EVERY == 0 or done == count


def save(path, state):
    text = json.dumps(state)
    with open(f"{path}.new", "w") as handle:
        handle.write(text)
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(f"{path}.new", path)


# ---- the loop on macOS

def free_gb():
    state = os.statvfs("/System/Volumes/Data")
    return state.f_bavail * state.f_frsize / 2**30


def need_of(peaks, name, part):
    """GiB for a part of a package. `peaks` has [install, uses] of an earlier run, for example of the one on GitHub."""
    if name not in peaks:
        return UNKNOWN
    return max(LEAST, peaks[name][0 if part == "install" else 1] * MORE)


class Budget:
    """A part waits until its need fits into the rest. A smaller one that fits goes on beside it, but nothing
    passes a part that waited longer than `patience`. A part that needs more than all waits until nothing else runs. The limit of the cgroup holds when a need is wrong."""

    def __init__(self, total, patience=1200):
        self.total, self.patience, self.used, self.waiting, self.changed = total, patience, 0, [], threading.Condition()

    def fits(self, me):
        first = min(self.waiting)
        return self.used + me[1] <= self.total + 1e-9 and (first is me or time.time() - first[0] < self.patience)

    @contextmanager
    def of(self, need):
        need = min(need, self.total)
        with self.changed:
            me = (time.time(), need, threading.get_ident())
            self.waiting.append(me)
            self.changed.wait_for(lambda: self.fits(me))
            self.waiting.remove(me)
            self.used += need
            self.changed.notify_all()
        try:
            yield
        finally:
            with self.changed:
                self.used = round(self.used - need, 6)
                self.changed.notify_all()


def pressure_level():
    return int(sp.run(["sysctl", "-n", "kern.memorystatus_vm_pressure_level"], capture_output=True, text=True, check=True).stdout)


def swapouts_gb():
    """What macOS wrote into the swap since its start. Only the growth says something."""
    text = sp.run(["vm_stat"], capture_output=True, text=True, check=True).stdout
    return int(re.search(r"Swapouts: +(\d+)", text)[1]) * int(re.search(r"page size of (\d+)", text)[1]) / 2**30


def is_good_token(token):
    """Only a fine-grained one. The token of `gh` can write to each repository of its user."""
    return not token or token.startswith("github_pat_")


def github():
    """(the requests that this address still has, the time when it gets new ones). This question costs none."""
    token = os.environ.get("GITHUB_TOKEN")
    question = urllib.request.Request("https://api.github.com/rate_limit", headers={"Authorization": f"Bearer {token}"} if token else {})
    with urllib.request.urlopen(question, timeout=30) as answer:
        core = json.load(answer)["resources"]["core"]
    return core["remaining"], core["reset"]


def is_limited(answer):
    cause = (answer or {}).get("cause")
    return causes.GITHUB_LIMIT == (cause.get("key") if isinstance(cause, dict) else cause)


class Workers:
    """How many empty projects run at the same time."""

    def __init__(self, count):
        self.count, self.active, self.changed = count, 0, threading.Condition()

    def less(self):
        with self.changed:
            self.count = max(1, self.count - 1)

    @contextmanager
    def turn(self):
        with self.changed:
            self.changed.wait_for(lambda: self.active < self.count)
            self.active += 1
        try:
            yield
        finally:
            with self.changed:
                self.active -= 1
                self.changed.notify_all()


class Run:
    """The slot `large` has the large project, and each slot `alone-<n>` has one empty project at a time."""

    def __init__(self, status, folder, free=free_gb, memory=5.5, peaks=None, pressure=pressure_level):
        self.budget, self.peaks, self.pressure, self.level, self.next_stop = Budget(memory), peaks or {}, pressure, 1, 0
        # {slot: (start, name)} of the packages, the slots with a live process, and the ones that the pressure stops.
        self.running, self.live, self.marked = {}, set(), set()
        self.status, self.folder, self.free = status, folder, free
        self.lock, self.told, self.ended, self.faults = threading.Lock(), None, threading.Event(), 0

    def tell(self, text):
        """One line for Linus, and only when its kind changes. The first reason of a stop stays."""
        with self.lock:
            kind = text.split(":", 1)[0]
            if self.told != kind and not (self.told or "").startswith("needs-decision"):
                self.told = kind
                with open(self.status, "w") as handle:
                    handle.write(text + "\n")

    def end(self, text):
        self.tell(text)
        self.ended.set()

    def may_start(self, what):
        if self.ended.is_set():
            return False
        free = self.free()
        if os.path.exists(f"{self.folder}/stop"):
            self.end(f"working: the run waits before {what}, because the file `stop` is there")
        elif decide(free) == "stop":
            self.end(f"needs-decision: disk: {free:.0f} GB are free, thus the run stopped before {what}")
        elif decide(free) == "tell":
            self.tell(f"working: low disk: {free:.0f} GB are free at {what}. The run goes on, and it stops below {STOP} GB")
        return not self.ended.is_set()

    def look(self, level, now):
        """Level 2: one worker less. Level 4: the newest package stops too, and it runs again later."""
        rose, changed, self.level = level >= WARNING > self.level, level != self.level, level
        newest = None
        if level >= CRITICAL and now >= self.next_stop:
            with self.lock:
                newest = max(self.live & set(self.running) - self.marked, key=lambda slot: self.running[slot][0], default=None)
                if newest:
                    self.marked.add(newest)
                    self.next_stop = now + REST
        if rose or newest:
            self.turns.less()
        if changed or newest:
            self.write(part="pressure", id=self.running.get(newest, (0, None))[1], level=level, workers=self.turns.count)

    def package(self, slot, part, line, commands, what, turn, limits=MAX_LIMITS):
        """The answer of `measure`, and one more try when the pressure stopped it. None when the run ends. After
        `limits` waits for GitHub, the limit is the answer."""
        stops = waits = 0
        while stops < MAX_STOPS:
            with turn():
                while self.level >= CRITICAL and not self.ended.is_set():
                    self.ended.wait(1)
                if not self.may_start(what):
                    return None
                with self.lock:
                    self.running[slot] = (time.time(), line[0])
                before, workers, start = self.free(), self.turns.count, time.time()
                answer = self.measure(slot, part, line, commands, what)
                with self.lock:
                    self.running.pop(slot)
                    self.marked.discard(slot)
            if answer == PRESSED:
                stops += 1
            elif is_limited(answer) and waits < limits:
                waits += 1
                self.write(part="github", id=line[0])
                self.wait_for_github()
            else:
                return answer and answer | dict(workers=workers, wall=round(time.time() - start), mac_before=round(before, 2), mac_after=round(self.free(), 2))
        return self.ask(slot, "failed", json.dumps(line), part, f"the memory of the Mac was critical {MAX_STOPS} times", what=what)

    def wait_for_github(self):
        """Until the next hour of GitHub, one time."""
        try:
            remaining, reset = github()
        except OSError:
            remaining, reset = 0, time.time() + 3600
        if remaining < GITHUB_LEAST:
            self.ended.wait(max(5, reset - time.time() + 5))

    def step(self, slot, *arguments):
        """(the answer of `large_step.py`, why it has none)."""
        log_path = f"{self.folder}/{slot}.log"
        command = ["bell-labs", "permit", "--key", f"survey-{slot.split('-')[0]}", "--", "docker", "run", "--label", f"survey-driver=large-{slot}", "--cgroup-parent", CGROUP, "--rm",
                   "--user", "1000:1000", "--group-add", "0", "--cgroupns", "host", "-v", "/sys/fs/cgroup:/sys/fs/cgroup:ro", "-v", "/var/run/docker.sock:/var/run/docker.sock",
                   "-v", f"{ROOT}:{ROOT}", "-e", f"SURVEY_ROOT={ROOT}", "-e", f"SURVEY_LABEL=survey=large-{slot}", "-e", f"SURVEY_CGROUP={CGROUP}",
                   # Its name only, thus the value is in no log. The product gives it to `plan` and to no other step.
                   "-e", "GITHUB_TOKEN", "-e", "CPU_COUNT", f"{DRIVER}:1",
                   "python3", "-I", f"{ROOT}/code/survey/large_step.py", *arguments]
        reason = None
        with open(log_path, "w") as log:
            process = sp.Popen(command, stdout=log, stderr=sp.STDOUT)
            with self.lock:
                self.live.add(slot)
            while process.poll() is None:
                time.sleep(5)
                if not reason and (reason := "disk" if decide(self.free(), True) == "stop" else "pressure" if slot in self.marked else None):
                    # A command that waits for its permit has no container yet.
                    process.terminate()
                    stop_containers(slot)
            with self.lock:
                self.live.discard(slot)
        if process.returncode != 0:
            stop_containers(slot)
        with open(log_path, errors="replace") as log:
            lines = log.read().splitlines()
        answer = next((json.loads(line[6:]) for line in reversed(lines) if line.startswith("LARGE ")), None)
        return (None, reason) if reason else (answer, None if answer else f"exit code {process.returncode}: {' '.join(lines[-3:])[-400:]}")

    def ask(self, slot, *arguments, what):
        """The answer, or None after the end of the run."""
        answer, why = self.step(slot, *arguments)
        if why == "disk":
            self.end(f"needs-decision: disk: less than {STOP_IN_STEP} GB were free in {what}, thus the run stopped. This package has no result")
        elif why:
            self.end(f"needs-decision: the harness failed in {what}: {why}")
        return None if why else answer

    def measure(self, slot, part, line, commands, what, whole=False):
        """The answer of the last command. A fault of the harness is a record too, and three in a row end the run."""
        answer = None
        for command in commands:
            with self.budget.of(self.budget.total if whole else max(need_of(self.peaks, line[0], c) for c in ("install", "uses")) if command == "step" else need_of(self.peaks, line[0], command)):
                answer, why = self.step(slot, command, json.dumps(line))
            if why == "disk":
                self.end(f"needs-decision: disk: less than {STOP_IN_STEP} GB were free in {what}, thus the run stopped. This package has no result")
                return None
            if why == "pressure":
                return PRESSED
            if why:
                with self.lock:
                    self.faults += 1
                if self.faults >= MAX_FAULTS:
                    self.end(f"needs-decision: the harness failed {MAX_FAULTS} times in a row, the last time in {what}: {why}")
                    return None
                return self.ask(slot, "failed", json.dumps(line), part, why, what=what)
        with self.lock:
            self.faults = 0
        if answer.get("oom") and part == "alone" and not whole:
            return self.measure(slot, part, line, commands, what, whole=True)
        return answer

    def write(self, **numbers):
        with self.lock, open(f"{self.folder}/curve.jsonl", "a") as curve:
            curve.write(json.dumps(numbers | dict(at=round(time.time()), swapouts=round(swapouts_gb(), 3), load=round(os.getloadavg()[0], 1))) + "\n")
            print(json.dumps({k: numbers.get(k) for k in ("part", "id", "outcome", "result", "seconds", "mac_after")}), flush=True)

    def main(self, lines, count, workers=2, alone_only=False):
        lines = lines[:count]
        stop_leftovers()
        done = self.ask("large", "done", what="the start")
        if done is None:
            return
        ready = {line[0]: threading.Event() for line in lines}
        for name in set(done["alone"]) & set(ready):
            ready[name].set()
        slots, self.turns, first, finished = [f"alone-{i}" for i in range(max(1, workers))], Workers(max(1, workers)), swapouts_gb(), threading.Event()
        later = []

        def alone(line, limits=0):
            with self.lock:
                slot = slots.pop()
            answer = self.package(slot, "alone", line, ("install", "uses"), f"{line[0]} alone", self.turns.turn, limits)
            with self.lock:
                slots.append(slot)
            if is_limited(answer) and not limits:
                self.write(part="github", id=line[0])
                later.append(line)
            elif answer:
                self.write(part="alone", **answer)
                ready[line[0]].set()

        def watch():
            try:
                while not finished.wait(5):
                    self.look(self.pressure(), time.time())
            except Exception as error:  # noqa: BLE001 - without this thread, nothing protects the Mac
                self.end(f"needs-decision: the harness cannot read the memory pressure: {error}")

        self.level = 1
        threading.Thread(target=watch, daemon=True).start()

        def all_alone():
            with ThreadPoolExecutor(workers) as pool:
                for one in [pool.submit(alone, line) for line in lines if not ready[line[0]].is_set()]:
                    one.result()
            # One after the other, thus each one has the requests of a complete hour.
            for line in later:
                alone(line, MAX_LIMITS)

        if workers:
            with ThreadPoolExecutor(1) as beside:
                waiting = beside.submit(all_alone)
                if not alone_only:
                    self.large(lines, done, ready, count)
                waiting.result()
        else:
            self.large(lines, done, ready, count, lambda line: alone(line, MAX_LIMITS))
        finished.set()
        self.write(part="batch", id=f"to {count}", workers=workers, workers_at_the_end=self.turns.count, swapped_out_gb=round(swapouts_gb() - first, 3))

    def large(self, lines, done, ready, count, alone=None):
        finished = {p["id"] for p in done["packages"]}
        for number, line in enumerate(lines, 1):
            name = line[0]
            if name not in finished:
                if alone and not ready[name].is_set():
                    alone(line)
                while not ready[name].wait(1):
                    if self.ended.is_set():
                        return
                answer = self.package("large", "large", line, ("step",), f"package {number} ({name}) of the large project", nullcontext)
                if not answer:
                    return
                self.write(part="large", number=number, **answer)
            if is_check(number, count) and number > done["checked"] and not self.check(number):
                return

    def check(self, number):
        at, broke = 0, []
        while at is not None:
            start = time.time()
            with self.budget.of(CHECK):
                answer = self.ask("large", "check", str(number), str(at), what=f"the check after {number} packages")
            if not answer:
                return False
            self.write(part="check", number=number, id=f"from {at}", seconds=round(time.time() - start), ran=answer.get("ran"), next=answer["next"])
            at, broke = answer["next"], broke + answer["broke"]
        for name in broke:
            with self.budget.of(CHECK):
                by = self.ask("large", "culprit", name, what=f"the search for what broke {name}")
            if not by:
                return False
            self.write(part="broke", number=number, id=name, **by)
        return self.ask("large", "checked", str(number), what="the end of a check") is not None


def stop_containers(slot):
    """The driver has a label of its own, because a step stops its containers at a time limit and goes on."""
    for label in ("survey-driver", "survey"):
        names = sp.run(["docker", "ps", "-aq", "--filter", f"label={label}=large-{slot}"], capture_output=True, text=True).stdout.split()
        if names:
            sp.run(["docker", "rm", "-fv", *names], capture_output=True)


def stop_leftovers():
    """The containers of a run that died, for example with the Mac. They would write beside the new run."""
    labels = sp.run(["docker", "ps", "-a", "--format", '{{.Label "survey-driver"}} {{.Label "survey"}}'], capture_output=True, text=True).stdout.split()
    for label in sorted(set(labels)):
        if re.fullmatch(r"large-(large|alone-\d+)", label):
            stop_containers(label.removeprefix("large-"))


def read_list(path):
    with open(path) as handle:
        lines = [(line.rstrip("\n").split("\t") + [""] * 4)[:4] for line in handle if line.strip()]
    assert len({line[0] for line in lines}) == len(lines)
    return lines


if __name__ == "__main__":
    arguments = argparse.ArgumentParser()
    arguments.add_argument("list")
    arguments.add_argument("count", type=int)
    arguments.add_argument("status")
    arguments.add_argument("folder")
    arguments.add_argument("--workers", type=int, default=2, help="0: each empty project comes directly before its step of the large one")
    arguments.add_argument("--alone-only", action="store_true")
    arguments.add_argument("--memory", type=float, default=10, help="GiB for all containers of the survey, as the cgroup has it")
    arguments.add_argument("--peaks", help="a JSON file {id: [GiB of the install, GiB of the uses]}")
    given = arguments.parse_args()
    known = {}
    if given.peaks:
        with open(given.peaks) as of_peaks:
            known = json.load(of_peaks)
    if not is_good_token(os.environ.get("GITHUB_TOKEN")):
        sys.exit("GITHUB_TOKEN is no fine-grained token, thus the run does not start")
    # A start stops the containers of a dead run, thus a second run beside a live one would stop it.
    only_one = open(f"{given.folder}/lock", "w")  # noqa: SIM115 - the lock lives as long as the process
    fcntl.flock(only_one, fcntl.LOCK_EX | fcntl.LOCK_NB)
    Run(given.status, given.folder, memory=given.memory, peaks=known).main(read_list(given.list), given.count, given.workers, given.alone_only)
