# Design

## Context

- CPython reads `__pycache__/<module>.<tag>.pyc` only when the time and the size in its header are the time and the size of the source (PEP 552, `_validate_timestamp_pyc`). A `.pyc` with the flag of PEP 552 holds a hash of the source, and no time.
- A conda archive has the time of a file two times: with its fraction (`1793016024.72`) in a PAX record, and rounded (`1793016025`) in the header. The unpack step of `rattler`, thus also of `pixi`, reads only the header. A `.pyc` file holds the time without its fraction (`1793016024`). Thus after the unpack step, about half of the sources of `python` are one second later than their `.pyc` files say, although the archive is correct.
- An archive can also have a `.pyc` file that is out of date. In the archives of the catalog these are `nlopt`, one test file of `scipy`, and an example of `dbus` for another Python. Their times differ by 17 seconds or more.
- `-all-time 0` is there because the build makes entries at its own time: folders, `conda-meta/`, entry points, and the files with the prefix.
- Numba keys its cache on the SHA-256 of a source, not on its time (change `warm-caches`).

Measured on the real image of both platforms (`base-env/`):

| `.pyc` files | Count |
| --- | --- |
| With a hash: valid at each time | 5014 |
| With a time: stale only because of the time 0 | 2598 |
| With a time, and another size of the source too | 3 |

The 3 files are `_sysconfigdata*` and `python-config` of `python`: `materialize` writes the prefix into their sources. They are stale at each conda installation, and no time can repair them. All times are of 2025 and 2026, thus the 32 bits of SquashFS hold each one.

## Goals / Non-Goals

**Goals:** the time of a source is never the reason why Python ignores a `.pyc` file that an archive ships. Two builds give the same bytes.

**Non-Goals:** `.pyc` files for the packages that ship none (the wheels, and the `noarch` packages of conda). They make up the other half of the cost: `import scanpy` takes 4.0 s with this change and 2.5 s with a `.pyc` file for each source. But `base-env/` then has files that the complete environment of `materialize` does not have, which breaks the rule of a layer (`pkg-materialize`). `materialize` must make them, thus this is another change.

## Decisions

### 1. The archive decides if a `.pyc` file is valid

A source gets the time of its `.pyc` file only when the unpacked time is this time, or one second later because of the rounding. Else it keeps its own time, and Python compiles it, as in each conda installation.

- The first design gave each source the time that its `.pyc` file holds. This declares each `.pyc` file valid, also one that is out of date. When the size is the same, Python then runs old code with no message.
- To write the `.pyc` files again with an unchecked hash changes their content. Then it does not agree with the digests in `conda-meta/`.
- To read the exact time, the build must read each archive again. The rounded time leaves one gap: a source whose time is less than 1.5 seconds after the time in its `.pyc` file, but whose content changed with the same size. CPython has such a gap too, because it compares whole seconds. No source of the catalog is in this gap: on both platforms, the rule and the exact time give the same answer for each `.pyc` file with a time (3412 on `linux-64`, 2634 on `linux-aarch64`).

### 2. Each other entry gets the time 0 in the stage

`mksquashfs` has one time for all entries or the time of each entry, and no list of exceptions. Thus `pyc-times.py` sets the times in the stage, and `mksquashfs` keeps what it finds.

### 3. The rule covers the whole image

A project prefix on another mount has symlinks into `pkg-cache/`, and Python reads the time of the target. Thus a source in `pkg-cache/` that no prefix has as a hardlink needs its time too. A script that `materialize` copies into such a prefix loses its time there. That is not part of this change.

### 4. A link counts neither as a source nor as a `.pyc` file

A link can lead out of the stage or the image. The catalog has no source that is a link. If a package brings one, Python compiles it: slower, but never wrong.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| P1 | Python uses each `.pyc` file with a time that is up to date in its archive | `used_time` and `reset` in `pyc-times.py` | `test.sh`: "Python uses the .pyc files of its standard library", "a source gets the time of a .pyc file only when ..." | C3, C4, K2, K4 |
| P2 | Python does not use a `.pyc` file that is out of date in its archive, but for the gap of decision 1 | `used_time` in `pyc-times.py` | `test.sh`: "a source gets the time of a .pyc file only when ..." (`newer`, `older`) | K1, T4 |
| P3 | Each other entry of the image has the time 0 | `reset` in `pyc-times.py` | `test.sh`: "each other entry of the image has the time 0" | |
| P4 | Two builds of one lockfile give the same bytes | P1 to P3: each time comes from an archive | `test.sh`: "two builds of one lockfile ..." and the two real builds | C1, K3, T6 |
| P5 | An image with a source that lost its time fails the check, and so does an image where the check finds no source | `check` in `pyc-times.py`, `check_pyc_times` in `check.sh` | `test.sh`: the defect cases with the time 0, one in a prefix and one only in `pkg-cache/`, "one second after its .pyc file", "finds no .pyc file" | K5, T5 |
| P6 | `pyc-times.py` follows no link and opens only regular files | `file_stat` in `pyc-times.py` | `test.sh`: "a source gets the time of a .pyc file only when ..." (`link`, `none`) | C2, K8, T2, T3 |
| P7 | No content of a file changes, thus `conda-meta/` stays true and the hardlinks stay | `os.utime` changes only times | none: no line of the build writes a file after `manifest.json` | |
| P8 | Each entry of the warm caches loads | Numba reads the hash of a source | `check.sh`: the replay of the warm caches | |
| P9 | A layer on `base-env/` and the complete environment have the same paths, bytes, modes, and link targets | no change in `materialize` | the tests of `pkg-materialize` | |

Copies of state: the time of a source in the image is a copy of the time in its archive. The build writes it one time, the image is read-only, and nothing makes it old. The image trusts each `.pyc` file as the archive has it, as each conda installation does.

Concurrency: one run of `build.sh` owns its stage. No other process writes there.

Questions for the user: none.
