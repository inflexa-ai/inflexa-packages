# Design

## Context

`plan` runs `generate --lock --json`, which writes a recipe for each package of the closure that has no row in `r-lock.json`. Then `plan` solves the project without the packages that it builds, and writes the channels of the build from that lock. `lock` solves again with the archives of the build.

Facts from a probe on the real indexes (2026-12-24):

| Fact | Value |
| --- | --- |
| The records of 14 R packages from the sharded index of conda-forge and bioconda, no cache | 0.4 s |
| The same names with `published::newest` of today, which reads four full indexes | 8 s, 105 MB |
| CRAN packages that conda-forge has for R 4.6 on linux-aarch64 | 2291, of which 2100 have the version of CRAN |
| The same on linux-64 | 2740, of which 2499 have the version of CRAN |
| `dbscan` today | 1.3.1 on CRAN, 1.3.0 on conda-forge |
| Packages of bioconda for R 4.6 (`scdblfinder`, `limma`, `xvector`) | none, R 4.5 only |
| `sodium` with the rules only | the recipe has no `libsodium`, and the report has a note |
| CRAN packages with a rule that has no known package, and that conda-forge does not have | 184 compiled (104 need `rust`), 144 noarch (79 need `java`) |
| CRAN packages with a text that no rule matches, and that conda-forge does not have | 543, for example `C++17` and `OpenMP` |

## Goals / Non-Goals

**Goals:** a build only when no channel has the package, and each stop that `plan` can know before the build.

**Non-Goals:** the newest version of a package that a channel has in an older version without a build, and a complete table of the system requirements.

## Decisions

### 1. The first solve has a record for each planned package

`generate --json` gives the requirements of each recipe. `plan` makes one record for each package that it will build: the name, the version, the platform, and the `run` requirements. It gives them to the solver as `lock` gives the archives of the build: `Installed::select` takes the records of the build in both steps. Thus the solve of `plan` and the solve of `lock` have the same requests and the same candidates.

This deletes the two states that PR 2 needed: the project without its builds, and the list of versions that give way. A requirement of a recipe that conflicts now stops in `plan`, with a chain of requests of the user only. The version of a dependency in the build is the one of the new generation, because both come from one solve.

One difference stays: the pins that only a build knows. `rattler-build` adds the `run_exports` of the system libraries, and a `run` requirement can be a call of `pin_compatible`, for example the exact `imagemagick` of `r-magick`. The record has the bare name for such a call. Thus the solve of `plan` selects a version, the channels of the build have that version first, and the pin is for it. `plan` does not know the `run_exports`. A conflict with a pin of a build stops in `lock`, after the build.

The records are in the folder of the solve only (`planned/`). The channels of the build have no such record. They have no version of a planned package at all (decision 7).

*Alternative:* the requirements of the recipes as requests of the project. Then a chain names requests that the user did not make, and the packages that need a planned package still have no solution.

### 2. What is not built

`generate` writes a recipe for each package of the closure that the base does not have in a sufficient version. It does not know the project. `plan` starts at the requests for R packages, and goes to each package that a recipe names. It does not go to a package when one of these is true:

1. This install has a conda request for it.
2. `default` of the project has it, from any source, in a version that the requirements of each recipe on the way permit. The base of the project counts too. `generate` can write a recipe for a package of the base only because a recipe that the install does not use needs a newer one. An earlier request then kept the version of the base, and the build saw the newer one (seed 4295000055).

The install uses only the recipes on this way. The requirements of another recipe do not count: the project has its package in another version, and that version has other requirements. Four of 300 seeds built a package for such a recipe, and the project then kept the old version of it. The rule was also the reason for a false conflict.

A package on the way comes from a channel when it is no `--github` request, `--build` is absent, and a channel has it (decision 3). Then its recipe is a recipe that the install does not use. The channel gives what this package needs: `plan` goes on with its `run` requirements only, and each package that only packages of the channel need comes from the channel too, also in an older version than the one of CRAN. Before, `plan` built such a dependency, or it stopped for its system requirement. 95 of the 1730 CRAN packages that conda-forge has in the version of CRAN for linux-aarch64 have such a dependency.

