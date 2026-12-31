import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import grade
import verdict
from use import heaviest, tried

OK = dict(rc=0, ok=True, runnable=True, out="")
PUBLIC = dict(examples="ok", version="1.0", date="2026-12-31")


def failed(message, package="mypkg"):
    return dict(rc=1, ok=False, runnable=True, out="", facts=dict(message=message, frames=[dict(package=package, function="f"), dict(package="base", function="stop")]))


def use(first, again=None, network=None, order=None, **more):
    return dict(use=dict(name="example p", what="example", language="R", page="p", part="plain") | more, first=first, again=again, with_network=network, in_order=order)


class Verdict(unittest.TestCase):
    def one(self, done, public=PUBLIC, about=None, version="1.0", installed=()):
        return verdict.of_uses([done], about or {}, public, "mypkg", version, lambda name: "1" if name in installed else None)[0]

    def test_ours_needs_a_failure_under_the_conditions_of_the_public_check(self):
        bad = failed("odd")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd")))["fault"], "ours")
        self.assertEqual(self.one(use(bad, bad, bad, None))["fault"], "unknown")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd")), public=None)["fault"], "unknown")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd")), version="0.9")["fault"], "unknown")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd"), part="donttest"))["fault"], "unknown")
        self.assertEqual(self.one(use(bad, bad, bad, (True, "")))["fault"], "not alone")

    def test_an_example_that_fails_at_the_public_check_too_is_theirs(self):
        bad, public = failed("odd"), PUBLIC | dict(examples="error", failed_page="p")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd")), public=public)["fault"], "theirs")
        self.assertEqual(verdict.of_public(public, "a"), "passes")
        self.assertEqual(verdict.of_public(public, "z"), "not known")

    def test_the_network_and_an_optional_package(self):
        bad = failed("Could not resolve host: x.org")
        self.assertEqual(self.one(use(bad, bad, OK))["fault"], "needs the network")
        self.assertEqual(self.one(use(failed("are you offline?"), failed("are you offline?"), OK))["cause"]["key"], "network")
        absent = failed("there is no package called ‘pbapply’")
        self.assertEqual(self.one(use(absent, absent, absent), about=dict(Suggests="knitr, pbapply (>= 1.0)"))["fault"], "needs one more package")
        self.assertEqual(self.one(use(absent, absent, absent), about=dict(Imports="pbapply"))["fault"], "ours")

    def test_a_package_that_only_a_warning_names_is_the_cause(self):
        bad = failed('could not find function "norm2Filter"') | dict(out="Loading required package: flowStats\nWarning in library(package) :\n  there is no package called 'flowStats'\nError")
        found = self.one(use(bad, bad, bad, (False, "odd")), about=dict(Suggests="flowStats"))
        self.assertEqual((found["cause"]["key"], found["fault"]), ("optional-package: flowStats", "needs one more package"))

    def test_the_public_check_says_nothing_about_a_package_that_uses_python(self):
        bad = failed("odd")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd")), about=dict(Imports="Matrix, reticulate"))["fault"], "unknown")

    def test_an_absent_optional_package_in_the_words_of_an_error_is_the_cause(self):
        about = dict(Suggests="hexbin, RaggedExperiment, MultiAssayExperiment (>= 1.0), knitr")
        for text, name in (("hex plots require the hexbin package", "hexbin"), ("Converting requires RaggedExperiment and MultiAssayExperiment packages!", "MultiAssayExperiment")):
            bad = failed(text)
            found = self.one(use(bad, bad, bad, (False, text)), about=about)
            self.assertEqual((found["cause"]["key"], found["fault"]), (f"optional-package: {name}", "needs one more package"))
            self.assertEqual(self.one(use(bad, bad, bad, (False, text)), about=about, installed=("hexbin", "RaggedExperiment", "MultiAssayExperiment"))["fault"], "ours")

    def test_an_example_that_names_an_absent_optional_package_is_not_ours(self):
        bad = failed("odd")
        found = self.one(use(bad, bad, bad, (False, "odd"), suggests=["hexbin"]), about=dict(Suggests="hexbin"))
        self.assertEqual((found["fault"], found["fact"]), ("unknown", "the example names `hexbin`, which is optional and absent"))
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd"), suggests=["hexbin"]), installed=("hexbin",))["fault"], "ours")

    def test_a_version_of_r_with_a_dash_is_the_same_in_conda(self):
        bad = failed("odd")
        self.assertEqual(self.one(use(bad, bad, bad, (False, "odd")), public=PUBLIC | dict(version="4.13-31"), version="4.13_31")["fault"], "ours")

    def test_a_text_of_the_network_that_passes_in_the_public_order_needs_the_network(self):
        bad = failed("cannot download pathway data: are you offline?") | dict(out="Could not resolve host: x.org")
        self.assertEqual(self.one(use(bad, None, None, (True, "")))["fault"], "needs the network")

    def test_the_failure_behind_the_one_of_the_network_is_visible(self):
        bad = failed("Could not resolve host: x.org")
        found = self.one(use(bad, bad, failed("setting scipen=1e+11 is out of range", "base")))
        self.assertEqual((found["cause"]["key"], found["then"]["kind"]), ("network", "refused"))
        found = self.one(use(bad, bad, failed("cannot open URL 'https://x.org/a': HTTP status was '503 Service Unavailable'")))
        self.assertEqual((found["fault"], found.get("then")), ("needs the network", None))

    def test_a_program_that_only_mentions_the_network_does_not_need_it(self):
        def ended(out):
            return dict(rc=1, ok=False, runnable=True, out=out)
        bad = ended("UnknownHostException: Temporary failure in name resolution\nodd")
        found = self.one(use(bad, bad, ended("odd"), what="program", language="program", part=None))
        self.assertEqual((found["cause"]["key"], found["cause"]["sentence"], found["fault"]), ("unknown", "odd", "unknown"))

    def test_a_python_that_r_does_not_find_is_visible_behind_the_last_error(self):
        bad = failed("setting scipen=1e+11 is out of range", "base") | dict(out="cannot open URL 'https://astral.sh/uv/install.sh'\n")
        found = self.one(use(bad, bad, bad))
        self.assertEqual((found["cause"]["kind"], found["also"]["key"]), ("refused", "no-python-in-r"))
        bad = failed("cannot open URL 'https://repo.anaconda.com/miniconda/Miniconda3-latest-Linux-x86_64.sh'")
        self.assertEqual(self.one(use(bad, bad, failed("odd", "reticulate")))["cause"]["key"], "absent-program: conda")
        wrong = dict(rc=1, ok=False, runnable=True, out="", facts=dict(message="unused argument (a = 1)", call="f(a = 1)", call_package="mypkg", frames=[]))
        self.assertEqual(self.one(use(wrong, wrong, wrong))["fault"], "theirs")
        bad = failed("Unable to find conda binary. Is Anaconda installed?")
        self.assertEqual(self.one(use(bad, bad, OK))["fault"], "ours")

    def test_two_results_are_not_stable_but_a_limit_is_not_a_result(self):
        self.assertEqual(self.one(use(failed("odd"), OK))["state"], "not stable")
        self.assertEqual(self.one(use(dict(rc=137, ok=False, runnable=True, out="", timeout=60), OK))["state"], "ok")

    def test_the_same_failure_of_many_uses_is_tried_again_some_times(self):
        def run(passes):
            done, seen = [use(failed("same 1")) for _ in range(9)] + [use(failed("other"))], []

            def one(some):
                seen.extend(some)
                return [OK if d is done[passes] else failed("same 1") for d in some] if passes is not None else [failed("x") for _ in some]
            tried(done, "again", one)
            return len(seen), sum(d["again"] is not None for d in done)
        self.assertEqual(run(None), (4, 4))
        self.assertEqual(run(1), (10, 10))

    def test_a_package_with_only_heavy_examples_gets_the_machine_for_one(self):
        slow = dict(rc=137, ok=False, runnable=True, out="", timeout=60, oom_kills=0)
        done = [use(slow, slow, part="dontrun"), use(slow, slow | dict(timeout=None, oom_kills=1), part="donttest"), use(slow | dict(timeout=None), part="plain")]
        self.assertIs(heaviest(done), done[1])
        self.assertIsNone(heaviest(done[2:]))

    def result(self, *done, by_hand=False):
        return verdict.of_package(verdict.of_uses(list(done), {}, PUBLIC, "mypkg", "1.0", lambda name: None), by_hand)

    def test_works_needs_a_real_use(self):
        self.assertEqual(self.result(), "not measured")
        self.assertEqual(self.result(use(OK, what="import", language="python")), "loads")
        self.assertEqual(self.result(use(OK)), "works")
        self.assertEqual(self.result(use(OK), use(failed("no more"), failed("no more"), failed("no more"))), "works")
        gone = failed("'f' is not an exported object from 'namespace:x'")
        self.assertEqual(self.result(use(OK), use(gone, gone, gone)), "works in part")
        self.assertEqual(self.result(use(gone, gone, gone)), "does not work")

    def test_a_package_whose_examples_only_need_the_network_is_no_failure(self):
        bad = failed("Could not resolve host: x.org")
        self.assertEqual(self.result(use(bad, bad, OK), use(OK, what="import", language="python")), "loads")

    def test_an_example_that_finds_no_python_or_no_network_and_does_nothing_is_no_proof(self):
        self.assertEqual(self.result(use(OK | dict(out="Downloading uv... cannot open URL 'https://astral.sh/uv/install.sh'"))), "does not work")
        self.assertEqual(self.result(use(OK | dict(out="Could not resolve host: x.org"))), "not measured")

    def test_a_pass_with_no_python_keeps_its_log(self):
        first = OK | dict(seconds=1.0, facts=None, out="cannot open URL 'https://astral.sh/uv/install.sh'")
        raw = dict(uses=[use(first), use(OK | dict(seconds=1.0, facts=None))], about={}, public=None, found=dict(name="mypkg", version="1.0"), versions={}, has_tests=False)
        with tempfile.TemporaryDirectory() as folder:
            _, (idle, good) = grade.of_raw(raw, folder)
            with open(f"{folder}/{idle['log']}") as log:
                self.assertIn("astral.sh", log.read())
        self.assertNotIn("log", good)

    def test_the_test_by_hand_counts_only_when_it_is_asked(self):
        hand = use(failed("odd"), failed("odd"), failed("odd"), what="by hand")
        self.assertEqual(self.result(use(OK), hand), "works")
        self.assertEqual(self.result(use(OK), hand, by_hand=True), "does not work")


if __name__ == "__main__":
    unittest.main()
