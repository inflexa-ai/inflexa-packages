"""large_step.py done | install <line> | uses <line> | step <line> | failed <line> <part> <why> | check <number> <from> | culprit <id> | checked <number>

`install` and `uses` measure a package in an empty project, and `step` puts it into the large one. Runs in a container
with the socket of Docker. The last line of its output is the answer for `large.py`. Each path is below ${SURVEY_ROOT}, which is one Docker volume, thus the generations share their archives.
"""
import json
import os
import shutil
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor

ROOT = os.environ["SURVEY_ROOT"]
HERE = f"{ROOT}/code/survey"
sys.path.insert(0, HERE)
import large  # noqa: E402

# Few compilers, and less than the 10 GB of SURVEY_CGROUP. The check of a project with 218 R packages needs more than 6 GB (F22).
os.environ.update(WORK=f"{ROOT}/work/{os.environ['SURVEY_LABEL'].split('-', 1)[-1]}", RUNNER_TEMP=f"{ROOT}/tmp", TMPDIR=f"{ROOT}/tmp", HOME=f"{ROOT}/home", SURVEY_WORKERS="2", SURVEY_MEMORY="9g", SURVEY_CHECK_CPUS="0-3",
                  SURVEY_DOCKER="/usr/local/bin/docker", SURVEY_INSTALL_LIMIT="1200", CPU_COUNT=os.environ.get("CPU_COUNT", "4"), PROVISIONER_IMAGE=f"{large.VOLUME}-provisioner:1", RUNTIME_IMAGE=f"{large.VOLUME}-runtime:1", PUBLIC=f"{HERE}/public.json",
                  SURVEY_DEADLINE=str(time.time() + 1100))
import causes  # noqa: E402
import grade  # noqa: E402
import one  # noqa: E402
import use as uses  # noqa: E402

BASE, PROJECT, STATE, ALONE = f"{ROOT}/base", f"{ROOT}/project", f"{ROOT}/state.json", f"{ROOT}/alone"
WORK = os.environ["WORK"]
USES_LIMIT, CHECK_LIMIT, CHECK_WORKERS = 500, 1200, 3


def load():
    if not os.path.exists(STATE):
        return dict(packages=[], versions=None, claims=[], checked=0)
    with open(STATE) as handle:
        return json.load(handle)


def without_links(root):
    return sum(os.lstat(os.path.join(folder, name)).st_blocks * 512 for folder, _, files in os.walk(root) for name in files)


def try_use(place, use, folder, versions, tested):
    """None, or why it failed two times."""
    by_hand = use["what"] == "by hand"
    first = uses.run_use(place, use, folder, uses.LIMIT_BY_HAND if by_hand else uses.LIMIT)
    if first["ok"]:
        return None
    again = uses.run_use(place, use, folder, uses.LIMIT_BY_HAND if by_hand else uses.LIMIT_AGAIN, memory="6g")
    if again["ok"]:
        return None
    return dict(use=use["name"], cause=causes.of_use(use | again, tested, grade.lookup(versions)), out=again["out"][-3000:])


def place_of(work, generation):
    place = uses.Place(work, BASE, generation, os.environ["RUNTIME_IMAGE"], one.WHO)
    start = time.time()
    place.materialize()
    return place, round(time.time() - start, 1)


def install(line):
    name = line[0]
    # A step that a stop ended left these, and they are of this package only.
    for old in (f"{WORK}/{name}", f"{ALONE}/{name}"):
        shutil.rmtree(old, ignore_errors=True)
    start, package = time.time(), one.Package(BASE, ALONE, *line)
    record, runs, good, project = package.alone_install()
    package.meter.events.kill()
    large.save(f"{WORK}/{name}/part.json", dict(record=record, runs=runs, good=good, project=project, asked=package.asked, resources=package.meter.of,
                                                peak=package.meter.free - package.meter.least, seconds=time.time() - start))
    return dict(state=record["state"])


def record_alone(name):
    path = f"{ALONE}/{name}/record.json"
    if not os.path.exists(path):
        return None
    with open(path) as handle:
        return json.load(handle)


