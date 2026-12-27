# Tasks

## 1. The block and the lock

- [x] 1.1 Write `inflexa-catalog channel-packages`. The tests of `channel_packages.rs` prove the rows, the bounds, the PyPI names, and that a second run gives the same bytes.
- [x] 1.2 Write the block and the bound of `torch` into `pixi.toml`, and make `pixi.lock` from the lock of main. `pixi lock --check` and `check-lock` pass, and the comparison in `design.md` has no version that moves.
- [x] 1.3 Compare the committed block with the committed lock: `the_lock_has_the_packages_of_the_block_from_our_channel_and_no_other`.
- [x] 1.4 Delete the rows of `ncls` and `sorted-nearest` from `check-exceptions.toml`. The test of the rows passes.

## 2. No source archive

- [x] 2.1 Refuse a PyPI record that is not a wheel in `check-lock` and `fetch-cache`: `scenario_lock_rejects_a_source_archive_of_pypi`, and the source archive case in `dag_ci.rs`.
- [x] 2.2 Delete the source build of `gate.sh catalog`, its options of `fetch-cache`, `verify-built-wheel`, and `gate-exceptions`.
- [x] 2.3 `scripts/dag-ci/test.sh` passes with a native wheel in place of the source archive, on the two architectures in CI.

## 3. What reads the lock

- [x] 3.1 Replace the block in `scripts/acceptance/base.sh`: `the_base_takes_each_r_package_of_the_lock_from_the_channel`.
- [x] 3.2 Compare the R versions before the build in `base-catalog.yml`: `the_build_of_the_base_stops_when_a_version_is_not_the_one_of_the_r_lock`.
- [x] 3.3 Name the conda package that holds the version in the reason of a conflict: `scenario_a_conflict_names_the_way_out`, and `scenario_the_reason_names_the_conda_package_of_the_failed_platform`.
- [x] 3.4 Describe the block and its order of steps in `ARCHITECTURE.md` and `README.md`.

## 4. The real base

- [x] 4.1 `gate.sh catalog`, `build.sh`, and `check.sh` pass on the real lock for linux-64 and linux-aarch64 (trial run 52181156242).
- [x] 4.2 They pass again on the code without the source build, and a second build gives the same bytes (trial run 52184770602).
- [x] 4.3 Drop the workflow of the trial.

## 5. After this change

The base image is not public before a request that needs another version of R ends (question 3 of `design.md`). This is no task of this change. Linus opens the issue for the solver after the answer of the user.
