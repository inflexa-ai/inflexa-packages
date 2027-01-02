import json
import os
import subprocess as sp
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import large

PASSED = [dict(name=n, what=w, state="ok") for n, w in
          [("import a.b", "import"), ("example 1", "example"), ("example 2", "example"), ("example 3", "example"), ("example 4", "example"),
           ("example 5", "example"), ("example 6", "example"), ("by hand x.R", "by hand"), ("program p", "program")]]


def alone(state="installs", version="1.0", uses=PASSED):
    return dict(state=state, installed=dict(version=version) if state == "installs" else None, uses=uses)


def here(state="installs", version="1.0", failed=(), ran=("example 1",), kind=None):
    return dict(state=state, version=version, ran=list(ran), failed=[dict(use=n) for n in failed], cause=dict(kind=kind) if kind else None)


class Rules(unittest.TestCase):
    def test_the_free_space_of_the_mac_decides(self):
        self.assertEqual([large.decide(gb) for gb in (41, 40, 39.9, 33, 32.9)], ["go", "go", "tell", "tell", "stop"])
        self.assertEqual([large.decide(gb, True) for gb in (32, 30, 29.9)], ["go", "go", "stop"])

    def test_the_uses_are_six_that_passed_alone_and_the_proof_comes_first(self):
        failed = [dict(name="example 0", what="example", state="failed"), dict(name="example 9", what="example", state="ok", met="no network")]
        self.assertEqual(large.wanted(alone(uses=failed + PASSED)), ["by hand x.R", "example 1", "example 2", "example 3", "example 4", "example 5"])
        self.assertEqual(large.wanted(alone(uses=PASSED[:1])), ["import a.b"])
        self.assertEqual(large.wanted(None), [])

    def test_a_failure_counts_only_against_the_same_package_alone(self):
        self.assertEqual(large.outcome(alone(), here()), "works")
        self.assertEqual(large.outcome(alone(), here(failed=["example 1"])), "fails only here")
        self.assertEqual(large.outcome(alone(version="1.1"), here(failed=["example 1"])), "another version, and it fails")
        self.assertEqual(large.outcome(alone(version="1.1"), here()), "works, in another version")
        self.assertEqual(large.outcome(alone(uses=[]), here(ran=[])), "installs, and no use passed alone")
        self.assertEqual(large.outcome(alone(), here("does not install", kind="conflict")), "cannot join")
        self.assertEqual(large.outcome(alone("does not install"), here("does not install", kind="no-wheel")), "does not install alone too")
        self.assertEqual(large.outcome(alone("does not install"), here(ran=[])), "installs only here")
        self.assertEqual(large.outcome(None, here(ran=[])), "no result alone")

    def test_a_limit_of_this_mac_is_no_fault_of_a_package(self):
        for kind in ("memory", "time", "machine", "harness", "disk"):
            self.assertEqual(large.outcome(alone(), here("does not install", kind=kind)), "not measured")

    def test_a_move_is_silent_when_the_result_does_not_name_it(self):
        old = {"r-a": "1", "pypi:b": "1", "c": "1", "gone": "1", "same": "1"}
        new = {"r-a": "2", "pypi:b": "2", "c": "2", "same": "1", "new": "1"}

        def package(name):
            return dict(section="conda", name=name, version="2")
        result = dict(changed=[dict(environment="default", **{"from": package("r-a"), "to": package("r-a")}), dict(environment="default", **{"from": package("B"), "to": package("B")})],
                      left=[dict(environment="default", **package("gone"))])
        moved = large.moves(old, new, result)
        self.assertEqual({m["name"]: (m["before"], m["after"], m["silent"]) for m in moved},
                         {"r-a": ("1", "2", False), "pypi:b": ("1", "2", False), "c": ("1", "2", True), "gone": ("1", None, False)})

    def test_the_install_that_breaks_a_package_is_found_in_half_steps(self):
        asked = []

        def bad(step):
            asked.append(step)
            return step >= 38
        self.assertEqual(large.first_bad(3, 50, bad), 38)
        self.assertLessEqual(len(asked), 6)

    def test_a_check_of_all_comes_after_each_hundred_and_at_the_end(self):
        self.assertEqual([n for n in range(1, 121) if large.is_check(n, 120)], [100, 120])


