# Design

## Context

- The channel has the R packages of `r-lock.json`. The Python packages of the catalog come from PyPI and conda-forge, and ten of them are source archives (#48). Thus a channel alone proves the R half of the catalog, and the base catalog image proves both.
- `scripts/project-install/test.sh` already makes a directory with the layout of the base image, and already installs real packages of a user. It uses a small base and the binaries of the commit.
- `build.sh` and `common.sh` in `scripts/dag-ci/` cannot change: a change builds all packages again.

## Decisions

### 1. One input decides what the suite reads: a directory with the layout of the base catalog image

`run.sh --base <dir>` takes `base.lock`, `pkg-cache/`, `base-env/`, and `base-tools/`. Without it, `base.sh --channel <url>` makes the same directory: the catalog manifest without its PyPI part, with each row of `r-lock.json` at its exact version, solved with the channel ahead of `conda-forge`, then `inflexa-pkg fetch`, `extract`, and `materialize`. When the image is published, the workflow mounts it and gives `--base`. Then the suite only solves the R packages of the lock against the channel, thus it still finds an absent package.

`base.sh` writes the rows of the manifest with `jq` and `awk`, although `inflexa-catalog` has the same two name rules. The suite uses no binary of the commit, and this script goes away with the image. A test compares each row with `r-lock.json`.

The manifest keeps `numpy` as its one PyPI dependency, although conda gives it. pixi writes the PyPI name of a conda package only for an environment with a PyPI dependency. Without these names, the install of scanpy also takes the wheel of `matplotlib`, and it collides with `matplotlib-base`.

pixi solves the native packages again, because the channel list differs from the one of `pixi.lock`. A user of the channel gets the same newest compatible versions.

### 2. An absent library is a failure

The old runner `run_all.py` counts an absent library as healthy. Here it fails, except for a Python library when the base has no PyPI packages. Such a row is `waits for the base catalog image` in the table. `inflexa-pkg load-check` covers the packages without a test of their own.

### 3. The installs of a user are cases of `scripts/project-install/test.sh`

`--base <dir>` makes the test use that base and the default images of `project-install.sh`. `pydantic-settings` comes from PyPI, thus a base from the channel cannot hold it. The case `drop` is a solve on `pixi.lock` and no install. The result of an install also has no `dropped`. The case `scanpy` is an install: the base from the channel has numpy and pandas and no scanpy, which is the situation of #36. The issue names `/opt/env/bin` for a new command-line tool. The contract of `ARCHITECTURE.md` is `/opt/tools/bin`, and the test follows the contract.

### 4. The run after a publication is a job of `packages.yml`

A `workflow_run` trigger also starts after a dry run and after a pull request. A job that needs `smoke-live` starts only after a publication, with the URL of its channel.

### 5. Symlink mode copies each file whose meaning depends on its real path

`libc.so` and `libm.so` of a sysroot are scripts of `ld` with absolute paths. `ld` puts the sysroot in front of such a path only when the real path of the script is in the sysroot. In a prefix of symlinks, the real path is in the package cache. Thus Rcpp, RcppArmadillo, mrgsolve, nlmixr2, and PKPDsim do not link their code. `materialize` already copies programs and scripts for the same reason, and now it copies the scripts of `ld`.

No third kind of file is known. The survey read each symlink of the two prefixes of the full base on linux-64, and each x86_64 wheel of `pixi.lock`:

- The libraries that look for their own path are copies already (`libEGL`, `libfontconfig`, `libproj`, and the C library), or use the path only in a message.
- The Python, Perl, and CMake files resolve a directory, which is real in a prefix, or stay in their own package. The `.pc` files with `pcfiledir` name files of their own package. Only the library folder in the ones of OpenTelemetry can leave the prefix, and no install of the suite needs it.

It did not read linux-aarch64 or the source archives.

The fix is in the next release of `inflexa-pkg`. Until the pins of `images.sh` have it, the library tests of these packages fail, and the summary gives the cause.

## Measurements (hosted runner `ubuntu-24.04`, linux-64, the 747 R packages of the lock)

| Step | Result |
| --- | --- |
| Base from the channel | 2.5 min |
| Library tests | 4 min |
| Load check | 3 min |
| Case `packages` | 26.5 min, of it 701 s for pandas 1.5.3 in a named environment and 639 s for the impossible request |
| The other cases | about 6.5 min, with 73 s for the case `scanpy` from a later run |
| Disk that the suite uses | 14 GB, and 4 GB for the images and the channel before it |

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| A1 | Each input is a published artifact: the channel by its URL, the images by digest. No binary of the commit | `base.sh` (`--channel`), `images.sh`, `test.sh` (`channel_config`) | the run on a fresh runner, `the_install_of_a_user_takes_the_pinned_images_that_the_suite_names` | C1, K4, F7 |
| A2 | Each row of `r-lock.json` is in the channel at its version, and all rows install together. Else the run fails and names the package | `base.sh` (`rows`) | `the_base_takes_each_r_package_of_the_lock_from_the_channel`, `a_failed_part_does_not_hide_the_later_parts`, and by hand a channel without one package | W1, K7, K13, K17 |
| A3 | A library that the base must have fails the run when it is absent, fails a test, crashes, or reaches the time limit. A library that the catalog has on one architecture only is a `SKIP` row on the other | `run-tests.py` (`run`) | `only_a_library_that_passes_its_test_does_not_fail_the_run`, `an_absent_python_library_waits_only_for_a_base_without_pypi_packages` | 03, K3, K9, F1, F9, F12 |
| A4 | Each package without a test of its own loads (`load-check` on the two prefixes) | `run.sh` (`load_check`) | the real run |  |
| A5 | The library tests run in `runtime` with no network, uid 1000, no capability, and a read-only root | `run.sh` (`in_runtime`) | the real run | F5 |
| A6 | `SeedMatchR` builds from source with `gt`, `juicyjuice`, and `V8`, and works in `runtime` | `test.sh` (`case_seedmatchr`) | itself, on the full base |  |
| A7 | `polars` with a newer `numpy` installs, and the two work together. The compiled packages of the base work with another version of `numpy` | `test.sh` (`case_packages`, `case_numpy`) | itself, on the full base | C2 |
| A8 | The request of the #36 fixture (scanpy, anndata, pandas, numpy) installs on a base without scanpy, and works | `test.sh` (`case_scanpy`) | itself | C3, K2 |
| A9 | A request that conflicts with an unused catalog package drops it in a solve on `pixi.lock`, and `dropped[]` has `needed_by` and `reason` | `test.sh` (`case_drop`) | itself | C3, K15 |
| A10 | A conflict goes into a named environment, and an impossible request exits 3 with its chain and leaves the project | `test.sh` (`case_packages`) | itself, on the full base | W2 |
| A11 | A new command-line tool runs from `/opt/tools/bin` | `test.sh` (`case_packages`) | itself |  |
| A12 | Each run writes the summary, also a failed one, and each failure gives exit 1 | `run.sh` (`part`, `finish`) | `a_failed_part_does_not_hide_the_later_parts`, `an_interrupted_run_does_not_say_that_it_passed`, `a_wrong_argument_starts_no_part`, `a_channel_that_does_not_solve_fails_the_run_with_a_summary` | 07, K1, K8, F2, F3, F4 |
| A13 | The workflow runs by hand and after a publication, on hosted runners, with no secret. It is no gate of a pull request | `acceptance.yml`, `packages.yml` (`acceptance`) | `the_publication_needs_the_success_of_each_job`, `a_pull_request_and_a_push_run_only_the_tests`, `the_workflow_has_no_trigger_of_a_pull_request_and_no_secret` | K10, F7 |
| A15 | Code that compiles at run time links in a prefix of symlinks | `materialize/conda.rs` (`depends_on_real_path`) | `scenario_the_linker_finds_the_libraries_of_a_sysroot_in_symlink_mode`, and the tests of the five packages in the real run on a base from the channel. The base image has hardlinks, thus with `--base` these tests do not show the rule | R2 |
| A14 | The pins of `images.sh` have the `r-lock.json` of the base. Else an install stops and says "use the images and the base of one release" | `images.sh` (comment), `ARCHITECTURE.md` | the installs of the real run | K5 |

Access: each person with write access can start the workflow. It has `contents: read` and writes nothing outside the runner.

Open: the check of a warm replay waits for the warm caches (#8), and the Python half waits for the base catalog image (#48).

Copies: `base.sh` makes one copy of the channel for one run. The next run makes it again.

Concurrency: two runs read the same channel and write to their own runners. A publication during a run can change the index between the solve and an install. The run then tests the newer channel.

## Answered questions

1. `project-install.sh` failed with its default images (`inflexa-pkg` 0.2.0 has no `install`). It gets its own two pins, on the published images of `main`.
2. An impossible request takes 97 s on the real catalog lock, and the issue asks for about 2 s. The suite prints the time and the target, and does not fail on it. The solver has its own change.
3. The run of all libraries needs more room than a workstation has free. The full proof runs on hosted runners, with the packages of a dry run as the channel.
