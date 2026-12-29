# dag-ci-r2-publish Specification

## Purpose
Defines the incremental DAG CI pipeline and Cloudflare R2 public `.conda` channel publication workflow for `https://packages.inflexa.dev`: absent-package DAG planning against live R2 repodata and `pixi.lock`, parallel topological `rattler-build` with single-build `noarch` and persistent builder cache, offline `ghcr.io/inflexa-ai/runtime` gates (pre-upload package gate and real-catalog `materialize`, `<= 10%` `#33` copied-share, `elf-audit`, `ldd` comparison, and `load-check` gate), two-phase digest-verified R2 publication with conditional ETag checks and test-prefix isolation, anonymous `pixi`/`rattler` smoke installation, and secret-free PR fixture CI on GitHub-hosted runners.

## Requirements

### Requirement: Absent-package DAG planning compares recipes and lockfile against live R2 repodata only
`inflexa-catalog dag-plan` (`C294` Rule 5) SHALL parse recipes with `yaml_serde` and `pixi.lock` with `rattler_lock::LockFile` (zero PyYAML), validate strict `file://` URLs and ports via `dag_common.rs`, validate `package.name` and conda versions via `rattler_conda_types`, preserve self-dependencies so cycles fail closed, fetch `repodata.json` for `noarch`, `linux-64`, and `linux-aarch64` from the target channel URL (with bounded reads, parsed via `rattler_conda_types::RepoData`, treating HTTP 404 or missing local file as an empty subdir, failing closed on any HTTP or transport error without echoing URL credentials or query tokens), take each row of `--r-lock` that has no recipe as a published package with the version and the dependencies of the row, fail when the target channel has this version neither in `noarch` nor in each of `linux-64` and `linux-aarch64`, fail when a recipe and its row have different versions, compare every recipe in `--recipes-dir` against ONLY that target channel's repodata using conda version equality (`-` normalized to `_`, rejecting unrecognized characters), and when `--lock` is passed also compare every conda record whose URL points to the target channel against live repodata and the computed absent sets. A `noarch` recipe SHALL be planned for `linux-64` only when `(name, version)` with the build number of the recipe is absent from `noarch/repodata.json`. A compiled recipe SHALL be planned for `linux-64` only when `(name, version)` with this build number is absent from both `linux-64/repodata.json` and `noarch/repodata.json`, and for `linux-aarch64` only when it is absent from both `linux-aarch64/repodata.json` and `noarch/repodata.json`. A recipe without a build number has the number 0. When one of the three subdirs has a higher build number of `(name, version)` than the recipe, `dag-plan` SHALL fail and name the package, the version, the subdir, and the two numbers. A published package without a recipe keeps each build number that the channel has. `plan.json` SHALL have the build number of each planned recipe, and `check-plan-dir` SHALL refuse a recipe with another one. A locked record that is absent from the channel SHALL have the build number of its recipe. No `noarch` recipe SHALL ever be placed in `recipes-linux-aarch64/`. The planner SHALL build the dependency DAG across absent recipes, fail closed on any dependency cycle (including self-cycles), fail when an absent recipe needs, directly or through other packages, an `r-*` package other than `r-base` that has no recipe and no row of `--r-lock`, compute topological orders for `linux-64` and `linux-aarch64`, fail closed if a locked channel record exists in live repodata with a different `sha256` or is absent from live repodata and not scheduled in the corresponding computed absent target set, record every absent planned locked archive `(subdir, filename, sha256)` in `plan.json` (`planned_locked_archives`) so `publish.sh` Phase 1 verifies exact reconstruction before any write, and emit `plan.json` plus clean per-target recipe directories.

#### Scenario: Cold bootstrap plans every recipe with noarch on linux-64 only
- **WHEN** `inflexa-catalog dag-plan` runs against an empty channel (or a channel returning HTTP 404 for every subdir) with a recipe DAG containing `noarch` and compiled recipes
- **THEN** `recipes-linux-64/` receives all `noarch` and compiled recipes, `recipes-linux-aarch64/` receives only the compiled recipes (zero `noarch` recipes), each `build-order.json` gives a valid topological order, and exit code is `0`

#### Scenario: Incremental run skips unchanged packages and builds only absent packages
- **WHEN** `inflexa-catalog dag-plan` runs against a channel whose repodata already holds unchanged `noarch` and per-arch compiled packages, and a new package (or a new version of an existing package) is present in `--recipes-dir`
- **THEN** unchanged packages are omitted from both target recipe directories, only the absent package is planned, and exit code is `0`

#### Scenario: Partial-architecture presence plans only the missing architecture
- **WHEN** a compiled recipe's `(name, version)` is present in `linux-64/repodata.json` and absent from `linux-aarch64/repodata.json`
- **THEN** `recipes-linux-64/` omits that recipe, `recipes-linux-aarch64/` includes it, and `recipes-linux-aarch64/` still contains zero `noarch` recipes

#### Scenario: Lockfile R2 record mismatch or cycle fails closed
- **WHEN** `--lock` contains a channel URL whose live repodata record has a different `sha256`, or `--lock` references a missing channel package with no recipe, or the absent recipe graph contains a cycle
- **THEN** `inflexa-catalog dag-plan` exits non-zero naming the defect and writes no ready plan

#### Scenario: Channel transport error fails closed without leaking credentials
- **WHEN** the channel URL returns HTTP 500 or fails to connect
- **THEN** `inflexa-catalog dag-plan` exits non-zero naming the channel origin without any credentials, path tokens, or query parameters

#### Scenario: The plan is the same without the recipes of the published packages
- **WHEN** `generate` runs with `--channel` and writes no recipe for the packages that the channel has, `dag-plan` gets `--r-lock`, and no published version changed its kind
- **THEN** `plan.json` and the `recipes-<target>/` directories are the same as with the recipe of each package

#### Scenario: A published version keeps its kind
- **WHEN** the channel has a version of a package in `linux-64` and `linux-aarch64`, and the package is `noarch` now, or the channel has it in `noarch`, and the package is compiled now, and its build number is the one of the channel
- **THEN** the run does not build this version again

#### Scenario: A package without a recipe is not in the channel
- **WHEN** a row of `--r-lock` has no recipe, and the channel does not have the package, has a different version, or has it for one architecture only
- **THEN** `dag-plan` exits non-zero, names the package and its version, and writes no plan

#### Scenario: A recipe and the lock have different versions
- **WHEN** a recipe has a version that is not the version of its row of `--r-lock`
- **THEN** `dag-plan` exits non-zero, names the package and the two versions, and writes no plan

#### Scenario: An R package that the plan does not know
- **WHEN** a package that the run builds needs, directly or through other packages, an `r-*` package other than `r-base` that has no recipe and no row of `--r-lock`, for example because `--r-lock` is absent
- **THEN** `dag-plan` exits non-zero, names the package that the run builds and the unknown package, and writes no plan

#### Scenario: A lock with an absent build
- **WHEN** `--lock` names the build number 0 of a package, the channel does not have it, and the recipe has the build number 1
- **THEN** `dag-plan` exits non-zero and names the archive and the two numbers

#### Scenario: A recipe that changed its build number after the plan
- **WHEN** `plan.json` has the build number 0 of a package, and its planned recipe has the build number 1
- **THEN** `check-plan-dir` exits non-zero, and names the package and the two numbers

#### Scenario: A correction of a Python package
- **WHEN** a recipe has a higher build number than the channel has for this version on one platform, and the same number on the other platform
- **THEN** the run builds the recipe only for the first platform

### Requirement: The build order holds each edge that a target needs
`inflexa-catalog dag-plan` SHALL write `build-order.json` into each `recipes-<target>/` directory with the waves of the target and the recipes that each target recipe needs. An edge that goes through a recipe that the target does not build SHALL order the recipes at its ends. `prepare-recipes`, `build.sh`, and `precheck` SHALL read the order only from this file. `packages.yml` SHALL give `generate --channel` and `dag-plan` the same channel, and `generate --lock` and `dag-plan --r-lock` the same lock. Then a package that the channel has needs no recipe, and `dag-plan` takes its edges from the lock. Only `dag-plan` SHALL decide which packages a run builds, but a published version keeps its kind, because `generate` writes no recipe for it. A correction of this version can change the kind.

#### Scenario: A compiled recipe needs a compiled recipe through a noarch recipe
- **WHEN** `r-top` (compiled) needs `r-mid` (`noarch`), and `r-mid` needs `r-base-pkg` (compiled), and `r-mid` is absent from the channel or live in the channel
- **THEN** the `linux-aarch64` order builds `r-base-pkg` in an earlier wave than `r-top`, and a failure of `r-base-pkg` skips `r-top`

### Requirement: The runtime lock is the only source of the packages that the runtime holds
`build.sh`, `precheck`, and `gate.sh packages` SHALL put a channel that holds only the conda-forge records of the `default` environment of `pixi.lock` for the target platform ahead of conda-forge with strict priority. `build.sh` and `precheck` SHALL take the channels and their order from one function. `inflexa-catalog verify-built-conda` SHALL refuse a built archive whose build or host environment, as `rattler-build` recorded it in the archive, has one of our packages from a channel that is not ours, or a package of the runtime from a channel that is not the lock channel. `inflexa-catalog lock-channel` SHALL reject a record that is not a conda-forge archive of the platform with a `sha256`, and SHALL leave out the records of `https://packages.inflexa.dev`.

#### Scenario: A build takes the runtime build of a shared library
- **WHEN** `build.sh` builds a recipe with `openssl` in host, and conda-forge has a newer version than `pixi.lock`
- **THEN** the build uses the archive of `pixi.lock`

#### Scenario: A build environment with a package from a wrong channel is refused
- **WHEN** `rendered_recipe.yaml` of a built archive names a package of the runtime from conda-forge, or one of our packages from conda-forge
- **THEN** `verify-built-conda` fails and names the URL of the package
- **AND** it fails for a package `r-*` whose archive records no host environment with `r-base`

#### Scenario: A built package that the runtime cannot install fails the gate
- **WHEN** a built package needs `openssl >=4`, and the runtime holds `openssl` 3
- **THEN** `gate.sh packages` fails, because the solve has no solution

### Requirement: A pre-check without a compiler passes before a builder starts
`scripts/dag-ci/precheck.sh` SHALL solve the build and host environments of each planned recipe on `linux-64` and `linux-aarch64` with the `rattler-build` of the `provisioner` image, in the build order and against the predicted outputs of the earlier waves, the target channel, the lock channel, and conda-forge. It SHALL then solve one environment that holds each package of the runtime and each output. It SHALL write each failure of the plan in one run and exit non-zero when there is one. A planned recipe without an output SHALL be a failure. The output that it reads from `rattler-build` SHALL have a limit. `build-amd64` SHALL need the `precheck` job.