def run_uses(line):
    name = line[0]
    start, package = time.time(), one.Package(BASE, ALONE, *line, again=True)
    with open(f"{package.work}/part.json") as handle:
        part = json.load(handle)
    package.asked, package.meter.of = part["asked"], part["resources"]
    package.meter.free = max(package.meter.free, package.meter.least + part["peak"])
    with open(f"{ROOT}/identity.json") as handle:
        os.environ["IDENTITY"] = handle.read()
    try:
        record = package.alone_uses(part["record"], part["runs"], part["good"], part["project"])
    except Exception as error:  # noqa: BLE001 - a fault of the harness has a name, and is never one of the package
        record = dict(result="not measured", state="not measured", with_test_by_hand=None, cause=causes.cause("harness", type(error).__name__, str(error)) | dict(stage="harness", package=name),
                      trace=traceback.format_exc()[-4000:], uses=[], runs=part["runs"])
    package.write(record, part["seconds"] + time.time() - start)
    shutil.rmtree(package.work, ignore_errors=True)
    record = record_alone(name)
    return dict(id=name, result=record["result"], with_test_by_hand=record["with_test_by_hand"], seconds=record["seconds"], cause=(record.get("cause") or {}).get("key"), volume_peak=record["disk_peak"],
                # The kernel took a process of a build or a use, because the packages together needed more than all have.
                oom=any(r["oom_kills"] for r in record["runs"]) or sum((u.get("cause") or {}).get("kind") == "memory" for u in record["uses"]) > 2,
                memory={k: v["memory"] for k, v in record["resources"].items()})


def step(line):
    state, (name, flag, request, extra) = load(), line
    alone = record_alone(name)
    for old in (f"{WORK}/{name}", f"{ROOT}/results/{name}", f"{ROOT}/steps/{name}"):
        shutil.rmtree(old, ignore_errors=True)
    start = time.time()
    package = one.Package(BASE, f"{ROOT}/results", name, flag, request, extra)
    package.claims, package.earlier = state["claims"], [p for p in state["packages"] if p.get("conda")]
    generations = sorted(n for n in os.listdir(PROJECT) if n.startswith("gen-"))
    runs = [package.attempt(PROJECT, flag, request, package.extra)]
    if runs[0]["rc"] and runs[0]["cause"]["kind"] not in large.LIMIT_OF_THE_MAC and runs[0]["seconds"] < 300:
        runs.append(package.attempt(PROJECT, flag, request, package.extra))
    last = runs[-1]
    found = dict(id=name, state="does not install" if last["rc"] else "installs", cause=runs[0]["cause"], version=None, ran=[], failed=[], moved=[], uses=[], folder=f"{ROOT}/steps/{name}",
                 runs=[{k: r[k] for k in ("rc", "seconds", "steps", "oom_kills")} for r in runs], not_stable=len(runs) == 2 and runs[1]["rc"] == 0)
    if last["rc"]:
        found["project_changed"] = generations != sorted(n for n in os.listdir(PROJECT) if n.startswith("gen-"))
    else:
        found["cause"] = None
        found["generation"] = f"{PROJECT}/{last['result']['path'].rsplit('/', 1)[-1]}"
        package.meter.at("use")
        place, found["materialize"] = place_of(package.work, found["generation"])
        versions = package.versions(place)
        tested, conda = package.name_of(place, flag, request)
        kind = one.KIND[flag]
        found.update(name=tested if isinstance(tested, str) else request, conda=conda, version=versions.get(conda) or versions.get(conda.removeprefix("pypi:")),
                     moved=large.moves(state["versions"] or versions, versions, last["result"]))
        names = large.wanted(alone)
        tests = [n[len("by hand "):] for n in names if n.startswith("by hand ")]
        known = [dict(name=f"by hand {f}", what="by hand", language=uses.LANGUAGE[f.rsplit(".", 1)[1]], file=f) for f in tests]
        if tested and names != [u["name"] for u in known]:
            known += uses.list_uses(place, kind, tested, found["folder"])[0]
        else:
            os.makedirs(found["folder"], exist_ok=True)
        found["uses"] = [u for n in names for u in known if u["name"] == n]
        found["absent_uses"] = [n for n in names if n not in {u["name"] for u in known}]
        end = time.time() + USES_LIMIT
        for use in found["uses"]:
            if time.time() < end:
                found["ran"].append(use["name"])
                if bad := try_use(place, use, found["folder"], versions, found["name"]):
                    found["failed"].append(bad)
        place.remove()
        state["versions"] = versions
    found["outcome"] = large.outcome(alone, found)
    package.meter.events.kill()
    found.update(seconds=round(time.time() - start, 1), memory={k: v["memory"] for k, v in package.meter.of.items()}, volume_peak=package.meter.free - package.meter.least,
                 project=one.size_of(PROJECT), project_without_links=without_links(PROJECT), asked=package.asked)
    shutil.rmtree(package.work, ignore_errors=True)
    state["packages"] = [p for p in state["packages"] if p["id"] != name] + [found]
    state["claims"] = package.claims
    large.save(STATE, state)
    return {k: v for k, v in found.items() if k not in ("uses", "folder")}


