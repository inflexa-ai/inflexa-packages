#!/usr/bin/env python3
"""Read the packages of environments on one platform from a lockfile in `pixi.lock` format.

    lock-packages.py --lock pixi.lock --environment default --environment tools --platform linux-64

Prints one line for each conda package and each PyPI wheel of the named
environments on the platform, with a tab between the columns: the kind, the
name, the version, the sha256 of the archive, the URL, and the directory of
the package in `pkg-cache/`. The script stops before it prints on a record
that the build cannot use: a file name that is not one path component, a pypi
record that is not a wheel, a conda record that is not a `.conda` or a
`.tar.bz2` archive, or a record without a hex sha256. It names each such
record in one run. A conda record that is not `<name>-<version>-<build>`, or
a record whose URL names no file, stops the script with one error that names
the record. Needs PyYAML.

    lock-packages.py --lock pixi.lock --environment default --platform linux-64 --pypi-skip

Prints the names of the PyPI packages that no conda package of the same
environments has, separated by spaces. `pixi install --skip` takes these names
to fill the conda package cache without a download of the wheels.
"""
import argparse
import re
import sys
from urllib.parse import urlsplit

import yaml

SHA256 = re.compile(r"^[0-9a-f]{64}$")
# `%2B` is the `+` of a local version, for example `2.15.0+cpu`. `inflexa-pkg` takes the directory with it.
NAME = re.compile(r"^[A-Za-z0-9_](?:[A-Za-z0-9._+-]|%2B)*$")
ARCHIVE_SUFFIX = re.compile(r"\.(conda|tar\.bz2)$")


class Refusal(Exception):
    """A record of the lockfile that the build cannot use."""

    def __init__(self, record: str, problem: str) -> None:
        super().__init__(f"{problem}: {record}")


def directory(kind: str, url: str) -> str:
    """The directory of the package in `pkg-cache/`: the archive without its suffix, the wheel without `.whl`.

    Raises Refusal when the build cannot use the record, and ValueError when
    its URL does not name a file.
    """
    try:
        file_name = urlsplit(url).path.rsplit("/", 1)[1]
    except (IndexError, ValueError) as error:
        raise ValueError(f"the URL of the {kind} record does not name a file: {url}") from error
    if not NAME.match(file_name):
        raise Refusal(url, f"the file name of the {kind} record is not one path component")
    if kind == "pypi":
        if not file_name.endswith(".whl"):
            raise Refusal(url, "the pypi record is not a wheel")
        return file_name.removesuffix(".whl")
    if not ARCHIVE_SUFFIX.search(file_name):
        raise Refusal(url, "the conda record is not a .conda or a .tar.bz2 archive")
    return ARCHIVE_SUFFIX.sub("", file_name)


def archive_parts(url: str) -> tuple[str, str]:
    """The name and the version of a conda archive URL: `<name>-<version>-<build><suffix>`."""
    parts = directory("conda", url).rsplit("-", 2)
    if len(parts) != 3 or not all(parts):
        raise ValueError(f"the conda record is not <name>-<version>-<build>: {url}")
    name, version, _build = parts
    return name, version


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--lock", required=True)
    parser.add_argument("--environment", action="append", default=[])
    parser.add_argument("--platform", required=True)
    parser.add_argument("--pypi-skip", action="store_true")
    args = parser.parse_args()

    with open(args.lock, "rb") as handle:
        lock = yaml.safe_load(handle)

    records = {}
    refusals = []
    for record in lock.get("packages", []):
        for kind in ("conda", "pypi"):
            if kind in record:
                url = record[kind]
                try:
                    directory_name = directory(kind, url)
                    name = record.get("name") or (archive_parts(url)[0] if kind == "conda" else "")
                    version = record.get("version") or (archive_parts(url)[1] if kind == "conda" else "")
                    sha256 = str(record.get("sha256", ""))
                    if not SHA256.match(sha256):
                        raise Refusal(url, f"no sha256 for {kind} package {name or url}: {record.get('sha256')!r}")
                except Refusal as refusal:
                    refusals.append(str(refusal))
                    continue
                records[url] = (kind, str(name), str(version), sha256, directory_name)
    if refusals:
        sys.exit("\n".join(refusals))

    selected = {}
    conda_names = set()
    for environment in args.environment:
        for entry in lock["environments"][environment]["packages"].get(args.platform, []):
            for kind, url in entry.items():
                if kind in ("conda", "pypi"):
                    selected[url] = records[url]
                    if kind == "conda":
                        conda_names.add(records[url][1])

    if args.pypi_skip:
        names = {name for kind, name, _version, _sha256, _directory in selected.values() if kind == "pypi"} - conda_names
        print(" ".join(sorted(names)))
        return 0

    for url, (kind, name, version, sha256, directory_name) in sorted(selected.items(), key=lambda item: (item[1][0], item[1][1])):
        print(f"{kind}\t{name}\t{version}\t{sha256}\t{url}\t{directory_name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
