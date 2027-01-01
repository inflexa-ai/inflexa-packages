import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import grade
import verdict
from use import experiment_of, heaviest, ordered, says_ok, tried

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

    def test_the_same_error_with_the_network_is_not_the_network(self):
        first = failed("odd") | dict(out="no internet connection, thus no news\nError: odd")
        found = self.one(use(first, first, failed("odd"), None), public=None)
        self.assertEqual((found["cause"]["key"], found["fault"], found.get("then")), ("unknown", "unknown", None))

    def test_a_label_with_no_run_says_so(self):
        bad = failed("Could not resolve host: x.org")
        found = self.one(use(bad, bad, None, None), public=None)
        self.assertEqual((found["fault"], found["fact"]), ("needs the network", "only the text of the error: no run with the network"))

    def test_an_example_that_fails_because_r_has_no_python_counts(self):
        bad = failed("odd") | dict(out="Installation of Python not found\nError: odd")
        good, one = self.one(use(OK)), self.one(use(bad, bad, bad, None), public=None)
        self.assertEqual(verdict.of_package([good, one], False), "works in part")
        self.assertEqual(verdict.of_package([one], False), "not measured")

    def test_a_top_module_that_does_not_import_is_no_package_that_loads(self):
        gone = dict(rc=1, ok=False, runnable=True, out="", facts=dict(type="AttributeError", message="module 'numpy' has no attribute 'int'", frames=[]))
        def one(module, run):
            return use(run, run if run is gone else None, None, name=f"import {module}", what="import", language="python", module=module, part=None)
        def result(*uses):
            return verdict.of_package(verdict.of_uses(list(uses), {}, None, "mypkg", "1", lambda name: "2"), False)
        program = use(OK, name="program x", what="program", language="program", part=None)
        self.assertEqual(result(one("mypkg", gone), program), "does not work")
        self.assertEqual(result(one("mypkg", OK), one("mypkg.old", gone), program), "loads")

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

    def test_an_optional_package_behind_the_network_is_not_ours(self):
        first, then = failed("Could not resolve host: x.org"), failed("there is no package called 'parameters'")
        found = self.one(use(first, first, then, (False, "there is no package called 'parameters'")), about=dict(Suggests="parameters (>= 0.28.0)"))
        self.assertEqual((found["cause"]["kind"], found["fault"]), ("network", "needs one more package"))

    def test_a_program_of_python_has_the_metadata_of_its_package(self):
        bad = dict(rc=1, ok=False, runnable=True, out="Traceback (most recent call last):\n  File \"/opt/env/bin/x\", line 4, in <module>\n    from showit import tile\nModuleNotFoundError: No module named 'showit'")
        done = use(bad, bad, bad, name="program x", what="program", language="program", part=None)
        self.assertEqual(self.one(dict(done), about=dict(requires=[]))["cause"]["key"], "undeclared-package: showit")
        self.assertEqual(self.one(dict(done), about=dict(requires=["showit"]))["fault"], "ours")
        self.assertEqual(self.one(dict(done), about={})["fault"], "ours")

    def test_a_tool_whose_own_program_does_not_start_does_not_load(self):
        text = "Can't locate XML/Simple.pm in @INC (@INC entries checked: /opt/env/lib/perl5 .) at /opt/tools/bin/mypkg line 1."
        bad, like = dict(rc=1, ok=False, runnable=True, out=text), dict(what="program", language="program", part=None)
        main, other = use(bad, bad, bad, name="program mypkg", **like), use(OK, name="program mypkg-help", **like)
        done = verdict.of_uses([main, other], {}, None, "mypkg", "1.0", lambda name: None)
        self.assertEqual((done[0]["cause"]["key"], done[0]["fault"]), ("other-perl", "ours"))
        self.assertEqual(verdict.of_package(done, False, "mypkg"), "does not work")
        self.assertEqual(verdict.of_package(done, False, "another"), "loads")

    def test_a_tool_whose_own_environment_lacks_a_module_is_not_ours(self):
        text = "Traceback (most recent call last):\n  File \"/opt/tools/bin/x.py\", line 1, in <module>\n    import pandas\nModuleNotFoundError: No module named 'pandas'\ninterpreter: #!/opt/tools/bin/python3.12\n"
        bad = dict(rc=1, ok=False, runnable=True, out=text)
        found = self.one(use(bad, bad, bad, name="program x.py", what="program", language="program", part=None), about={})
        self.assertEqual((found["cause"]["key"], found["fault"]), ("own-environment: pandas", "theirs"))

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
        self.assertEqual(self.result(use(OK, what="import", language="python", module="mypkg")), "loads")
        self.assertEqual(self.result(use(OK)), "works")
        self.assertEqual(self.result(use(OK), use(failed("no more"), failed("no more"), failed("no more"))), "works")
        gone = failed("'f' is not an exported object from 'namespace:x'")
        self.assertEqual(self.result(use(OK), use(gone, gone, gone)), "works in part")
        self.assertEqual(self.result(use(gone, gone, gone)), "does not work")

    def test_a_package_whose_examples_only_need_the_network_is_no_failure(self):
        bad = failed("Could not resolve host: x.org")
        self.assertEqual(self.result(use(bad, bad, OK), use(OK, what="import", language="python", module="mypkg")), "loads")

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

    def test_a_progress_bar_before_the_ok_of_a_test_by_hand(self):
        self.assertTrue(says_ok("x\nOK 3\n"))
        self.assertTrue(says_ok("\rMap:   0%|          | 0/2 [00:00<?, ? examples/s]OK\n"))
        self.assertFalse(says_ok("NOT OK\n"))
        self.assertFalse(says_ok("BOOK\n"))

    def test_the_test_by_hand_counts_only_when_it_is_asked(self):
        hand = use(failed("odd"), failed("odd"), failed("odd"), what="by hand")
        self.assertEqual(self.result(use(OK), hand), "works")
        self.assertEqual(self.result(use(OK), hand, by_hand=True), "does not work")


class Experiments(unittest.TestCase):
    def test_each_service_gets_a_run_with_the_network_before_a_second_example_of_one(self):
        text = "[Errno -3] Temporary failure in name resolution"
        def d(name, host):
            return dict(use=dict(name=name), first=dict(failed(text), out=f"{text} https://{host}/a" if host else text))
        done = [d("a", "x.org"), d("b", "x.org"), d("c", "y.org"), d("d", None), d("e", None)]
        asked = []
        tried(done, "with_network", lambda uses: asked.extend(u["use"]["name"] for u in uses) or [None] * len(uses), experiment_of)
        self.assertEqual(asked, ["a", "c", "d", "e", "b"])

    def test_the_proof_comes_before_the_code_that_no_check_runs(self):
        parts = [dict(name=f"{part}{i}", what="example", language="R", part=part) for part in ("dontrun", "donttest", "plain") for i in range(5)]
        self.assertEqual([u["part"] for u in ordered(parts, 1)], ["plain"] * 5 + ["donttest"] * 5 + ["dontrun"] * 5)
        python = [dict(name=f"d{i}", what="docstring", language="python") for i in range(300)] + [dict(name=f"i{i}", what="import", language="python", module=f"a.b{i}") for i in range(30)]
        self.assertEqual(sum(u["what"] == "import" for u in ordered(python, 1)[:60]), 30)


if __name__ == "__main__":
    unittest.main()
