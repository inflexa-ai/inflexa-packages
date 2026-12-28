## MODIFIED Requirements

### Requirement: The workflow
`.github/workflows/base-catalog.yml` SHALL define three jobs. `test` SHALL run on each pull request and on each push to `main` that changes the workflow, `scripts/base-catalog/`, or `images/Dockerfile`, on GitHub-hosted `linux/amd64` and `linux/arm64` runners, with `contents: read` and no secret, and never on a self-hosted runner: it SHALL build the fixture image, run `check.sh` on it through `host-run.sh`, and run `test.sh` through `host-run.sh`. `build` SHALL run on a weekly `schedule` and on `workflow_dispatch` only, on the self-hosted builders, SHALL have `continue-on-error` on the schedule, SHALL stop before the build when the R packages of the generated block of `pixi.toml` and their versions are not the ones of `r-lock.json`, or when the docker root or the workspace lacks the headroom, SHALL build the image of the commit two times with the commit SHA as the version, the second time with the warm caches of the first image, SHALL write the time of each warm workload into the run summary, SHALL write the size and the SHA-256 of each build into the run summary before it compares the bytes, SHALL fail when the bytes differ, SHALL run `check.sh` through `host-run.sh` on one image, SHALL export the sha256 and the byte count of that image as the job outputs `sha256_<arch>` and `bytes_<arch>`, SHALL write the image size and the output of `check.sh` into the run summary, and SHALL upload the image and its SHA-256 file by name. `publish` SHALL need `build`, SHALL run only from a dispatch on `main` in the environment `base-catalog-publish` with `id-token: write` and `contents: read`, SHALL fail with a message that names the variable before it assumes a role when `BASE_CATALOG_ROLE_ARN`, `BASE_CATALOG_BUCKET`, or `BASE_CATALOG_REGION` is absent, SHALL stop before the download of the images when the workspace has less free bytes than the sum of the byte counts that `build` exported (`bytes_<arch>`), one part of 134217728 bytes, and 1073741824 bytes, SHALL assume the role through the GitHub OIDC token, and SHALL run `publish.sh` with `--sha256 <arch>=<sha256>` for each architecture, with the sha256 that `build` exported.

#### Scenario: A pull request tests the fixture and publishes nothing
- **WHEN** a pull request that changes the workflow, the scripts, or the Dockerfile targets `main`
- **THEN** `test` runs on the two GitHub-hosted runners, and no job has a secret or a self-hosted runner

#### Scenario: The weekly run reports the real catalog
- **WHEN** the schedule starts the workflow
- **THEN** `build` runs on the self-hosted builders with `continue-on-error`, and the run summary holds the size and the SHA-256 of each image and the output of `check.sh`; `publish` does not run

#### Scenario: A dispatch builds, proves, and checks the catalog
- **WHEN** a maintainer dispatches the workflow
- **THEN** `build` of each architecture fails when the second build has other bytes, and uploads the image and its SHA-256 file by name

#### Scenario: A dispatch from main publishes
- **WHEN** a maintainer dispatches the workflow on `main`
- **THEN** `publish` assumes the role and runs `publish.sh` for the two architectures

#### Scenario: A dispatch from another branch publishes nothing
- **WHEN** a maintainer dispatches the workflow on a branch other than `main`
- **THEN** `publish` does not run

#### Scenario: A missing repository variable fails the publication before the role
- **WHEN** one of the three repository variables is empty
- **THEN** `publish` fails with an error that names the variable, before the step that assumes the role

#### Scenario: A runner without the room for the images publishes nothing
- **WHEN** the workspace of `publish` has less free bytes than the images that `build` exported, one part, and 1073741824 bytes
- **THEN** `publish` fails with an error that names the free bytes and the needed bytes, before the download of the images

#### Scenario: The base and the provisioner image have the same R packages
- **WHEN** `r-lock.json` has a package or a version that `pixi.toml` does not have, or `pixi.toml` has one that `r-lock.json` does not have
- **THEN** the job `build` fails before the build of the image and prints each difference, and no pull request runs this check
- **WHEN** a command of this step fails, or `r-lock.json` has no package
- **THEN** the job `build` fails too