class Order(unittest.TestCase):
    def test_the_github_packages_are_spread_and_the_pilot_stays_first(self):
        import spread
        rows = [[f"g{i}" if i % 3 == 0 and i < 60 else f"p{i}", "--github" if i % 3 == 0 and i < 60 else "--cran"] for i in range(200)]
        new = spread.spread(rows, 10)
        self.assertEqual(new[:10], rows[:10])
        self.assertEqual(sorted(new), sorted(rows))
        for flag in (True, False):
            self.assertEqual([r for r in new if (r[1] == "--github") == flag], [r for r in rows if (r[1] == "--github") == flag])
        at = [i for i, row in enumerate(new) if row[1] == "--github" and i >= 10]
        self.assertLessEqual({b - a for a, b in zip(at, at[1:])}, {11, 12, 13})


class State(unittest.TestCase):
    def test_a_write_that_stops_leaves_the_old_state(self):
        with tempfile.TemporaryDirectory() as folder:
            path = f"{folder}/state.json"
            large.save(path, dict(done=["a"]))
            with self.assertRaises(TypeError):
                large.save(path, dict(done=["a", object()]))
            with open(path) as handle:
                self.assertEqual(json.load(handle), dict(done=["a"]))


class Loop(unittest.TestCase):
    """The loop with a false Docker: `step` answers at once and writes what it was asked."""

    def run_it(self, names, count=None, workers=2, free=lambda: 50, done=(), alone=(), fails=(), alone_only=False):
        calls, lock, now, most = [], threading.Lock(), [0], [0]

        class False_(large.Run):
            def step(self, slot, command, *arguments):
                if command == "done":
                    return dict(packages=[dict(id=n) for n in done], alone=list(alone), checked=0), None
                name = json.loads(arguments[0])[0] if command in ("step", "install", "uses", "failed") else ""
                with lock:
                    calls.append((command, name))
                    now[0] += slot.startswith("alone")
                    most[0] = max(most[0], now[0])
                time.sleep(0.01)
                with lock:
                    now[0] -= slot.startswith("alone")
                if (command, name) in fails:
                    return None, fails[command, name]
                return dict(outcome="works", seconds=1, next=None, broke=[]), None
        with tempfile.TemporaryDirectory() as folder:
            run = False_(f"{folder}/status", folder, free, pressure=lambda: 1)
            large.stop_leftovers = lambda: None
            run.main([[n, "--cran", n, ""] for n in names], count or len(names), workers, alone_only)
            text = ""
            if os.path.exists(f"{folder}/status"):
                with open(f"{folder}/status") as handle:
                    text = handle.read()
        return calls, most[0], text

    def test_the_large_project_takes_a_package_after_its_result_alone_and_in_the_order(self):
        names = [f"p{i}" for i in range(8)]
        calls, most, _ = self.run_it(names)
        self.assertEqual([n for c, n in calls if c == "step"], names)
        for name in names:
            self.assertLess(calls.index(("install", name)), calls.index(("uses", name)))
            self.assertLess(calls.index(("uses", name)), calls.index(("step", name)))
        self.assertEqual(most, 2)

    def test_with_no_worker_only_one_package_is_on_the_mac(self):
        calls, most, _ = self.run_it(["a", "b", "c"], workers=0, alone=["b"])
        self.assertEqual([c for c in calls if c[1]], [("install", "a"), ("uses", "a"), ("step", "a"), ("step", "b"), ("install", "c"), ("uses", "c"), ("step", "c")])

    def test_a_second_start_does_only_what_is_open(self):
        calls, _, _ = self.run_it(["a", "b", "c"], done=["a"], alone=["a", "b"])
        self.assertEqual(sorted(c for c in calls if c[1]), [("install", "c"), ("step", "b"), ("step", "c"), ("uses", "c")])

    def test_the_tests_by_hand_can_run_with_no_large_project(self):
        calls, _, _ = self.run_it(["a", "b"], alone_only=True)
        self.assertEqual({c for c, _ in calls}, {"install", "uses"})

    def test_a_full_disk_stops_both_parts_and_says_so(self):
        space = iter([50, 50, 14])
        calls, _, text = self.run_it([f"p{i}" for i in range(9)], workers=1, free=lambda: next(space, 14))
        self.assertLess(len(calls), 6)
        self.assertTrue(text.startswith("needs-decision: disk"), text)

    def test_a_part_that_fails_is_a_record_and_the_run_goes_on(self):
        calls, _, text = self.run_it(["a", "b", "c"], workers=1, fails={("install", "a"): "exit code 124", ("step", "b"): "exit code 1"})
        self.assertEqual([c for c, _ in calls if c.startswith("failed")], ["failed", "failed"])
        self.assertEqual([n for c, n in calls if c == "step"], ["a", "b", "c"])
        self.assertEqual(text, "")

    def test_three_parts_that_fail_one_after_the_other_end_the_run(self):
        calls, _, text = self.run_it([f"p{i}" for i in range(9)], workers=1, alone_only=True, fails={("install", f"p{i}"): "exit code 1" for i in range(9)})
        self.assertEqual(sum(c == "install" for c, _ in calls), 3)
        self.assertTrue(text.startswith("needs-decision: the harness"), text)

    def test_a_package_that_the_disk_stopped_has_no_result(self):
        calls, _, text = self.run_it(["a", "b"], workers=1, fails={("install", "a"): "disk"})
        self.assertEqual((calls, text[:20]), ([("install", "a")], "needs-decision: disk"))


