# Design

## Context

`solve` resolves PyPI with uv against the indexes of `channels.toml`. The tests of #12 serve the indexes from a local HTTP server (`start_mock_http_server` in `tests/solve_local.rs`). The JSON result of #35 gives `dropped[].needed_by`, `conflict.chain[].source`, and `suggestion`.

## Decisions

### 1. A trimmed snapshot, not a full copy of PyPI

The fixture keeps the real names, versions, wheel file names, `requires-python`, and sha256 of each file from PyPI. The `Requires-Dist` of each wheel keeps only the edges between the packages of the incident (`numpy`, `pandas`, `matplotlib`, `contourpy`, `h5py`, `anndata`, `scanpy`). The real closure of `scanpy` holds tens of packages (`numba`, `scikit-learn`, `zarr`, and more), and they add nothing to the regression.

The real metadata of `anndata 0.13.2` needs `numpy>=2.1`. The issue states that `anndata 0.13.2` needs `numpy ==2.5.2`, the edge of the incident. Thus the fixture gives `anndata 0.13.2` the edge `numpy==2.5.2`. The fixture also gives `anndata 0.13.1` with its real edge `numpy>=2.1`, so that only the project pin `anndata ==0.13.2` forces `numpy 2.5.2`, and the Tier 4 chain has one minimal set.

`scanpy 1.12.6` is the last release that supports Python 3.12, and the `pixi.lock` of this repository locks it. The base catalog of the tests has Python 3.12.

### 2. A static tree with two route rules

Each index page is `simple/<name>/index.json` with relative file URLs (`../../files/<file>`), and each wheel metadata is `files/<file>.metadata`. The index pages give `"core-metadata": true`, not a hash, so that a hand edit of a metadata file needs no other change. The test loads the tree into the routes of the existing server: `simple/<name>/index.json` at `/simple/<name>/` with the media type `application/vnd.pypi.simple.v1+json`, and `files/<file>.metadata` at `/files/<file>.metadata`. The wheels are not in the tree: `solve` reads only metadata, and the tests assert zero archive downloads. A plain directory server answers `/simple/<name>/` with a directory listing, thus a server for #10 must use the same route rules.

### 3. The cases

- Base catalog: conda `python 3.12`, and PyPI `numpy 2.5.5`, `pandas 2.3.3`, `contourpy 1.4.0`, `matplotlib 3.11.1`.
- Plan: `scanpy`, `anndata ==0.13.2`, `h5py`, `contourpy`, `matplotlib`, in `[pypi-dependencies]`.
- Case A: the plan solves with no drop (`dropped` is empty). Tier 1 keeps `matplotlib 3.11.1`. `numpy` moves to `2.5.2`, because `numpy` is a catalog package that only the request constrains. The `default` environment holds exactly one `numpy`, the one owner of `f2py`. The test counts the PyPI records of the lock, because a map by name hides a second copy. The conda channels of the tests have no `numpy`.
- Case B: the plan plus `numpy ==2.5.5`. `chain` is `anndata ==0.13.2` and `numpy ==2.5.5`, each with the source `project`, and `suggestion` is `relax-pin`.
- Case C: a first solve of `pandas ==2.3.3` and `matplotlib ==3.11.2` writes a lock with `numpy 2.5.5` and `matplotlib 3.11.2`. The earlier lock thus differs from the base catalog where the plan leaves a choice, and a leak of its versions as preferences gives a different lock. Then `project.toml` gets the plan in addition to `pandas ==2.3.3`, and solves to the same `--output`. The new lock holds `numpy 2.5.2` and `matplotlib 3.11.1`, and it is byte-equal to the lock of the same request at a path with no earlier lock.

### 4. No timer

The user decided that CI asserts no wall time (2026-12-15). "Within seconds" in the issue is the zero archive downloads and the exit before any write.

## Risks

- A future uv can read the fixture differently. The tests then fail loudly, not silently.