`plan` deletes the recipe of each package that it does not build, and the solver takes the package from its normal place. No request pins it: a dependency has no request, and a request for CRAN or Bioconductor is `>=<version>` as before. An archive that the project built before, and that this install does not request or build again, is a preferred record of the solver, and not a package of the first channel. Thus it hides no version of a channel. No channel gives the package in the version that the project has. The solver then decides alone: the project keeps its archive, or it gets another version. A request for a commit is `==<version>`, thus the commit stays, or the request is impossible.

*Alternative, which failed:* `plan` takes an archive out before the solve, when a `run` requirement of a recipe on the way does not permit it. This is a prediction from the releases of CRAN. The solver can take an older package that permits the archive, or the requirement comes only from the `host` of a build. In each of these cases, the package of the channel took the place of a commit of GitHub with the same version, with no error (seed 4294968201, A5, R1).

Rule 2 was "in the same version" before. Thus a dependency was built again when CRAN had a newer one, also when the version of the project was sufficient.

### 3. When a channel has the package

`plan` reads the records of all candidates from the channels of `[default]` in one query. The first channel that has the name decides, as strict channel priority does. Of its records, those for `noarch` or our platform whose `r-base` requirement permits the `r-base` of the base lock count. The channel has the package when the newest version of these records is the version of CRAN or Bioconductor. If the channel also has a newer one, for example because CRAN went back, the request `>=<version>` permits the newer one, thus the project builds the package. No pin is necessary, and `lock` has no second list to obey.

A record with no `r-base` requirement does not count: nothing shows its R.

The solver can still refuse such a package, or it can move or drop an R package of the base for it. `r-lock.json` decided the versions of the base, thus a channel must not change them. It can also move a package that an earlier install added. Such a package is absent, or it goes back to the version of the base, only when no request needs it any more, thus these two do not count. A package that a conda request names, or that is on the way of decision 2, does not count too. In the other cases `plan` solves one more time, and takes no package in this way. There are at most two solves.

The package of a channel can have a looser requirement than its release on CRAN: 218 of 1745 packages of conda-forge for linux-aarch64. The solver does not know the one of CRAN. When the lock of the first solve has the package in the version of the recipe, and a dependency that a `run` requirement of the recipe does not permit, `plan` takes the second solve. Thus the project can build a package that the channel also has with a newer dependency. The versions of `r-lock.json` satisfy each such limit today.

When the second solve moves or drops the same packages, another request of the install is the cause, and not the package of the channel. Then the first solve is the answer.

*Alternative:* let each package give way alone. It needs a loop and one explained conflict for each package. It makes fewer builds in a case that is rare.

*Alternative:* take an older version of a channel too. `--cran` then means "some version", and the result depends on the delay of a channel. 8 to 9 percent of the packages of conda-forge have such a delay. A user can take it with `--conda r-<name>`.

### 4. The published recipe of an ad hoc package

`generate` asks for the newest published archive of each compiled package of the closure without a row, as `lock` does for a new row. An archive with another sha256 than its record, or with another package, stops the run: it is no answer of the channel that we can use, and a note would hide it. When the archive has no usable recipe, or its recipe does not render or does not apply, the report has a note and the rules decide. A catalog run fails in this case, because a person can correct the catalog. A user cannot.

### 5. One reader for the records of some names

`inflexa_pkg::repodata` gets one function that returns the records of a set of names from some channels, through the gateway that `solve` has. `plan` uses it for decision 3. In `inflexa-r-recipes`, `Fetch` gets a method for it, and `published::newest` uses that method. The reader of the full index in `published.rs` is deleted. `generate --channel` does not change.

### 6. The stop

`generate --json` gives the rules with no known package for each recipe. After decision 3, `plan` stops when a compiled package that it will build has one. It exits 2, names each such package and each requirement, and removes the folder of the install. The stop is before the solve, thus also before a conflict. When the second solve of decision 3 adds a build with such a requirement, the stop comes then. But when the first solve had a conflict, the user gets that conflict: no build can correct it, and the stop hid an impossible request for a wheel in 7 of 5,000 seeds.

For a noarch package, the requirement is a program that the package starts, for example `java`. The build does not need it. `plan` prints the note, and the check decides.

A text that no rule matches gives a note with the text, and no stop: most of these texts are `C++17` or `OpenMP`.

### 7. The order of the builds

The builder orders the recipes by the requirements that a recipe names. It does not see that a recipe needs a planned package through a package of a channel. The lock of `plan` can have such a package now: `r-a` of the channel needs `r-f`, and this install builds `r-f` for the first time. A recipe that needs `r-a` only can start before `r-f`, and then its host has no `r-f`. The seeds 3 and 484 of the random test stopped in `build` for this reason.

