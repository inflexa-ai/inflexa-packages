# Design

## Context

- The base has about 23000 sources of wheels and 3843 sources of `noarch: python` packages with no `.pyc` file. A conda package for one platform brings its own.
- A layer and the ready environment of the base together must have the files of the complete environment (spec `pkg-materialize`).
- `install layer` runs no code of a package.
- `materialize` takes each file of the tree of an unpacked wheel, and each path of `info/paths.json` of an unpacked conda package.

## Goals / Non-Goals

**Goals:** each wheel and each `noarch: python` package of the base has its `.pyc` files, in the base, below a layer, and in a complete environment.

**Non-Goals:**

- A `.pyc` file that holds a time, of a conda package. In a complete environment that has links into another file system, `materialize` copies a script and does not keep its time, thus Python compiles some sources there (9 for scanpy, 11 for scvi). Issue #169 has this. In the archive of a package such a file can have another time than its source, and Python then compiles the source. If a source in `site-packages` has another size, `check.sh` fails and names it.
- A wheel with sources in `.data/purelib` or `.data/platlib`, a source that is a link, and a conda package for one platform that brings no `.pyc` file. `uv` moves `.data` only by the RECORD of the wheel, and a link can lead out of the package. The lockfile has none of these. If one comes, `check.sh` fails and names the source.
- The sources below a folder of `site-packages` that is a link. The check does not follow the link. The effect is only a slower import.
- `.pyc` files for a package that a user adds. Python compiles its sources in each new process, as today. The cost is about 1.2 ms to 1.6 ms for each module that a process imports (scvi, the two platforms). It needs a step that runs a Python in the install, and the user decides about it.
- The sources into which `materialize` writes the prefix, for example `numpy/__config__.py`, `scipy/__config__.py`, and `_sysconfigdata__linux_*.py` of `python` (#131). A `.pyc` file that the build makes before cannot have their content. `import scvi` compiles these three small files, and it compiled 4158 before.

## Decisions

### 1. The files are a part of the unpacked package

`build.sh` compiles in `pkg-cache/`, between the unpack step and `materialize`. The two prefixes and each complete environment of a project then get the files from there, as links.

- If `materialize` compiled, it would run the Python of a prefix, where a new package can replace a module of the standard library. Then `install layer` would run code of a package. Each complete environment would also take the time to compile the whole base again, and the change would need a release of `inflexa-pkg` and new pins before the first image.
- If the `.pyc` files were beside `base-env/`, a complete environment would not have them.

`FILES_SINCE` does not move: `materialize` writes the same files for the same package. The package is another one, and the ready environment and `pkg-cache/` come from one image.

### 2. A `.pyc` file holds the hash of its source

- With the time of the source, the file is valid only while each step keeps this time. `materialize` does not: on a file system with reflinks it places a wheel as copies with a new time. A first try had 124 of 137 modules out of date there, and the image got the time of the build.
- With a hash that Python does not check, Python can run old code: a package of a project can bring another source for the same path.
- With a hash that Python checks, Python reads the source and compares. The conda packages of conda-forge do the same.

### 3. The Python of the lockfile compiles, before a prefix exists

The unpacked `python` package in `pkg-cache/` can run there, with `-I -S -B`. The Python of the builder has another minor version, and its files would have another name.

### 4. Two builds give the same bytes

The output of `compile` depends on the files that the same process compiled before: 1 of 8199 files was different in another order. It does not depend on the hash seed or on the process: six runs with four seeds in one order gave equal files. Thus each process gets a fixed list of packages in a fixed order, and the count of CPUs does not change the lists.

### 5. A source that does not compile has no `.pyc` file

A wheel can have sources for Python 2, or templates. The present lockfile has none. The build prints their names. `check.sh` compiles each source with no `.pyc` file and fails only when this is possible, thus it needs no list of names. It leaves out only the sources that a record of `conda-meta/` lists with a prefix placeholder. Only the Python of the prefix knows this, thus the check is the second exception of the rule that no program of the image runs as the checker. It must print its result.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| P1 | Each source of `site-packages` that compiles and has no prefix placeholder has a `.pyc` file of its content, in the two prefixes | `compile-pyc.py make` in `build.sh` | `check_pyc_files` in `check.sh`, with defect cases for a wheel, a `noarch` package, and another content; `from_source` and `made_files` in `test.sh` | C1, C2, C3, K6, T2 |
| P2 | A `.pyc` file is never used for another source, also not when `materialize` writes the prefix into the source | `CHECKED_HASH` in `compile-pyc.py`; `is_unchecked` in `pyc-times.py` for each `.pyc` file of the image | the defect cases of another content and of a hash that Python does not check | A2, T5 |
| P3 | The files are in `pkg-cache/`, and each record of a `noarch` package lists them, thus `materialize` links them | `make_for_conda` | the check of the records and the hardlinks in `check.sh`; `from_source` imports `toolz` | |
| P4 | No code of a package runs in `materialize` and in `install layer` | no change of `materialize` | none: nothing new to test | |
| P5 | `compile` reads the sources and does not import them | `py_compile` | by construction | |
| P6 | Two builds with the same warm caches give the same bytes | a fixed list for each process | the two builds of `test.sh` | |
| P7 | The files of a conda package for one platform stay as they are | `make_for_conda` stops at `noarch` | `made_files` in `test.sh` | K10 |
| P8 | A `.pyc` file that a wheel or a `noarch` package brings stays as it is | `compiled` gives no file when one is there | `made_files` in `test.sh` | K10 |
| P9 | The check passes only when the Python of each prefix prints its result | `check_pyc_files` in `check.sh` | the defect case of the Python of the tools | K1 |

Copies of state: a `.pyc` file is a copy of its source, with the hash of the source as its key. The build writes it one time, and the image is read-only.

Concurrency: the processes of the build have disjoint lists of packages. Many Python processes read the image at the same time, and none can write into it.

Question for the user: must a package that a user adds also get `.pyc` files?
