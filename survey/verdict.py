"""From the uses of a package to its result, and whose fault a failed use is. Pure functions.

`ours` needs a positive fact: a step of an install failed, or the same example fails here under the conditions of
the public check and passes there. Without such a fact, the fault is `unknown`.
"""
import re

import causes

REAL = ("by hand", "example", "docstring")
OPTIONAL_PARTS = ("donttest", "dontrun")


def names_of(about, *fields):
    text = ",".join(about.get(field) or "" for field in fields)
    return {re.split(r"[\s(]", part.strip())[0] for part in text.split(",") if part.strip()}


def python_needs(about):
    hard, optional = set(), set()
    for line in about.get("requires") or []:
        name = causes.normal(re.split(r"[\s;<>=!~\[(]", line, maxsplit=1)[0])
        # A marker can say that this machine does not need it.
        (optional if ";" in line else hard).add(name)
    return hard, optional - hard


def of_public(public, page):
    """What the public check says about one example: `passes`, `fails`, or `not known`. The check stops at the
    first example that fails, thus it says nothing about the pages after that one."""
    if not public:
        return "not known"
    if public["examples"] == "ok":
        return "passes"
    failed = public.get("failed_page")
    if public["examples"] == "error" and failed:
        if page == failed:
            return "fails"
        return "passes" if page.lower() < failed.lower() else "not known"
    return "not known"


def fault_of(done, cause, about, public, version, version_of):
    """(fault, the fact that shows it) of a use that failed two times."""
    use, network = done["use"], done.get("with_network")
    if cause["kind"] == "absent-package":
        return "ours", f"the package needs `{cause['object']}`, and the environment does not have it"
    if cause["kind"] == "optional-package":
        return "needs one more package", f"the package names `{cause['object']}` as optional"
    if cause["kind"] == "undeclared-package":
        return "needs one more package", f"no metadata of the package names `{cause['object']}`"
    if cause["kind"] == "no-python-in-r":
        return "ours", "the base has Python, and the image does not show it to R"
    if cause["kind"] in ("no-conda-prefix", "other-python", "other-perl"):
        return "ours", "the session does not give a tool its own environment"
    if cause["kind"] == "own-environment":
        return "theirs", f"its script runs with the interpreter of its tool, and no archive of the tool asks for `{cause['object']}`"
    if cause["kind"] == "other-machine":
        return "theirs", "its archive has a program for another machine"
    if cause["kind"] == "own-example":
        return "theirs", "the example does not fit the function of its own package"
    if network and network["ok"]:
        return "needs the network", "it fails two times without the network, and passes with it"
    if cause["kind"] == "removed":
        return "too old for the base", f"the version of the base does not have it: {cause['object']}"
    # An install put these files there, thus an absent one is a fault of the install.
    if cause["kind"] in ("absent-library", "other-abi") and use["what"] in ("program", "import"):
        return "ours", "a library that it needs is absent"
    if use.get("part") == "plain":
        check = of_public(public, use["page"])
        order = done.get("in_order")
        if check == "fails":
            return "theirs", f"the public check fails at the same example ({public['date']})"
        if check == "passes" and order and not order[0]:
            if absent := [n for n in use.get("suggests") or [] if not version_of(n)]:
                return "unknown", f"the example names `{absent[0]}`, which is optional and absent"
            if "reticulate" in names_of(about, "Depends", "Imports"):
                return "unknown", "the public check passes, but its machine can have no Python for R, and then the example does nothing"
            if (then := done.get("then")) and then["kind"] == "optional-package":
                return "needs one more package", f"behind the network: the package names `{then['object']}` as optional"
            # conda has no dash in a version: `4.13-31` of CRAN is `4.13_31` there.
            if public["version"].replace("-", "_") != version:
                return "unknown", f"the public check passes with version {public['version']}, and this one is {version}"
            return "ours", f"it also fails here in the order of the public check and with the network, and the public check passes ({public['date']})"
        if order and order[0] and cause["kind"] == "network":
            return "needs the network", "it fails without the network, and passes in the order of the public check with it"
        if order and order[0]:
            return "not alone", "it passes in the order of the public check"
    return "unknown", "no positive fact"


