## ADDED Requirements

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

## MODIFIED Requirements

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
