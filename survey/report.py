"""report.py <run.tsv> <folder of the records> <page.md> [<packages.tsv with the downloads>]

It counts what the records say. It names no cause and changes no result.
"""
import gzip
import json
import os
import re
import sys
from collections import Counter, defaultdict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plan  # noqa: E402

GROUPS = {"--cran": "CRAN", "--bioc": "Bioconductor", "--github": "GitHub", "--pypi": "PyPI", "--tool": "Tools", "--conda": "conda"}
RESULTS = ["works", "works in part", "loads", "does not work", "does not install", "not stable", "not measured"]
PLATFORM = {"amd64": "linux-64", "arm64": "linux-aarch64"}
ROWS = 10
BEHIND, NO_SOURCE = "only after the network", "no source"
SECTIONS = [
    ("ours", "What we must repair", "Our install or our image causes these."),
    (NO_SOURCE, "Packages that need a package that no source gives", "CRAN archived it, or its author has it only at another place. A new source is a decision of ours, and no repair."),
    ("too old for the base", "Packages that are too old for our base", "The author did not adapt the package to a newer version that our base has."),
    ("needs the network", "Packages that need the network", "A session has none. Data can come with the install (`--data`), and a web service can not."),
    ("needs one more package", "Packages with a part that needs one more package, and that do not say it", "The package itself can work without it. The person learns it only when a call fails."),
    ("unknown", "The cause is clear, and whose fault it is, is not", "No public check shows if the same failure occurs elsewhere."),
    (BEHIND, "Failures that the network hides today", "With the network, the same example goes on and fails here.")]
OPEN = ("ours", "too old for the base", "needs the network", "unknown")
WORDS = {
    "removed": "The package uses a function or an argument that a newer version in our base does not have",
    "refused": "A function of another package refuses the call",
    "network": "It needs the network, and a session has none", "no-wheel": "PyPI has no ready file for this machine",
    "undeclared-package": "It needs a package that its own metadata does not name", "optional-package": "It needs a package that its metadata names as optional",
    "absent-package": "It needs a package that the environment does not have", "no-source": "It needs an R package that no source gives",
    "limit": "It is larger than a limit of ours", "tool-needs-r": "The tool needs R", "conflict": "Its versions do not fit with our base",
    "absent-in-index": "The index does not have it", "memory": "It needs more memory", "time": "It did not end in the time", "disk": "It writes more than one use can have",
    "compile": "Its source does not compile", "crash": "It crashes", "unknown": "**No rule knows this error**",
    "absent-object": "It uses an object that nothing defines", "absent-function": "It uses a function that nothing defines",
    "absent-interpreter": "Its script names an interpreter that the environment does not have", "absent-perl-module": "It needs a module of Perl that the environment does not have",
    "absent-program": "It needs a program that the environment does not have", "absent-slot": "It has data that an older version of its class made",
    "same-file": "Two packages have the same file, and one of them is in our base", "lost-in-check": "The check of our install loses a package", "own-example": "Its own example does not fit its own function", "own-module": "It names a module or a name of its own that it does not have", "absent-python-module": "It needs a module of Python that the environment does not have",
    "no-conda-prefix": "A script of a tool needs `CONDA_PREFIX`, and a session does not have it", "other-python": "A script of a tool runs with the Python of the main environment",
    "not-for-python-2": "The tool has Python 2, and one of its packages needs Python 3",
    "own-environment": "A script of a tool needs a module that no archive of the tool asks for",
    "other-machine": "Its archive has programs for another machine",
    "no-python-in-r": "R does not find the Python of our base", "machine": "The machine failed", "harness": "The harness failed"}


def cell(text, limit=220):
    """The text of a stranger in a cell of a table."""
    text = re.sub(r"[\x00-\x1f\x7f]+", " ", str(text or "")).strip()
    text = text if len(text) <= limit else text[:limit - 1] + "…"
    text = text.replace("`", "'").replace("|", "¦").replace("<", "&lt;").replace("@", "@\u200b")
    return re.sub(r"https?://", "", text)


