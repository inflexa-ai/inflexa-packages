#!/usr/bin/env python3
"""Show if the known limits of `moved` and `dropped` can occur with the catalog. See `design.md`.

Run it in the root of the repository. It reads `default` of `pixi.lock`, and prints:

- each Python name that more than one conda package gives
- each conda package with no `purls`, because a new build can give other Python names

Exit code 0: there is none. Exit code 1: there is one, thus a limit can occur.
Exit code 2: the layout of `pixi.lock` is not the known one.

The standard library has no YAML parser. This script matches the layout that pixi writes by its
indentation, as `images/lock-urls.py` does.
"""

import collections
import re
import sys


def normalized(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def read_lock(path):
    """The conda URLs of each platform of `default`, and the purls of each conda package."""
    urls = collections.defaultdict(list)
    purls = {}
    section = environment = subdir = url = field = None
    with open(path, encoding="utf-8") as lock:
        for line in lock:
            line = line.rstrip()
            if not line.startswith((" ", "-")):
                section = line
            elif section == "environments:":
                if match := re.fullmatch(r"  (\S+):", line):
                    environment, subdir = match[1], None
                elif match := re.fullmatch(r"      ([a-z0-9-]+):", line):
                    subdir = match[1]
                elif environment == "default" and (match := re.fullmatch(r"      - conda: (\S+)", line)):
                    urls[subdir].append(match[1])
            elif section == "packages:":
                if line.startswith("- "):
                    url, field = line.split(": ", 1)[1], None
                elif match := re.fullmatch(r"  (\w+):.*", line):
                    field = match[1]
                    if field == "purls":
                        purls[url] = []
                elif field == "purls":
                    purls[url].append(line.removeprefix("  - "))
    return urls, purls


environment_urls, all_purls = read_lock("pixi.lock")
if not environment_urls:
    print("pixi.lock: found no conda package of `default`", file=sys.stderr)
    sys.exit(2)

is_found = False
for subdir, urls in environment_urls.items():
    givers = collections.defaultdict(set)
    for url in urls:
        for purl in all_purls.get(url, []):
            if match := re.match(r"pkg:pypi/([^@?]+)", purl):
                givers[normalized(match[1])].add(url)
    shared = {name: sorted(conda) for name, conda in givers.items() if len(conda) > 1}
    without_purls = [url for url in urls if url not in all_purls]
    print(f"{subdir}: {len(urls)} conda packages, {len(givers)} Python names")
    print(f"  names of more than one conda package: {shared or 'none'}")
    print(f"  conda packages with no purls: {without_purls or 'none'}")
    is_found = is_found or bool(shared or without_purls)
sys.exit(is_found)
