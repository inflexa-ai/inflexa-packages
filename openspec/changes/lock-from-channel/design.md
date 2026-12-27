# Design

## Context

- Measured on 2026-12-28 with the public channel and `pixi` 0.86.0: `pixi lock` succeeds in 12 s. The channel has exactly the packages of `r-lock.json` and `python-recipes/`: 757 names on each platform, one build of each, none more.
- `pixi` does not read the Python requirements of a conda package, and it does not read `run_constraints`.
- `pixi` forgets the old lock when the list of the channels changes. In an earlier trial, 146 packages moved for that reason only.
- `pixi lock --check` needs no network (run with `--network none`, 0.5 s). Thus the CI of a pull request does not depend on our channel.

## Goals / Non-Goals

**Goals:** one lock for the base image with our packages, and no version that moves in silence.

**Non-Goals:** the publication of a base image, a GPU package, a change of the solver of `inflexa-pkg`.

## Decisions

### 1. One generated block, in a feature of its own

The block is the feature `inflexa` of the environment `default`. TOML does not permit a second `[dependencies]` table at the end of the file, and a feature has its own channel list. Thus `[workspace] channels` stays `conda-forge`, and `tools` does not see our channel. `build` is in the solve group of `default`, thus its channel list in the lock has our channel. No row of `build` names a package of ours, and `check-lock` refuses one.

Each row has `==<version>` and `channel = "https://packages.inflexa.dev"`. `conda-forge` has some of these names too. Without the channel in the row, it can give a package in place of one that is absent in our channel, with no message.

### 2. The names of PyPI are in the same block

Without a map, `pixi` does not know that our conda package `sorted_nearest` is `sorted-nearest` of PyPI, and takes the source archive too. The map has `mapping-mode = "replace"`: an R package of ours never gives a PyPI name. It is an inline table, because `build.sh` and `images/Dockerfile` copy only `pixi.toml` and `pixi.lock`.

### 3. The bounds of `run_constraints` are rows of `[pypi-dependencies]`

A recipe names there what the catalog takes as a wheel. As rows of the block, `pixi` holds these bounds at each lock. Thus the bound of `pyro-ppl` is in the recipe of `cell2location` only. Before, only a test compared them.

### 4. The first lock starts from the lock of main

One time, by hand: name our channel in `default` and `build` of the old `pixi.lock`, then run `pixi lock`. Each later `pixi lock` keeps the versions, because the channel list does not change any more.

### 5. The source build of the gate goes away

No record needs it, and `check-lock` refuses such a record from now on. A Python package with no wheel gets a recipe. `gate-exceptions` goes away too: it dropped the rows of a wheel that a built package replaces, and `ncls` and `sorted-nearest` were the only ones.

## The two locks

The columns count the records of `default`. `tools` and `build` do not change.

| | linux-64, old | linux-64, new | linux-aarch64, old | linux-aarch64, new |
| --- | --- | --- | --- | --- |
| Packages | 770 | 1541 | 757 | 1530 |
| From our channel | 0 | 757 | 0 | 757 |
| Source archives of PyPI | 7 | 0 | 9 | 0 |
| Version up or down | | 0 | | 0 |

- The 1167 records that the two locks share are equal in each field.
- The ten packages keep their versions. On linux-64, `ncls`, `pybigwig`, and `sorted_nearest` were wheels of PyPI, and now they are ours too.
- `macs3` is new on linux-aarch64. Before, only `snapatac2` brought it, and `snapatac2` is for linux-64 only.
- `hmmlearn` 0.3.3 comes from `conda-forge`, because `macs3` needs it. On linux-64 it was a wheel of the same version, on linux-aarch64 it is new.
- New from `conda-forge`, for the R packages: `aws-c-event-stream`, `aws-c-mqtt`, `aws-crt-cpp`, `aws-sdk-cpp`, `expat`, `libarrow-acero`, `libarrow-compute`, `libarrow-dataset`, `libarrow-s3`, `libarrow-substrait`, `libevent`, `libflint`, `libparquet`, `libthrift`, `libutf8proc`, `mbedtls`, `mpc`, `nlopt`, `nng`, `pandoc`, `symengine`, `tbb-devel`, `xorg-libxscrnsaver`, `xorg-xextproto`.

## Responsibility map

The paths are short: `catalog/` is `crates/inflexa-catalog/`, and `pkg/` is `crates/inflexa-pkg/`.

### Who decides each name and version

