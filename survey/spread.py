"""spread.py <order.tsv of the list> <count that stays>: the list of the run, on stdout.

GitHub has a limit of requests for each hour, thus its packages have equal distances after the first <count>. Each of
the two groups keeps its order.
"""
import csv
import sys


def spread(rows, fixed):
    first, rest = rows[:fixed], rows[fixed:]
    github, others = [r for r in rest if r[1] == "--github"], [r for r in rest if r[1] != "--github"]
    # In the middle of its part, thus the first one does not come directly after the fixed ones.
    at = [((i + 0.5) / len(github), 0, r) for i, r in enumerate(github)] + [((i + 0.5) / len(others), 1, r) for i, r in enumerate(others)]
    return first + [r for _, _, r in sorted(at, key=lambda part: part[:2])]


if __name__ == "__main__":
    with open(sys.argv[1], newline="") as handle:
        rows = [row[:3] for row in csv.reader(handle, delimiter="\t")][1:]
    for name, flag, request in spread(rows, int(sys.argv[2])):
        print(name, flag, request, "", "", "arm64", sep="\t")