def read(folder):
    records = {}
    for name in sorted(os.listdir(folder)):
        path = f"{folder}/{name}/record.json"
        if os.path.exists(path):
            with open(path) as handle:
                record = json.load(handle)
            record["folder"] = f"{folder}/{name}"
            records[record["identity"]["arch"], record["id"]] = record
    return records


def causes_of(record):
    """{key: (cause, fault, log)} of one package: what stopped its install, and what its uses showed."""
    found = {}
    if record.get("cause"):
        found[record["cause"]["key"]] = (record["cause"], {"machine": "unknown", "harness": "unknown", "no-source": NO_SOURCE}.get(record["cause"]["kind"], "ours"), None)
    for use in record["uses"]:
        if use.get("also") and use["what"] != "by hand":
            found.setdefault(use["also"]["key"], (use["also"], "ours", use["log"]))
        if use["state"] == "failed" and use.get("cause") and (use["fault"] in OPEN or use["cause"]["kind"] == "undeclared-package" and use["what"] != "docstring") and use["what"] != "by hand":
            if use["fault"] == "unknown" and use.get("part") in ("dontrun", "donttest") or use["fault"] == "unknown" and use["what"] == "docstring":
                continue
            cause = use["cause"]
            found.setdefault((cause["key"], cause["sentence"]) if cause["kind"] == "unknown" else cause["key"], (cause, use["fault"], use["log"]))
            if use.get("also"):
                found.setdefault(use["also"]["key"], (use["also"], "ours", use["log"]))
            if use.get("then") and use["then"]["kind"] not in ("time", "unknown"):
                found.setdefault(use["then"]["key"], (use["then"], BEHIND, use["log"]))
    return found


def callers(records, function, package):
    """The packages whose code has the call, from `calls.tsv.gz`."""
    names = set()
    what = re.fullmatch(r"removed: ([\w.]+)::([^()]+?)(?:\((.+)\))?", function)
    if not what:
        return names
    for (_, name), record in records.items():
        path = f"{record['folder']}/calls.tsv.gz"
        if os.path.exists(path):
            with gzip.open(path, "rt", errors="replace") as handle:
                for line in handle:
                    called, _, arguments = line.rstrip("\n").partition("\t")
                    if called in (f"{what[1]}::{what[2]}", f"{what[1]}::{what[2]} (absent)") and (not what[3] or what[3] in arguments.split(",")):
                        names.add(name)
    return names - package


def link(record, log=None):
    where = f", `{log}`" if log else ""
    return f"[{cell(record['id'], 60)}]({record['identity']['job']}{'#step:' + step + ':1' if (step := record['identity'].get('step')) else ''}) ({PLATFORM[record['identity']['arch']]}{where})"


