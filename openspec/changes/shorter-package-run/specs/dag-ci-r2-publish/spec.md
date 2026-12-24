## ADDED Requirements

### Requirement: linux-aarch64 waits for linux-64 only for a new noarch package
The `plan` job SHALL tell in the output `arm64_waits` if `plan.json` has a new `noarch` package: `false` only for the number 0. When the output is not `false`, also when it is absent, `build-arm64` SHALL run after `build-amd64` and take its verified `noarch` handoff and its `build-failures-linux-64` list. When the output is `false`, `build-arm64-now` SHALL run after `plan`, `precheck`, and `build-inflexa-pkg-arm64`, and SHALL NOT read an artifact or an output of `build-amd64`. The two jobs SHALL have the same steps, and one run SHALL start one of them at most. No build job SHALL start before `precheck` passes.

#### Scenario: A plan with a new noarch package
- **WHEN** the plan has 1 or more new `noarch` packages
- **THEN** `build-arm64` runs, `build-amd64` is one of the jobs that it waits for, and `build-arm64-now` is skipped

#### Scenario: A plan without a new noarch package
- **WHEN** the plan has 0 new `noarch` packages
- **THEN** `build-arm64-now` runs, `build-amd64` is not one of the jobs that it waits for, `build-arm64` is skipped, and `build.sh` gets no `--noarch-channel` and no `--upstream-failures`

#### Scenario: A plan without an answer
- **WHEN** the `plan` job succeeds and `plan.json` has no number, or the output is absent
- **THEN** `build-arm64` runs after `build-amd64`, and `build-arm64-now` is skipped

### Requirement: A full pass of the catalog gate counts for 30 days for the same inputs
The hosted `passed-gates` job SHALL make one key for each platform from the platform, the SHA-256 digests of `inflexa-pkg` and `inflexa-catalog` of the platform, and the mode, blob, and path of each file of the commit except `r-sources.toml`, `r-lock.json`, `crates/`, `openspec/`, and `*.md`. It SHALL fail without an output when a digest is not 64 hexadecimal characters. It SHALL search for an artifact with exactly this name. It SHALL write its outputs in its last command, so that a failure leaves none. Only an artifact that did not expire, of a `workflow_dispatch` run of `packages.yml` in this repository at the commit of the run or at an ancestor of it with the same input files, SHALL count. The input files SHALL be equal because an ancestor can have a workflow that a later commit reverted. A branch name SHALL NOT count, because a tag can have the name `main`. When one counts, the catalog gate of the platform SHALL omit its checks, give the URL of the run that passed in its summary, and succeed. In each other case, also when the search fails, the gate SHALL run in full. A gate that ran in full and passed SHALL write the artifact, with a retention of 30 days, when `passed-gates` succeeded and gave its key. Without a key, the gate SHALL write nothing. When `pixi.lock` names a package that this run builds (`planned_locked_archives`), the job SHALL NOT search and the gate SHALL NOT write an artifact. Only `passed-gates` SHALL have the permission `actions: read`.

#### Scenario: The same inputs passed before
- **WHEN** a dispatch of `main` passed the full gate 29 days ago, and the commit differs in `r-sources.toml` and `r-lock.json` only
- **THEN** the catalog gate runs no check, its summary has the URL of that run, and it succeeds

#### Scenario: A changed input
- **WHEN** `pixi.lock`, `scripts/dag-ci/gate.sh`, `scripts/dag-ci/common.sh`, `images/Dockerfile`, `check-exceptions.toml`, `packages.yml`, a new file, or the digest of one of the two binaries is different
- **THEN** the key is different, and the gate runs in full

#### Scenario: A record that does not count
- **WHEN** the only artifact with the key is from a pull request run, a different workflow, a commit whose input files differ, or a commit outside the history of the current commit, for example of a tag with the name `main`, or it expired
- **THEN** the gate runs in full

#### Scenario: The lock names a package of this run
- **WHEN** `planned_locked_archives` of the plan has one entry
- **THEN** the gate runs in full, and writes no artifact

#### Scenario: The search fails
- **WHEN** the GitHub API refuses the search, or `passed-gates` fails
- **THEN** the gate runs in full, and it writes an artifact only when `passed-gates` succeeded

#### Scenario: A new package that conflicts with an old one
- **WHEN** a new package needs an old package of the channel, the two need different versions of a third package, and the channel has the two versions
- **THEN** `gate.sh packages` fails, and its message names the old package