| Rule | Decided by | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| L1. The version of an R package is the one of `r-lock.json`, and of a Python package of ours the one of its recipe | `r-lock.json`, `python-recipes/` | the writer, `catalog/src/channel_packages.rs`. After a manual edit of a version, or after a new version that nobody wrote into the block: L12 for R, **nothing for Python**. A check in a pull request would block each change of `r-lock.json` before its publication | `the_manifest_has_each_package_of_the_repository_from_the_channel` | K3, K4, K5, T2 |
| L2. A name of the block comes only from our channel | the block | the writer, `channel` in each row | `the_lock_has_the_packages_of_the_block_from_our_channel_and_no_other` | |
| L3. Our channel gives no other name | the block | the test only. Strict priority takes a new name of our channel at the next `pixi lock` | the test of L2 | |
| L4. Each other version is the one of the lock. It moves only when a person changes `pixi.toml` or runs `pixi update` | `pixi.lock` | `pixi lock --check` in `.github/workflows/ci.yml` | the comparison of the two locks in this design | |
| L5. The PyPI name of a package of ours is the one in the block. An R package gives none | the block | the writer | the test of L2, and the test of L1 for the names of the block | |
| L6. The PyPI name of a conda-forge package is the one of `pixi`, and `tbb` and `tcm` have a row | `pixi.toml` | `[workspace.conda-pypi-map.conda-forge]` | `the_list_has_the_names_of_the_base` in `pkg/src/solve/pypi.rs` | X7, D7 |
| L7. A wheel obeys the bounds of our recipes | `run_constraints` | the writer, then `pixi lock --check` | `a_run_constraint_of_a_recipe_is_a_pypi_dependency`. With a bound that the lock does not obey, `pixi lock --check` does not accept the lock (run by hand). No recipe has a condition in `run_constraints`, and the writer does not know one | W2, K23, T22 |
| L8. `torch` is older than 2.16 while `pyro-ppl` is older than 1.9.2 | `pixi.toml` | the row of `torch` | `scenario_conda_forge_sdist_replacements_and_woff_extras_hold`. The warm cache step of the image imports the two | F1 |
| L9. No source archive of PyPI is in the lock, also not in a record that no environment names | `check-lock` | `[pypi-options] no-build` of `pixi.toml` at `pixi lock`, `verify_lock_str` in `catalog/src/lock.rs`, and `fetch_locked_archives` in `catalog/src/cache_prep.rs` | `scenario_lock_rejects_a_source_archive_of_pypi`, the source archive case of `catalog/tests/dag_ci.rs`, and `the_lock_has_the_packages_of_the_block_from_our_channel_and_no_other` for `no-build` | C1, K2, K8, K24, K26, T3 |
| L10. `tools` and `build` have no package of ours | `check-lock` | `verify_lock_str` in `catalog/src/lock.rs` | `scenario_lock_accepts_r2_channel_in_default_only_and_rejects_invalid_r2_urls` | |
| L11. A package of ours has no row in `check-exceptions.toml` | `check-exceptions.toml` | `exception_problem` in `catalog/tests/catalog_integration.rs` | `scenario_an_exception_needs_an_upstream_package_of_the_lock_at_its_platform` | |
| L12. The base image and the provisioner image have the same R versions | `r-lock.json` | the step "The base has the R packages of r-lock.json" of `.github/workflows/base-catalog.yml` before the build, and `refuse_other_base` in `pkg/src/install/plan.rs` at an install | `the_build_of_the_base_stops_when_a_version_is_not_the_one_of_the_r_lock`, and `scenario_the_lock_of_the_r_packages_does_not_agree_with_the_base` in `pkg/tests/install.rs` | T1, K5, K9 |
| L13. The acceptance suite tests the channel that it gets, with the versions of `r-lock.json` | `scripts/acceptance/base.sh` | the `awk` and `jq` steps of `base.sh` replace the block | `the_base_takes_each_r_package_of_the_lock_from_the_channel` | K10 |
| L14. A conflict of one direct PyPI request with a conda package names this package and the version that the solve has. A conflict through another package does not name it | the packages of the conda solve | `with_holder` in `pkg/src/solve/hint.rs`, where the PyPI solve fails | `scenario_a_conflict_names_the_way_out`, `scenario_the_reason_names_the_conda_package_of_the_failed_platform` | C2, K1, K11, K12, W5, C24, K22 |
| L15. In the package gate, `pixi.lock` decides the wheels and the packages of `conda-forge`. The lock does not decide the version of a package of ours, because a build can replace it. The solver takes it with the channel order of the gate | the lock, the channel order | `write_lock_channel` in `catalog/src/lock.rs` leaves our records out, `gate_requirements` in the same file pins the wheels, and `scripts/dag-ci/gate.sh` writes the channel order | `the_package_gate_gets_the_wheels_that_a_built_package_names` | K20, C22, C23, K25 |
| L16. The base image is not public before a request that needs another R ends | the user | **nothing in the repository**. The publication needs three variables and a dispatch. Linus opens an issue that holds the condition | | K13 |

### What the request of a user can move

Measured with the released `inflexa-pkg` 0.5.0 on the two locks as the base, each on linux-64 and linux-aarch64. "Same" means the same moves and drops as with the old lock.