def page(run, folder, downloads_path=None, with_tests=False):
    expected = [(arch, line[0]) for (arch, _), lines in plan.jobs(run).items() for line in lines]
    records = read(folder)
    downloads = {}
    if downloads_path:
        with open(downloads_path) as handle:
            for line in handle:
                parts = line.rstrip("\n").split("\t")
                if len(parts) > 4 and parts[4].isdigit():
                    downloads[parts[0]] = int(parts[4])
    lost = [name for name in expected if name not in records]
    identities = {(r["identity"]["product"], r["identity"]["harness"]) for r in records.values()}
    if len({i[0] for i in identities}) > 1:
        raise SystemExit(f"records of more than one product: {identities}")
    for record in records.values():
        # In the calibration, the tests by hand are the truth, thus they do not count in the result.
        if with_tests and record.get("with_test_by_hand") and record["state"] == "installs":
            record["result"] = record["with_test_by_hand"]
    count = {name: r for name, r in records.items() if "+" not in name[1] and not r.get("sequence") and "fault" not in r["options"]}
    out = ["# Do packages install and work?", ""]
    if records:
        some = next(iter(records.values()))["identity"]
        dates = sorted(r["identity"]["date"] for r in records.values())
        out += [f"Measured {dates[0]} to {dates[-1]}. Program and base: commit `{some['product'][:7]}` ({cell(some['program'], 40)}). "
                f"{len(expected)} measurements in the list, {len(records)} have a result, {len(lost)} have none.", ""]
    for arch in ("amd64", "arm64"):
        mine = [r for (a, _), r in count.items() if a == arch]
        if mine:
            of = Counter(r["result"] for r in mine)
            out += [f"**{PLATFORM[arch]}: of {len(mine)} packages, {of['works'] + of['works in part']} do something real ({of['works in part']} of them only in part), "
                    f"{of['loads']} only start, {of['does not work']} install and then do not work, and {of['does not install']} do not install.** "
                    f"{of['not stable']} gave two different results, and {of['not measured']} have no test that says something.", ""]
    out += ["- **works**: it installs, and a real function of it ran with no network (an example of its author).",
            "- **works in part**: some examples run, and others fail for a reason that we know.",
            "- **loads**: it installs and starts. Nobody knows if it works. Never add this number to **works**.", ""]
    out += ["## The numbers", "", "| Platform | Group | Packages | " + " | ".join(RESULTS) + " |", "| --- | --- | --- |" + " --- |" * len(RESULTS)]
    for arch in ("amd64", "arm64"):
        mine = [r for (a, _), r in count.items() if a == arch]
        for flag, group in [*GROUPS.items(), (None, "**All**")]:
            some = [r for r in mine if flag in (None, r["flag"])]
            if some:
                of = Counter(r["result"] for r in some)
                out.append(f"| {PLATFORM[arch]} | {group} | {len(some)} | " + " | ".join(str(of[name]) for name in RESULTS) + " |")
    groups = defaultdict(list)
    for name, record in count.items():
        for cause, fault, log in causes_of(record).values():
            groups[cause["key"]].append((record, cause, fault, log))
    ways = [r for r in count.values() if r.get("way_out")]
    of_fault = defaultdict(list)

    def weight(item):
        names = {r["id"] for r, *_ in item[1]}
        return -len(names), -sum(downloads.get(n, 0) for n in names), item[0]
    for key, items in sorted(groups.items(), key=weight):
        if key != "unknown":
            faults_of = Counter(f for _, _, f, _ in items)
            of_fault[next(f for f, *_ in SECTIONS if f in faults_of)].append((key, items))
    details = ["# Each cause, with each package", ""]
    for fault, title, words in SECTIONS:
        some = of_fault.get(fault)
        if some:
            names = {r["id"] for _, items in some for r, *_ in items}
            head = ["", f"## {title}: {len(names)}", "", words, "", "| Packages | Downloads a month | In words | Examples, with the log | Way out | Key |", "| --- | --- | --- | --- | --- | --- |"]
            rows = [row(key, items, records, downloads) for key, items in some]
            out += head + rows[:ROWS] + ([f"\n{len(rows) - ROWS} more causes are in the second file, with {len({r['id'] for _, items in some[ROWS:] for r, *_ in items})} packages."] if len(rows) > ROWS else [])
            details += [f"## {title}", ""] + [f"- `{cell(key, 160)}`: " + ", ".join(sorted({link(r, log) for r, _, _, log in items})) for key, items in some] + [""]
    unknown = groups.get("unknown", [])
    names = {r["id"] for r, *_ in unknown}
    everything = {r["id"] for items in groups.values() for r, *_ in items}
    out += ["", f"## What we do not know: {len(names)} of {len(everything)} packages with a failure", "", "| Package | Log | The text |", "| --- | --- | --- |"]
    out += [f"| {link(r)} | {log or 'the install'} | {cell(cause['sentence'], 300)} |" for r, cause, _, log in unknown]
    out += truth(records) + two_forms(records) + ways_out(ways) + sequences(records) + faults(records)
    slow = sorted(count.values(), key=lambda r: -r["seconds"])[:5]
    hungry = sorted(count.values(), key=lambda r: -max((s["memory"] for s in r["resources"].values()), default=0))[:5]
    large = sorted((r for r in count.values() if r.get("installed")), key=lambda r: -r["installed"].get("disk", 0))[:5]
    if count:
        out += ["", "## Time, memory, and disk", "",
                "- Slowest: " + ", ".join(f"{r['id']} {r['seconds'] / 60:.0f} min" for r in slow),
                "- Most memory: " + ", ".join(f"{r['id']} {max((s['memory'] for s in r['resources'].values()), default=0) / 2**30:.1f} GiB" for r in hungry),
                "- Largest project: " + ", ".join(f"{r['id']} {r['installed'].get('disk', 0) / 2**20:.0f} MiB" for r in large),
                f"- Packages with a license question: {', '.join(sorted({r['id'] for r in count.values() if r['asked']})) or 'none'}",
                f"- Examples that did not run in the time: {sum(max(0, (r.get('installed') or {}).get('about', {}).get('uses', 0) - (r.get('installed') or {}).get('about', {}).get('ran', 0)) for r in count.values())}"]
        optional = sorted({r["id"] for r in count.values() for u in r["uses"] if (u.get("cause") or {}).get("kind") == "optional-package" and u["what"] != "docstring" and u.get("part") != "dontrun"})
        out.append(f"- Packages with an example that needs an optional package, which we do not install: {len(optional)}: {', '.join(optional) or 'none'}")
        proved = Counter(bool(re.search("passes (?:with it|in the order)", u.get("fact") or "")) for r in count.values() for u in r["uses"] if u.get("fault") == "needs the network" and u["what"] != "by hand")
        out.append(f"- {proved[True]} of {proved[True] + proved[False]} examples that need the network have a run that proves it. The others have only the text of their error")
        odd = sorted({r["id"] for r in count.values() if r["result"] == "works" and any(u.get("fault") == "unknown" and u["state"] == "failed" and u["what"] == "example" and u.get("part") == "plain" for u in r["uses"])})
        out.append(f"- Packages with the result **works** that also have an example with an unknown reason: {len(odd)}: {', '.join(odd) or 'none'}")
        stopped = {r["id"]: sum((u.get("cause") or {}).get("kind") in ("time", "memory") for u in r["uses"]) for r in count.values()}
        out.append("- Examples that a limit of time or memory stopped: " + (", ".join(f"{name} {n}" for name, n in sorted(stopped.items(), key=lambda i: -i[1]) if n) or "none"))
    if lost:
        out += ["", "## No result", "", ", ".join(f"`{name}` ({PLATFORM[arch]})" for arch, name in lost)]
    return "\n".join(out) + "\n", "\n".join(details) + "\n"


