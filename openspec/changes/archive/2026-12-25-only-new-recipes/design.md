# Design: Write only the recipes that a run can build

## Context

- `generate --channel` exists. It skips a package before it reads the source archive, when the channel has the version in `noarch` or in the two Linux subdirs (`ChannelVersions::has`).
- `build_order` goes through a package that the run does not build. Example: new `A` needs published `B`, and `B` needs new `C`. Then `C` comes before `A`. Only the dependencies of `B` show this. Without them, the order is wrong and no error shows it.
- Measured on the recipes of run 51364746454 and `r-lock.json` of `main`: 747 packages, 3531 edges, no difference in either direction. The code gives the reason: a recipe takes each R dependency from the row of the lock (`dependency_specs`), and a published recipe gives none (`requirement` in `published/template.rs`).

## Decision

`dag-plan --r-lock <path>` adds one node for each row of the lock that has no recipe. The node has the version and the dependencies of the row. The channel must have it, in `noarch` or in the two Linux subdirs, else `dag-plan` fails. A recipe must have the version of its row. `dag-plan` also fails when a package that the run builds needs, directly or through other packages, an R package that has no recipe and no row, for example without `--r-lock`. The output is the same as with all recipes, with one exception (see "One difference").

Not selected:

- `dag-plan` names the absent packages first, and `generate` gets the list. This is a new command and a new option, and `generate --channel` does the same.
- `generate` writes the dependencies of the skipped packages into a file. The lock is that file.

## Measured

A channel that has all packages of the lock but one, on a Mac:

| Step | All recipes | Only the new recipe |
| --- | --- | --- |
| `generate` | 2 min 28 s (4 min 31 s in run 51428075363) | 0.3 s (`r-abind`, `noarch`), 1.1 s (`r-ade4`, compiled) |
| `dag-plan` | 1 s | 0.2 s |

For 12 random sets of 1 to 300 absent packages, the output of `dag-plan` was the same with the 747 recipes of run 51364746454 and with the recipes of the absent packages only (`diff -r`).

## Responsibility Map

| Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- |
| N1. The output of `dag-plan` (`plan.json`, the recipes, the order) is the same with all recipes and with the recipes that `generate --channel` writes, when no published version changed its kind (see "One difference"). | `add_published` in `dag_plan.rs` | `the_plan_is_the_same_without_the_recipes_of_the_published_packages`: each state of the channel for four packages. | |
| N2. A package without a recipe that the channel does not have stops the plan. A recipe with a version that is not the version of its row also does. Thus `dag-plan` decides what a run builds, but not for a changed kind (N5). | `add_published` | `a_package_without_a_recipe_must_be_in_the_channel`: absent, a different version, and one architecture only. A record of `pixi.lock` with a different build of a published version stops the plan as before. `the_command_takes_the_edges_of_a_published_package_from_the_lock` runs the command. | 81-08, K93-1, K93-4 |
| N3. An edge through a published package stays, also from `Depends` and `LinkingTo`. When a package that the run builds needs an R package that `dag-plan` does not know, the plan stops. `check-r-sources` finds an incomplete lock before the plan, also for the published packages. Without the check in `build_order`, the edge goes away, and the check of the build environments (`own_names`) permits the package from conda-forge. | `add_published`, `build_order` | N1, `the_build_order_keeps_an_edge_through_a_package_that_the_channel_has`, and `the_command_takes_the_edges_of_a_published_package_from_the_lock`. | K93-1, K93-2, K93-3, 81-10 |
| N4. `generate` and `dag-plan` read the same channel and the same lock. | step `plan` of `packages.yml` | `the_plan_step_gives_one_channel_and_one_lock_to_the_two_commands` | |
| N5. A published version keeps its kind. | `ChannelVersions::has` | `a_published_version_keeps_its_kind` | T2, 81-11 |

These rules of `shorter-package-run` change:

| Rule | Change | Test | Findings |
| --- | --- | --- | --- |
| W7 | A gate uses the outputs of `passed-gates` only when this job succeeded. | `each_catalog_gate_reads_the_builds_of_its_platform_only` | 81-06 |
| W8 | `plan` fails when `plan.json` is empty or has no list of the locked packages. | `a_plan_without_the_list_of_the_locked_packages_stops_the_run` | F3, 81-09 |
| W9 | No step before the record continues after a failure. | `a_catalog_gate_omits_its_checks_only_for_a_run_that_passed` | F4 |
| W10 | `crates/` is an input file. The gap of the reverted commit in `crates/` is closed. The gate now runs in full after each change of `crates/`. | `a_run_with_other_input_files_does_not_count_as_a_pass`, `a_changed_input_of_the_catalog_gate_changes_its_key` | R1 |
| W10 | The search has the full history of the commit. | `passed_gates_connects_each_platform_to_its_own_values` | R5 |
| W12 | A pull request saves no Rust cache, and a dispatch does. A change of the Rust dependencies on `main` makes a new cache. | `the_jobs_of_one_rust_cache_build_the_same_packages` | R3 |
| W13 | The test of `build-arm64-now` has no value that the job does not have. | `only_the_arm64_build_that_waits_reads_the_artifacts_of_build_amd64` | R4 |
| W14 | The two `linux-aarch64` jobs have the same outputs. | `the_build_step_writes_each_output_of_its_job` | R2 |

R6, R7, and R9 change no rule: a duplicate assertion is deleted, one regular expression replaces two checks of the digests (`a_key_that_fails_leaves_no_output`), and that test has a correct name.

### Copies

| Copy | Key | Writer | Invalid when | Maximum age |
| --- | --- | --- | --- | --- |
| The versions of the channel in `generate` | the channel URL | `generate`, at each run | a publication between `generate` and `dag-plan` | one step. `dag-plan` reads the channel again. A newer channel only makes the plan smaller. An older answer of the CDN stops the plan (N2). |

### Concurrency

| Pair | Result |
| --- | --- |
| A plan and a publication of a different run | As today: the plan can have a package that is published during the run, and `publish.sh` reconciles it. When the version of a changed kind is published between `generate` and `dag-plan`, the run builds the package again, and the gates examine it as each other package. |

### One difference

When the channel has a version as compiled in the two Linux subdirs, and its recipe is now `noarch`, the old plan builds the `noarch` package again. The new plan does not. No other change of a recipe makes a new build of a published version, thus this is not a loss. The reverse (published as `noarch`, now compiled) builds nothing before and after, and only the list `skipped` differs.

### Accepted loss

`generate` reads no source archive of a published package. Thus a run does not compare its row of `r-lock.json` with its `DESCRIPTION` (K93-5). Before, each run did this for each row. `inflexa-r-recipes lock` makes this check when it writes a row, and only this command writes rows. A row that a person changed by hand can lose an edge. The package gate still installs each new package with all packages that it needs, thus a wrong order cannot publish a package that does not load. To read each archive again costs the 4 min that this change saves.

Questions for the user: none.
