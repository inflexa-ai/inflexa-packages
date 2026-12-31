"""one.py <base> <out> <id> <flag> <request> [<extra arguments>] [<options>]: one package, from its install to its uses.

Options, separated by `;`: `seq=<name>` puts it into the project of a sequence, and `fault=no-network`,
`fault=time:<seconds>`, `fault=memory:<limit>` make a fault. `python-in-r=repaired` runs the uses with the repair of F1. Writes `<out>/<id>/record.json` and the logs.
"""
import glob
import gzip
import json
import os
import re
import shutil
import signal
import subprocess as sp
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import causes  # noqa: E402
import use as uses  # noqa: E402
import verdict  # noqa: E402

REPO = os.path.dirname(HERE)
WHO = f"{os.getuid()}:{os.getgid()}"
SOLVE_LIMIT, LIMIT, MAX_WAYS = 900, 3600, 3
KIND = {"--cran": "R", "--bioc": "R", "--github": "R", "--pypi": "python", "--tool": "program", "--conda": "python"}
SAFE = r"[A-Za-z0-9][A-Za-z0-9._+-]*"


def tree(root):
    return sorted(os.path.relpath(os.path.join(d, n), root) for d, ds, fs in os.walk(root) for n in ds + fs)


def size_of(root):
    """The bytes on the disk. A file with two names counts one time."""
    seen, total = set(), 0
    for folder, _, files in os.walk(root):
        for name in files:
            state = os.lstat(os.path.join(folder, name))
            if state.st_ino not in seen:
                seen.add(state.st_ino)
                total += state.st_blocks * 512
    return total


class Meter:
    """The memory and the kills of each stage from the cgroups, the download from the bridge of Docker, the disk."""

    def __init__(self):
        self.stage, self.alive, self.of = "start", {}, {}
        self.free = self.least = shutil.disk_usage("/").free
        self.events = sp.Popen(["docker", "events", "--filter", "type=container", "--filter", "event=start", "--filter", "event=die", "--filter", "event=oom",
                                "--format", "{{.Action}} {{.ID}}"], stdout=sp.PIPE, text=True)
        threading.Thread(target=self.listen, daemon=True).start()
        threading.Thread(target=self.sample, daemon=True).start()

    def at(self, stage):
        self.stage = stage

    def entry(self, stage):
        return self.of.setdefault(stage, dict(memory=0, with_file_cache=0, oom_kills=0))

    def listen(self):
        for line in self.events.stdout:
            action, name = line.split()
            if action == "start":
                self.alive[name] = self.stage
            elif action == "oom":
                self.entry(self.alive.get(name, self.stage))["oom_kills"] += 1
            else:
                self.alive.pop(name, None)

    def sample(self):
        while True:
            total = {}
            for name, stage in list(self.alive.items()):
                for folder in (f"/sys/fs/cgroup/system.slice/docker-{name}.scope", f"/sys/fs/cgroup/docker/{name}"):
                    try:
                        with open(f"{folder}/memory.stat") as handle:
                            stat = dict(line.split() for line in handle)
                        with open(f"{folder}/memory.peak") as handle:
                            peak = int(handle.read())
                    except (OSError, ValueError):
                        continue
                    now, cached = total.get(stage, (0, 0))
                    total[stage] = (now + int(stat["anon"]) + int(stat["shmem"]), cached + peak)
            for stage, (memory, cached) in total.items():
                entry = self.entry(stage)
                entry["memory"], entry["with_file_cache"] = max(entry["memory"], memory), max(entry["with_file_cache"], cached)
            self.least = min(self.least, shutil.disk_usage("/").free)
            time.sleep(0.5)

    @staticmethod
    def downloaded():
        # To the containers, thus the bytes that the bridge sends.
        with open("/sys/class/net/docker0/statistics/tx_bytes") as handle:
            return int(handle.read())


