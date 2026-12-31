import json
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import plan
import report

GONE = dict(kind="removed", object="SeuratObject::GetAssayData(slot)", key="removed: SeuratObject::GetAssayData(slot)", sentence="gone | `x`", function_package="SeuratObject", version="5.4.0")


def record(name, result="works", uses=(), **more):
    return dict(id=name, flag="--cran", request=name, options={}, state="installs", result=result, with_test_by_hand=None, cause=None, way_out=None, uses=list(uses),
                asked=[], seconds=60, resources={}, installed=dict(disk=1, about={}),
                identity=dict(arch="amd64", product="a" * 40, harness="b", program="p", date="2026-12-31T00:00Z", job="https://x/1")) | more


class Report(unittest.TestCase):
    def page(self, records, lines=None):
        with tempfile.TemporaryDirectory() as folder:
            for r in records:
                os.makedirs(f"{folder}/r/rec-{r['id']}")
                with open(f"{folder}/r/rec-{r['id']}/record.json", "w") as handle:
                    json.dump(r, handle)
            with open(f"{folder}/run.tsv", "w") as handle:
                handle.writelines(line + "\n" for line in lines or [f"{r['id']}\t--cran\t{r['id']}\t\t\tamd64" for r in records])
            os.makedirs(f"{folder}/r", exist_ok=True)
            return report.page(f"{folder}/run.tsv", f"{folder}/r")[0]

    def test_one_cause_is_one_row_with_each_package_and_its_text_cannot_break_the_table(self):
        bad = dict(name="example a", what="example", part="plain", state="failed", seconds=1, cause=GONE, fault="too old for the base", log="uses/1.log")
        text = self.page([record("SCP", "works in part", [bad]), record("liana", "does not work", [bad, bad])])
        row = next(line for line in text.splitlines() if "| `removed" in line)
        self.assertIn("| 2 |", row)
        self.assertEqual(row.replace("¦", "").count("|"), 7)

    def test_a_package_that_no_metadata_names_is_on_the_page(self):
        def bad(kind, name):
            return dict(name="import a", what="import", state="failed", seconds=1, cause=GONE | dict(kind=kind, key=f"{kind}: {name}", version=None), fault="needs one more package", log="uses/1.log")
        text = self.page([record("sccoda", "loads", [bad("undeclared-package", "tf_keras"), bad("optional-package", "knitr")])])
        self.assertIn("| `undeclared-package: tf_keras` |", text)
        self.assertNotIn("knitr", text)

    def test_a_package_that_only_a_docstring_needs_is_no_cause(self):
        text = self.page([record("duckdb", "works", [dict(name="example a", what="docstring", state="failed", seconds=1, cause=GONE | dict(kind="undeclared-package", key="undeclared-package: pyspark"), fault="needs one more package", log="uses/1.log")])])
        self.assertNotIn("pyspark", text)

    def test_a_failure_behind_the_network_is_no_failure_of_today(self):
        net = GONE | dict(kind="network", key="network", version=None)
        text = self.page([record("rstan", "works in part", [dict(name="example a", what="example", part="plain", state="failed", seconds=1, cause=net, then=GONE, fault="needs the network", log="uses/1.log")])])
        self.assertIn("## Failures that the network hides today: 1", text)
        self.assertNotIn("## Packages that are too old", text)

    def test_the_page_stays_short_and_counts_what_it_leaves_out(self):
        bad = [dict(name=f"example {i}", what="example", part="plain", state="failed", seconds=1, cause=GONE | dict(key=f"removed: x::f{i}"), fault="too old for the base", log="uses/1.log") for i in range(14)]
        text = self.page([record("a", "works in part", bad)])
        self.assertEqual(text.count("| `removed: x::f"), report.ROWS)
        self.assertIn("4 more causes are in the second file, with 1 packages.", text)

    def test_each_unknown_text_is_on_the_page(self):
        bad = [dict(name=f"program {i}", what="program", state="failed", seconds=1, cause=dict(kind="unknown", key="unknown", object=None, sentence=text), fault="unknown", log=f"uses/{i}.log") for i, text in enumerate(("odd", "strange", "odd"))]
        text = self.page([record("meme", "loads", bad)])
        self.assertIn("1 of 1 packages with a failure", text)
        self.assertEqual((text.count("| odd |"), text.count("| strange |")), (1, 1))

    def test_a_package_that_no_source_gives_is_not_our_repair(self):
        text = self.page([record("SPATA2", "does not install", state="does not install", cause=GONE | dict(kind="no-source", key="no-source: ggalt", version=None))])
        self.assertIn("## Packages that need a package that no source gives: 1", text)
        self.assertNotIn("## What we must repair", text)

    def test_the_page_says_what_no_run_proved(self):
        def bad(fact):
            return dict(name="example a", what="example", part="plain", state="failed", seconds=1, cause=dict(kind="network", key="network", object=None, sentence="x"), fault="needs the network", fact=fact, log="uses/1.log")
        odd = dict(name="example b", what="example", part="plain", state="failed", seconds=1, cause=dict(kind="unknown", key="unknown", object=None, sentence="odd"), fault="unknown", log="uses/2.log")
        text = self.page([record("a", "works", [bad("it fails two times without the network, and passes with it"), bad("only the text of the error: no run with the network"), odd])])
        self.assertIn("1 of 2 examples that need the network have a run that proves it", text)
        self.assertIn("Packages with the result **works** that also have an example with an unknown reason: 1: a", text)

    def test_a_package_with_no_record_has_its_name_on_the_page(self):
        text = self.page([record("a")], ["a\t--cran\ta\t\t\tamd64", "b\t--cran\tb\t\t\tamd64"])
        self.assertIn("1 have a result, 1 have none", text)
        self.assertIn("`b` (linux-64)", text)

    def test_the_test_by_hand_shows_what_the_automatic_tests_miss(self):
        hand = dict(name="by hand", what="by hand", state="failed", seconds=1, cause=GONE, fault="too old for the base", log="uses/0.log")
        text = self.page([record("sceasy", "not measured", [hand], with_test_by_hand="does not work")])
        self.assertIn("| **no** |", text)
        self.assertNotIn("## Packages that are too old", text)

    def test_records_of_two_products_give_no_page(self):
        other = record("b")
        other["identity"] = other["identity"] | dict(product="c" * 40)
        with self.assertRaisesRegex(SystemExit, "more than one product"):
            self.page([record("a"), other])


class Plan(unittest.TestCase):
    def test_each_line_is_in_one_job_and_a_sequence_is_one_job_in_its_order(self):
        with tempfile.NamedTemporaryFile("w", suffix=".tsv") as handle:
            handle.writelines(f"p{i}\t--cran\tp\t\t{'seq=s' if i in (3, 5) else ''}\t{'arm64' if i == 1 else ''}\n" for i in range(11))
            handle.flush()
            jobs = plan.jobs(handle.name)
        self.assertEqual([line[0] for line in jobs["arm64", "seq-s"]], ["p3", "p5"])
        self.assertEqual(sorted(line[0] for (arch, _), lines in jobs.items() for line in lines if arch == "arm64"), sorted(f"p{i}" for i in range(11)))
        self.assertNotIn("p1", [line[0] for (arch, _), lines in jobs.items() for line in lines if arch == "amd64"])


if __name__ == "__main__":
    unittest.main()