class Memory(unittest.TestCase):
    def test_a_large_package_waits_and_a_small_one_goes_on_beside_it(self):
        budget, log = large.Budget(10), []

        def one(name, need, seconds):
            with budget.of(need):
                log.append(("in", name))
                time.sleep(seconds)
                log.append(("out", name))
        threads = [threading.Thread(target=one, args=a) for a in (("half", 6, 0.2), ("large", 8, 0.01), ("small", 2, 0.01))]
        for thread in threads:
            thread.start()
            time.sleep(0.03)
        for thread in threads:
            thread.join(5)
        self.assertLess(log.index(("in", "small")), log.index(("out", "half")))
        self.assertGreater(log.index(("in", "large")), log.index(("out", "half")))

    def test_nothing_passes_a_package_that_waited_too_long(self):
        budget, log = large.Budget(10, patience=0.05), []

        def one(name, need, seconds):
            with budget.of(need):
                log.append(name)
                time.sleep(seconds)
        threads = [threading.Thread(target=one, args=a) for a in (("half", 6, 0.3), ("large", 8, 0.01), ("late", 2, 0.01))]
        for thread in threads:
            thread.start()
            time.sleep(0.1)
        for thread in threads:
            thread.join(5)
        self.assertEqual(log, ["half", "large", "late"])

    def test_a_package_that_needs_more_than_all_runs_alone(self):
        budget = large.Budget(10)
        with budget.of(50):
            self.assertEqual(budget.used, 10)
        self.assertEqual(budget.used, 0)

    def test_fewer_workers_run_fewer_packages(self):
        workers, now, most = large.Workers(3), [0], [0]
        workers.less()
        workers.less()
        workers.less()

        def one():
            with workers.turn():
                now[0] += 1
                most[0] = max(most[0], now[0])
                time.sleep(0.02)
                now[0] -= 1
        threads = [threading.Thread(target=one) for _ in range(4)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(5)
        self.assertEqual(most[0], 1)

    def test_the_need_comes_from_the_known_peak(self):
        peaks = dict(rstan=[4.0, 11.0], small=[0.4, 0.2])
        self.assertAlmostEqual(large.need_of(peaks, "rstan", "uses"), 11 * large.MORE)
        self.assertAlmostEqual(large.need_of(peaks, "small", "install"), large.LEAST)
        self.assertEqual(large.need_of(peaks, "new", "install"), large.UNKNOWN)

    def test_a_part_that_the_memory_stopped_runs_again_with_all_of_it(self):
        needs = []

        class False_(large.Run):
            def step(self, slot, command, *arguments):
                needs.append((command, self.budget.used))
                return dict(result="works", seconds=1, oom=len(needs) == 2), None
        with tempfile.TemporaryDirectory() as folder:
            run = False_(f"{folder}/status", folder, lambda: 40, memory=10)
            run.measure("alone-0", "alone", ["a", "--cran", "a", ""], ("install", "uses"), "a alone")
        self.assertEqual(needs, [("install", large.UNKNOWN), ("uses", large.UNKNOWN), ("install", 10), ("uses", 10)])


class Pressure(unittest.TestCase):
    def run_with(self, folder, live):
        run = large.Run(f"{folder}/status", folder, lambda: 40)
        run.turns, run.running, run.live = large.Workers(4), {f"alone-{i}": (i, f"p{i}") for i in range(3)}, set(live)
        return run

    def test_a_warning_takes_one_worker_each_time_that_it_comes(self):
        with tempfile.TemporaryDirectory() as folder:
            run, counts = self.run_with(folder, ()), []
            for i, level in enumerate((1, 2, 2, 1, 1, 2)):
                run.look(level, i)
                counts.append(run.turns.count)
        self.assertEqual((counts, run.marked), ([4, 3, 3, 3, 3, 2], set()))

    def test_a_critical_level_stops_the_newest_package_that_runs_and_then_waits_for_the_effect(self):
        with tempfile.TemporaryDirectory() as folder:
            run, seen = self.run_with(folder, ("alone-0", "alone-1")), []
            for now in (100, 105, 131):
                run.look(4, now)
                seen.append((sorted(run.marked), run.turns.count))
            with open(f"{folder}/curve.jsonl") as curve:
                names = [json.loads(line)["id"] for line in curve]
        self.assertEqual(seen, [(["alone-1"], 3), (["alone-1"], 3), (["alone-0", "alone-1"], 2)])
        self.assertEqual(names, ["p1", "p0"])

    def test_a_stopped_package_runs_again_and_after_two_stops_it_is_not_measured(self):
        for stops, last in ((1, "uses"), (2, "failed")):
            calls = []

            class False_(large.Run):
                def step(self, slot, command, *arguments):
                    calls.append(command)
                    return (None, "pressure") if command == "install" and calls.count("install") <= stops else (dict(id="a", result="x"), None)
            with tempfile.TemporaryDirectory() as folder:
                run = False_(f"{folder}/status", folder, lambda: 40)
                run.turns = large.Workers(1)
                self.assertTrue(run.package("alone-0", "alone", ["a", "--cran", "a", ""], ("install", "uses"), "a alone", run.turns.turn))
            self.assertEqual((calls[-1], calls.count("install"), run.faults), (last, 2, 0))

    def test_the_limit_of_github_waits_with_no_worker_and_runs_the_package_again(self):
        import causes
        for part, first in (("alone", causes.GITHUB_LIMIT), ("large", dict(key=causes.GITHUB_LIMIT))):
            answers, waited = [dict(id="a", cause=first), dict(id="a", cause=None)], []

            class False_(large.Run):
                def step(self, slot, command, *arguments):
                    return answers.pop(0), None

                def wait_for_github(self):
                    waited.append(self.turns.active)
            with tempfile.TemporaryDirectory() as folder:
                run = False_(f"{folder}/status", folder, lambda: 40)
                run.turns = large.Workers(1)
                self.assertIsNone(run.package("alone-0", part, ["a", "--github", "a/a", ""], ("step",), "a", run.turns.turn)["cause"])
            self.assertEqual(waited, [0])

    def test_a_package_that_needs_more_than_the_limit_of_github_ends_and_the_others_do_not_wait(self):
        import causes
        for alone_only in (True, False):
            order, waits = [], []

            class False_(large.Run):
                def step(self, slot, command, *arguments):
                    if command in ("done", "checked"):
                        return dict(alone=[], packages=[], checked=0), None
                    if command == "check":
                        return dict(next=None, broke=[], ran=0), None
                    name = json.loads(arguments[0])[0]
                    order.append((command, name))
                    limited = name == "big" and command != "install"
                    return dict(id=name, result="not measured" if limited else "works", outcome="x", seconds=1, cause=causes.GITHUB_LIMIT if limited else None), None

                def wait_for_github(self):
                    waits.append(len(order))
            lines = [["big", "--github", "x/big", ""]] + [[f"p{i}", "--cran", f"p{i}", ""] for i in range(3)]
            with tempfile.TemporaryDirectory() as folder, mock.patch.object(large, "stop_leftovers"):
                run = False_(f"{folder}/status", folder, lambda: 40, pressure=lambda: 1)
                thread = threading.Thread(target=run.main, args=(lines, 4, 1, alone_only), daemon=True)
                thread.start()
                thread.join(20)
                self.assertFalse(thread.is_alive())
            tries = [i for i, call in enumerate(order) if call == ("uses", "big")]
            self.assertEqual(len(tries), 2 + large.MAX_LIMITS)
            self.assertGreater(tries[1], order.index(("uses", "p2")))
            self.assertEqual(sum(name == "p2" and command == "step" for command, name in order), 0 if alone_only else 1)

    def test_the_token_goes_by_its_name_and_only_a_fine_grained_one_is_good(self):
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/bell-labs", "w") as handle:
                handle.write('#!/bin/bash\necho "ARGUMENTS $*"\necho "LARGE {}"\n')
            os.chmod(f"{folder}/bell-labs", 0o755)
            env = os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}", PYTHONPATH=HERE, GITHUB_TOKEN="github_pat_secret")
            sp.run([sys.executable, "-c", "import large; large.Run('status', '.', lambda: 40).step('large', 'done')"], check=True, cwd=folder, env=env)
            with open(f"{folder}/large.log") as handle:
                text = handle.read()
        self.assertIn(" -e GITHUB_TOKEN ", text)
        self.assertNotIn("secret", text)
        for token, good in ((None, True), ("", True), ("github_pat_x", True), ("gho_x", False), ("ghp_x", False)):
            self.assertEqual(large.is_good_token(token), good)

    def test_a_marked_step_ends_its_process_and_has_no_answer(self):
        with tempfile.TemporaryDirectory() as folder:
            for name, text in (("docker", f'echo "$*" >>{folder}/calls'), ("bell-labs", "echo 'LARGE {}'; exec sleep 60")):
                with open(f"{folder}/{name}", "w") as handle:
                    handle.write(f"#!/bin/bash\n{text}\n")
                os.chmod(f"{folder}/{name}", 0o755)
            code = "import large; r = large.Run('status', '.', lambda: 40); r.marked.add('alone-0'); print(r.step('alone-0', 'install'))"
            start = time.time()
            done = sp.run([sys.executable, "-c", code], capture_output=True, text=True, cwd=folder, env=os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}", PYTHONPATH=HERE))
        self.assertEqual(done.stdout, "(None, 'pressure')\n", done.stderr)
        self.assertLess(time.time() - start, 20)