def of_uses(done, about, public, tested, version, version_of):
    """Adds `cause`, `fault`, `fact`, and `state` to each use. The state is ok, failed, not stable, or not runnable."""
    def cause_of(d, run):
        found = causes.of_use(d["use"] | run, tested, version_of)
        # A tool has no metadata of Python, thus no `requires`.
        if d["use"]["language"] == "python" or d["use"]["language"] == "program" and "requires" in about:
            return causes.declared(found, *python_needs(about), causes.normal, causes.distributions_of)
        if d["use"]["language"] == "R":
            optional = names_of(about, "Suggests", "Enhances")
            return causes.declared(causes.named_in_text(found, optional, version_of), names_of(about, "Depends", "Imports", "LinkingTo"), optional)
        return found

    for d in done:
        first, again = d["first"], d.get("again")
        d.update(cause=None, fault=None, fact=None)
        # An example can look for Python or for the network, find none, and end with no work and no error.
        d["met"] = None
        if first["ok"]:
            d["state"] = "ok"
            d["also"] = causes.behind(d["use"] | first, dict(kind=None))
            d["met"] = "no Python" if d["also"] else "no network" if causes.NETWORK.search(first["out"]) else None
            continue
        if not first["runnable"]:
            d["state"] = "not runnable"
            continue
        d["cause"] = cause_of(d, again or first)
        d["state"] = "failed"
        if again and again["ok"]:
            # The second try has more time and memory, thus only the limit was the reason.
            limit = first.get("timeout") or first.get("oom_kills")
            d["state"], d["cause"] = ("ok", None) if limit else ("not stable", cause_of(d, first))
            continue
        network = d.get("with_network")
        d["also"] = causes.behind(d["use"] | (again or first), d["cause"])
        if network and network["ok"] and d["cause"]["kind"] != "no-python-in-r":
            d["cause"] = causes.shown_by_network(d["cause"], (again or first)["out"])
        if d["cause"]["kind"] == "network" and network and not network["ok"]:
            then = cause_of(d, network)
            if then["sentence"] == d["cause"]["sentence"]:
                # The two runs end with one error, and only the first one has a text about the network.
                d["cause"] = then
            # The first fault hides the next one, and only the next one stays when a project has the data.
            elif then["kind"] != "network":
                # The text of a program can name the network with no harm, and the run with the network shows that.
                if d["use"]["language"] == "program":
                    d["cause"] = then
                else:
                    d["then"] = then
        d["fault"], d["fact"] = fault_of(d, d["cause"], about, public, version, version_of)
        if d["cause"]["kind"] == "network" and d["fault"] == "unknown":
            d["fault"], d["fact"] = "needs the network", "the text of the error, because it fails with the network too" if network else "only the text of the error: no run with the network"
    return done


COUNTS = ("ours", "too old for the base", "needs the network")


def of_package(done, by_hand, tested=None):
    """The result of an installed package from the uses, with the tests by hand (`by_hand`) or without them. A tool that
    has a program of its own name (`tested`) does nothing when this one does not start."""
    done = [d for d in done if by_hand or d["use"]["what"] != "by hand"]
    ran = [d for d in done if d["state"] != "not runnable"]
    real = [d for d in ran if d["use"]["what"] in REAL]
    # A pass with a resource that is not there is no proof that the function works.
    good = [d for d in real if d["state"] == "ok" and not d.get("met")]
    hand = [d for d in real if d["use"]["what"] == "by hand"]
    # A failure of the code that an author marks as not for a check counts only when its cause is sure.
    bad = [d for d in ran if d["state"] == "failed" and d["fault"] in COUNTS or d.get("met") == "no Python" or d["state"] == "failed" and d.get("also")]
    if hand and all(d["state"] == "ok" for d in hand):
        # A person looked at this test and at what it proves.
        good = good + hand
    if any(d["state"] == "failed" for d in hand):
        return "does not work"
    if any(d["state"] == "not stable" for d in hand):
        return "not stable"
    if good:
        return "works in part" if bad else "works"
    if any(d["use"]["what"] in REAL and (d["fault"] in ("ours", "too old for the base") or d.get("met")) for d in bad):
        return "does not work"
    tops = [d for d in ran if d["use"]["what"] == "import" and "." not in d["use"]["module"]]
    if tops and all(d["state"] == "failed" and d["fault"] in ("ours", "too old for the base") for d in tops):
        return "does not work"
    if any(d["use"]["name"].lower() == f"program {tested}".lower() and d["state"] == "failed" and d["fault"] in ("ours", "too old for the base") for d in ran):
        return "does not work"
    loads = [d for d in ran if d["use"]["what"] in ("import", "program") and d["state"] == "ok"]
    if loads:
        return "loads"
    return "does not work" if any(d["fault"] in ("ours", "too old for the base") for d in bad) else "not measured"
