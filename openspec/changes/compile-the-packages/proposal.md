# Proposal

## Why

A PyPI wheel and a `noarch: python` conda package bring no `.pyc` file, and the base image is read-only. Thus each new Python process compiles each source of these packages again (issue #170). `import scvi` takes 2.4 to 2.6 times as long as on the old system, `import scanpy` 1.8 to 1.9 times.

## What Changes

- `build.sh` makes a `.pyc` file for each source of a wheel and of a `noarch: python` package in `pkg-cache/`, before `materialize` makes the prefixes.
- `check.sh` fails when a source of a prefix compiles and has no `.pyc` file of its content.
- `materialize` does not change. It links these files as each other file of a package.
- Two small findings of the review of #132: the reason of a text that is no release names `manifest.json`, and the digest test counts the RECORD line of each file without the prefix.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `squashfs-base-catalog`: the packages of `pkg-cache/` have `.pyc` files, and `check.sh` looks for them.

## Impact

- `scripts/base-catalog/`: the new `compile-pyc.py`, `build.sh`, `check.sh`, their tests, and the fixture (`toolz` is its first `noarch: python` package). `ARCHITECTURE.md`.
- The image is larger. The pull request has the numbers of the real image.
