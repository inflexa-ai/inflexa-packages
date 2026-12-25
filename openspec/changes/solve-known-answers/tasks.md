# Tasks

## 1. Facts

- [x] 1.1 Add `Facts` to `solve/explain.rs` in place of `Counted`: `fails`, the derivation of a failed set, the two rules of a known answer, and the count of solves. Add `RootSolver::named_in`, and replace `moved_in` with the base items that a solution holds.
- [x] 1.2 Unit tests of F3, F4, F5, F6, F7.
- [x] 1.3 A random test over the fake solver: the result of `settle` and of `keep_maximal` is equal to a brute-force reference that runs each solve, with a solver that names the exact conflict, nothing, or wrong packages (F1, F2, F7, F9, F10, F12).

## 2. The searches

- [x] 2.1 `explain` (QuickXplain) asks `Facts`. `settle` tries the cause of the last failed trial, and solves the base beside the unforced requirements one time.
- [x] 2.2 `Facts::keep_maximal` with its loop, in place of the split of `solve_conda` and the two searches of `solve_pypi`.
- [x] 2.3 `named_in` for conda (the first level of the text) and for PyPI (`packages()`).
- [x] 2.4 `explains: false` for the trial of a hint, with an exact count.

## 3. Counts

- [x] 3.1 Update the exact counts of the tests of #45, and assert the count of `moves_of_one_cause_share_its_search` and of a move and a drop of a PyPI package.
- [x] 3.2 A fixture of the real records of the catalog and of the solution of `gdal 3.9.*`, and a test that asserts the moves, the drops, their `needed_by`, and the exact count of solves.

## 4. The limit of `pin`

- [x] 4.1 The doc of the field `pin` in `result.rs`, with a test of the schema.

## 5. Proof

- [x] 5.1 Compare the JSON and the lock of each case with the ones of `main`, byte for byte.
- [x] 5.2 Measure the count and the seconds of each case on a hosted runner, before and after (a temporary commit, removed before the pull request is ready).
