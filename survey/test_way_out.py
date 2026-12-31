"""The way out that the harness takes, from the recorded results of 2026-12-30."""
import glob
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from one import Package
from test_causes import PROOF


def way(result, flag="--github", request="o/p", extra=()):
    return Package.way_out(None, dict(result=result, flag=flag, request=request, extra=list(extra)))


def recorded(run, name):
    with open(glob.glob(f"{PROOF}/runs/{run}/*/{name}/result.json")[0]) as handle:
        return json.load(handle)


class WayOut(unittest.TestCase):
    def test_it_adds_each_repair_that_the_result_names(self):
        self.assertEqual(way(recorded("52635318693", "SnapATAC")), ("--github", "o/p", ["--repair", "r-snapatac=package:r-dosnow"]))
        self.assertEqual(way(recorded("52638143899", "SnapATAC+repair"), extra=["--repair", "r-snapatac=package:r-dosnow"]),
                         ("--github", "o/p", ["--repair", "r-snapatac=package:r-dosnow", "--repair", "r-snapatac=package:r-plot3d"]))
        self.assertEqual(way(recorded("52635318693", "seurat-wrappers"))[2], ["--repair", "r-seuratwrappers=package:r-r.utils", "--repair", "r-seuratwrappers=package:r-reticulate"])

    def test_it_takes_the_request_that_the_hint_names(self):
        self.assertEqual(way(recorded("52635318693", "hnswlib"), "--pypi", "hnswlib"), ("--conda", "hnswlib", []))

    def test_a_hostile_result_gives_no_argument(self):
        for text in ("r-x=package:r-y; rm -rf /", "r-x=package:$(id)", "--project=/", "r-x=package:r-y\n--base=/", "r-x=data:system('id')"):
            self.assertIsNone(way(dict(candidates=[text])), text)
        self.assertIsNone(way(dict(conflict=dict(hint="request `--base=/etc` in `[dependencies]`"))))

    def test_the_same_repair_a_second_time_is_no_way_out(self):
        self.assertIsNone(way(dict(candidates=["r-x=package:r-y"]), extra=["--repair", "r-x=package:r-y"]))


if __name__ == "__main__":
    unittest.main()
