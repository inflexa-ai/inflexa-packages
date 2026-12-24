## MODIFIED Requirements

### Requirement: Absent-package DAG planning compares recipes and lockfile against live R2 repodata only
`inflexa-catalog dag-plan` (`C294` Rule 5) SHALL parse recipes with `yaml_serde` and `pixi.lock` with `rattler_lock::LockFile` (zero PyYAML), validate strict `file://` URLs and ports via `dag_common.rs`, validate `package.name` and conda versions via `rattler_conda_types`, preserve self-dependencies so cycles fail closed, fetch `repodata.json` for `noarch`, `linux-64`, and `linux-aarch64` from the target channel URL (with bounded reads, parsed via `rattler_conda_types::RepoData`, treating HTTP 404 or missing local file as an empty subdir, failing closed on any HTTP or transport error without echoing URL credentials or query tokens), take each row of `--r-lock` that has no recipe as a published package with the version and the dependencies of the row, fail when the target channel has this version neither in `noarch` nor in each of `linux-64` and `linux-aarch64`, fail when a recipe and its row have different versions, compare every recipe in `--recipes-dir` against ONLY that target channel's repodata using conda version equality (`-` normalized to `_`, rejecting unrecognized characters), and when `--lock` is passed also compare every conda record whose URL points to the target channel against live repodata and the computed absent sets. A `noarch` recipe SHALL be planned for `linux-64` only when `(name, version)` is absent from `noarch/repodata.json`. A compiled recipe SHALL be planned for `linux-64` only when `(name, version)` is absent from both `linux-64/repodata.json` and `noarch/repodata.json`, and for `linux-aarch64` only when `(name, version)` is absent from both `linux-aarch64/repodata.json` and `noarch/repodata.json`. No `noarch` recipe SHALL ever be placed in `recipes-linux-aarch64/`. The planner SHALL build the dependency DAG across absent recipes, fail closed on any dependency cycle (including self-cycles), fail when an absent recipe needs, directly or through other packages, an `r-*` package other than `r-base` that has no recipe and no row of `--r-lock`, compute topological orders for `linux-64` and `linux-aarch64`, fail closed if a locked channel record exists in live repodata with a different `sha256` or is absent from live repodata and not scheduled in the corresponding computed absent target set, record every absent planned locked archive `(subdir, filename, sha256)` in `plan.json` (`planned_locked_archives`) so `publish.sh` Phase 1 verifies exact reconstruction before any write, and emit `plan.json` plus clean per-target recipe directories.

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
- **WHEN** the channel has a version of a package in `linux-64` and `linux-aarch64`, and the package is `noarch` now, or the channel has it in `noarch`, and the package is compiled now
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

### Requirement: The build order holds each edge that a target needs
`inflexa-catalog dag-plan` SHALL write `build-order.json` into each `recipes-<target>/` directory with the waves of the target and the recipes that each target recipe needs. An edge that goes through a recipe that the target does not build SHALL order the recipes at its ends. `prepare-recipes`, `build.sh`, and `precheck` SHALL read the order only from this file. `packages.yml` SHALL give `generate --channel` and `dag-plan` the same channel, and `generate --lock` and `dag-plan --r-lock` the same lock. Then a package that the channel has needs no recipe, and `dag-plan` takes its edges from the lock. Only `dag-plan` SHALL decide which packages a run builds, but a published version keeps its kind, because `generate` writes no recipe for it.

#### Scenario: A compiled recipe needs a compiled recipe through a noarch recipe
- **WHEN** `r-top` (compiled) needs `r-mid` (`noarch`), and `r-mid` needs `r-base-pkg` (compiled), and `r-mid` is absent from the channel or live in the channel
- **THEN** the `linux-aarch64` order builds `r-base-pkg` in an earlier wave than `r-top`, and a failure of `r-base-pkg` skips `r-top`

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