`plan` has the lock and the requirements of each recipe, thus it knows the complete order. It writes the names of the recipes in this order into `build.json`, and `build` starts one `rattler-build` for each recipe with the same output folder. The output folder is the first channel of the builder, thus each build sees the packages before it.

Then each build has the versions of the new generation, also through a package of a channel. The channels of the build do not need the old version of a planned package, and the code that kept it is deleted (I49 of the archived change).

The solve has no `host` requirement, and `LinkingTo` gives a package to `host` only. Thus a recipe can need a package that the lock of `plan` does not have as the recipe needs it. There are three cases:

- The package comes from a channel and is not in the lock. The order takes its requirements from its recipe. For each other package, the order and the channels of the build read the same list: the packages that `plan` gives to the builds. Two lists gave a wrong order (R2) and a false cycle (R3).
- The lock has an older version, for example of the base. The channels of the build have no version of the lock that a recipe does not permit, because the first channel with a name hides the other ones. The new generation keeps the version of the lock: a header library has no part in it. Each other build of the install then sees the newer version too, also when it needs the package at run time (seeds 1131, 4295000016). It is a limit: the alternative is a set of channels for each recipe, or a stop.
- The project built the package before, and no request needs it any more. The channels of the build get its archive.

`plan` does not solve the `host` of a recipe. Thus one stop comes in `build`: a package that only `host` needs has no solution in the channels of the build (seeds 100819, 101104). Either a conda request names it and the channel has only an older version, or the channel has it without a package that it needs. The log of the builder names the requirement, and the project does not change. The way out is a request with `--cran` in place of `--conda`, or `--build`. One more solve for each recipe is the alternative. I found no real package with this case.

*Alternative:* `LinkingTo` in `run` of an ad hoc recipe. Then the lock has each of these packages, and the three cases go away. 110 of 150 such requirements of conda-forge for R 4.6 are in `run`. But ARCHITECTURE.md has the rule that `LinkingTo` is never in `run`.

One case stops now that built before: the new version of a package needs a package of the project, and that one needs the old version. The two are releases of different days. `plan` stops with an error that names the two packages.

*Alternative:* add the missing packages to `host` of a recipe. `plan` must then change a `recipe.yaml` that `generate` wrote.

*Alternative:* take no package of a channel that needs a planned package. A conda request can need such a package.

## Responsibility map

