"""From the raw facts of a package to its record. `one.py` uses it at once, and

    grade.py <folder of the records>

does it again for records of an earlier run, with the rules of today and with no new install.
"""
import glob
import gzip
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import causes  # noqa: E402
import verdict  # noqa: E402

MAX_OK, MAX_FAILED = 4_000, 30_000


def lookup(versions):
    def version_of(package):
        return versions.get(f"r-{str(package).lower()}") or versions.get(f"pypi:{causes.normal(package)}") or (versions.get("r-base") if package in causes.OF_R else None)
    return version_of


def save(path, done, about, public, found, versions, has_tests):
    """The raw facts. The output of a use that passes is short, because only its facts matter."""
    def short(run):
        limit = MAX_OK if run["ok"] else MAX_FAILED
        return run | dict(out=run["out"][-limit:], net=bool(causes.NETWORK.search(run["out"])))
    raw = [{k: (short(v) if k in ("first", "again", "with_network") and v else v) for k, v in d.items() if k in ("use", "first", "again", "with_network", "in_order")} for d in done]
    with gzip.open(path, "wt") as handle:
        json.dump(dict(uses=raw, about=about, public=public, found=found, versions=versions, has_tests=has_tests), handle)


def of_raw(raw, out):
    """(what the record says about the installed package, its uses). Writes the log of each failure into `out`."""
    done, found = raw["uses"], raw["found"]
    verdict.of_uses(done, raw["about"], raw["public"], found["name"], found["version"], lookup(raw["versions"]))
    kept = []
    for i, d in enumerate(done):
        entry = dict(name=d["use"]["name"], what=d["use"]["what"], part=d["use"].get("part"), state=d["state"], seconds=d["first"]["seconds"], met=d["met"])
        entry.update({k: d[k] for k in ("cause", "fault", "fact", "then", "also", "in_order") if d.get(k) is not None})
        if d["state"] != "ok" or d["met"]:
            entry["log"] = f"uses/{i:04d}.log"
            os.makedirs(f"{out}/uses", exist_ok=True)
            with open(f"{out}/{entry['log']}", "w") as log:
                for key in ("first", "again", "with_network"):
                    if d.get(key):
                        state = {k: v for k, v in d[key].items() if k not in ("out", "facts")}
                        log.write(f"==== {d['use']['name']}, {key}: {json.dumps(state)}\n{json.dumps(d[key].get('facts'))}\n{d[key]['out'][-20000:]}\n")
        kept.append(entry)
    return found | dict(about={k: v for k, v in raw["about"].items() if k != "modules"}, public=raw["public"], automatic=verdict.of_package(done, False, found["name"]),
                        with_test_by_hand=verdict.of_package(done, True, found["name"]) if raw["has_tests"] else None), kept


def of_install(run, log, tested):
    with gzip.open(log, "rt", errors="replace") as handle:
        lines = [re.sub(r"^ *\d+\.\d ", "", line) for line in handle]
    # Only the last build, because the rounds before it have a repair.
    last = max((i for i, line in enumerate(lines) if line.startswith("project-install: ")), default=0)
    return causes.of_install(run | dict(log="".join(lines[last:])[-400_000:]), tested)


def result_of(record):
    """`result` and `with_test_by_hand` from the state of the install and the uses."""
    installed = record.get("installed") or {}
    way = record.get("way_out")
    if record["state"] == "installs":
        record.update(result=installed.get("automatic", "not measured"), with_test_by_hand=installed.get("with_test_by_hand"))
    else:
        record.update(result=record["state"], with_test_by_hand=None)
        if way and way["installs"]:
            way.update(result=installed.get("automatic"), with_test_by_hand=installed.get("with_test_by_hand"))
    return record


def again(folder):
    with open(f"{folder}/record.json") as handle:
        record = json.load(handle)
    tested = re.split(r"@", record["request"])[0].rstrip("/").split("/")[-1]
    for run in record["runs"]:
        if run["rc"]:
            run["cause"] = of_install(run, f"{folder}/{run['log']}", tested)
    if record["state"] in ("does not install", "not stable") and record["runs"] and record["runs"][0]["rc"]:
        record["cause"] = record["runs"][0]["cause"]
    raw = f"{folder}/raw.json.gz"
    if os.path.exists(raw):
        with gzip.open(raw, "rt") as handle:
            record["installed"], record["uses"] = of_raw(json.load(handle), folder)
    with open(f"{folder}/record.json", "w") as handle:
        json.dump(result_of(record), handle, indent=1)


if __name__ == "__main__":
    for path in sorted(glob.glob(f"{sys.argv[1]}/*/record.json")):
        again(os.path.dirname(path))
