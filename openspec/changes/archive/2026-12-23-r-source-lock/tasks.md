# Tasks

## 1. The lock and its check (`inflexa-catalog`)

- [x] 1.1 Move the dependency type, the base packages, and the published pin into `r_lock.rs`, and add the types of the lock. Verify: the workspace tests pass.
- [x] 1.2 Add the check of the rows and of the agreement with `r-sources.toml`. Verify: `tests/r_lock.rs` has a case for each part of R2.
- [x] 1.3 Give `check-r-sources` the lock (`--lock`, default `r-lock.json`). Verify: the CLI test on the committed files.
- [x] 1.4 Add the archive URL of Bioconductor to the source cache. Verify: the test of R9 in `tests/dag_ci.rs` fails before the change.

## 2. The generator (`inflexa-r-recipes`)

- [x] 2.1 Write the tests of R1, R3 to R5, and R7 to R13 in `tests/lock.rs`.
- [x] 2.2 Give the resolver the locked packages, and add the loop over the constraints. Verify: R8 and R10.
- [x] 2.3 Add `lock`. Verify: R3, R7, R11, R12.
- [x] 2.4 Read the rows in `generate --sources --lock`, and remove `--published` and `--update-published`. Verify: R1, R4, R5, R9.
- [x] 2.5 Read the lock in an ad hoc run. Verify: R13.

## 3. The first lock

- [x] 3.1 Add the entries of `RadialMR`, `MRMix`, and `MR-PRESSO`, write `r-lock.json` with the versions of run 51282623082 and the pins of `r-published.json`, and delete `r-published.json`. Verify: `check-r-sources` passes, and `lock` changes no byte.
- [x] 3.2 Generate the recipes from the lock. Verify: `diff -r` with the recipes of run 51282623082 is empty.

## 4. Workflow and documents

- [x] 4.1 Pass `--lock` in `packages.yml`, trigger on `r-lock.json`, and remove `recipes_from_run` after the rebase on #77. Verify: the workflow tests.
- [x] 4.2 Write "add a package" and "update a package" in `README.md`, and correct `ARCHITECTURE.md`. Verify: each command runs as written.
- [ ] 4.3 Run the measured run with one added package, with Linus. Verify: the numbers are on the issue.
