"""plan.py <run.tsv> jobs            the jobs of a run, as the matrix of GitHub
   plan.py <run.tsv> <arch> <shard>  the lines of one job

A line: id, flag, request, extra arguments, options, platforms (empty is the two). A sequence is one job.
"""
import json
import os
import sys

SLOTS = 8
SHARDS_OF = int(os.environ.get("SURVEY_SLOTS", 4))


def jobs(path):
    with open(path) as handle:
        lines = [(line.rstrip("\n").split("\t") + [""] * 6)[:6] for line in handle if line.strip()]
    names = [line[0] for line in lines]
    assert len(names) == len(set(names)), sorted(n for n in names if names.count(n) > 1)
    found = {}
    for arch in ("amd64", "arm64"):
        mine = [line for line in lines if arch in (line[5] or "amd64 arm64")]
        sequences = {}
        for line in mine:
            if name := dict(part.split("=", 1) for part in line[4].split(";") if part).get("seq"):
                sequences.setdefault(name, []).append(line)
        assert all(len(steps) <= SLOTS for steps in sequences.values())
        alone = [line for line in mine if "seq=" not in line[4]]
        count = -(-len(alone) // SHARDS_OF)
        for i in range(count):
            found[arch, str(i)] = alone[i::count]
        for name, steps in sequences.items():
            found[arch, f"seq-{name}"] = steps
    return found


if __name__ == "__main__":
    found = jobs(sys.argv[1])
    if sys.argv[2] == "jobs":
        print(json.dumps([dict(arch=arch, shard=shard) for arch, shard in found]))
    else:
        for line in found[sys.argv[2], sys.argv[3]]:
            print("\t".join(line))