#### Scenario: One run reports each failure of a wrong plan
- **WHEN** the plan holds a recipe that needs a package that does not exist, a recipe that needs `openssl >=4` in host, a recipe that needs `openssl >=4` in run, and a recipe in the same wave as the recipe that it needs
- **THEN** `precheck.sh` exits non-zero and reports each of the four recipes, and it does not report a recipe that only needs a failed recipe

#### Scenario: A recipe with a pin in run is checked
- **WHEN** a recipe has `${{ pin_compatible('<library>', exact=true) }}` in `run`, and another recipe has no solution
- **THEN** `precheck.sh` reports only the recipe that has no solution

#### Scenario: A package from a wrong source fails the pre-check
- **WHEN** a build or host environment holds one of our packages, or a package of the runtime, from conda-forge
- **THEN** `precheck.sh` reports the recipe with the URL of the package

### Requirement: Single-build noarch and per-arch parallel topological build with per-recipe container isolation, archive-only cache, and published-channel reproducibility rule
`scripts/dag-ci/build.sh` SHALL obey C288, C293, C294, and C295: read the build order of `--recipes-dir` from `build-order.json`, validate `--recipes-dir` against optional `--plan <plan.json>` via `inflexa-catalog check-plan-dir` (allowing an absent or empty directory when `plan.json` lists zero targets for `--target-platform` and failing closed if any planned recipe is missing or extra), clean prior build outputs in `--output-dir` before exiting on zero recipes, verify `--noarch-channel` handoffs via `inflexa-catalog verify-manifest` against `--noarch-manifest <sha256>:<path>` (verifying the manifest SHA-256, every `noarch/*.conda` 1-to-1, and `noarch/repodata.json` BEFORE invoking `rattler-build`), probe the target channel via `inflexa-catalog probe-channel` (treating `noarch` 404 as cold while allowing missing `<platform>/repodata.json` when `noarch` is 200), download and verify repo-anchored R source tarballs (recursively traversing `Conditional` `if`/`then`/`else` sources such as `V8`) via `inflexa-catalog prepare-recipes` into branch-scoped content-addressed `--cache-dir/r-sources/` (storing ONLY verified downloaded archives — never extracted trees and never persistent `built-conda/` build outputs, `C295` — and never trusting any sidecar as an anchor), and schedule absent recipes on the host in topological waves with a fixed-size worker pool (`--parallel-builds`). Each recipe SHALL run in its own ephemeral digest-pinned `provisioner` container (`--user caller_uid:gid`, `--cap-drop ALL`, `--security-opt no-new-privileges`, zero R2 credentials, `--cache-dir` mounted `:ro`, already-built intra-DAG `.conda` files mounted `:ro`, a private per-recipe fresh `/out:rw` writable only by that recipe, ephemeral `RATTLER_CACHE_DIR=/tmp/rattler-cache`, and `PATH` retaining `/opt/build/bin` so `rattler-build` finds `/opt/build/bin/git` for git-source recipes), invoking `rattler-build build --no-config` with `--target-platform <linux-64|linux-aarch64>`, `--noarch-build-platform linux-64`, `--package-format conda`, `--channel-priority strict`, `--error-overlapping-files`. After each recipe container exits, the host SHALL verify that its private `/out` emitted the exact expected `(name, version, subdir)` `.conda` archive via `inflexa-pkg extract --archive` and `inflexa-catalog verify-built-conda`, reconcile `(subdir, name, version, filename)` against live target channel repodata (if already published with a different `sha256`, NEVER overwrite it: report a reproducibility finding to stderr and `reproducibility-findings.json`, fetch and SHA-256-verify the published artifact for downstream intra-DAG waves, and omit it from new-upload `manifest.sha256`, `C295`), and index the per-run intra-DAG channel exclusively via existing `scripts/index-channel.sh fs` (`rattler-index`). No `conda-forge` mirror and no hand-made `repodata.json` SHALL be created; build containers fetch `conda-forge` directly and `rattler-build` verifies against repodata. Channel priority SHALL place the per-run intra-DAG channel first, then the optional `--noarch-channel` handoff directory, then the target R2 channel, then the lock channel, then `conda-forge`. If `--recipes-dir` contains zero recipes, `build.sh` SHALL exit `0` and write an empty `manifest.sha256`. On `linux-aarch64`, `build.sh` SHALL fail if any `noarch/*.conda` archive is emitted. Every planned recipe SHALL complete (either newly built or reconciled to its already-published channel artifact) or `build.sh` SHALL fail (`CF15`). After the build, `build.sh` SHALL write a deterministic `LC_ALL=C`-sorted `manifest.sha256` via `inflexa-catalog write-manifest` naming every newly built `.conda` archive (`<sha256>  <subdir>/<filename>.conda`), a deterministic sorted `manifest-reconciled.sha256` naming every reconciled `status=published` `.conda` archive (`CF55`), and (on `linux-64`) a separate `manifest-noarch.sha256` naming the newly built `noarch` archives for verified handoff to `build-arm64`. `inflexa-catalog` SHALL refuse a built `.conda` archive that has a file or a link outside the permitted places: `lib/R/library/<own package>/`, a shared library in `lib/`, `include/`, a program in `bin/` whose name does not start with a dot, `share/<package>/`, and, for a package that is not an R package, a module file in `lib/python3.12/site-packages/`. In each other place, an installer, a shell, R, or Python can run a file at the user. It SHALL compare the normalized path, and SHALL refuse a file that `info/paths.json` does not name.

#### Scenario: Multi-layer arch-noarch-arch DAG builds noarch once and verifies handoff on arm64
- **WHEN** `build.sh` builds a fixture Bioconductor-shaped DAG `dag-base (compiled) -> dag-mid (noarch) -> dag-top (compiled)` with `--noarch-build-platform` ownership on the first builder and hands `noarch` to the second builder via `--noarch-channel` and `--noarch-manifest <sha256>:<path>`
- **THEN** the first builder emits `<arch>/dag-base-*.conda`, `noarch/dag-mid-*.conda`, and `<arch>/dag-top-*.conda` in topological order with `--parallel-builds`, the second builder verifies the `noarch` manifest and archive SHA-256s (failing closed if a `noarch` archive is tampered) and emits ONLY `<arch>/dag-base-*.conda` and `<arch>/dag-top-*.conda` with zero `noarch` archives, and both emit exact `manifest.sha256` files

#### Scenario: Rebuild differing from already-published .conda reports a reproducibility finding without overwrite
- **WHEN** a rebuild produces a `.conda` archive with a different `sha256` for a `(name, version, file name)` already present in live channel repodata
- **THEN** neither `build.sh` nor `publish.sh --channel` overwrites the published object, both report a reproducibility finding (`reproducibility-findings.json` + stderr) naming the archive and both digests, downstream waves consume the verified published artifact, and the published bytes on the channel remain unchanged

#### Scenario: Archive-only builder cache persists verified downloaded sources and empty recipe dir is a no-op
- **WHEN** `build.sh` runs a second time with the same `--cache-dir` and an empty `--recipes-dir`
- **THEN** it exits `0` immediately, writes an empty `manifest.sha256`, and preserves only verified downloaded archives under `--cache-dir` (zero extracted trees and zero `built-conda/`/`built-wheels/` directories)

#### Scenario: A built package that runs code at the user is refused
- **WHEN** the build script of a recipe writes `etc/conda/activate.d/demo.sh`, `./etc/conda/activate.d/demo.sh`, `bin/.demo-post-link.sh`, `share/bash-completion/completions/demo`, or `lib/python3.12/site-packages/sitecustomize.so`, or makes `etc/conda` a link
- **OR** a package `r-demo` has a file outside `lib/R/library/demo/`, or a built package is `noarch: python`
- **THEN** the build of this recipe fails, and the error names the package and the file

#### Scenario: An archive that is larger than it declares is refused
- **WHEN** a `.conda` archive has data after the end marker of its tar stream, a large extension record, a very large number of empty files, or very deep paths, and the limit of an unpacked archive is passed
- **THEN** `inflexa-pkg extract` fails before it reads more than the limit
- **AND** `inflexa-pkg materialize --custom-pkgs` applies the same limits to its first read of the archive

### Requirement: A container that compiles permits a compiler stack of 64 MiB
GCC raises its own stack limit to 64 MiB, but not past the hard limit of the container. With a hard limit of 8 MiB, the compiler crashes on a large initializer. `scripts/dag-ci/build.sh` SHALL start its containers with a soft limit of 8 MiB and a hard limit of 64 MiB, and SHALL NOT depend on the default of the Docker daemon.

#### Scenario: Each container that compiles has the hard limit
- **WHEN** the fixture recipe `dag-base` reads the hard limit of the stack during its build
- **THEN** it reads 64 MiB, and with another value the build fails

### Requirement: A dry run keeps its outputs for the next dry run
`build.sh --kept-outputs <dir>` SHALL take the output of an earlier dry run of the branch only when each input is the same: the files of the recipe, the image digest, the platforms, the number of jobs, `build.sh`, `common.sh`, and the `sha256` of each package of the build and host environments. It SHALL keep a new output only when its archive gives the same key as the render before the build. It SHALL apply each output check to a kept output, and SHALL delete a kept output that fails a check and build its recipe. It SHALL delete the kept outputs of all branches that no dry run used for 14 days, and the oldest ones over a total size, at the start of the run and after each wave. It SHALL reject a directory inside `--cache-dir`. `packages.yml` SHALL pass `--kept-outputs` only when `publish_mode` is `dry-run`.

#### Scenario: The next dry run builds only the recipes with a changed input
- **WHEN** a dry run kept `kg-base`, `kg-indep`, and `kg-late`, and the next dry run has a changed recipe for `kg-indep`, which `kg-late` needs
- **THEN** the next dry run takes `kg-base` with the same `sha256`, and builds `kg-indep` and `kg-late`

#### Scenario: A damaged kept output is replaced
- **WHEN** the kept archive of `kg-damaged` has no end
- **THEN** the next dry run deletes it, builds `kg-damaged`, and keeps the new output

#### Scenario: The kept outputs of another branch obey the limits
- **WHEN** another branch has an output that is older than 14 days, a recent output, and an older output that is larger than the total size
- **THEN** the next dry run of this branch deletes the first and the last, and the recent output stays

