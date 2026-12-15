# Tasks

## 1. Result

- [x] 1.1 Add `Moved`, `MoveAdvice` (with `MoveAdvice::new`), the move suggestion `pin-base`, and `Requirement::base_pin` to `solve/result.rs`, `moved` to `SolveSummary`, and one line for each move to its text report.
- [x] 1.2 Unit tests: `pin-base` and `pin` are set together or are null together, and the text line of a move.

## 2. Moves search

- [x] 2.1 Add `settle` to `solve/explain.rs`: the two passes, the trial that pins each move again, the search of `needed_by` and of `pin` for each move, and the cache of `pin` by project requirement.
- [x] 2.2 Fake-solver unit tests: a minimal `needed_by` whose each conflict holds the moved package, a move of uv order pinned again, an operational error of pass 1, one pin search for each project requirement, and the count of solves.

## 3. Ecosystems

- [x] 3.1 PyPI: the two-pass function in `solve/pypi.rs`, for Tier 1 and for the final solve of Tier 2.
- [x] 3.2 Conda: the two-pass function in `solve/conda.rs`, for Tier 1 and for the final solve of Tier 2.
- [x] 3.3 `solve/mod.rs`: collect the moves of each environment and platform into `SolveSummary`.
- [x] 3.4 Conda unit test: a move with its `needed_by`, `pin`, and the exact count of solves.

## 4. Integration tests

- [x] 4.1 #42 case E: `regression_mdvtools_with_no_pin_keeps_the_base`.
- [x] 4.2 #42 case E2: `regression_mdvtools_pin_reports_each_move`.
- [x] 4.3 #42 case F: `regression_mdvtools_resolve_without_mdvtools_changes_nothing_else`.
- [x] 4.4 #40 case A asserts the move of `numpy`.
- [x] 4.5 A Tier 2 drop with a move of a kept base package, and a conda move, through `solve --json`; each document validates against the schema.
- [x] 4.6 Measure the cost of the moves search on case E2 (count of solves and time), and write it in the report.
- [x] 4.7 Run the tests of `inflexa-pkg` that the change touches.