`pkg` is `crates/inflexa-pkg`, `rec` is `crates/inflexa-r-recipes`, and `ct` is `scripts/project-install/test.sh`. A test with no file is in `pkg/tests/install.rs`. `random` is `random_installs_give_the_packages_of_their_requests` in `pkg/tests/random/mod.rs`. The rules I1 to I47 of the archived change `project-install` stay, except for the ones that a row names.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| I16 | An install builds no dependency that the project has in a version that each recipe of the install permits, from any source, the base included, and none that a conda request names. A recipe is of the install only when a request or another recipe of the install needs it. Replaces the first half of I36 and of I48 | `pkg/src/install/sources.rs:177` | `a_recipe_that_the_install_does_not_use_asks_for_no_build`, `a_dependency_is_built_only_when_a_recipe_needs_a_newer_one`, `a_dependency_in_a_sufficient_version_of_the_base_is_not_built`, `a_dependency_does_not_replace_the_commit_of_an_earlier_install`, `a_conda_request_wins_over_the_recipe_of_a_dependency`; `random` | seeds 4294968019, 4294968133, 4294968153, 4294968270, 4295000055 |
| I17 | A request for CRAN or Bioconductor comes from a channel only when the newest version there is the same, for the R and the platform of the base, from the first channel that has its name, and only when no R package of the base moves or drops for it, and none of the project moves. A record that names no `r-base` does not count. No move: a package of the project that is absent or that goes back to the version of the base, a package that a conda request or a recipe on the way names, and a package that the second solve moves too. Else the project builds it. Never for `--github`. `--build` turns it off | `pkg/src/install/sources.rs:226`, `pkg/src/install/plan.rs:190` | `a_package_of_cran_comes_from_a_channel_that_has_the_same_one` (one case for each part), `the_first_channel_with_a_package_hides_the_other_ones`, `a_package_that_no_request_needs_any_more_starts_no_build`, `a_package_that_goes_back_to_the_version_of_the_base_starts_no_build`, `a_package_of_a_channel_moves_no_package_for_a_recipe_that_the_install_does_not_use`, `a_move_of_another_request_starts_no_build`; `random` | seeds 48, 100020, 101419, 104917; B2, K3, K5 |
| I18 | A compiled ad hoc package uses the newest published recipe. A recipe that is not usable gives a note, and the rules decide | `rec/src/generate.rs:922` | `an_ad_hoc_package_takes_the_newest_published_recipe` in `rec/tests/published.rs`; `ct`: `sodium` with `--build` |  |
| I19 | A compiled package that the project builds and that has a requirement with no known package stops the install before the build. The message names each package and each requirement. The project does not change. A report of `generate` without these facts is an error | `pkg/src/install/sources.rs:331`, `pkg/src/install/plan.rs:403` | `scenario_a_compiled_package_needs_an_unknown_library`, `a_recipe_with_no_requirements_in_the_report_is_refused`; `random` | B3 |
| I50 | The solve of `plan` and the solve of `lock` have the same requests, and the same candidates except for the pins that only a build knows (`run_exports`, `pin_compatible`). Thus a conflict with a recipe stops in `plan`. Replaces the limits of I13 and the loop of I48 | `pkg/src/install/channels.rs:75`, `rec/src/recipe.rs:147` | `a_recipe_that_excludes_a_request_stops_in_the_plan`, `scenario_only_a_planned_package_permits_a_request`; the bare name of a `pin_compatible`: `an_ad_hoc_package_takes_the_newest_published_recipe`; `random`: the versions of the two locks are equal | V3, V4, V6, V7, V8, Y9 of PR 2 |
| I51 | No record of `plan` for a planned package leaves its folder `planned/`: not in a channel of the build, not in the new generation | `pkg/src/install/plan.rs:251` | `a_build_comes_after_a_build_that_it_needs_through_a_package_of_a_channel`; `random`: the builder opens the place of each archive |  |
| I52 | Each build comes after each build that it needs, also through each package that `plan` gives to the builds (one list for the order and for the channels of the build) or a package of a channel that only `host` needs, and it sees the versions of the new generation, except of a package whose version there a recipe of the install does not permit (I57). Two packages that need each other stop `plan` with their names. Replaces I49 | `pkg/src/install/sources.rs:286`, `pkg/src/install/build.rs:99` | `a_build_comes_after_a_build_that_it_needs_through_a_package_of_a_channel`, `a_build_comes_after_a_build_that_only_its_host_needs`, `a_build_comes_after_a_build_that_a_package_that_leaves_needs`, `a_version_that_the_build_does_not_get_makes_no_cycle`, `two_packages_that_need_each_other_stop_the_plan`; `random`: the complete host of each build; `ct` case `rebuild` | seeds 3, 484; A3, K6; A6, R2, R3 |
| I53 | One function reads the records of some names. `newest` gives the same archive as the full index | `pkg/src/repodata.rs:43`, `rec/src/published.rs:70` | the tests of `newest` in `rec/tests/published.rs`; one comparison of the two readers for the 714 rows of `r-lock.json` with a published archive: no difference |  |
| I54 | A conflict in the first solve of decision 3 is not the answer. The last solve gives the error, and it has no package of a channel that the user did not request. When the last solve does not start, because a build cannot work (I19), the first conflict is the answer | `pkg/src/install/plan.rs:218` | `a_conflict_is_not_hidden_by_a_build_that_cannot_work`, `a_recipe_that_excludes_a_request_stops_in_the_plan`, `a_package_of_cran_comes_from_a_channel_that_has_the_same_one` (a conflict); `random` | seeds 100717, 101430, 101911, 102662, 103787, 104556, 104818 |
| I56 | A package that comes from a channel is not our build. Its recipe asks for no build and for no stop, only its `run` requirements count (for the way of decision 2, the order, and the channels of the build), and what it needs comes from a channel too. **The solver, and no rule before it, decides if a package that the project built gives way.** The solver prefers the archive of the project, the archive hides no other version of a channel, and no channel gives the package in the version that the project has | `pkg/src/install/sources.rs:208`, `pkg/src/install/channels.rs:92`, `pkg/src/solve/conda.rs:430` | `a_package_of_a_channel_asks_for_no_build`, `host_of_a_package_of_a_channel_does_not_count`, `an_old_build_does_not_hide_the_package_of_a_channel`, `a_commit_that_only_host_does_not_permit_stays`, `a_commit_stays_when_the_solver_takes_an_older_package_than_the_recipe`, `a_commit_that_only_the_chain_of_a_host_does_not_permit_stays`, `a_commit_that_a_request_does_not_permit_is_not_replaced_by_the_same_version_of_a_channel`, `another_build_of_a_package_of_a_channel_can_replace_the_one_of_the_project`; `random`, shape `Commit` | A1, A2, K2, K4, K7; seed 4294968201; A5, R1, T4 |
| I57 | A package that `host` of a recipe needs is in the channels of the build in a version that the recipe permits, also when the lock of `plan` has an older one, or when the project built it and the lock does not have it any more | `pkg/src/install/plan.rs:248` | `a_version_of_the_base_that_a_host_does_not_permit_hides_no_package_of_a_channel`, `a_package_that_leaves_the_project_is_in_the_build_that_needs_it`; `random`, shape `Linking`; the limit: `scenario_no_channel_has_the_version_that_host_needs` in `pkg/tests/random/mod.rs` | K1; seeds 118, 1131, 4295000016; the limit: 100819, 101104; T5 |
| I58 | The published archive of an ad hoc package has the sha256 of its record and holds the package of its name, or the run fails | `rec/src/published.rs:178` | `an_ad_hoc_package_refuses_another_archive_than_its_pin` in `rec/tests/published.rs` | B1 |
| I59 | A package of a channel in the version of its recipe has each dependency in a version that the `run` requirements of the recipe permit. When the lock of the first solve does not have it, the second solve is the answer | `pkg/src/install/sources.rs:151`, `pkg/src/install/plan.rs:196` | `a_package_of_a_channel_with_a_looser_requirement_than_cran_gets_no_old_dependency`; `random`, shape `Commit` | R5 |
| I60 | A name of `plan.builds` is a conda package name before it is a part of a path | `pkg/src/install/sources.rs:106` | none: no caller can give another name, because `generate` permits only names of R | B4 |