class Package:
    def __init__(self, base, results, name, flag, request, extra="", options=""):
        self.base, self.name, self.flag, self.request, self.extra = base, name, flag, request, extra.split()
        self.options = dict(part.split("=", 1) for part in options.split(";") if part)
        self.out = f"{results}/{name}"
        self.sequence = self.options.get("seq")
        self.work = f"{os.environ['WORK']}/{name}"
        self.fault, _, self.fault_value = self.options.get("fault", "").partition(":")
        os.makedirs(self.work)
        os.makedirs(self.out)
        self.plain_name = name.split("+")[0]
        data = f"{HERE}/data/{name}.R"
        if os.path.exists(data):
            with open(data) as code:
                self.extra += ["--data", f"r-{request.lower()}={code.read()}"]
        self.meter = Meter()
        self.claims, self.asked, self.count = [], [], 0

    # ---- the install

    def install(self, project, flag, request, extra):
        """One run of the product script."""
        self.count += 1
        folder = f"{self.out}/install-{self.count}"
        os.makedirs(folder)
        command = [f"{REPO}/scripts/project-install.sh", "--json", "--project", project, "--base", self.base, "--cache", f"{self.work}/cache-{self.count}",
                   "--provisioner-image", os.environ["PROVISIONER_IMAGE"], "--runtime-image", os.environ["RUNTIME_IMAGE"], flag, request, *extra]
        if self.claims:
            with open(f"{self.work}/claims.json", "w") as handle:
                json.dump(dict(schema=1, attestations=self.claims), handle)
            command += ["--attestations", f"{self.work}/claims.json"]
        environment = os.environ | {"PATH": f"{HERE}/bin:{os.environ['PATH']}", "SURVEY_MEMORY": "14g"}
        limit = LIMIT
        if self.fault == "no-network":
            environment |= {name: "http://127.0.0.1:9" for name in ("HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy")}
        elif self.fault == "time":
            limit = int(self.fault_value)
        elif self.fault == "memory":
            environment["SURVEY_BUILD_MEMORY"] = self.fault_value
        start, steps, stopped = time.time(), [], None
        before, had = self.meter.downloaded(), {stage: dict(entry) for stage, entry in self.meter.of.items()}
        with open(f"{folder}/result.json", "wb") as out, gzip.open(f"{folder}/log.gz", "wt") as log:
            process = sp.Popen(command, stdout=out, stderr=sp.PIPE, text=True, errors="replace", start_new_session=True, env=environment)

            def read():
                for line in process.stderr:
                    now = time.time() - start
                    if line.startswith("project-install: ") and (len(line.split()) == 2 or "check on the ready base" in line):
                        steps.append((line.split()[1], now))
                        self.meter.at(steps[-1][0])
                    log.write(f"{now:7.1f} {line}")

            reader = threading.Thread(target=read)
            reader.start()
            while process.poll() is None:
                time.sleep(1)
                now = time.time() - start
                if stopped:
                    if now - stopped["at"] > 60:
                        sp.run("docker ps -q | xargs -r docker kill", shell=True)
                elif now > limit:
                    stopped = dict(reason=f"more than {limit} seconds", at=now)
                elif steps and steps[-1][0] in ("plan", "lock") and now - steps[-1][1] > SOLVE_LIMIT:
                    stopped = dict(reason=f"`{steps[-1][0]}` more than {SOLVE_LIMIT} seconds", at=now)
                if stopped and stopped["at"] == now:
                    os.killpg(process.pid, signal.SIGTERM)
            reader.join()
        total = time.time() - start
        self.meter.at("between")
        ends = [at for _, at in steps[1:]] + [total]
        kills = {stage: entry["oom_kills"] - had.get(stage, {}).get("oom_kills", 0) for stage, entry in self.meter.of.items()}
        with open(f"{folder}/result.json") as handle:
            text = handle.read()
        try:
            result = json.loads(text) if text.strip() else None
        except ValueError:
            result = None
        # The script checks on the ready base first, and that check does not end an install.
        return dict(folder=folder, flag=flag, request=request, extra=extra, rc=process.returncode, seconds=round(total, 1), stopped=stopped,
                    step=steps[-1][0] if steps else "start", steps=[(name, round(end - at, 1)) for (name, at), end in zip(steps, ends)],
                    downloaded=self.meter.downloaded() - before, oom_kills={s: n for s, n in kills.items() if n}, result=result)

    def attempt(self, project, flag, request, extra):
        """An install, with the answers of a test person. Nobody uses the packages: the machine ends after the test."""
        run = self.install(project, flag, request, extra)
        for _ in range(5):
            packages = (run["result"] or {}).get("packages") or []
            if run["rc"] != 6 or not packages:
                break
            self.asked.append([dict(name=p["name"], license=p.get("license"), reason=p.get("reason"), detail=p.get("detail")) for p in packages])
            new = [dict(ecosystem=p["ecosystem"], name=p["name"], license_sha256=p["license_sha256"], claim="license-permits-use",
                        person="test-person", date=time.strftime("%Y-%m-%d", time.gmtime())) for p in packages]
            self.claims += [c for c in new if c not in self.claims]
            seconds = run["seconds"]
            run = self.install(project, flag, request, extra)
            run["seconds_with_questions"] = round(seconds + run["seconds"], 1)
        run["cause"] = None
        if run["rc"] != 0:
            with gzip.open(f"{run['folder']}/log.gz", "rt") as handle:
                lines = [re.sub(r"^ *\d+\.\d ", "", line) for line in handle]
            # Only the last build, because the rounds before it have a repair.
            last = max((i for i, line in enumerate(lines) if line.startswith("project-install: ")), default=0)
            run["cause"] = causes.of_install(run | dict(log="".join(lines[last:])[-400_000:]), self.tested())
        run["project_after"] = tree(project)[:20] if run["rc"] else None
        run["log"] = os.path.relpath(f"{run.pop('folder')}/log.gz", self.out)
        return run

    def tested(self):
        return self.request.split("@")[0].rstrip("/").split("/")[-1]

    def new_project(self):
        project = f"{self.work}/project-{self.count + 1}"
        os.makedirs(project)
        return project

    def way_out(self, run):
        """The arguments that the result names, or None. Each part has a strict form, and nothing goes to a shell."""
        result, extra = run["result"] or {}, run["extra"]
        repair = rf"r-{SAFE}=(?:library:{SAFE}|package:r-{SAFE}|script)"
        candidates = [c for c in result.get("candidates") or [] if isinstance(c, str) and re.fullmatch(repair, c)]
        if candidates:
            all_repairs = [c for c in result.get("repairs") or [] if isinstance(c, str) and re.fullmatch(repair, c)] + candidates[:1]
            new = [part for c in all_repairs if c not in extra for part in ("--repair", c)]
            return (run["flag"], run["request"], extra + new) if new else None
        hint = (result.get("conflict") or {}).get("hint") or ""
        if found := re.search(rf"request `({SAFE}(?: ?[<>=!~][^`]*)?)` in `\[(tools\.dependencies|dependencies|pypi-dependencies)\]`", hint):
            return {"dependencies": "--conda", "tools.dependencies": "--tool", "pypi-dependencies": "--pypi"}[found[2]], found[1], extra
        return None

    # ---- the uses

    def versions(self, place):
        """{conda or pypi name: version} of the two prefixes."""
        found = {}
        for prefix in reversed(place.prefix.values()):
            for path in glob.glob(f"{prefix}/lib/python3.*/site-packages/*.dist-info"):
                name, _, version = os.path.basename(path)[:-len(".dist-info")].rpartition("-")
                found[f"pypi:{causes.normal(name)}"] = version
            for path in glob.glob(f"{prefix}/conda-meta/*.json"):
                name, version, _ = os.path.basename(path)[:-5].rsplit("-", 2)
                found[name] = version
        return found

    def name_of(self, place, flag, request):
        """(what `use_package` tests, the conda or pypi name) of the request."""
        if KIND[flag] == "R":
            wanted = self.tested()
            if flag == "--github":
                with open(f"{place.generation}/project.toml") as handle:
                    known = re.findall(r'^"?(r-[^"= ]+)"? *=', handle.read(), re.M)
                old = {name for package in self.earlier for name in [package["conda"]]}
                wanted = next((name[2:] for name in known if name not in old), wanted)
            library = f"{place.prefix['default']}/lib/R/library"
            namespace = next((n for n in sorted(os.listdir(library)) if n.lower() == wanted.lower()), None)
            return namespace, f"r-{wanted.lower()}"
        name = re.split(r"[\s<>=!~\[]", request)[0]
        if KIND[flag] == "python":
            return name, f"pypi:{causes.normal(name)}"
        programs = []
        for path in glob.glob(f"{place.prefix['tools']}/conda-meta/{name}-*.json"):
            if os.path.basename(path)[:-5].rsplit("-", 2)[0] == name:
                with open(path) as handle:
                    files = json.load(handle).get("files") or []
                programs = sorted(f[4:] for f in files if re.fullmatch(r"bin/[\w.+-]+", f))
        return programs, name

    def try_uses(self, run, project):
        generation = f"{project}/{(run['result']['path']).rsplit('/', 1)[-1]}"
        shutil.copy(f"{generation}/project.toml", self.out)
        with open(f"{generation}/project.lock", "rb") as lock, gzip.open(f"{self.out}/project.lock.gz", "wb") as copy:
            shutil.copyfileobj(lock, copy)
        self.meter.at("use")
        place = uses.Place(self.work, self.base, generation, os.environ["RUNTIME_IMAGE"], WHO)
        place.materialize()
        if self.options.get("python-in-r") == "repaired":
            place.show_python_to_r()
        versions = self.versions(place)
        name, conda = self.name_of(place, run["flag"], run["request"])
        found = dict(name=name if isinstance(name, str) else self.request, conda=conda, version=versions.get(conda) or versions.get(conda.removeprefix("pypi:")),
                     disk=size_of(generation), built=sorted(os.path.basename(p) for p in glob.glob(f"{generation}/custom-pkgs/*/*") if p.endswith((".conda", ".tar.bz2"))))
        folder = f"{self.work}/uses"
        tests = sorted(n for n in os.listdir(f"{HERE}/tests") if n.rsplit(".", 1)[0] == self.name) \
            or sorted(n for n in os.listdir(f"{HERE}/tests") if n.rsplit(".", 1)[0] == self.plain_name)
        if not name and KIND[run["flag"]] != "program":
            return found | dict(error="the environment does not have the requested package"), [], place, versions, folder
        done, about = uses.use_package(place, KIND[run["flag"]], name, tests, self.name, folder)
        with open(os.environ["PUBLIC"]) as handle:
            public = json.load(handle).get(found["name"]) if KIND[run["flag"]] == "R" and run["flag"] != "--github" else None

        def version_of(package):
            return versions.get(f"r-{str(package).lower()}") or versions.get(f"pypi:{causes.normal(package)}") or (versions.get("r-base") if package in causes.OF_R else None)
        verdict.of_uses(done, about, public, found["name"], found["version"], version_of)
        for name in ("calls.tsv.gz",):
            if os.path.exists(f"{folder}/{name}"):
                shutil.copy(f"{folder}/{name}", self.out)
        return found | dict(about={k: v for k, v in about.items() if k != "modules"}, public=public, automatic=verdict.of_package(done, False),
                            with_test_by_hand=verdict.of_package(done, True) if tests else None), done, place, versions, folder

    def kept(self, done):
        """The uses for the record. The logs of the failures become files."""
        kept = []
        for i, d in enumerate(done):
            entry = dict(name=d["use"]["name"], what=d["use"]["what"], part=d["use"].get("part"), state=d["state"], seconds=d["first"]["seconds"],
                         asked_the_network=bool(causes.NETWORK.search(d["first"]["out"])))
            if d["state"] != "ok":
                entry.update({k: d[k] for k in ("cause", "fault", "fact", "then", "also", "in_order") if d.get(k) is not None})
                entry["log"] = f"uses/{i:04d}.log"
                os.makedirs(f"{self.out}/uses", exist_ok=True)
                with open(f"{self.out}/{entry['log']}", "w") as log:
                    for key in ("first", "again", "with_network"):
                        if d.get(key):
                            state = {k: v for k, v in d[key].items() if k not in ("out", "facts")}
                            log.write(f"==== {d['use']['name']}, {key}: {json.dumps(state)}\n{json.dumps(d[key].get('facts'))}\n{d[key]['out'][-20000:]}\n")
            kept.append(entry)
        return kept

    # ---- one package alone, and one step of a sequence

    def alone(self):
        self.earlier = []
        project = self.new_project()
        first = self.attempt(project, self.flag, self.request, self.extra)
        runs, record = [first], dict(state="installs", cause=None, way_out=None)
        good, good_project = (first, project) if first["rc"] == 0 else (None, None)
        if not good:
            project = self.new_project()
            again = self.attempt(project, self.flag, self.request, self.extra)
            runs.append(again)
            record.update(state="does not install", cause=first["cause"])
            if again["rc"] == 0:
                record["state"], good, good_project = "not stable", again, project
            elif again["cause"]["key"] != first["cause"]["key"]:
                record.update(state="not stable", cause_again=again["cause"])
            last, ways = again, []
            while not good and len(ways) < MAX_WAYS and (way := self.way_out(last)):
                project = self.new_project()
                last = self.attempt(project, *way)
                runs.append(last)
                ways.append(dict(arguments=[*way[:2], *way[2]], rc=last["rc"], cause=last["cause"]))
                if last["rc"] == 0:
                    good, good_project = last, project
            if ways:
                record["way_out"] = dict(ways=ways, installs=ways[-1]["rc"] == 0)
        if record["cause"] and record["cause"]["kind"] == "machine":
            record["state"] = "not measured"
        done = []
        if good:
            found, done, place, _, _ = self.try_uses(good, good_project)
            place.remove()
            record["installed"] = found
            summary = (good["result"] or {})
            record["told"] = {k: summary.get(k) for k in ("older", "warnings", "gets_data", "from_conda", "lost_names", "repairs", "changed", "left_out") if summary.get(k)}
        if record["state"] == "installs":
            record.update(result=record["installed"].get("automatic", "not measured"), with_test_by_hand=record["installed"].get("with_test_by_hand"))
        else:
            record.update(result=record["state"], with_test_by_hand=None)
            if record["way_out"] and record["way_out"]["installs"]:
                record["way_out"].update(result=record["installed"].get("automatic"), with_test_by_hand=record["installed"].get("with_test_by_hand"))
        return record | dict(runs=runs, uses=self.kept(done))

    def step_of_sequence(self):
        """The project and the uses of the earlier packages stay on the disk of the machine from step to step."""
        home = f"{os.environ['WORK']}/sequence-{self.sequence}"
        path = f"{home}/state.json"
        state = dict(claims=[], packages=[], versions=None)
        if os.path.exists(path):
            with open(path) as handle:
                state = json.load(handle)
        else:
            os.makedirs(f"{home}/project")
        self.earlier, self.claims = state["packages"], state["claims"]
        self.work = f"{home}/{self.name}"
        os.makedirs(self.work)
        runs = [self.attempt(f"{home}/project", self.flag, self.request, self.extra)]
        record = dict(state="installs", cause=None, sequence=self.sequence, step=len(self.earlier) + 1, before=[p["id"] for p in self.earlier])
        if runs[0]["rc"] != 0:
            runs.append(self.attempt(f"{home}/project", self.flag, self.request, self.extra))
            record.update(state="does not install" if runs[1]["rc"] else "not stable", cause=runs[0]["cause"])
        done, broke = [], []
        if runs[-1]["rc"] == 0:
            found, done, place, versions, folder = self.try_uses(runs[-1], f"{home}/project")
            record["installed"] = found
            old = state["versions"] or versions
            record["moved"] = [dict(name=n, before=v, after=versions.get(n)) for n, v in sorted(old.items()) if versions.get(n) != v]
            for package in self.earlier:
                for use in package["passed"]:
                    first = uses.run_use(place, use, package["folder"], uses.LIMIT_BY_HAND if use["what"] == "by hand" else uses.LIMIT, memory="6g")
                    if first["ok"]:
                        continue
                    again = uses.run_use(place, use, package["folder"], uses.LIMIT_AGAIN, memory="12g")
                    if not again["ok"]:
                        broke.append(dict(id=package["id"], use=use["name"], cause=causes.of_use(use | again, package["name"], lambda n: versions.get(f"r-{str(n).lower()}")),
                                          out=again["out"][-3000:]))
            place.remove()
            passed = [d["use"] for d in done if d["state"] == "ok"]
            passed.sort(key=lambda use: (use["what"] != "by hand", use["what"] not in verdict.REAL))
            state["packages"].append(dict(id=self.name, name=found["name"], conda=found["conda"], folder=folder, passed=passed[:6]))
            state["versions"] = versions
        state["claims"] = self.claims
        with open(path, "w") as handle:
            json.dump(state, handle)
        record["result"] = record["installed"].get("automatic", "not measured") if record["state"] == "installs" else record["state"]
        record["with_test_by_hand"] = (record.get("installed") or {}).get("with_test_by_hand")
        return record | dict(broke=broke, runs=runs, uses=self.kept(done))

    def print_logs(self, record):
        """The end of each log of a failure, in the log of the job, because the page links there. The text of a package
        cannot give a command to GitHub."""
        texts = []
        for run in record["runs"]:
            if run["rc"]:
                with gzip.open(f"{self.out}/{run['log']}", "rt", errors="replace") as handle:
                    texts.append((f"install {run['flag']} {run['request']}, step {run['step']}, exit code {run['rc']}", handle.read()[-12_000:]))
        for use in [u for u in record["uses"] if u.get("log")][:25]:
            with open(f"{self.out}/{use['log']}", errors="replace") as handle:
                texts.append((f"{use['name']}: {use['state']}, {(use.get('cause') or {}).get('key')}", handle.read()[:6_000]))
        token = os.urandom(16).hex()
        for title, text in texts:
            print("::group::" + causes.one_line(title, 200))
            print(f"::stop-commands::{token}\n{text}\n::{token}::\n::endgroup::")

    def measure(self):
        start = time.time()
        try:
            record = self.step_of_sequence() if self.sequence else self.alone()
        except Exception as error:  # noqa: BLE001 - a fault of the harness is a result with a name, and never one of the package
            import traceback
            record = dict(result="not measured", state="not measured", with_test_by_hand=None, cause=causes.cause("harness", type(error).__name__, str(error)) | dict(stage="harness", package=self.name),
                          trace=traceback.format_exc()[-4000:], uses=[], runs=[])
        with open("/proc/cpuinfo") as handle:
            cpu = next((line.split(":", 1)[1].strip() for line in handle if line.startswith("model name")), None)
        record = dict(id=self.name, flag=self.flag, request=self.request, extra=self.extra, options=self.options) | record | dict(
            asked=self.asked, seconds=round(time.time() - start, 1), resources=self.meter.of, disk_peak=self.meter.free - self.meter.least,
            identity=dict(json.loads(os.environ["IDENTITY"]), date=time.strftime("%Y-%m-%dT%H:%MZ", time.gmtime()), cpu=cpu, cores=os.cpu_count()))
        self.meter.events.kill()
        self.print_logs(record)
        with open(f"{self.out}/record.json", "w") as handle:
            json.dump(record, handle, indent=1)
        print("SURVEY", json.dumps({k: record.get(k) for k in ("id", "result", "with_test_by_hand", "state", "seconds", "cause", "way_out", "trace")}))


if __name__ == "__main__":
    Package(*sys.argv[1:]).measure()