### Requirement: The jobs that build the same binaries share one Rust cache
The `test`, `build-inflexa-pkg-amd64`, and `build-inflexa-pkg-arm64` jobs SHALL build the same cargo packages and use the same `shared-key` of `rust-cache`, so that a dispatch of a new branch restores the cache that `main` has from its last push. A pull request SHALL NOT save these caches or the Rust cache of `ci.yml`, because the caches of the pull requests fill the limit of the repository and evict the cache of `main`. `plan` and `project-install` SHALL use one more `shared-key`, because their builds have the same dependencies.

#### Scenario: A new branch
- **WHEN** a dispatch runs on a branch without a cache, and `main` has the cache of the same compiler and `Cargo.lock`
- **THEN** `plan` and the two jobs of the static binaries restore the caches of `main`

## MODIFIED Requirements

### Requirement: A dry run builds each recipe that does not need a failed recipe
`build.sh --keep-going` SHALL continue after a failed recipe. Before each wave, `inflexa-catalog skipped-recipes` SHALL name each recipe of the wave with a dependency that failed (its build ran and left no build result) or was skipped in an earlier wave, or that is a failed or skipped `noarch` recipe of `--upstream-failures`. `build.sh` SHALL not start these recipes and SHALL build the other recipes of each wave. The worker of a recipe SHALL write its build result as its last step, so a recipe whose build or any check fails has no result. `inflexa-catalog check-build-complete --failures-out` SHALL write `build-failures.json`, each failed and skipped recipe with its subdir, its status, and the dependencies that skipped it, or `[]`, and SHALL fail when a planned recipe did not complete (`CF15`). With `--keep-going`, `build.sh` SHALL write the manifests of the built recipes and `build-failures.json`, then exit non-zero. Without `--keep-going`, `build.sh` SHALL stop after the first wave with a failed recipe. `packages.yml` SHALL pass `--keep-going` only for `publish_mode=dry-run`. After a recipe failure, a build job SHALL skip its package gate, upload its artifacts, and fail in a last step that writes the list to the job summary. After a failed package gate in a dry run, a build job SHALL also upload its artifacts and fail in its last step. For another `publish_mode`, a failed package gate SHALL stop the job before it sets an output or uploads a package. When the plan has a new `noarch` package, `build-arm64` SHALL run when the build step of `build-amd64` completed, also after such a failure, and SHALL pass the `build-failures.json` of `build-amd64` as `--upstream-failures`. The catalog gate of a platform SHALL run when the build step of the build job of this platform completed, thus the gate of `linux-64` does not wait for the `linux-aarch64` build. The gate of `linux-aarch64` SHALL also need the completed build step of `build-amd64`, which gives the `noarch` manifest. `publish` SHALL need the success of `build-amd64`, of the selected `linux-aarch64` build, and of each catalog gate, and `smoke-live` SHALL need the success of `publish`.

#### Scenario: A failed recipe skips only the recipes that need it
- **WHEN** `build.sh --keep-going` builds a fixture DAG in which `kg-fail` fails in wave 1, `kg-after-fail` needs `kg-fail`, `kg-after-after` needs `kg-after-fail`, and `kg-indep` and `kg-late` need only `kg-base`
- **THEN** it runs each of the 3 waves, starts neither `kg-after-fail` nor `kg-after-after`, builds `kg-base`, `kg-indep`, and `kg-late` into `manifest-noarch.sha256`, writes `build-failures.json` with `kg-fail` failed and each skipped recipe with the dependency that skipped it, and exits non-zero

#### Scenario: The second builder skips the recipes that need a failed noarch recipe
- **WHEN** the second builder runs with the `build-failures.json` of the first builder as `--upstream-failures`, and an arch recipe needs the skipped `noarch` recipe `kg-after-fail`
- **THEN** it does not start that recipe, builds the other arch recipe, lists the skipped recipe in its own `build-failures.json`, and exits non-zero

#### Scenario: A failed package gate keeps the packages of a dry run
- **WHEN** the package gate of `build-amd64`, `build-arm64`, or `build-arm64-now` fails
- **THEN** with `publish_mode=dry-run` the build step sets its outputs and stages its artifacts, and the last step fails the job; AND with `publish_mode=test-prefix` or `production` the build step fails, sets no output, and stages no artifact

#### Scenario: Without keep-going the first failed wave stops the build
- **WHEN** `build.sh` runs without `--keep-going` and a recipe of wave 1 fails
- **THEN** it exits non-zero after wave 1 and starts no recipe of wave 2