def row(key, items, records, downloads):
    names = {r["id"] for r, *_ in items}
    more = callers(records, key, names)
    words = WORDS.get(items[0][1]["kind"], items[0][1]["kind"])
    if version := items[0][1].get("version"):
        words += f" ({items[0][1]['function_package']} {version})"
    words += f". \"{cell(items[0][1]['sentence'], 160)}\""
    if more:
        words += f" **The same call is in the code of {len(more)} more, with no example that shows it:** {', '.join(sorted(more)[:8])}"
    done = [r["way_out"] for r in {r["folder"]: r for r, *_ in items}.values() if r.get("way_out")]
    good = sum(w["installs"] and w.get("result") in ("works", "works in part", "loads") for w in done)
    total = sum(downloads.get(n, 0) for n in names)
    some = {}
    for record, _, _, log in items:
        some.setdefault(record["id"], link(record, log))
    return f"| {len(names)} | {total or '-'} | {words} | {', '.join(list(some.values())[:3])} | {f'{good} of {len(done)}' if done else 'none named'} | `{cell(key, 120)}` |"


def truth(records):
    """The automatic tests against the tests by hand, which are the truth and count in no number above."""
    rows = [r for (_, name), r in records.items() if r.get("with_test_by_hand") and r["state"] == "installs" and not r.get("sequence")]
    if not rows:
        return []
    out = ["", "## Can we trust the automatic tests?", "", "Each of these packages has a test that a person wrote. The numbers above do not use it.", "",
           "| | The test by hand passes | The test by hand fails |", "| --- | --- | --- |"]
    table = defaultdict(list)
    for r in rows:
        hand = next(u for u in r["uses"] if u["what"] == "by hand")
        table[r["result"], hand["state"] == "ok"].append(f"{r['id']}{'' if r['identity']['arch'] == 'amd64' else ' (ARM)'}")
    for result in RESULTS:
        if table[result, True] or table[result, False]:
            out.append(f"| automatic: **{result}** | {len(table[result, True])}: {', '.join(table[result, True]) or '-'} | {len(table[result, False])}: {', '.join(table[result, False]) or '-'} |")
    out += ["", "| Failed test by hand | Cause | Do the automatic tests find this cause? |", "| --- | --- | --- |"]
    for r in rows:
        for use in r["uses"]:
            if use["what"] == "by hand" and use["state"] != "ok" and use.get("cause"):
                keys = causes_of(r)
                then = (use.get("then") or use["cause"])["key"]
                in_code = r["id"] in callers({(None, r["id"]): r}, then, set())
                found = "yes" if use["cause"]["key"] in keys or then in keys else "yes, in its code (it has no example)" if in_code else ("only another one: " + cell(", ".join(c["key"] for c, *_ in keys.values()), 100) if keys else "**no**")
                out.append(f"| {link(r, use['log'])} | `{cell(then, 100)}` | {found} |")
    return out