### Access

No new caller and no new right. `plan` reads the index of the channels that the configuration names, and `generate` reads the index and the archives of conda-forge and bioconda. The two run no code of a stranger. A published recipe is data (the spec `r-recipe-generator`), and its script runs in the container of `build` (I6).

### Copies

| Copy | Of what | Written by | When it is wrong | Who sees it |
| --- | --- | --- | --- | --- |
| The record of a planned package | the package that the build will make | `plan` | the build adds a pin of a system library | the solve of `lock` |
| `--cache`, the index of a channel | the server | `plan`, `lock` | the server has a newer one | the gateway asks the server |

### Concurrency

No new pair. A channel can change between `plan` and `lock`: each step reads the index itself. `lock` then takes a newer version that the request permits, or it stops with a conflict, and the active generation stays.

### The random test

A CRAN request is satisfied by the archive of this install or by a record of the channel in the same version. New shapes: the channel has the version of CRAN for our R, for another R only, for the other platform only, or with a requirement that moves the base; `--build`; a compiled package with an unknown requirement; a requirement in `host` only (the shape `Linking`). The test compares each version of the lock of `plan` with the lock of `lock`. It counts each new path and prints the counts, and CI fails when a path has no case. V1 and V2 of PR 2 (a request that a later one replaced, and the oracle of a dependency that gives way) go away or are corrected.

## Risks / Trade-offs

- An impossible request together with an R package of a channel explains the conflict two times. An explanation took 1 to 107 s → measure it on the real base.
- `generate` reads the published recipe of a compiled package that a channel then gives. It costs one archive.
- A build of conda-forge can have other build options than our recipe → the check loads it, as each other package.
- The time of `ct` grows by the build of `sodium` → the target of 8 minutes for the job stays.

## Answers

1. A noarch package with an unknown requirement gets a note, and the check decides. A stop refuses 144 packages of CRAN, some of which install today, and no option gives a way out.
2. One record for each planned package: yes.
3. `rust` is an issue for later. 104 of the 184 compiled packages that the stop refuses need only `rust` and mostly `xz`, and each new row of the table needs a proof with a real build.
4. The order of the builds: yes. A cycle between two releases stops with the names of the two packages.