| Request | Old base | New base |
| --- | --- | --- |
| PyPI `tabulate`, `scirpy`, `torchdiffeq`, `pyranges`, `pandoc`, `symengine`, `nlopt` | nothing moves | Same |
| PyPI `pyBigWig`, `cooltools`, `sorted-nearest`, with no version | nothing moves | Same |
| PyPI `pyro-ppl >=1.9.2`, `torch >=2.16` | the one package moves, and the solve reports it | Same. The bound L8 is for the catalog, not for a user |
| PyPI `numpy <2`, `pandas >=3` | exit 3, the hint names `[dependencies]` | Same |
| Conda `openjdk`, `r-base`, `r-dplyr`, `ncls` | nothing moves | Same |
| Conda `numpy <2` | 50 moves and 8 drops on linux-64, all reported | Same, 38 s in place of 12 s |
| **PyPI `pyBigWig ==0.3.24`** | moves `pybigwig` | **Exit 3, no hint. The reason names the conda package `pybigwig` 0.3.30 (L14)** |
| **PyPI `ncls ==0.0.68`** | exit 3 on linux-64, moves `ncls` and `pyranges` on linux-aarch64 | **Exit 3, no hint. The reason names the conda package `ncls` (L14)** |
| **PyPI `hmmlearn ==0.3.2`** | moves or adds it | **Exit 3, the hint names `[dependencies]`** |

Thus one thing gets worse: a user cannot take another version of the ten packages from PyPI, because a conda package of the base wins over a wheel. This is the known limit of `solve` for each conda package of the base. It stops with a message that names the conda package, and it changes nothing in the project. See question 2.

**A conda request that needs another R does not end in a useful time on the new base** (linux-64, stopped at 280 s, on a busy Mac):

| Request | Old base | New base |
| --- | --- | --- |
| Conda `r-base <4.6` | 9 s, `r-base` goes to 4.5.3, reported | stopped at 280 s, no result |
| Conda `prophet` | 95 s, `r-base` goes to 4.3.3 and GCC to 12.4.0, reported | stopped at 280 s, no result |

Our R packages are for R 4.6 only, thus such a request can solve only when the solver drops them. The likely cause is that `keep_maximal` of the solver examines each of them (read in the code, not measured). The result was never good: on the old base, the project got another R in place of an error. `prophet` from PyPI solves in 1 s and moves nothing on the two bases. See question 3.

### What a new package of the channel changes

| Event in the channel | The lock and the base | A user |
| --- | --- | --- |
| A new version of a package of ours | Nothing before `channel-packages` and `pixi lock` | The solve pins the version of the base. A request can take the new version |
| A new build of the same version | Nothing: `pixi` keeps the locked build. A lock from zero takes the new build | The solve pins the version, not the build (`ARCHITECTURE.md`) |
| A name that the block does not have, and that `conda-forge` has too | Nothing before the next `pixi lock`. Then strict priority takes ours: the test of L3 fails | A request gets ours |
| A deleted or changed archive | The image build stops at the sha256. The publication is write-once (`publish.sh`) | The same |
| The channel is off | A pull request stays green. `pixi lock` and an image build stop | An install that needs the channel stops |

The lock also decides a build of our packages: `write_lock_channel` pins each `conda-forge` package of `default`. It had 439 names on linux-64 and has 464 now. Our own packages stay out of it. Thus a later build takes the 25 new libraries in the version of the base.

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The block of `pixi.toml` | name | `channel-packages` | run it again | It can be older than `r-lock.json` between the change of a version and its publication. That is correct, because `pixi` cannot lock a version that is not public |
| `pixi.lock` | URL and sha256 | `pixi lock` | `pixi lock --check` in CI | none against `pixi.toml` |
| `r-lock.json` in the provisioner image | commit | the image build | a new image | L12 |

### Concurrency

| Pair | Result |
| --- | --- |
| `pixi lock` during a publication | The index comes after its archives. The lock has the old or the new index, and each URL exists |
| Two pull requests that change `pixi.lock` | A conflict in Git, or `pixi lock --check` fails after the merge of the first |
| A publication run while this lock is on main | `dag-plan` compares each record of ours with the index. With a test prefix it compares none, because the URLs differ |

Access: the change adds no caller and no right.

## Risks / Trade-offs

- [R and Python packages are in one prefix for the first time, thus two of them can have the same file, or a new library can win over an old one] → a trial of `gate.sh catalog` and of the image build on hosted runners, for the two platforms, before the review. It publishes nothing.
- [The numbers of `base-catalog.yml` for the disk are from a base without R packages] → the trial measured one image of 6.2 GB (linux-64) and 6.0 GB (linux-aarch64), and 21 GB for one build with its image. The 40 GB of the docker root stay. Two images need 11.6 GiB of the workspace, thus its limit goes from 12 to 14 GiB.

## Questions and answers

Linus answered these on 2026-12-28.

1. **L12, the R versions of the base and of the provisioner.** After a change of `r-lock.json` and before the new lock, main can build a base whose R packages do not have the versions of the provisioner of the same commit. Then an install of an R package stops with "use the images and the base of one release". Answer: one step in the job `build` of `base-catalog.yml` compares the two. It does not run on a pull request, because there it would block each change of `r-lock.json`.
2. **Another version of one of the ten packages, or of `hmmlearn`, from PyPI stops now.** Answer: accepted as a known limit. The message names the package of the base (L14). An issue for the solver follows.
3. **A request that needs another R does not end.** Answer: accepted for the lock. It must be repaired before the base image is public. An issue for the solver follows.
4. **The trial on hosted runners.** Answer: yes. One temporary commit with a workflow, with no secret and `contents: read`, dropped before the review.