def two_forms(records):
    rows = [(r, records.get((arch, name.split("+")[0]))) for (arch, name), r in records.items() if r["options"].get("python-in-r") == "repaired"]
    if not rows:
        return []

    def told(r):
        if not r:
            return "no result"
        of = Counter(u["state"] for u in r["uses"] if u["what"] == "example")
        return f"{r['result']}; by hand: {r['with_test_by_hand'] or 'no test'}; examples: {of['ok']} pass, {of['failed']} fail"
    out = ["", "## Python from R: the image as it is, and with the repair", "", "| Package | As it is | With the repair |", "| --- | --- | --- |"]
    return out + [f"| {link(r)} | {told(plain)} | {told(r)} |" for r, plain in rows]


def ways_out(records):
    if not records:
        return []
    out = ["", "## If the person does what the message says", "", "| Package | What we did | Result |", "| --- | --- | --- |"]
    for r in records:
        steps = "; ".join("`" + cell(" ".join(w["arguments"]), 160) + "`" for w in r["way_out"]["ways"])
        last = r["way_out"]["ways"][-1]
        out.append(f"| {link(r)} | {steps} | {r['way_out'].get('result') or 'stops: `' + cell((last['cause'] or {}).get('key'), 100) + '`'} |")
    return out


def sequences(records):
    steps = defaultdict(list)
    for (arch, _), r in records.items():
        if r.get("sequence"):
            steps[arch, r["sequence"]].append(r)
    if not steps:
        return []
    out = ["", "## Many packages in one project", "", "| Sequence | Package | Result | Versions that moved | Earlier packages that broke |", "| --- | --- | --- | --- | --- |"]
    for (arch, name), some in sorted(steps.items()):
        for r in sorted(some, key=lambda r: r["step"]):
            moved = ", ".join(f"{m['name']} {m['before']} → {m['after']}" for m in r.get("moved", [])[:6]) or "none"
            broke = ", ".join(f"{b['id']}: `{cell(b['cause']['key'], 80)}`" for b in r.get("broke", [])) or "none"
            out.append(f"| {name} ({PLATFORM[arch]}) | {r['step']}. {link(r)} | {r['result']} | {len(r.get('moved', []))}: {cell(moved, 300)} | {broke} |")
    return out


def faults(records):
    rows = [r for r in records.values() if "fault" in r["options"]]
    if not rows:
        return []
    out = ["", "## The faults that we made", "", "| Fault | Package | What the harness says |", "| --- | --- | --- |"]
    return out + [f"| {cell(r['options']['fault'])} | {link(r)} | `{cell((r.get('cause') or {}).get('key') or r['result'], 120)}` {cell((r.get('cause') or {}).get('sentence'))} |" for r in rows]


if __name__ == "__main__":
    with_tests = "--with-tests-by-hand" in sys.argv
    arguments = [a for a in sys.argv[1:] if not a.startswith("--")]
    texts = page(arguments[0], arguments[1], arguments[3] if len(arguments) > 3 else None, with_tests)
    for path, text in zip((arguments[2], arguments[2].removesuffix(".md") + "-details.md"), texts):
        with open(path, "w") as handle:
            handle.write(text)