class Time(unittest.TestCase):
    def test_the_uses_of_a_package_end_at_the_deadline(self):
        import use
        old, use.DEADLINE = use.DEADLINE, time.time() - 1
        try:
            self.assertEqual(use.run_all(None, [dict(name="a")], "", 300, 60), [None])
            self.assertEqual(use.left(600), 0)
        finally:
            use.DEADLINE = old
        self.assertEqual(use.left(600), 600)


class Disk(unittest.TestCase):
    def test_a_use_that_fills_the_disk_stops_and_has_its_own_cause(self):
        import causes
        code = "import json, use\nplace = use.Place('.', 'b', 'g', 'image', '1:1'); place.mounts = []\nprint(json.dumps(place.run('x', 60)[0]))"
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/docker", "w") as handle:
                # `run` writes 3 MB into the folder of the use and goes on until `kill`.
                handle.write(f'''#!/bin/bash
case $1 in
run) home=$(sed -E "s/.* ([^ ]+):\\/work .*/\\1/" <<<"$*"); head -c 3000000 /dev/zero >"$home/model"; for i in $(seq 200); do [ -e {folder}/killed ] && exit 137; sleep 0.1; done ;;
kill) touch {folder}/killed ;;
esac
''')
            os.chmod(f"{folder}/docker", 0o755)
            done = sp.run([sys.executable, "-c", code], capture_output=True, text=True, cwd=folder,
                          env=os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}", PYTHONPATH=HERE, SURVEY_USE_DISK="0.001"))
            state = json.loads(done.stdout)
        self.assertEqual((state["disk"], state["timeout"], state["signal"]), (0.001, None, None))
        self.assertLess(state["seconds"], 15)
        self.assertEqual(causes.of_use(dict(language="python", out="") | state, "a")["key"], "disk: a use")


