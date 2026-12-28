#!/usr/bin/env python3
"""The times of the base catalog image (openspec spec `squashfs-base-catalog`).

`reset` gives each entry the time 0, but a source with a .pyc file keeps its time. `check` finds a source
that lost it. CPython uses a .pyc file with a time only when its source has this time and the size in the file.
`check` also finds a .pyc file with a hash that CPython does not compare with the source.
"""
import argparse
import os
import re
import stat
import struct
import sys

LIMIT = 8
PYC = re.compile(r"(.+)\.cpython-[^.]+(\.opt-\w+)?\.pyc")


def stop(error):
    raise error


def entries(directory):
    yield directory
    for folder, folders, files in os.walk(directory, onerror=stop):
        for name in folders + files:
            yield os.path.join(folder, name)


def file_stat(path):
    """None for a path that is absent or no regular file. A link is not followed: it can lead out of the image."""
    try:
        found = os.lstat(path)
    except FileNotFoundError:
        return None
    return found if stat.S_ISREG(found.st_mode) else None


def sources(directories):
    """Each source with a .pyc file that has its size: its time, and the times that such files hold."""
    found = {}
    for pyc in (entry for directory in directories for entry in entries(directory)):
        folder, name = os.path.split(pyc)
        match = PYC.fullmatch(name)
        if match is None or os.path.basename(folder) != "__pycache__" or file_stat(pyc) is None:
            continue
        path = os.path.join(os.path.dirname(folder), match[1] + ".py")
        source = file_stat(path)
        with open(pyc, "rb") as handle:
            header = handle.read(16)
        if source is None or len(header) < 16:
            continue
        flags, held, size = struct.unpack("<4xIII", header)
        # PEP 552: with bit 0, the file holds a hash of the source and no time.
        if flags & 1 == 0 and size == source.st_size & 0xFFFFFFFF:
            found.setdefault(path, (int(source.st_mtime), set()))[1].add(held)
    return found


def used_time(time, held_times):
    """The time with which Python uses a .pyc file, when the archive says that the file is up to date.

    An archive can have the time with its fraction beside a rounded time, and the unpack step reads the rounded
    one. A .pyc file holds the time without its fraction, thus it can be one second earlier.
    """
    return max((held for held in held_times if held in (time, time - 1)), default=time)


def reset(directories):
    found = sources(directories)
    for directory in directories:
        for entry in entries(directory):
            os.utime(entry, (0, 0), follow_symlinks=False)
    # After all of them: a source can be a hardlink of an entry without a .pyc file.
    for source, (time, held_times) in found.items():
        used = used_time(time, held_times)
        os.utime(source, (used, used))
    outdated = sum(used_time(*times) not in times[1] for times in found.values())
    print(f"pyc-times: {len(found)} sources keep their time, {outdated} of them with a .pyc file that is out of date")


def is_unchecked(pyc):
    """PEP 552: the flag 1 alone is a hash that Python does not check, thus it runs the file for each source."""
    if not pyc.endswith(".pyc") or file_stat(pyc) is None:
        return False
    with open(pyc, "rb") as handle:
        return handle.read(8)[4:] == b"\x01\0\0\0"


def stop_with(reason, paths):
    more = f" and {len(paths) - LIMIT} more" if len(paths) > LIMIT else ""
    sys.exit(f"{reason}: {', '.join(paths[:LIMIT])}{more}")


def check(directories):
    unchecked = sorted(entry for directory in directories for entry in entries(directory) if is_unchecked(entry))
    if unchecked:
        stop_with("a .pyc file has a hash that Python does not check", unchecked)
    found = sources(directories)
    if not found:
        sys.exit("no source has a .pyc file with a time")
    lost = sorted(source for source, (time, held_times) in found.items()
                  if used_time(time, held_times) != time or time == 0 and 0 not in held_times)
    if lost:
        stop_with("a source with a .pyc file lost its time", lost)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("mode", choices=("reset", "check"))
    parser.add_argument("directory", nargs="+")
    args = parser.parse_args()
    (reset if args.mode == "reset" else check)(args.directory)


if __name__ == "__main__":
    main()
