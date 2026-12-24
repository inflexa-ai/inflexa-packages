# Design: Write only the recipes that a run can build

## Context

- `generate --channel` exists. It skips a package before it reads the source archive, when the channel has the version in `noarch` or in the two Linux subdirs (`ChannelVersions::has`).
- `build_order` goes through a package that the run does not build. Example: new `A` needs published `B`, and `B` needs new `C`. Then `C` comes before `A`. Only the dependencies of `B` show this. Without them, the order is wrong and no error shows it.
- Measured on the recipes of run 51364746454 and `r-lock.json` of `main`: 747 packages, 3531 edges, no difference in either direction. The code gives the reason: a recipe takes each R dependency from the row of the lock (`dependency_specs`), and a published recipe gives none (`requirement` in `published/template.rs`).

## Decision

`dag-plan --r-lock <path>` adds one node for each row of the lock that has no recipe. The node has the version and the dependencies of the row. The channel must have it, in `noarch` or in the two Linux subdirs, else `dag-plan` fails. The rest of `dag-plan` does not change, and its output is the same as with all recipes.

Not selected:

- `dag-plan` names the absent packages first, and `generate` gets the list. This is a new command and a new option, and `generate --channel` does the same.
- `generate` writes the dependencies of the skipped packages into a file. The lock is that file.

## Responsibility Map

| Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- |
| N1. The output of `dag-plan` (`plan.json`, the recipes, the order) is the same with all recipes and with the recipes that `generate --channel` writes. | `add_published` in `dag_plan.rs` | `the_plan_is_the_same_without_the_recipes_of_the_published_packages`: each state of the channel for three packages. | |
| N2. Only `dag-plan` decides what a run builds. A package without a recipe that the channel does not have stops the plan. | `add_published` | `a_package_without_a_recipe_must_be_in_the_channel`: absent, a different version, and one architecture only. | |
| N3. An edge through a published package stays. | `add_published`, `build_order` | N1, and `the_build_order_keeps_an_edge_through_a_package_that_the_channel_has`. | |
| N4. `generate` and `dag-plan` read the same channel and the same lock. | step `plan` of `packages.yml` | `the_plan_step_gives_one_channel_and_one_lock_to_the_two_commands` | |

These rules of `shorter-package-run` change:

| Rule | Change | Test | Findings |
| --- | --- | --- | --- |
| W8 | `plan` fails when `plan.json` has no list of the locked packages. | `a_plan_without_the_list_of_the_locked_packages_stops_the_run` | F3 |
| W9 | No step before the record continues after a failure. | `a_catalog_gate_omits_its_checks_only_for_a_run_that_passed` | F4 |
| W10 | `crates/` is an input file. The gap of the reverted commit in `crates/` is closed. The gate now runs in full after each change of `crates/`. | `a_run_with_other_input_files_does_not_count_as_a_pass`, `a_changed_input_of_the_catalog_gate_changes_its_key` | R1 |
| W10 | The search has the full history of the commit. | `passed_gates_connects_each_platform_to_its_own_values` | R5 |
| W12 | A pull request saves no Rust cache, and a dispatch does. A change of the Rust dependencies on `main` makes a new cache. | `the_jobs_of_one_rust_cache_build_the_same_packages` | R3 |
| W13 | The test of `build-arm64-now` has no value that the job does not have. | `only_the_arm64_build_that_waits_reads_the_artifacts_of_build_amd64` | R4 |
| W14 | The two `linux-aarch64` jobs have the same outputs. | `the_build_step_writes_each_output_of_its_job` | R2 |

### Copies

| Copy | Key | Writer | Invalid when | Maximum age |
| --- | --- | --- | --- | --- |
| The versions of the channel in `generate` | the channel URL | `generate`, at each run | a publication between `generate` and `dag-plan` | one step. `dag-plan` reads the channel again. A newer channel only makes the plan smaller. An older answer of the CDN stops the plan (N2). |

### Concurrency

| Pair | Result |
| --- | --- |
| A plan and a publication of a different run | As today: the plan can have a package that is published during the run, and `publish.sh` reconciles it. |

### One difference

When the channel has a version as compiled in the two Linux subdirs, and its recipe is now `noarch`, the old plan builds the `noarch` package again. The new plan does not. No other change of a recipe makes a new build of a published version, thus this is not a loss. The reverse (published as `noarch`, now compiled) builds nothing before and after, and only the list `skipped` differs.

Questions for the user: none.