### Requirement: Workflow security, fork isolation, language-boundary CI check, and secret-free PR CI
`.github/workflows/packages.yml` SHALL declare top-level `permissions: contents: read`, pin every `uses:` action to a 40-character lowercase hex SHA, pin container images by `@sha256:` digest, set `persist-credentials: false` on every checkout, set `timeout-minutes` on every job, install zero `python3-yaml` packages (`C294`), and never read `vars.*` for R2 configuration or use `::add-mask::`. Pull requests and pushes to `main` SHALL run ONLY the GitHub-hosted `test`, `changes`, and `project-install` jobs (`ubuntu-24.04` and `ubuntu-24.04-arm`) with zero repository secrets and zero access to self-hosted builders. The `test` job SHALL do zero live CRAN/Bioconductor/GitHub fetches (`plan`, hosted musl `build-inflexa-pkg-*`, builders, and `publish` run on `workflow_dispatch` only per Q3). Self-hosted builder jobs (`["self-hosted", "inflexa-builder"]` and `["self-hosted", "inflexa-builder-arm64"]`) SHALL run ONLY on `workflow_dispatch`, share per-builder non-canceling concurrency groups (`inflexa-builder-amd64`, `inflexa-builder-arm64`) across `build-*` and `catalog-gate-*`, consume SHA-256-verified static musl `inflexa-pkg` and `inflexa-catalog` artifacts built on GitHub-hosted runners, use branch-scoped archive-only cache directories (`/var/cache/inflexa-builder/<branch-slug>/archives`), and hold zero R2 credentials and no `environment: r2-publish`. Only the GitHub-hosted `publish` job SHALL bind `environment: r2-publish` and read `secrets.R2_BUCKET`, `secrets.R2_ACCOUNT_ID`, `secrets.R2_ACCESS_KEY_ID`, and `secrets.R2_SECRET_ACCESS_KEY`, moving (never copying) downloaded `.conda` archives into staging, gated on `github.ref == 'refs/heads/main'`, `inputs.publish_mode != 'dry-run'`, and the result `success` of `plan`, `build-inflexa-pkg-amd64`, `build-amd64`, one of `build-arm64` and `build-arm64-now`, `catalog-gate-amd64`, and `catalog-gate-arm64`, with non-canceling concurrency. Its `if` SHALL name each of these results, because one of the two `linux-aarch64` jobs is always skipped, and GitHub evaluates an `if` without a status function as false after a skipped job. `smoke-live` SHALL run as a matrix across `amd64` (`linux-64`) and `arm64` (`linux-aarch64`) only after a successful `publish` with no `environment` and zero secrets, downloading only manifest and `inflexa-catalog` artifacts (never `.conda` payloads), and skipping empty `test-prefix` dispatches (`has_work != 'true'`). `.github/workflows/ci.yml` SHALL run `scripts/check-python-imports.py` to reject `yaml` and `ctypes` imports in every tracked `.py` file except `scripts/base-catalog/lock-packages.py` (`C294`). The `plan` job SHALL pass `--sources r-sources.toml --lock r-lock.json` to `inflexa-r-recipes generate`, so that the committed lock decides each R package.

#### Scenario: Pull request runs hosted fixture tests without secrets or self-hosted builders
- **WHEN** a pull request (including a fork PR) targets `main`
- **THEN** only the GitHub-hosted `test`, `changes`, and `project-install` jobs run, with zero secrets, zero `environment`, and zero self-hosted runner labels

#### Scenario: Dispatch in dry-run or test-prefix mode protects production bucket paths
- **WHEN** `packages.yml` is dispatched with `publish_mode=dry-run`
- **THEN** `publish` is skipped and nothing writes to R2; AND when dispatched on `main` with `publish_mode=test-prefix` and `test_prefix=<prefix>`, `publish` writes ONLY under `s3://<R2_BUCKET>/<prefix>` and never to production root subdirs

#### Scenario: A needed job without success stops the publication
- **WHEN** a dispatch on `main` with `publish_mode=production` has the result failed, cancelled, or skipped for `plan`, `build-inflexa-pkg-amd64`, `build-amd64`, the selected `linux-aarch64` build, or one catalog gate
- **THEN** `publish` and `smoke-live` do not run

#### Scenario: The skipped linux-aarch64 job does not stop the publication
- **WHEN** each job of such a dispatch succeeds and one of `build-arm64` and `build-arm64-now` is skipped
- **THEN** `publish` and `smoke-live` run
