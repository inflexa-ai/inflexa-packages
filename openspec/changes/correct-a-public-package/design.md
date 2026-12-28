# Design

## One number, and only the named packages

A higher build number is the mechanism of conda for this case: the file name has it, thus the correction goes beside the old file, and a solver prefers it. `corrections.toml` gives the number for a person to review, with the reason. The generator is the one reader for an R package. A Python package keeps `number` in its `recipe.yaml`, because `rattler-build` reads it there, and `check-corrections` makes the two equal.

Only a package with a row builds again. Most R packages find another package when they run, thus they take the correction without a new build. The exception is `LinkingTo`: the compiled package has a copy of the C++ code. 51 of the 747 R packages are used in this way. Then `check-corrections` names each dependent, and the row must name in `dependents` the ones that build again. A row of a dependent alone proves nothing, because it can be from an earlier correction. The other candidate, to build all dependents again, is up to 287 packages for one correction.

## What the correction does not do

Measured with `inflexa-pkg` 0.5.0 and a local channel. A solve without a base and without a lock takes the correction. A project on a base image, or with a `project.lock`, keeps the build that it has, because the solver prefers it. The base image gets the correction through `pixi.lock`. A mark in the index makes an old project take it. The mark is a different change.

A solver can also go back to the old build, with no message, when the correction has a dependency that conflicts. The mark ends this too.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| C1 | One file decides the number of each package. A Python recipe has the same number | `corrections.rs`: `build_number`, `check` | `corrections.rs`: `a_python_recipe_has_the_number_of_its_row` | |
| C2 | A row names a package and a version that the catalog has. Thus the row of an old version stops the check, and a person decides on the number of the new version | `corrections.rs`: `check`. The test suite and `packages.yml` run it | `corrections.rs`: `each_row_fits_the_catalog`. `catalog_integration.rs`: the files of the repository. `packages_workflow.rs`: the order of the commands | K10, K13, T4 |
| C3 | A person decides on each package that has the corrected one in `LinkingTo`, and each one that builds again has a row | `corrections.rs`: `check`, with `r-lock.json`. For the second correction of one package, `dependents` is there already. Then only a person sees that a number must go up, until the change of C10. A package can also keep an object of another package from its installation. The check does not see this, and README.md tells it | `each_row_fits_the_catalog` | A-C1, K6, K7, K7a |
| C4 | Only a package with a higher number than the channel builds again, for each platform alone | `generate.rs`: `generate_package`. `dag_plan.rs`: `is_published`. `cli.rs`: the flag | `a_correction_builds_only_its_package_beside_the_published_one`, `the_command_compares_the_build_number_of_a_recipe_with_the_channel`, `cli.rs` | K4 |
| C5 | A number never goes down, also when one platform only has the higher one | `generate.rs`, for an R package. `dag_plan.rs`, for each recipe and each subdir. The change of the mark can put the two into `dag-plan` | the two tests of C4 | A-W2, K8 |
| C6 | A published file does not change, and it does not take the place of a correction | `publish.sh`: `If-None-Match`. The correction has another file name. `cache_prep.rs`: `verify_built_conda` stops when it does not | `test.sh`: the two archives and their bytes. `dag_ci.rs`: `prepare_recipes_verify_built_conda_c295_and_fetch_cache_archive_only` | R3, R3a |
| C7 | A new solve takes the correction. An old lock installs the old build | the solver, and the archive that stays. When a dependency of the correction conflicts, the solver can take the old build | `test.sh`: `correction_pixi` | A-W1 |
| C8 | A promotion takes the two builds of one version. Their sources have equal bytes, else it stops. For a git package, an update of the `tar` or `zlib-rs` crate can cause this stop. README.md gives the limit and the way out | `promote.sh`: the comparison of the sources | `promote.rs`: `PACKAGES` has a correction | K5, K5a |
| C9 | The install of a user does not build a package again because of its number, and takes the highest one | `inflexa-pkg`: `in_channels` in `install/sources.rs` compares the versions only | `install.rs`: `a_corrected_package_of_a_channel_is_not_built_and_its_highest_number_wins` | K3 |
| C11 | A recipe, a plan, and a lock that name one package agree on its build number | `dag_plan.rs`: `check_plan_dir`, `verify_lockfile_channel_records` | `dag_ci.rs`: `c301_failing_first_regression_probes`, `a_correction_does_not_build_the_absent_build_of_the_lock` | R1, R2, N1, N2 |
| C12 | A lock that has the old build does not hide the correction from the acceptance suite or from the base image | `scripts/acceptance/base.sh`, for the suite. README.md, for `pixi.lock` | `acceptance.rs`: `the_base_takes_no_archive_of_the_channel_from_the_lock` | K1, K2 |
| C10 | A changed recipe of a public version has a new number | missing, a different change of issue #145 | none | |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `number` of a Python recipe | the package | a person | `check-corrections` in the test suite | none after the test suite |
| The index that `generate` and `dag-plan` read | the URL of the channel | `rattler-index` | the cache of Cloudflare | about 60 seconds. With an old index, the run builds the correction again. `publish.sh` then stops, because the store has the file with other bytes |

### Concurrency

| Operations | Result |
| --- | --- |
| Two runs publish the same correction | One after the other (group `packages-r2-publish`). The second one stops at the file with other bytes, before the index |
| Two pull requests correct one package with the same number | A conflict of the two in `corrections.toml`. After the first publication, the second one needs the next number |

Questions for the user: none. The answers are in issue #145 and in the decisions of 2026-12-28: only the named packages build again.
