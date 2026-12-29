# acceptance-suite Specification

## Purpose
The proof that the published packages and images work as a user gets them: the library tests, the load check, and the installs of a user on a base from the channel or on the base catalog image, with one summary.

## Requirements

### Requirement: The acceptance run uses published artifacts
The suite SHALL take the URL of a channel, and SHALL use the images that `scripts/project-install.sh` names by digest. It SHALL use no package, no image, and no `inflexa-pkg` of a local build. With `--base <dir>`, it SHALL use a directory with the layout of the base catalog image. `acceptance.yml` SHALL mount the image that the calling run published and give it with `--base` when its caller gives the SHA-256 of the image, and SHALL stop before the mount when the SHA-256 of the image is not the one that the caller published. Without it, the suite SHALL make this directory from the channel and `r-lock.json`, and SHALL take each R package of the lock from the channel only. With `--base`, the suite SHALL solve all R packages of the lock against the channel, thus an absent package also fails this run. Each install SHALL resolve against the same channel.

#### Scenario: A package of the lock is absent from the channel
- **WHEN** the channel does not have one package of `r-lock.json` at its version
- **THEN** the run fails, and the summary names the package

#### Scenario: The run of a publication of the base catalog image
- **WHEN** `base-catalog.yml` calls `acceptance.yml` with the SHA-256 values of its images
- **THEN** the suite runs on the mounted image, and an absent Python library fails the run

#### Scenario: An image with other bytes
- **WHEN** the SHA-256 of the image is not the one that the caller gives
- **THEN** the job fails before the mount

### Requirement: Each library of the base passes its test
The suite SHALL run each library test in the `runtime` image with no network, as uid 1000, with no capability, and with a read-only root. A library that is absent, fails, crashes, or reaches the time limit SHALL fail the run. When the base has no PyPI package, an absent Python library SHALL be a row that waits for the base catalog image, and the first line of the summary SHALL give the number of these rows. A Python library that is installed and whose import fails SHALL fail the run. A library that the catalog has on one architecture only SHALL be a `SKIP` row on the other, and SHALL not fail the run. The suite SHALL run `inflexa-pkg load-check` on the two prefixes.

#### Scenario: A catalog library is absent
- **WHEN** the package of an R test is not in the base
- **THEN** the run fails, and the summary names the library

#### Scenario: A test fails
- **WHEN** one library test fails
- **THEN** each other test still runs, and the run fails

### Requirement: The installs of a user work on the base
The suite SHALL run `scripts/project-install.sh` on the base for `SeedMatchR` from source, for `sf` from CRAN with a distance between two points, for `polars` with a newer `numpy`, for a `numpy` of another version than the one of the base, for the scanpy request of the solver fixture, for a conflict in a named environment, for an impossible request, and for a new command-line tool. A base from the channel has no PyPI package, thus the suite SHALL solve the request that drops an unused catalog package with `inflexa-pkg solve` on `pixi.lock`. The suite SHALL print the time of each install and solve, and a slow solve SHALL not fail the run. A case without an answer after 45 minutes SHALL fail the run.

#### Scenario: A request drops an unused catalog package
- **WHEN** a request conflicts with a catalog package that no request uses
- **THEN** the solve succeeds, and `dropped` names the package with its `needed_by` and `reason`

#### Scenario: An impossible request
- **WHEN** no solution exists for a request
- **THEN** the install exits `3` with the chain of the conflict, and the project has the same generations as before

### Requirement: Each run gives one summary
The suite SHALL write one Markdown summary with a row for each library and each install, also when a part fails or a signal stops the run. Only a run that did each part with success SHALL say that it passed.

#### Scenario: The first part fails
- **WHEN** a library test fails
- **THEN** the summary also has the results of the installs

### Requirement: The workflow is no gate of a pull request
The workflow SHALL run on GitHub-hosted runners for the two architectures, by hand, after a publication to the channel, and after a publication of the base catalog image. It SHALL use no secret, and no pull request SHALL start it.

#### Scenario: A dry run
- **WHEN** `packages.yml` runs in the `dry-run` mode
- **THEN** the acceptance job does not run

### Requirement: The suite starts the threads of preprocessCore
A load of `preprocessCore` does not show a thread that cannot start. The suite SHALL call each function of `preprocessCore` that starts a thread, with one thread and with more than one, and SHALL compare the result with known values.

#### Scenario: A thread runs the wrong function
- **WHEN** `subColSummarizeMedianpolish` gives the medians in place of the median polish
- **THEN** the test of `preprocessCore` fails
