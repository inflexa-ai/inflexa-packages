# Tasks

## 1. The comparison

- [x] 1.1 Red test: the comparison of base and lock in `tests/solve_local.rs` for each solved case, and a request that replaces a wheel (M1, M2, M6).
- [x] 1.2 `Moved::new` with `to_ecosystem`, `to_package`, and `warning` (M6, M7).
- [x] 1.3 `solve/replaced.rs`: the comparison (M1, M3) and the causes (M4), called by `ProjectSolver::env` when it explains (M9).

## 2. The cause across the sources

- [x] 2.1 Red test: a wheel that moves, and one that goes, because of a conda request, and because of Python (M5).
- [x] 2.2 The names of a failure in `explain.rs`, and the conda causes in `needed_by` of PyPI.

## 3. The reports

- [x] 3.1 The text line of a move, the warning on stderr, `install lock` (M7, M10).
- [x] 3.2 `README.md`.

## 4. Proof

- [x] 4.1 The real cases on the two platforms: locks byte-equal to main, `cmp.py` finds no silent change, the counts of solves before and after (M8).
- [x] 4.2 A real install with a replaced wheel.