def failed(line, part, why):
    """The record of a package whose measurement failed. It is never a fault of the package."""
    name, cause = line[0], causes.cause("harness", None, why)
    with open(f"{ROOT}/identity.json") as handle:
        identity = json.load(handle) | dict(date=time.strftime("%Y-%m-%dT%H:%MZ", time.gmtime()))
    if part == "alone":
        os.makedirs(f"{ALONE}/{name}", exist_ok=True)
        large.save(f"{ALONE}/{name}/record.json", dict(id=name, flag=line[1], request=line[2], state="not measured", result="not measured", with_test_by_hand=None, cause=cause, uses=[], runs=[], options={},
                                                       asked=[], seconds=0, resources={}, way_out=None, identity=identity))
        return dict(id=name, result="not measured", seconds=0, cause=why[:300])
    state = load()
    state["packages"] = [p for p in state["packages"] if p["id"] != name]
    state["packages"].append(dict(id=name, state="does not install", cause=cause, version=None, ran=[], failed=[], moved=[], uses=[], outcome="not measured"))
    large.save(STATE, state)
    return dict(id=name, outcome="not measured", seconds=0, cause=cause)


def check(number, at):
    """The uses that passed after their own install, again in the newest generation. It stops after a time, and says where."""
    state = load()
    joined, ran = [p for p in state["packages"] if p["state"] == "installs"], 0
    work = f"{WORK}/check-{number}-{at}"
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work)
    place, _ = place_of(work, joined[-1]["generation"])
    end, broke, after = time.time() + CHECK_LIMIT, [], None
    for i, package in enumerate(joined):
        if i < at:
            continue
        if time.time() > end:
            after = i
            break
        bad_before = {f["use"] for f in package["failed"]}
        again = [u for u in package["uses"] if u["name"] in package["ran"] and u["name"] not in bad_before]
        with ThreadPoolExecutor(CHECK_WORKERS) as pool:
            bad = [b for b in pool.map(lambda u: try_use(place, u, package["folder"], state["versions"], package["name"]), again) if b]
        ran += len(again)
        if bad:
            broke.append(package["id"])
            package["broke"] = dict(at=number, failed=bad)
    place.remove()
    shutil.rmtree(work, ignore_errors=True)
    large.save(STATE, state)
    return dict(next=after, broke=broke, ran=ran)


def culprit(name):
    """The install that broke a use of the package, from the kept generations."""
    state = load()
    joined = [p for p in state["packages"] if p["state"] == "installs"]
    mine = next(i for i, p in enumerate(joined) if p["id"] == name)
    package = joined[mine]
    use = next(u for u in package["uses"] if u["name"] == package["broke"]["failed"][0]["use"])

    def is_bad(i):
        work = f"{WORK}/culprit-{i}"
        shutil.rmtree(work, ignore_errors=True)
        os.makedirs(work)
        place, _ = place_of(work, joined[i]["generation"])
        bad = try_use(place, use, package["folder"], {}, package["name"])
        place.remove()
        shutil.rmtree(work, ignore_errors=True)
        return bool(bad)
    by = joined[large.first_bad(mine, len(joined) - 1, is_bad)]
    package["broke"]["by"] = dict(id=by["id"], moved=by["moved"])
    large.save(STATE, state)
    return package["broke"]


def checked(number):
    state = load()
    state["checked"] = number
    large.save(STATE, state)
    return dict(checked=number)


if __name__ == "__main__":
    command, *arguments = sys.argv[1:]
    if command == "done":
        answer = load()
        # What a limit of the machine stopped has no result, thus the next start does it again.
        def is_done(p):
            return (p.get("cause") or {}).get("kind") != "machine"
        answer = dict(packages=[dict(id=p["id"]) for p in answer["packages"] if is_done(p)], checked=answer["checked"], alone=[n for n in sorted(os.listdir(ALONE)) if (r := record_alone(n)) and is_done(r)])
    elif command in ("install", "uses", "step"):
        answer = {"install": install, "uses": run_uses, "step": step}[command](json.loads(arguments[0]))
    elif command == "failed":
        answer = failed(json.loads(arguments[0]), *arguments[1:])
    elif command == "check":
        answer = check(int(arguments[0]), int(arguments[1]))
    elif command == "culprit":
        answer = culprit(arguments[0])
    else:
        answer = checked(int(arguments[0]))
    print("LARGE", json.dumps(answer))
