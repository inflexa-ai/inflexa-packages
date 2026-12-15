# Tasks

## 1. Fixture

- [x] 1.1 Add `crates/inflexa-pkg/tests/fixtures/pypi-scanpy-numpy/` with a `README.md` that states the trim and the changed `anndata 0.13.2` edge.

## 2. Tests

- [x] 2.1 Add a loader of the fixture tree into the routes of the local HTTP server of `tests/solve_local.rs`.
- [x] 2.2 Case A: `regression_scanpy_numpy_plan_solves_onto_one_numpy`.
- [x] 2.3 Case B: `regression_scanpy_numpy_pinned_numpy_gives_the_chain`.
- [x] 2.4 Case C: `regression_scanpy_numpy_resolve_keeps_no_state_from_the_earlier_lock`.
- [x] 2.5 Run each new test 3 times.