class Containers(unittest.TestCase):
    """With a false `docker` that writes its arguments."""

    def test_only_containers_with_our_label_stop(self):
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/docker", "w") as handle:
                handle.write(f'#!/bin/bash\necho "$*" >>{folder}/calls\n[ "$1" != ps ] || [[ "$*" != *"label=survey=large"* ]] || echo ours\n')
            os.chmod(f"{folder}/docker", 0o755)
            code = "import use; use.stop_ours()"
            sp.run([sys.executable, "-c", code], check=True, cwd=HERE, env=os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}", SURVEY_LABEL="survey=large"))
            with open(f"{folder}/calls") as handle:
                self.assertEqual(handle.read().splitlines(), ["ps -q --filter label=survey=large", "kill ours"])

    def test_a_step_does_not_stop_its_own_driver_and_the_loop_does(self):
        with open(f"{HERE}/large.py") as handle:
            text = handle.read()
        self.assertIn('"--label", f"survey-driver=large-{slot}"', text)
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/docker", "w") as handle:
                handle.write(f'#!/bin/bash\necho "$*" >>{folder}/calls\n')
            os.chmod(f"{folder}/docker", 0o755)
            sp.run([sys.executable, "-c", "import large; large.stop_containers('alone-1')"], check=True, cwd=HERE, env=os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}"))
            with open(f"{folder}/calls") as handle:
                self.assertEqual(handle.read().splitlines(), ["ps -aq --filter label=survey-driver=large-alone-1", "ps -aq --filter label=survey=large-alone-1"])

    def test_a_start_stops_what_a_dead_run_left_and_nothing_else(self):
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/docker", "w") as handle:
                handle.write(f'#!/bin/bash\necho "$*" >>{folder}/calls\n[ "$3" != --format ] || printf "%s\\n" "large-alone-1 " " large-alone-1" " large-check" " other" " "\n[ "$2" != -aq ] || echo "id-${{4##*=}}"\n')
            os.chmod(f"{folder}/docker", 0o755)
            sp.run([sys.executable, "-c", "import large; large.stop_leftovers()"], check=True, cwd=HERE, env=os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}"))
            with open(f"{folder}/calls") as handle:
                self.assertEqual([c for c in handle.read().splitlines() if c.startswith("rm")], ["rm -fv id-large-alone-1"] * 2)

    def test_a_second_run_beside_a_live_one_does_not_start(self):
        import fcntl
        with tempfile.TemporaryDirectory() as folder, open(f"{folder}/lock", "w") as lock:
            with open(f"{folder}/docker", "w") as handle:
                handle.write(f'#!/bin/bash\necho "$*" >>{folder}/calls\n')
            os.chmod(f"{folder}/docker", 0o755)
            fcntl.flock(lock, fcntl.LOCK_EX)
            done = sp.run([sys.executable, f"{HERE}/large.py", f"{HERE}/lists/pilot.tsv", "1", f"{folder}/status", folder], capture_output=True, text=True, env=os.environ | dict(PATH=f"{folder}:{os.environ['PATH']}"))
            self.assertIn("BlockingIOError", done.stderr)
            self.assertFalse(os.path.exists(f"{folder}/calls"))

    def test_the_events_of_docker_name_each_container(self):
        with open(f"{HERE}/one.py") as handle:
            self.assertIn('"{{.Action}} {{.Actor.ID}}"', handle.read())

    def test_each_container_that_the_harness_starts_has_the_label(self):
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/docker", "w") as handle:
                handle.write('#!/bin/bash\necho "$*"\n')
            os.chmod(f"{folder}/docker", 0o755)
            out = sp.run(["bash", f"{HERE}/bin/docker", "run", "--rm", "image", "install", "plan"], check=True, capture_output=True, text=True,
                         env=os.environ | dict(SURVEY_DOCKER=f"{folder}/docker", SURVEY_LABEL="survey=large", SURVEY_MEMORY="6g", SURVEY_CGROUP="/ours")).stdout
            few = {what: sp.run(["bash", f"{HERE}/bin/docker", "run", "--rm", "image", "inflexa-pkg", "install", what, "--json"], check=True, capture_output=True, text=True,
                                env=os.environ | dict(SURVEY_DOCKER=f"{folder}/docker", SURVEY_LABEL="survey=large", SURVEY_MEMORY="6g", SURVEY_CHECK_CPUS="0-3")).stdout for what in ("check", "build")}
        self.assertTrue(out.startswith("run --label survey=large --cgroup-parent /ours --memory 6g "), out)
        self.assertNotIn("--cpuset-cpus", out)
        self.assertIn(" --cpuset-cpus 0-3 --rm image ", few["check"])
        self.assertNotIn("--cpuset-cpus", few["build"])
        for name in ("one.py", "use.py", "large.py", "large_step.py"):
            with open(f"{HERE}/{name}") as handle:
                text = handle.read()
            self.assertNotRegex(text, r"prune|docker ps -q *\|")
            self.assertEqual(text.count('"docker", "run"'), text.count('"docker", "run", *ours(), ') + text.count('"docker", "run", "--label", f"survey-driver=large-{slot}", "--cgroup-parent", CGROUP, '), name)


if __name__ == "__main__":
    unittest.main()