#### Scenario: The outputs of the run obey the size limit
- **WHEN** the outputs of one dry run are larger than the total size
- **THEN** the directory is not larger than the total size after the run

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

### Requirement: Pre-upload offline runtime gate blocks broken packages before publication
`scripts/dag-ci/gate.sh packages` SHALL obey C288, C293, C294, and C295: verify every newly built `.conda` archive against its `manifest.sha256` via `inflexa-catalog verify-manifest`, index the isolated local channel exclusively with existing `scripts/index-channel.sh fs` (zero hand-made `repodata.json`), pin `channel = "file://..."` on every newly built dependency in generated `pixi.toml`, run `pixi lock` only (executing zero package code) in an ephemeral per-run cache (using host `pixi` only when `RUNNER_ENVIRONMENT == github-hosted`, and `--network host` with `127.0.0.1` on Linux), verify generated `pixi.lock` via `inflexa-catalog check-local-lock` (`rattler_lock`) so every newly built package resolved from the local channel with exact manifest SHA-256, download and SHA-256-verify resolved conda archives on the host into branch-scoped `--cache-dir/conda/` via `inflexa-catalog fetch-cache` (compressed archives only), extract all required archives fresh per run into `<tmp_work>/pkg-cache/` solely through `inflexa-pkg extract` (zero `yaml`, `ctypes`, `tarfile`, `zipfile`, or symlink policy in `scripts/dag-ci/`; `0755` directories, zero `chmod 0777` anywhere), mount that `pkg-cache/` read-only into digest-pinned `ghcr.io/inflexa-ai/runtime` (hardened stage `PATH`, `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, `--read-only`, zero `/gate-out:rw` mount), materialize the prefix in symlink mode (`mode == "symlink"`), and run `scripts/dag-ci/check-links.py` (single-place kernel link policy on the prefix), `inflexa-pkg elf-audit`, and `inflexa-pkg load-check` with `--pkg-cache` and literal `--user 1000:1000` in separate read-only container invocations capturing stdout and exit codes on the host. When `--inflexa-pkg-bin <path>` is passed to `gate.sh`, it SHALL mount the commit binary read-only at `/usr/local/bin/inflexa-pkg` (never under `/opt/env/bin`). The published `runtime` image never uses `--inflexa-pkg-bin`; it exists only for testing the commit binary in CI. Any verification, `extract`, `materialize`, `check-links`, `elf-audit`, or `load-check` failure SHALL fail the build before `publish` can run.

#### Scenario: Healthy built packages pass the offline runtime gate
- **WHEN** `gate.sh packages` runs on healthy newly built `.conda` archives (including a compiled ELF binary linking a shared library from another newly built package)
- **THEN** `materialize` runs in symlink mode, `elf-audit` and `load-check` pass inside `runtime` with `--network none --user 1000:1000 --cap-drop ALL`, and `gate.sh` exits `0`

#### Scenario: Package with an absent SONAME fails the gate before upload
- **WHEN** a newly built `.conda` archive contains an ELF binary or shared library linking an absent SONAME (`libabsent_gate.so.9`)
- **THEN** `gate.sh packages` exits non-zero inside `runtime`, prints `libabsent_gate.so.9`, and prevents publication

#### Scenario: Package with a load error fails the gate before upload
- **WHEN** a newly built `.conda` archive contains a module or binary that fails `inflexa-pkg load-check`
- **THEN** `gate.sh packages` exits non-zero inside `runtime`, names the failing package/target, and prevents publication

### Requirement: One run of a gate shows the failures of all checks
`gate.sh packages` and `gate.sh catalog` SHALL require `--exceptions <file>` (the committed `check-exceptions.toml`, specification `pkg-elf-audit`) and SHALL give it to `elf-audit` and `load-check`. When `build-paths` of `gate.sh packages`, `elf-audit`, `load-check`, or the comparison with `ldd` fails, the gate SHALL run the other checks and then exit non-zero. A failure of `check-links.py` SHALL stop the gate, because `elf-audit`, `load-check`, and `ldd` open the files of the prefix. `load-check` SHALL run before `ldd`, because `ldd` needs the list of files of `elf-audit`: when the audit gives no list, the gate stops after `load-check`. At its end, the gate SHALL print the names of the checks that failed and the names of the checks that have no result.

`load-check` SHALL run with 4 jobs, because each job loads 48 R packages and the default is one job for each CPU. On all R packages of the catalog, 3 jobs used 4.1 GB at most, and 12 jobs were too many for a machine with 7.8 GB. At its start, the gate SHALL print the CPUs and the memory that the Docker daemon has.

#### Scenario: Two checks fail in one run
- **WHEN** `gate.sh packages` runs on a package that needs an absent library and on a package whose program does not start, with an exceptions file that has a row for each of them
- **THEN** the gate exits non-zero, prints the two failures, refuses the two rows because we build the packages, and names `elf-audit` and `load-check` as failed

#### Scenario: A bad link stops the gate
- **WHEN** a prefix of `gate.sh packages` or `gate.sh catalog` has a link to nothing
- **THEN** the gate exits non-zero, runs no later check, and names these checks as checks without a result

#### Scenario: The audit gives no list of files
- **WHEN** the container of `elf-audit` stops without a result in `gate.sh catalog`
- **THEN** the gate exits non-zero, `load-check` has its result, and the gate names `ldd` as a check without a result

#### Scenario: An examined failure of a package that others build passes
- **WHEN** the exceptions file of `gate.sh catalog` has a row for a library of a wheel that needs an absent library, and a row for a Python module that does not import
- **THEN** the gate exits `0`, and the comparison with `ldd` agrees with the accepted failure of the library

#### Scenario: A finding covers one library of one file
- **WHEN** the audit has a finding, failed or accepted, for an absent library of a file, and `ldd` reports another error of this file, an exit code that is not 0, or the absent library for a second file that links this file
- **THEN** the comparison reports an `elf-audit-miss` for each of them and fails

#### Scenario: A finding on a file that ldd did not examine
- **WHEN** the audit accepts a failure on a file whose dynamic section it cannot read
- **THEN** the comparison reports a `no-ldd-record` for the file and fails

### Requirement: Anonymous pixi and rattler clients install published packages
`scripts/dag-ci/smoke-install.sh` SHALL accept `https://packages.inflexa.dev`, `https://packages.inflexa.dev/<valid-prefix>` (validated via `inflexa-catalog validate-smoke-url`, rejecting double trailing slashes and `.` segments), a local `file://<absolute-dir>`, or an explicit loopback/local test HTTP URL in local test mode (using `--network host` on Linux and rewriting `127.0.0.1`, `localhost`, and `[::1]` to `host.docker.internal` on non-Linux only), clear all ambient `AWS_*`, `S3_*`, `R2_*`, `PIXI_*`, `RATTLER_*`, `CONDA_*`, `NETRC`, `CURL_HOME`, `BINSTAR_TOKEN`, and `ANACONDA_TOKEN` variables, restrict host `pixi` strictly to `RUNNER_ENVIRONMENT == github-hosted` on Linux (`TF11`), validate every `--manifest` and `--expect-archive` entry and select the install target via `inflexa-catalog select-smoke-target` (giving compatible explicit `--expect-archive` priority over manifest entries, `CF20`), trap transient `curl` failures while polling `repodata.json` and `repodata.json.zst` across `noarch`, `linux-64`, and `linux-aarch64` (validated via `inflexa-catalog check-repodata`), refuse a channel with `repodata_shards.msgpack.zst` in a subdir, verify anonymous `PUT` returns HTTP 401 or 403 on `https://packages.inflexa.dev`, fail closed if explicit `--expect-archive` flags include no archive matching `--platform` or `noarch`, and run an unauthenticated `pixi install` (retrying within `--retry-seconds` with a fresh cache to survive Cloudflare's 60 s cache TTL of the index) of a published package from the channel. When `--expect-archive <subdir>/<filename>.conda` (or `--manifest <path>`) is given, `smoke-install.sh` SHALL poll repodata with bounded retries until every expected archive appears in `repodata.json` and SHALL verify generated `pixi.lock` via `inflexa-catalog check-smoke-lock` (`rattler_lock`, zero PyYAML) that `pixi install` resolves and installs the exact expected package version, build, and (when from manifest) SHA-256 from that channel.

#### Scenario: Unauthenticated pixi install succeeds against published channel for exact newly published build
- **WHEN** `smoke-install.sh` runs with all credentials cleared and `--expect-archive <subdir>/<filename>.conda` against a channel containing that newly published `.conda` package
- **THEN** `smoke-install.sh` confirms the archive is present in `repodata.json`, `pixi install` resolves and installs that exact package version and build anonymously from that channel, and exits `0`

#### Scenario: A smoke test of a channel with an index of the shards
- **WHEN** `smoke-install.sh` runs against a channel that has `linux-64/repodata_shards.msgpack.zst` until the end of its retries
- **THEN** it exits non-zero and names the object

### Requirement: Workflow security, fork isolation, language-boundary CI check, and secret-free PR CI
`.github/workflows/packages.yml` SHALL declare top-level `permissions: contents: read`, pin every `uses:` action to a 40-character lowercase hex SHA (a workflow of this repository has the commit of its caller), pin container images by `@sha256:` digest, set `persist-credentials: false` on every checkout, set `timeout-minutes` on every job with steps, install zero `python3-yaml` packages (`C294`), and never read `vars.*` for R2 configuration or use `::add-mask::`. Pull requests and pushes to `main` SHALL run ONLY the GitHub-hosted `test`, `changes`, and `project-install` jobs (`ubuntu-24.04` and `ubuntu-24.04-arm`) with zero repository secrets and zero access to self-hosted builders. The `test` job SHALL do zero live CRAN/Bioconductor/GitHub fetches (`plan`, `sources`, hosted musl `build-inflexa-pkg-*`, builders, `publish`, and `publish-dry-run` run on `workflow_dispatch` only per Q3). Self-hosted builder jobs (`["self-hosted", "inflexa-builder"]` and `["self-hosted", "inflexa-builder-arm64"]`) SHALL run ONLY on `workflow_dispatch`, share per-builder non-canceling concurrency groups (`inflexa-builder-amd64`, `inflexa-builder-arm64`) across `build-*` and `catalog-gate-*`, consume SHA-256-verified static musl `inflexa-pkg` and `inflexa-catalog` artifacts built on GitHub-hosted runners, use branch-scoped archive-only cache directories (`/var/cache/inflexa-builder/<branch-slug>/archives`), and hold zero R2 credentials and no `environment: r2-publish`. Only the GitHub-hosted `publish` job SHALL bind `environment: r2-publish` and read `secrets.R2_BUCKET`, `secrets.R2_ACCOUNT_ID`, `secrets.R2_ACCESS_KEY_ID`, and `secrets.R2_SECRET_ACCESS_KEY`, moving (never copying) downloaded `.conda` archives into staging, gated on `github.ref == 'refs/heads/main'`, `inputs.publish_mode != 'dry-run'`, and the result `success` of `plan`, `sources`, `build-inflexa-pkg-amd64`, `build-amd64`, one of `build-arm64` and `build-arm64-now`, `catalog-gate-amd64`, and `catalog-gate-arm64`, with non-canceling concurrency. Its `if` SHALL name each of these results, because one of the two `linux-aarch64` jobs is always skipped, and GitHub evaluates an `if` without a status function as false after a skipped job. In `dry-run` mode, the GitHub-hosted job `publish-dry-run` SHALL run the script of `publish` with no `environment` and no secret. It SHALL run when `sources` succeeds and the build jobs of the two platforms gave their manifests, also when a build job or a catalog gate fails. `smoke-live` SHALL run as a matrix across `amd64` (`linux-64`) and `arm64` (`linux-aarch64`) only after a successful `publish` with no `environment` and zero secrets, downloading only manifest and `inflexa-catalog` artifacts (never `.conda` payloads), and skipping empty `test-prefix` dispatches (`has_work != 'true'`). `acceptance` SHALL call `.github/workflows/acceptance.yml` with the `channel_url` of `plan`, only after a successful `smoke-live`, and with zero secrets. `.github/workflows/ci.yml` SHALL run `scripts/check-python-imports.py` to reject `yaml` and `ctypes` imports in every tracked `.py` file except `scripts/base-catalog/lock-packages.py` and `scripts/acceptance/tests/pyyaml.py`, the test of the library `yaml`, which can import `yaml` (`C294`). The `plan` job SHALL pass `--sources r-sources.toml --lock r-lock.json` to `inflexa-r-recipes generate`, so that the committed lock decides each R package.

#### Scenario: Pull request runs hosted fixture tests without secrets or self-hosted builders
- **WHEN** a pull request (including a fork PR) targets `main`
- **THEN** only the GitHub-hosted `test`, `changes`, and `project-install` jobs run, with zero secrets, zero `environment`, and zero self-hosted runner labels

#### Scenario: Dispatch in dry-run or test-prefix mode protects production bucket paths
- **WHEN** `packages.yml` is dispatched with `publish_mode=dry-run`
- **THEN** `publish` is skipped, `publish-dry-run` prints each object that a publication writes, and nothing writes to R2; AND when dispatched on `main` with `publish_mode=test-prefix` and `test_prefix=<prefix>`, `publish` writes ONLY under `s3://<R2_BUCKET>/<prefix>` and never to production root subdirs

#### Scenario: A needed job without success stops the publication
- **WHEN** a dispatch on `main` with `publish_mode=production` has the result failed, cancelled, or skipped for `plan`, `sources`, `build-inflexa-pkg-amd64`, `build-amd64`, the selected `linux-aarch64` build, or one catalog gate
- **THEN** `publish`, `smoke-live`, and `acceptance` do not run

#### Scenario: The skipped linux-aarch64 job does not stop the publication
- **WHEN** each job of such a dispatch succeeds and one of `build-arm64` and `build-arm64-now` is skipped
- **THEN** `publish`, `smoke-live`, and `acceptance` run

#### Scenario: A run without new packages
- **WHEN** the plan has no package to build, and the artifact of `sources` holds only its empty manifest, because an artifact drops an empty folder
- **THEN** the script of `publish-dry-run` exits `0` with zero object-storage writes, and the script of `publish` exits `0` and writes only the note and the index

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
The hosted `passed-gates` job SHALL make one key for each platform from the platform, the SHA-256 digests of `inflexa-pkg` and `inflexa-catalog` of the platform, and the mode, blob, and path of each file of the commit except `r-sources.toml`, `r-lock.json`, `openspec/`, and `*.md`. It SHALL fail without an output when a digest is not 64 hexadecimal characters. It SHALL search for an artifact with exactly this name. It SHALL write its outputs in its last command, so that a failure leaves none. Only an artifact that did not expire, of a `workflow_dispatch` run of `packages.yml` in this repository at the commit of the run or at an ancestor of it with the same input files, SHALL count. The input files SHALL be equal because an ancestor can have a workflow or a program of the gate that a later commit reverted. A branch name SHALL NOT count, because a tag can have the name `main`. When one counts, the catalog gate of the platform SHALL omit its checks, give the URL of the run that passed in its summary, and succeed. In each other case, also when the search fails, the gate SHALL run in full. A gate that ran in full and passed SHALL write the artifact, with a retention of 30 days, when `passed-gates` succeeded and gave its key. Without a key, the gate SHALL write nothing. When `pixi.lock` names a package that this run builds (`planned_locked_archives`), the job SHALL NOT search and the gate SHALL NOT write an artifact. When `plan.json` has no such list, the `plan` job SHALL fail. No step of the gate before the artifact SHALL continue after a failure. Only `passed-gates` SHALL have the permission `actions: read`.

#### Scenario: The same inputs passed before
- **WHEN** a dispatch of `main` passed the full gate 29 days ago, and the commit differs in `r-sources.toml` and `r-lock.json` only
- **THEN** the catalog gate runs no check, its summary has the URL of that run, and it succeeds

#### Scenario: A changed input
- **WHEN** `pixi.lock`, `scripts/dag-ci/gate.sh`, `scripts/dag-ci/common.sh`, `images/Dockerfile`, `check-exceptions.toml`, `packages.yml`, a file of `crates/`, a new file, or the digest of one of the two binaries is different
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

#### Scenario: The plan has no list of the locked packages
- **WHEN** `plan.json` is empty or has no `planned_locked_archives`
- **THEN** the `plan` job fails and sets no output, thus no builder starts

### Requirement: The jobs that build the same binaries share one Rust cache
The `test`, `build-inflexa-pkg-amd64`, and `build-inflexa-pkg-arm64` jobs SHALL build the same cargo packages and use the same `shared-key` of `rust-cache`, so that a dispatch of a new branch restores the cache that `main` has from its last push. A pull request SHALL NOT save these caches or the Rust cache of `ci.yml`, because the caches of the pull requests fill the limit of the repository and evict the cache of `main`. `plan` and `project-install` SHALL use one more `shared-key`, because their builds have the same dependencies.

#### Scenario: A new branch
- **WHEN** a dispatch runs on a branch without a cache, and `main` has the cache of the same compiler and `Cargo.lock`
- **THEN** `plan` and the two jobs of the static binaries restore the caches of `main`

### Requirement: Each published package has its source next to it
The object `<subdir>/<stem>.source.tar.gz` SHALL hold the source of the package `<subdir>/<stem>.conda`. For a source with a URL, it SHALL be the archive with the `sha256` of the recipe. For a git source, it SHALL be a gzip tar archive of each file of the pinned commit, and its bytes SHALL depend only on the package name, the commit, and `Cargo.lock`, not on the version of `git`, the time, the attributes of the repository, or the size of the parts in which `git` gives a file.

- `inflexa-catalog fetch-sources` SHALL write `<name>-<version>.source.tar.gz` for each recipe of the `--recipes-dir` directories, and a manifest with the sha256 of each one. A recipe SHALL have one source. No source, a second source, a conditional source, an unknown key of the source, an archive that is not `.tar.gz`, a commit with a submodule, with a link target of more than 100 bytes, or with files of more than 1 GiB, and two directories with different sources for one package SHALL each stop the command and name the package.
- `fetch-sources` SHALL accept only `https://` URLs, and SHALL obey a redirect only to `https://`. `git` SHALL use no other protocol, and SHALL ignore each `GIT_*` variable of the environment. `git` SHALL examine each object of the commit (`fetch.fsckObjects`), thus a path with `..` or `.git`, and a link and a folder with one name, SHALL stop the command. A git transfer below 1000 bytes a second for 60 seconds SHALL stop the command.
- `publish.sh` SHALL connect a source to a package by the name and the version.
- The job `sources` SHALL run it on a GitHub-hosted runner without secrets, after `plan` and beside the builds. No build job SHALL need it. `publish` SHALL need it.
- No `.conda` archive SHALL start its upload before each source of the run is in the bucket. An index run publishes each package of the bucket, also one of a publication that stopped, thus a package is never visible without its source.
- `README.txt` at the root of the channel, or of the test prefix, SHALL tell where the source, the recipe, and the license texts of a package are. Each publication SHALL write it.

#### Scenario: A package of CRAN has the archive of the lock
- **WHEN** `fetch-sources` runs on a recipe with a URL and a `sha256`
- **THEN** `<name>-<version>.source.tar.gz` has this `sha256`, a URL that is absent or gives other bytes is followed by the next URL of the recipe, and the command stops when no URL gives these bytes

#### Scenario: A git source gives the same bytes two times
- **WHEN** `fetch-sources` runs two times on a recipe with a `git` URL and a `rev`, and the branch of the repository moves between the runs
- **THEN** the two archives are equal byte for byte and hold the files of the pinned commit, also when `git` gives the files in parts of a different size

#### Scenario: Each file of the commit is in the archive
- **WHEN** the commit has an executable, a symbolic link with the target `./a//b`, a path of more than 100 bytes, a path that is not UTF-8, and a `.gitattributes` with `export-ignore`, `export-subst`, and `eol=crlf`
- **THEN** the archive has each file with the path, the bytes, and the mode of the commit, and each link with the target of the commit

#### Scenario: A source that cannot be complete stops the command
- **WHEN** a recipe has no source, two sources, a conditional source, or an archive that is not `.tar.gz`, or the commit has a submodule
- **THEN** `fetch-sources` exits non-zero and names the package and the cause

#### Scenario: The URL of a source is `https`
- **WHEN** the URL of a source has the scheme `http`, `file`, `ssh`, or `ext`, or is a path of the machine
- **THEN** `fetch-sources` exits non-zero, names the URL, and gets nothing

#### Scenario: A redirect goes to a permitted scheme only
- **WHEN** a server answers the request for an archive with a redirect to a URL whose scheme is not `https`
- **THEN** `fetch-sources` gets nothing from that URL and tries the next URL of the recipe. When no URL gives the archive, it exits non-zero and names the package and the scheme

#### Scenario: A commit that is not safe to extract stops the command
- **WHEN** a commit has a path with the component `..` or `.git`, also after the first 100 bytes, or a link and a folder with one name
- **THEN** `fetch-sources` exits non-zero, names the package and the cause, and writes no manifest

#### Scenario: A package without a source stops the publication
- **WHEN** `publish.sh` gets a package whose source is absent or has another version, a source that is not in the manifest, or a source with other bytes than the manifest
- **THEN** it exits non-zero in phase 1 and sends zero `PUT` requests

#### Scenario: Each source is in the bucket before the first package
- **WHEN** `publish.sh` publishes packages
- **THEN** the last `PUT` of a source and the `PUT` of `README.txt` end before the first `PUT` of a `.conda` archive, and an anonymous `GET` of each source gives the bytes of the manifest

#### Scenario: A failed upload of a source publishes no package
- **WHEN** the upload of one source or of `README.txt` fails, or a stored source cannot be read for the comparison
- **THEN** `publish.sh` exits non-zero and sends no `PUT` of a `.conda` archive and no `PUT` of repodata

#### Scenario: A short fault of the store does not stop the publication
- **WHEN** the store gives HTTP 503 for one source, and the answer for another source is lost
- **THEN** `publish.sh` sends the two sources again and continues, and the source that the store has already is correct

#### Scenario: A run after a crash accepts the sources that are there
- **WHEN** the sources of a run are in the bucket and its packages are not, and `publish.sh` runs again
- **THEN** it publishes the packages. AND when a stored source has other bytes, it exits non-zero, names the object, and sends no `PUT` of a `.conda` archive

### Requirement: Each published package holds its recipe
The recipe and its patches in `info/recipe/` are a part of the corresponding source. No build script and no workflow SHALL pass `--no-include-recipe` to `rattler-build`, and `verify-built-conda` SHALL refuse an archive without `info/recipe/`.

#### Scenario: A build that leaves out the recipe fails a test
- **WHEN** a script of `scripts/` or a workflow has the text `--no-include-recipe`
- **THEN** a test of the workspace fails and names the file

### Requirement: No compiled R object of a built package holds a path of its build
`inflexa-catalog check-build-paths --pkg-cache <dir> --specs <tsv>` SHALL read, for each built package of the rows that `verify-manifest --write-specs` writes, each lazy-load database (`<name>.rdb` with its index `<name>.rdx`) in `lib/R/library/*/R/` and `lib/R/library/*/data/`. It SHALL fail when an object holds a path that starts with the build folder of its package: `build_dir` of `info/recipe/rendered_recipe.yaml`, up to and with `/rattler-build_`. A package without such a database needs no `rendered_recipe.yaml`.

The check SHALL read each record of an index to its end. It SHALL report no path of two records, by the structure of the database and never by the name of a package:

- The record that the variable `.__NAMESPACE__.` names. R does not read it when it loads a package.
- A record that R writes for the source file of a function: a record with a divided key in the index, or a record of the class `srcfile`. R shows its name and its text, and opens no path of it.

It SHALL NOT read `help/`, where each package has the path and nothing reads it as a path.

The check SHALL fail closed, with the package and the file: a package of the rows without a folder in `--pkg-cache`, a file that is not a regular file, a database without its index or the reverse, an unknown compression, a record that is not complete in the file, a record that is shorter or longer than the size it claims, an index that it cannot read, and a `build_dir` without `/rattler-build_`. It SHALL read each compression that R writes: zlib, bzip2, LZMA2, and none. A plain file in `lib/R/library/` is no package, and the check SHALL pass over it. It SHALL read a record in blocks, and SHALL NOT hold a record as a whole, except an object of 1 MiB or less whose content it must know. The size of an index SHALL have a limit.

One run SHALL report the findings of each database that the check can read. A database with a record that the check cannot read SHALL give one error and no findings, because the package is damaged and must be built again. A finding SHALL name the package, the file, the object, and the path. When the path is in an environment, the finding SHALL name the variables that lead to it, from the references in the records and not from their text. A control character in a name of a package SHALL show as its escape, so that a package cannot start a line of the log. The last line SHALL say what a person does with a finding: one more patch in the generator. The check SHALL have no list of exceptions.

#### Scenario: An object that an install computed is found
- **WHEN** a package computes an object of `R/`, of `sysdata`, or of `data/` from a folder of its host environment while it installs
- **THEN** the check fails and names the package, the file, the object, and the path

#### Scenario: An object that R computes at its first use passes
- **WHEN** the package makes the same object with `delayedAssign`, and keeps the source of its functions
- **THEN** the check passes

#### Scenario: A path on the border of two blocks is found
- **WHEN** a record is larger than one block, and a path starts or ends at each position around the end of the block
- **THEN** the check finds the path one time

#### Scenario: A file that the check cannot read fails
- **WHEN** a record has an unknown compression, or has fewer or more bytes than it claims, or an index has no data file, or a file is a link
- **THEN** the check fails and names the package and the file

#### Scenario: A damaged record that the check leaves out
- **WHEN** the namespace record, or one part of the record of a source file, is not complete in the file
- **THEN** the check fails, and names the package, the file, and the record

#### Scenario: Each compression of R is read
- **WHEN** a package stores its records with zlib, with bzip2, with LZMA2, or without compression
- **THEN** the check reads each record

#### Scenario: A name with a line break
- **WHEN** the name of an object with a finding holds a line break or an escape character
- **THEN** the finding is one line and shows the escape of the character

#### Scenario: A package that the cache does not have fails
- **WHEN** a row names a package that has no folder in `--pkg-cache`
- **THEN** the check fails and names the package

#### Scenario: A package that does not tell its build folder fails
- **WHEN** a package with a lazy-load database has no `rendered_recipe.yaml`, or a link in its place, or its `build_dir` has no `/rattler-build_`
- **THEN** the check fails, because it does not know which path to search

#### Scenario: The gate runs the check
- **WHEN** `gate.sh packages` runs on a package whose R object holds a path of its build
- **THEN** the gate exits non-zero, names `build-paths` as failed, and also runs `elf-audit` and `load-check`

### Requirement: The channel holds Python packages that have no Linux wheel
`python-recipes/<name>/recipe.yaml` SHALL give each Python package that the catalog needs and that neither PyPI (as a wheel for each platform) nor `conda-forge` has. The `plan` job SHALL add these recipes to the generated recipes before `dag-plan`. Each recipe SHALL have one source, a `.tar.gz` archive of PyPI with a sha256, and SHALL NOT be `noarch`. A recipe SHALL name a requirement that `default` takes as a wheel in `run_constraints`, except when no other package of `default` needs that wheel and `conda-forge` has the requirement. A recipe SHALL name each license text of the code in the package in `license_file`.

#### Scenario: The recipe of a Python package
- **WHEN** a recipe is in `python-recipes/`
- **THEN** it is a platform package with a source of `files.pythonhosted.org`, and each name of its `run_constraints` is a wheel of `pixi.lock`, in a version that the constraint permits

#### Scenario: The plan of a run
- **WHEN** the channel does not have the version of a recipe of `python-recipes/`
- **THEN** `dag-plan` plans it for `linux-64` and `linux-aarch64`

### Requirement: A built package can hold module files of Python
`inflexa-catalog verify-built-conda` SHALL permit a file of a package that is not an R package in `lib/python3.12/site-packages/`. It SHALL refuse a file that Python runs or reads at its start (`.pth`, `sitecustomize`, `usercustomize`), a file directly in `site-packages` that is not `.py` or `.so`, and a link.

#### Scenario: A module file and a start file
- **WHEN** a built package has `lib/python3.12/site-packages/demo/core.py`
- **THEN** the check permits it
- **WHEN** it has `lib/python3.12/site-packages/demo.pth` or `lib/python3.12/site-packages/sitecustomize/__init__.py`
- **THEN** the check refuses the package and names the file

### Requirement: A lost connection does not stop a download
Each download of an archive by its SHA-256 in `inflexa-catalog` SHALL make three attempts at most, with a pause of 3 seconds after the first one and of 6 seconds after the second one. An attempt SHALL ask the URLs of the archive in their order until one gives the archive. Another attempt SHALL follow only when at least one URL of the attempt had a network error, an HTTP error status, or a redirect that is not permitted. A wrong SHA-256 is no such error. The error of the command SHALL name the cause of each URL in the last attempt. A connection SHALL have a limit of 15 seconds, and a server that sends no byte for 60 seconds SHALL count as a network error.

#### Scenario: A server closes the first connection
- **WHEN** the only URL of a source closes the first connection with no answer, and gives the archive on the second one
- **THEN** the command succeeds with two connections

#### Scenario: A server that never answers
- **WHEN** the only URL of a source closes each connection with no answer
- **THEN** the command fails after three connections, and its error names the network error

#### Scenario: An archive with a wrong SHA-256
- **WHEN** the only URL of a source gives an archive with a different SHA-256
- **THEN** the command fails after one connection

#### Scenario: An HTTP error status
- **WHEN** the only URL of a source answers with status 403, and gives the archive on the second connection
- **THEN** the command succeeds with two connections

#### Scenario: Each URL has a different cause
- **WHEN** the first URL of a source gives an archive with a different SHA-256, and the second URL answers with status 404 each time
- **THEN** the command fails after three attempts, and its error names the wrong SHA-256 and the status 404

#### Scenario: A server that takes the connection and is silent
- **WHEN** the only URL of a source takes each connection and sends no byte
- **THEN** the command fails with a network error after 235 seconds at most

### Requirement: Two-phase digest-verified R2 publication without shards, with conditional ETag checks and test-prefix isolation
`scripts/dag-ci/publish.sh` SHALL execute in two strict phases:
- **Phase 1 (collect and verify, zero writes):** validate `--publish-mode` (`dry-run`, `test-prefix`, or `production`), `R2_BUCKET`, 32-char lowercase hex `R2_ACCOUNT_ID`, `S3_REGION=auto`, whitespace/control-free `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`, and absolute executable `--inflexa-catalog` and `--rattler-index` paths. When `--publish-mode test-prefix`, `--prefix` SHALL be required and non-empty (validated via `inflexa-catalog validate-prefix`: strictly `[a-z0-9][a-z0-9._/-]*`, no `.` or `..` segments, no `//`, no leading/trailing `/`, never starting with `noarch`, `linux-64`, `linux-aarch64`, or `_smoke-write-probe`). When `--publish-mode production`, `--prefix` SHALL be omitted or empty (passing a non-empty prefix fails closed). In `r2` mode, reject ambient `S3_ENDPOINT_URL` and derive `https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com`. Delegate to `inflexa-catalog verify-manifest` to verify each `--manifest <sha256>:<path>` and optional `--reconciled-manifest <sha256>:<path>` (`CF55`) digest BEFORE parsing it (blocking simultaneous archive+manifest substitution), parse every verified manifest, reject invalid paths/subdirs/duplicates, verify a 1-to-1 match between manifest entries and `.conda` files under `--packages-dir` (no missing file and no extra unverified file), verify the SHA-256 of every `.conda` file, confirm every reconciled entry against live `--channel` repodata, reconcile against optional `--channel <url>` live repodata so any already-published `(name, version, file name)` with a different `sha256` reports a reproducibility finding and is excluded from upload (never overwritten, `C295`), emit a reconciled effective manifest (`--effective-manifest-out`, holding `.conda` entries only, `KF61`) for `smoke-live` (`KF45`/`CF49`/`CF55`), and when `--plan <plan.json>` is given require `"planned_locked_archives"` and verify every `.conda` filename and effective SHA-256 (consulting live repodata for `C295`-reconciled archives absent from `manifest.sha256`, `KF45`/`CF48`) before writing any byte to object storage. It SHALL also verify `--sources-manifest <sha256>:<path>` against each file of `--sources-dir`, and SHALL require the source of each archive that it will upload. With `--publish-mode dry-run`, `publish.sh` SHALL need no credentials, no bucket, and no `--rattler-index`, SHALL print each object that a publication writes, and SHALL exit after phase 1.
- **Phase 2 (publish and index):** clear ambient `AWS_*`, `R2_*`, and `S3_*`, write a `0600` temporary `curl` configuration with the credentials, which the `EXIT` trap deletes, refuse a channel with an index of the shards (`scripts/index-channel.sh s3-check`), upload each source archive and then the note of the channel root, upload ONLY the verified newly built `.conda` archives, each one with the upload of the sources (see "A publication continues after a network fault"), and run `scripts/index-channel.sh s3-uri s3://<bucket>[/<prefix>]`, which runs `rattler-index s3` without shards for `noarch`, `linux-64`, and `linux-aarch64` with `S3_ADDRESSING_STYLE=path` and conditional ETag checks enabled (NEVER `--disable-precondition-checks`). A run without a new archive SHALL also write the note and run the index, because a stopped index can leave an old `repodata.json` next to a new `repodata.json.zst`.

#### Scenario: Phase 1 checksum mismatch, manifest substitution, or extra file writes nothing to S3
- **WHEN** `publish.sh` runs with a modified `.conda` file, a simultaneously replaced `.conda` file and `manifest.sha256` whose manifest digest does not match `--manifest <expected-sha256>:<path>`, or an unmanifested extra `.conda` file in `--packages-dir`
- **THEN** `publish.sh` exits non-zero in Phase 1 and sends zero `PUT` requests to S3

#### Scenario: Phase 2 publishes write-once archives and updates repodata with ETag preconditions
- **WHEN** `publish.sh` runs against a strict local S3 server enforcing `If-None-Match` and `If-Match` preconditions and path-style addressing
- **THEN** every `.conda` `PUT` carries `If-None-Match: *`, every repodata update carries `If-None-Match: *` or `If-Match: "<etag>"`, `noarch`, `linux-64`, and `linux-aarch64` each hold `repodata.json` and `repodata.json.zst`, no `PUT` writes a shard or an index of the shards, publishing an existing archive with other bytes stops the run and does not change the stored bytes, and a second incremental publish preserves existing packages

#### Scenario: Invalid R2 inputs or unsafe test-prefix/production mode mismatch fail closed without printing secrets
- **WHEN** `publish.sh r2` receives ambient `S3_ENDPOINT_URL`, an invalid `R2_ACCOUNT_ID` or `R2_BUCKET`, whitespace-bearing credentials, `--publish-mode test-prefix` with missing or empty `--prefix`, `--publish-mode production` with a non-empty `--prefix`, or `--prefix ../escape` or `--prefix noarch/x`
- **THEN** `publish.sh` exits non-zero naming the invalid parameter without echoing any secret, account ID, or bucket value, and writes nothing

#### Scenario: A dry run of the publication writes nothing
- **WHEN** `publish.sh` runs with `--publish-mode dry-run` and no credentials on verified packages and sources
- **THEN** it prints the key of the source and the key of the archive for each package, exits `0`, and sends no request to S3

#### Scenario: A publication into a channel with an index of the shards
- **WHEN** the target channel has `<subdir>/repodata_shards.msgpack.zst`, or the store answers the question about it with a status other than 200 and 404
- **THEN** `publish.sh` exits non-zero before its first `PUT` and names the object or the status. After the deletion of the object, the same publication succeeds

### Requirement: A publication continues after a network fault
`publish.sh` SHALL upload each source and each `.conda` archive in one way: one `PUT` with `If-None-Match: *` and with the signed sha256 of the bytes from the verified manifest. The digest SHALL come from `inflexa-catalog verify-manifest`, which compared it with the bytes. Only `README.txt` and the index SHALL be written again.

- An upload that gets no answer or a transient HTTP status, for example 503, SHALL start again after 10 seconds, or after the time that `Retry-After` of the store gives. An object SHALL get three attempts at most, and a failure more than 30 minutes after the start of the first attempt SHALL be the last one.
- When the object exists, `publish.sh` SHALL compare the sha256 of the stored bytes. Only a complete download with HTTP 200 gives the stored bytes. Each other answer, also a redirect, SHALL be a failed download. Equal bytes are correct. With other bytes, `publish.sh` SHALL name the key of the object in the bucket, start no other upload, wait for the uploads that run, and exit non-zero. Thus a new build adds as few objects as possible to the ones of a stopped run.
- A failed upload SHALL NOT stop the upload of the other objects of its list. After the list, `publish.sh` SHALL exit non-zero and name each failed object with the error code of the store.
- A run that stops after its first write SHALL tell how to continue, unless an object has other bytes, because then the same publication fails again.
- No index SHALL start before each source and each archive of the run is in the bucket. An index holds each archive of the bucket, also one of a stopped run.

#### Scenario: The same publication continues after a failed upload
- **WHEN** one archive gets HTTP 503 at each attempt, the answer for another archive is lost, and the same publication runs again without a fault
- **THEN** the first run uploads each other archive, sends no `PUT` of repodata, exits non-zero, and names the archive and "Re-run failed jobs". The second run uploads only the absent archive, and the index has each archive with the sha256 of its manifest

#### Scenario: A stored archive with other bytes
- **WHEN** the bucket has an archive of the run with other bytes
- **THEN** `publish.sh` exits non-zero, names the object, does not change the stored bytes, starts no other upload, ends after each upload that it started, does not advise to run the same publication again, and sends no `PUT` of repodata

#### Scenario: An index that stopped before its `repodata.json`
- **WHEN** the index of a subdir wrote a new archive into `repodata.json.zst` and stopped before `repodata.json`, which is there without the archive, and the same publication runs again
- **THEN** the second run changes no archive of the bucket, and the new `repodata.json` has the new archive

#### Scenario: A redirect for a stored object is no comparison
- **WHEN** the bucket has an object of the run, and the store answers its download with HTTP 302
- **THEN** `publish.sh` exits non-zero, reports a failed download with the status and not other bytes, and names "Re-run failed jobs"

### Requirement: Tested packages go into the channel without a new build
`.github/workflows/promote.yml` SHALL publish the packages of a test prefix, and their sources, into production or into another test prefix. It SHALL run only by hand, SHALL build no package, and SHALL use no self-hosted builder.

- The person SHALL give the test prefix, the sha256 of the manifest of its packages, and the sha256 of the manifest of its sources. A manifest SHALL have the line `<sha256>  <path>` for each file, sorted by the bytes of the path. The path of a package is `<subdir>/<file name>`, and the path of a source is `<name>-<version>.source.tar.gz`.
- `scripts/dag-ci/promote.sh` SHALL need no credentials. It SHALL make the manifest of the packages from the index of the test prefix (`scripts/dag-ci/channel-manifest.sh`), SHALL refuse an entry that is not the plain name of a `.conda` file in `noarch`, `linux-64`, or `linux-aarch64`, and SHALL compare the sha256 of the manifest before it gets a package. It SHALL get each package and the source beside it, SHALL refuse two different sources of one name and version, and SHALL compare the sha256 of the manifest of the sources.
- `promote.sh` SHALL run phase 1 of `publish.sh` on these files with the index of the target. When the index of the target has a package of the manifest with other bytes, it SHALL exit non-zero.
- Only the step that runs `publish.sh r2` SHALL read the credentials of the channel, after `promote.sh`. Its job SHALL run on `main` only, in the environment `r2-publish`, and in the concurrency group of the other jobs that write the channel.
- This step SHALL give no `--channel` to `publish.sh`, thus the store compares each object, and no old index hides one with other bytes.
- One input SHALL select the target: `production`, or the test prefix.
- After the publication, the job SHALL run `smoke-install.sh` with the manifest of the packages, SHALL wait 90 seconds, SHALL fail when the public index is not equal to this manifest, and the workflow SHALL call `acceptance.yml` on the target.

#### Scenario: The tested files go out
- **WHEN** a promotion gets the two digests of a test prefix, and the target has none of its packages
- **THEN** the target has each package and each source with the bytes of the test prefix, and its index has each package

#### Scenario: The test prefix has other packages than the digest
- **WHEN** the index of the test prefix does not give the sha256 of the packages
- **THEN** `promote.sh` exits non-zero, gives the two digests, and gets no package

#### Scenario: A source has other bytes
- **WHEN** the sources of the test prefix do not give the sha256 of the sources
- **THEN** `promote.sh` exits non-zero and gives the two digests

#### Scenario: The index has an entry that is no package
- **WHEN** a file name of the index of the test prefix has a `/`, a quote, or a line break, or is not a `.conda` file, or its record has no sha256
- **THEN** `promote.sh` exits non-zero, names the entry, and writes no file for it

#### Scenario: The two platforms have different sources for one version
- **WHEN** two packages of the test prefix have one name and version, and their sources have different bytes
- **THEN** `promote.sh` exits non-zero and names the source

#### Scenario: A package is absent or has other bytes than the index
- **WHEN** a package or a source of the test prefix is absent, or a package has other bytes than its record
- **THEN** `promote.sh` exits non-zero and names the file

#### Scenario: The target has other bytes
- **WHEN** the index of the target has a package of the manifest with another sha256
- **THEN** `promote.sh` exits non-zero and names the package, and the step with the credentials does not run

#### Scenario: The next release
- **WHEN** the target has a part of the packages with the same bytes
- **THEN** the promotion writes only the absent packages and their sources, the note, and the index

### Requirement: The catalog gate installs the lock and checks the links, the libraries, and the imports
`scripts/dag-ci/gate.sh catalog` SHALL obey C288, C293, C294, and C295: parse `pixi.lock` via `inflexa-catalog fetch-cache` (`rattler_lock`), accept verified built `.conda` artifacts from `build-*` so unpublished `planned_locked_archives` resolve without hitting live R2 (`CF16`), download and verify every locked conda archive and PyPI wheel on the host against `pixi.lock` SHA-256 into branch-scoped content-addressed `--cache-dir/{conda,pypi}/` (compressed downloaded archives only; zero extracted trees, `C295`), extract every verified conda archive and wheel per run into `<tmp_work>/pkg-cache/<env>/` solely through `inflexa-pkg extract` (zero `yaml`, `ctypes`, `tarfile`, `zipfile`, or symlink policy in `scripts/dag-ci/`; isolated per-env staging so cross-env wheel stems never collide), mount that `pkg-cache/` read-only into digest-pinned `ghcr.io/inflexa-ai/runtime` (hardened stage `PATH`, zero `chmod 0777`, literal `--network none`, `--cap-drop ALL`, `--security-opt no-new-privileges`, `--read-only`, zero `/gate-out:rw` mount, capturing every verdict's stdout and exit code on the host), and run:
1. `inflexa-pkg materialize --json` into empty `/opt/env` (`default`) and `/opt/tools` (`tools`) prefixes on separate writable mounts, asserting `mode == "symlink"` via `inflexa-catalog check-gate-json` strictly from the JSON document (never from human text).
2. The `#33` copied-share check on each materialized prefix, asserted strictly from the unsigned integer `copied_executable_bytes` and `prefix_bytes` fields (`u64`, rejecting booleans and `prefix_bytes == 0`) of the `materialize --json` output (never from human text): fail when `copied_executable_bytes * 10 > prefix_bytes` (strictly more than `10%`), where `copied_executable_bytes` counts only programs and scripts copied by the `#33` rule and excludes prefix-placeholder copies.
3. `scripts/dag-ci/check-links.py` on `/opt/env` and `/opt/tools` (with `/pkg-cache` mounted `:ro` at its contract path in the offline read-only `base-catalog` stage, `--user 1000:1000`) to enforce all prefix symlink containment (including multi-hop relative chains, dangling links, symlink loops, and special/setuid files) directly against the Linux kernel (`C293` Rule 4, `KF33`). If `check-links.py` fails, `gate.sh catalog` SHALL exit non-zero immediately before opening or executing any prefix files in subsequent phases (`KF48`).
4. `inflexa-pkg elf-audit --json --prefix /opt/env --prefix /opt/tools --pkg-cache /pkg-cache` in a `--user 1000:1000 --read-only` container invocation, which owns all ELF walking and header parsing on `goblin` and emits `prefixes[].elf_files` (`C301` Point 4, `KF48`).
5. `inflexa-pkg load-check --json --prefix /opt/env --prefix /opt/tools --pkg-cache /pkg-cache` in a separate read-only container invocation.
6. `ldd` (with `LD_LIBRARY_PATH` and `LD_PRELOAD` unset, byte-framed stdout captured on the host and parsed by `compare-ldd.py parse-stream`) inside the exact same pinned `runtime` image as `elf-audit` (`--user 1000:1000 --read-only`, with the prefix and `--pkg-cache` as the only extra roots) on every dynamic ELF shared library and executable listed in `elf-audit --json`'s `prefixes[].elf_files` (`compare-ldd.py targets` reads `elf-audit.json` and parses zero ELF headers, `C301` Point 4), compared against the `elf-audit --json` output by `scripts/dag-ci/compare-ldd.py` (resolving symlink aliases strictly within the same parent directory to preserve `$ORIGIN` scoping, treating `"not a dynamic executable"` on `PT_DYNAMIC` ELFs and glibc symbol-version failures (`version '...' not found`, regardless of exit status, `CF50`) as `ldd` errors that are never masked by non-fatal `rpath-hygiene` findings):
   - Every difference is reported.
   - `ldd` does not know that `python` loads a library of `lib/pythonX.Y/site-packages`, thus it does not use the `DT_RPATH` of `python`, and `elf-audit` does. When `ldd` reports `not found` for such a library, the loader SHALL trace `<prefix>/bin/pythonX.Y` with the library as its only preload (`LD_TRACE_LOADED_OBJECTS=1`, no code runs), and this output SHALL replace the output of `ldd`. `cannot be preloaded` SHALL be an `ldd` error.
   - A finding of `elf-audit` is an entry of `failures` or of `prefixes[].accepted`. A finding SHALL cover one library of one file: `ldd` reports `<library> => not found` for the same file. It SHALL NOT cover another `ldd` error of that file, or an error of another file that links it. A row for a corrupt library thus cannot pass this comparison, because `ldd` reports an error and not `not found`.
   - `elf-audit` does not list a file that it cannot read, thus `ldd` does not examine it. A finding, failed or accepted, on a file without a record of `ldd` SHALL be a divergence.
   - A SONAME refused by `elf-audit` under the glibc floor that `ldd` resolves in a system directory outside `--prefix` and `--pkg-cache` is reported as a `system-dir-floor` difference and does NOT fail the comparison step (`elf-audit` itself remains the gate).
   - An `unsafe DT_RPATH` / `DT_RUNPATH` finding from `elf-audit` on a library or executable whose `DT_NEEDED` entries all resolve in `ldd` is reported as an `rpath-hygiene` difference and does NOT fail the comparison step (`elf-audit` itself remains the gate).
   - A shared library whose `DT_NEEDED` fails standalone `ldd` with `not found` ONLY because it relies on the inherited `DT_RPATH` of a distinct executable (or loader) in the same prefix (confirmed by `ldd` on that loader resolving both the library/alias and the SONAME inside `--prefix` or `--pkg-cache`) is reported as `inherited-rpath` and SHALL NOT count as an `elf-audit` miss.
   - Any other difference (`elf-audit` passing a library or executable where `ldd` fails with an error, or where `ldd` reports `not found` with no finding of `elf-audit` for the same file and library and, for libraries, no distinct executable/loader in the same prefix resolving it via inherited `DT_RPATH`, or `elf-audit` reporting an unresolved SONAME that `ldd` resolves inside `--prefix` or `--pkg-cache` or omits from missing) SHALL fail the gate.

The real-catalog job SHALL be a required `needs:` gate before `publish`.

#### Scenario: Fixture catalog with conda packages and PyPI wheels passes all checks
- **WHEN** `gate.sh catalog` runs on a fixture `pixi.lock` containing conda packages, a pure PyPI wheel, and a native PyPI wheel in symlink mode with `#33` copied share `<= 10%`
- **THEN** `materialize` reports `mode == "symlink"` and `copied_executable_bytes * 10 <= prefix_bytes`, `elf-audit`, `compare-ldd.py`, and `load-check` all pass, `--cache-dir` holds only verified downloaded archives (zero extracted trees), and `gate.sh` exits `0`

#### Scenario: The gate refuses a source archive of PyPI
- **WHEN** the lock has a PyPI record that is not a wheel
- **THEN** `inflexa-catalog fetch-cache` fails before a download and names the URL

#### Scenario: Copied share over 10% fails while placeholder copies over 10% pass
- **WHEN** a symlink-mode prefix has `copied_executable_bytes > 10%` of `prefix_bytes`
- **THEN** the copied-share check fails and exits non-zero; AND when a prefix has placeholder copies `> 10%` of `prefix_bytes` while `copied_executable_bytes <= 10%` of `prefix_bytes`, the copied-share check passes

#### Scenario: A library of site-packages that only python resolves agrees with the audit
- **WHEN** a Python extension without a search path needs a library of `<prefix>/lib`, `elf-audit` passes it through the `DT_RPATH` of `python`, and `ldd` of the file alone reports `not found`
- **THEN** the comparison has no divergence for the file, and `load-check` imports the module

#### Scenario: ldd comparison classifies agreement, inherited-rpath, system-dir floor, rpath hygiene, and divergences
- **WHEN** `compare-ldd.py` compares `elf-audit --json` output against `ldd` output across: (a) matching clean libraries, (b) a broken library that `elf-audit` and `ldd` report, (c) library resolving a `DT_NEEDED` only through the inherited `DT_RPATH` of an executable in the same prefix (standalone `ldd` on the library says `not found`, while `ldd` on the executable resolves both the library and the SONAME inside `--prefix`), (d) non-floor system library (`libz.so.1`) refused by `elf-audit` and resolved by `ldd` in `/usr/lib`, (e) unsafe existing outside `DT_RPATH` refused by `elf-audit` with clean `ldd`, (f) `elf-audit` pass with `ldd` `not found` and no resolving executable, (g) `elf-audit` unresolved with `ldd` resolving inside `--prefix`, and (h) a file without a finding that links the broken library of (b)
- **THEN** cases (a)-(b) produce zero divergences, cases (c)-(e) are reported as non-failing differences (`inherited-rpath`, `system-dir-floor`, `rpath-hygiene`), and cases (f)-(h) fail `compare-ldd.py` with non-zero exit code naming the library and SONAME

### Requirement: The package gate installs the wheels of the lock that a built package needs
`gate.sh packages` SHALL install each wheel of `pixi.lock` that `run_constraints` of a built package names, and each package of the lock that these wheels need. It SHALL take a wheel and a package of `conda-forge` with the version of the lock, and a wheel from the index of its record when that is not PyPI. The lock SHALL NOT decide the version of a package of ours, because a build can replace it. The solver takes it with the channel order of the gate. `inflexa-catalog gate-requirements` SHALL give them. `inflexa-catalog fetch-cache` SHALL take a wheel whose URL writes the `+` of a local version as `%2B`.

#### Scenario: A Python package of the channel that needs wheels
- **WHEN** a built package has the constraint `scvi-tools >=1.3.0`, and the lock has scvi-tools and torch as wheels and numpy from `conda-forge`
- **THEN** the gate installs scvi-tools and torch, each from the index of its record, and numpy from `conda-forge`, each in the version of the lock
- **WHEN** scvi-tools also needs a package that the lock takes from our channel
- **THEN** the gate requires it with no version

#### Scenario: A row for a package that the run builds
- **WHEN** `check-exceptions.toml` has a row for a file of a package that the run builds
- **THEN** the package gate refuses the row and fails

#### Scenario: Only R packages
- **WHEN** no constraint of a built package names a wheel of the lock
- **THEN** the gate installs no wheel

#### Scenario: A wheel of a different index
- **WHEN** a built package has the constraint `torch >=1.9.0`, and the lock has `torch 2.15.0+cpu` from the CPU index of PyTorch
- **THEN** `gate-requirements` names that index and that version for `torch`

#### Scenario: A wheel with a local version
- **WHEN** `fetch-cache` reads a record with the file `torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl`
- **THEN** it takes the wheel by its sha256, and it refuses a file name with a different percent escape

### Requirement: A correction of a public package has a higher build number
`corrections.toml` SHALL be the only source of the build number of a package. Each row SHALL give the conda name in `package`, the `version`, the `build` number, which is 1 or higher, and a `reason` that is not empty. It can name in `dependents` the packages that compile the code of this package and build again. A package without a row for its version SHALL have the build number 0. A package SHALL have one row at most.

`inflexa-catalog check-corrections` SHALL compare the rows with `r-lock.json` and `python-recipes/`, with no network. It SHALL fail and name the package when:

- the catalog does not have the package, or has another version of it
- an R package has the corrected package in `LinkingTo`, and the row of the corrected package has no `dependents`. A row of the R package is not sufficient, because it can be from an earlier correction
- `dependents` names a package without a row, or a package that does not have the corrected one in `LinkingTo`
- a recipe of `python-recipes/` has another build number than `corrections.toml` gives

The test suite SHALL run `check-corrections` on the files of the repository, and `packages.yml` SHALL run it before `generate`. A correction SHALL go beside the published archive, SHALL change no published file, and SHALL build no package without a row. When a build has the file name of a published archive with another build number, `verify-built-conda` SHALL fail, because the published archive must not take the place of the correction.

`scripts/acceptance/base.sh` SHALL give pixi no locked archive of the channel that the suite examines. Then the suite examines the correction and not the old build.

#### Scenario: A correction goes beside the published archive
- **WHEN** a package is public with the build number 0, and its recipe gets the build number 1 with the same version
- **THEN** the run builds only this package, the index has the two archives, and the stored bytes of the first archive and of its source do not change

#### Scenario: A new solve takes the correction, and an old lock does not
- **WHEN** the channel has the build numbers 0 and 1 of one version, and the dependencies of the correction solve
- **THEN** a solve without a base and without a lock installs the build number 1, an update of the package in an old lock gives the build number 1, and an install from a lock of the build number 0 installs the build number 0

#### Scenario: A row that does not fit the catalog
- **WHEN** `corrections.toml` has a row for an unknown package, for a version that the catalog does not have, with the build number 0, or without a reason, or with a malformed version, or two rows for one package
- **THEN** `check-corrections` exits non-zero and names the package or the absent field

#### Scenario: A package that others compile into their code
- **WHEN** a row corrects a package that is in `LinkingTo` of two R packages, and the row has no `dependents`
- **THEN** `check-corrections` exits non-zero and names the two packages, also when one of them has a row

#### Scenario: A dependent that builds again has a row
- **WHEN** `dependents` names a package that has no row, or a package that does not compile the code of the corrected one
- **THEN** `check-corrections` exits non-zero and names the two packages

#### Scenario: The acceptance suite after a promotion
- **WHEN** `pixi.lock` names the build number 0 of a package from the production channel, and the channel has the build number 1 too
- **THEN** the lock that `base.sh` gives to pixi names no archive of the production channel, and each other archive of `pixi.lock`

#### Scenario: A build with the file name of a published archive
- **WHEN** the channel has an archive with the build number 0, and a build of a recipe with the build number 1 has the same file name, also when the channel has another archive of this version with the build number 1
- **THEN** `verify-built-conda` exits non-zero, and names the file and the two numbers

#### Scenario: A Python recipe and its row have different numbers
- **WHEN** the recipe of a Python package has the build number 1 and no row, or a row with 1 and the build number 0
- **THEN** `check-corrections` exits non-zero, and names the package and the two numbers

#### Scenario: A build number that goes down
- **WHEN** a recipe has a lower build number than the channel has for this version in one of the subdirs
- **THEN** the run stops before a build, and names the package, the version, and the two numbers

### Requirement: A package that is taken down is in no catalog and in no publication
`takedowns.toml` SHALL name each package that the catalog and the channel must not have. Each row SHALL give the conda name in `package`, a `reason` that is not empty, and in `files` the path `<subdir>/<file>` of each public archive of the package, `.conda` or `.tar.bz2`. A package SHALL have one row at most, and a path SHALL be a file of the package of its row.

- `inflexa-catalog check-takedowns` SHALL fail and name the package when `r-lock.json`, `python-recipes/`, or a conda record of `pixi.lock` has a package of a row, in any version. The test suite SHALL run it on the files of the repository, and `packages.yml` SHALL run it before `generate`.
- Phase 1 of `publish.sh` SHALL refuse an archive of a package of a row, in any version, before the first write. `publish.sh` reads `takedowns.toml` of its own commit when no other file is given. Thus a promotion is refused too.

#### Scenario: The catalog has a package that is taken down
- **WHEN** `r-lock.json`, `python-recipes/`, or a conda record of `pixi.lock` has a package of a row
- **THEN** `check-takedowns` fails, and names the package, the file, and the reason

#### Scenario: A row that is not correct
- **WHEN** a row has no reason or no file, names a file of another package or of another folder, or is the second row of a package
- **THEN** each command that reads `takedowns.toml` fails and names the row

#### Scenario: A publication has a package that is taken down
- **WHEN** a manifest of `publish.sh` has another version of a package of a row
- **THEN** the publication fails before its first request to the store, and names the archive

#### Scenario: A file in the other format of conda
- **WHEN** a row names a `.conda` and a `.tar.bz2` archive with the same version and build
- **THEN** the files of the target are the two archives, and then their one source

### Requirement: A take-down deletes exactly the approved files
`scripts/dag-ci/take-down.sh` SHALL be the only script that deletes a package from the channel. `take-down.yml` SHALL run it on `main` only, in the environment `r2-publish`, and in the concurrency group of the jobs that write the channel.

- It SHALL list the complete bucket first, and SHALL print each key, below any prefix, that is an archive of `takedowns.toml` or the source of one. It SHALL fail, and SHALL name each such key, when the bucket has an archive or a source of a package of a row that `files` does not name. It SHALL fail when an answer of the store is not a complete list, or when a transfer did not end.
- Without `--files-sha256`, it SHALL print the SHA-256 of the files of each target that has one, and SHALL send no request that writes.
- The files of a target SHALL be the archives of the rows, and then their sources, with the test prefix of the target. `validate-prefix` SHALL refuse a test prefix whose first segment is `production`, because this name is the target without a prefix. With `--files-sha256`, the script SHALL stop before the first deletion when the SHA-256 of these keys is another one, or when the index of the target in the store (`repodata.json.zst`, which the clients take) has a package without a row that needs one of a row. When the target has an index, the script SHALL also stop before the first deletion if the bucket has an archive of the target that this index does not name and that no row names, because the index run would make it public. It SHALL stop when a subdir has `repodata.json` and no `repodata.json.zst`.
- It SHALL delete the archives, then the sources, and then it SHALL write the index with `index-channel.sh`. `rattler-index` puts each archive of the bucket into the index, thus the archive goes first. When the target has no index, the script SHALL write none.
- After the index, it SHALL list the bucket again, and SHALL compare the stored index with the one before the deletion. It SHALL fail when a file is still there, or when another package is absent, new, or has other bytes.
- A run that stopped SHALL continue when the same run starts again, with the same SHA-256.
- A job without credentials SHALL then run `check-taken-down.sh`. It SHALL print the URL of each file of the target for the purge, also when each file is gone. It SHALL then ask the public address, and SHALL fail until each file gives HTTP 404 and no index names one. An index run writes `repodata.json` and `repodata.json.zst` of each subdir, thus the check SHALL fail when one of them gives HTTP 404 and another one gives 200, and for production when any of them gives HTTP 404. `inflexa-catalog check-repodata` SHALL decide if an answer with HTTP 200 is an index, and the check SHALL fail when it is not one, or when it has more than 64 MiB after the decompression. It SHALL still examine each other index and each file. An answer other than 200, 206, and 404 SHALL be an error that names the status.
- Each request of `take-down.sh` and `publish.sh` to the store SHALL have only the options of the script. No configuration file of the machine SHALL change it.

#### Scenario: A test prefix that nobody named
- **WHEN** the bucket has a file of a row below a prefix that has no index
- **THEN** the list has its key, and the output gives the SHA-256 for this target

#### Scenario: The bucket has a file that is not in the list
- **WHEN** the bucket has another version or another build of a package of a row
- **THEN** the run fails, names the key, and deletes nothing

#### Scenario: A run without the approval
- **WHEN** `--files-sha256` is absent, or is the one of another target
- **THEN** the store gets no request to delete

#### Scenario: Another package needs the package
- **WHEN** the index of the target has a package without a row that needs a package of a row
- **THEN** the run fails before the first deletion, and names the two packages

#### Scenario: The bucket has an archive that the index does not name
- **WHEN** a publication into the target stopped before its index
- **THEN** the run fails before the first deletion, and names the archive

#### Scenario: The list of the bucket is not complete
- **WHEN** the store ends the list early, or gives another answer than a list
- **THEN** the run fails, and deletes nothing

#### Scenario: The store refuses a deletion or the index
- **WHEN** the store refuses the deletion of a source, after the deletion of the archives, or refuses the index
- **THEN** the run fails, and the same run then does the steps that are left

#### Scenario: The index after a deletion
- **WHEN** a take-down of one target is complete
- **THEN** its index has each other package with the same SHA-256, and another prefix still has its files

#### Scenario: The cache still has a file
- **WHEN** the public address gives a deleted file
- **THEN** the last job fails, names the URL, and deletes nothing

#### Scenario: The data center that the job asks has no file
- **WHEN** each file gives HTTP 404, and each index is there and names none of them, or the target is a test prefix without an index
- **THEN** the last job passes, and its output has each URL for the purge

#### Scenario: The public address does not have the complete index
- **WHEN** one index file of the target gives HTTP 404, and another one gives 200, or the target is production
- **THEN** the last job fails, and names the URL of each absent one

#### Scenario: The public address gives an answer that is not an index
- **WHEN** one index file of the target gives HTTP 200 with another text, or with more than 64 MiB after the decompression
- **THEN** the last job fails, and names its URL and the URL of each absent index

#### Scenario: The machine has a `.curlrc`
- **WHEN** the `.curlrc` of the machine gives a proxy that does not exist
- **THEN** `take-down.sh` and `publish.sh` reach the store
