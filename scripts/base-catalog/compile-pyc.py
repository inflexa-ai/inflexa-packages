#!/usr/bin/env python3
"""The .pyc files of the packages that bring none (openspec spec `squashfs-base-catalog`).

`make` compiles the sources of unpacked packages of pkg-cache/: a wheel, or a `noarch: python` conda
package. `check` finds a source in the site-packages of a prefix that compiles and has no .pyc file of its
content.
Start it with the Python of the lockfile, because each minor version reads only its own .pyc files.
"""
import argparse
import hashlib
import importlib.util
import json
import os
import py_compile
import sys
import warnings

LIMIT = 8
LIBRARY = f"lib/python{sys.version_info.major}.{sys.version_info.minor}"


def stop(error):
    raise error


def sources(site_packages):
    """Each source below site-packages, or below an unpacked wheel, without the folders that hold no module."""
    for folder, folders, files in os.walk(site_packages, onerror=stop):
        if folder == site_packages:
            # `uv` moves a source of `.data/` only when the RECORD of the wheel has it.
            folders[:] = [name for name in folders if not name.endswith((".dist-info", ".data"))]
        folders.sort()
        for name in sorted(files):
            if name.endswith(".py"):
                yield os.path.join(folder, name)


def compiled(source, module):
    """The new .pyc file, or None when the source has one or does not compile. `module` is its path in a prefix."""
    pyc = importlib.util.cache_from_source(source)
    if os.path.lexists(pyc):
        return None
    try:
        # Not the time: `materialize` can place a wheel as copies with a new time. Not UNCHECKED_HASH: a
        # package of a project can bring another source for the same path.
        return py_compile.compile(source, pyc, f"/opt/env/{LIBRARY}/{module}", doraise=True,
                                  invalidation_mode=py_compile.PycInvalidationMode.CHECKED_HASH)
    except py_compile.PyCompileError as error:
        print(f"no .pyc file: {source}: {error.exc_type_name}")
        return None


def make_for_wheel(package):
    for source in sources(package):
        # A link of an archive can lead out of the package.
        if not os.path.islink(source):
            compiled(source, f"site-packages/{os.path.relpath(source, package)}")


def make_for_conda(package):
    with open(os.path.join(package, "info/index.json"), encoding="utf-8") as handle:
        if json.load(handle).get("noarch") != "python":
            return
    # `materialize` links the files that paths.json lists, and writes the prefix into some of them.
    record = os.path.join(package, "info/paths.json")
    if not os.path.isfile(record):
        sys.exit(f"{package} has no info/paths.json, thus its .pyc files have no place")
    with open(record, encoding="utf-8") as handle:
        paths = json.load(handle)
    new = []
    for entry in paths["paths"]:
        path = entry["_path"]
        if (path.startswith("site-packages/") and path.endswith(".py")
                and entry["path_type"] == "hardlink" and not entry.get("prefix_placeholder")):
            pyc = compiled(os.path.join(package, path), path)
            if pyc is not None:
                with open(pyc, "rb") as handle:
                    content = handle.read()
                new.append({"_path": os.path.relpath(pyc, package), "path_type": "hardlink",
                            "sha256": hashlib.sha256(content).hexdigest(), "size_in_bytes": len(content)})
    if new:
        paths["paths"] += new
        with open(record, "w", encoding="utf-8") as handle:
            json.dump(paths, handle, indent=2)


def needs_pyc(source):
    with open(source, "rb") as handle:
        content = handle.read()
    try:
        with open(importlib.util.cache_from_source(source), "rb") as handle:
            header = handle.read(16)
        # PEP 552: 0 is a file with a time and a size, and `pyc-times.py` looks at the time. 3 is a hash that Python checks.
        content_key = {0: (len(content) & 0xFFFFFFFF).to_bytes(4, "little"), 3: importlib.util.source_hash(content)}
        key = content_key.get(int.from_bytes(header[4:8], "little"))
        if len(header) == 16 and header[:4] == importlib.util.MAGIC_NUMBER and key and header.endswith(key):
            return False
    except FileNotFoundError:
        pass
    try:
        compile(content, source, "exec", dont_inherit=True)
    except Exception:
        return False
    return True


def with_prefix(prefix):
    """The files into which `materialize` writes the prefix. A .pyc file that is made before has another content."""
    found = set()
    records = os.path.join(prefix, "conda-meta")
    for name in os.listdir(records):
        if name.endswith(".json"):
            with open(os.path.join(records, name), encoding="utf-8") as handle:
                paths = json.load(handle)["paths_data"]["paths"]
            found.update(os.path.join(prefix, path["_path"]) for path in paths if path.get("prefix_placeholder"))
    return found


def check(prefix):
    site_packages = os.path.join(prefix, LIBRARY, "site-packages")
    changed = with_prefix(prefix)
    found = [source for source in sources(site_packages) if source not in changed]
    missing = [source for source in found if needs_pyc(source)]
    if missing:
        more = f" and {len(missing) - LIMIT} more" if len(missing) > LIMIT else ""
        sys.exit(f"a source has no .pyc file of its content: {', '.join(missing[:LIMIT])}{more}")
    print(f"compile-pyc: {len(found)} sources of {prefix} ok")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("mode", choices=("make", "check"))
    parser.add_argument("directory", nargs="+")
    args = parser.parse_args()
    warnings.simplefilter("ignore")
    for directory in args.directory:
        if args.mode == "check":
            check(directory)
        elif os.path.basename(os.path.dirname(os.path.abspath(directory))) == "wheels":
            make_for_wheel(directory)
        else:
            make_for_conda(directory)


if __name__ == "__main__":
    main()
