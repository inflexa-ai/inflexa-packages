# Tasks

## 1. Cost guard script

- [x] 1.1 Add `scripts/r2-cost-guard/r2_cost_guard.py` (Python standard library): inputs, the usage query, the cost rule, the fail-closed checks, the domain read and change, the dry run, `--fixtures`, and `$GITHUB_OUTPUT`; verify with the tests of 1.2
- [x] 1.2 Add `scripts/r2-cost-guard/test_r2_cost_guard.py` and `scripts/r2-cost-guard/fixtures/` with a test for each spec scenario through `main()`: cost in and above the free quota, above and below the limit, already off, dry run, each fail-closed case, and no secret in stdout or stderr; verify with `python3 -I scripts/r2-cost-guard/test_r2_cost_guard.py` (it also checks the workflow invariants of 2.1)

## 2. Workflow and documentation

- [x] 2.1 Add `.github/workflows/r2-cost-guard.yml` with the `test` job (unit tests and the fixture dry run, no secret) and the `guard` job (`main` only, `schedule` and `workflow_dispatch`, environment `r2-guard`, `issues: write`, the issue on `disable`); verify with `actionlint` and the PR CI run of the `test` job
- [x] 2.2 Document `scripts/r2-cost-guard/` in `README.md` in STE; verify that the text matches the committed paths
