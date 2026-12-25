# Tasks

## 1. The list

- [x] 1.1 `inflexa-catalog conda-names`: the packages of the map whose names differ, the newest archives of `current_repodata.json`, the names of each archive, the rule for vendored copies, and the text file. Tests on a local server (N4, N5, N6).
- [x] 1.2 Run the command and commit the list, the license of parselmouth, and the entry in `NOTICE`.

## 2. The names

- [x] 2.1 Red test: a conda request that needs `msgpack-python` keeps the wheel `msgpack`.
- [x] 2.2 `pypi_names` reads the list when a record has no `purls` (N1, N2).
- [x] 2.3 The test of the base of `pixi.lock` (N3).

## 3. The openblas stop

- [x] 3.1 Red test: a request for the OpenMP build solves with no word.
- [x] 3.2 `solve/openblas.rs`, called after the conda solve of each environment but `tools` (N7, N8, N9).

## 4. Text

- [x] 4.1 README: the command, and the stop. `ARCHITECTURE.md`: the source of the names.

## 5. Proof

- [x] 5.1 `solve` on the real `pixi.lock`, the two platforms: each request of the table of the proposal has each Python package one time, or stops.
- [x] 5.2 Real installs: `--conda librosa` and `--conda distributed` work, `--conda pytorch` and `--conda squidpy` stop with the message, and `--pypi torch` and `--pypi squidpy` work.
