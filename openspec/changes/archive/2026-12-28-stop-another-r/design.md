# Design

## Context

Tier 1 of `solve_conda` keeps each package of the base. When that has no solution, Tier 2 (`Facts::keep_maximal`) finds the packages to drop.

Measured on `865470b`, release build, `pixi.lock`, the public channel, a shared Mac (load 7 to 14):

| Request | Platform | State when stopped | Cost of one dropped package |
| --- | --- | --- | --- |
| `r-base <4.6` | `linux-64` | 262 solves in 150 s, 128 of 748 R packages dropped | 0.8 s + 0.1 s |
| `prophet` | `linux-64` | 57 solves in 55 s | 1.1 s + 0.7 s |
| `prophet` | `linux-aarch64` | 185 solves in 55 s | 0.4 s + 0.1 s |
| `gdal 3.9.*` | `linux-64` | 87 solves in 55 s | 1.0 s + 0.2 s |

- The cause of the issue is correct, and now it is measured. A failure of the solver names one R package, for example `r-zoo` and `prophet`. The loop of `keep_maximal` drops this package, and solves all other packages again. Thus the count of the solves is two for each R package. Then each drop needs its own explanation, which is at least one more solve.
- The time is not in one slow solve, and not in rattler. No solve took more than 2 s in these runs.
- The conflict is there early. `prophet` with `r-base ==4.6.2` fails in one solve of two items: 0.6 s on `linux-64`, 0.1 s on `linux-aarch64`.
- The complete run of `prophet` with `r-base ==4.6.2` as a second request takes 7.2 s and 3.5 s, and the one of `gdal 3.9.*` takes 4.2 s and 3.5 s. This has the explanation, and the derivation names `r-base`.
- Other requests have no result on `main` after 90 s for the same cause: `rpy2`, `r-rcpp <1` (`linux-64`), `icu <78`, `openssl 3.4.*`, and `imagemagick <7.1.2`. With `r-base ==4.6.2` as a second request, each one is a conflict in 2 to 7 s.
- Each of our packages needs `r-base ==4.6.2`, not only 4.6. Thus a patch release of R also drops all of them.
- The order of the names decides which package stays. For `libprotobuf <6`, the search keeps `libgdal-core` and `libparquet`, and then drops the R packages that conflict with them. Thus R itself can also lose to a library that comes before it in the alphabet.

## Goals / Non-Goals

**Goals:** a request that needs another R stops in less than 60 s, with a conflict that names R. Each request that ends today with this R, and with 20 dropped R packages at most, gives the same lock and the same JSON.

Linus put a second goal into this change (question 3): a request that keeps this R, but drops many R packages (`r-sf`, `libprotobuf <6`, `libarrow <18`), also stops in less than 60 s.

**Non-Goals:** a faster search for a request that drops many Python packages, for example `numpy <1.20` with `pandas >=3` (no result in 900 s on `main`).

## Decisions

### 1. One solve decides it, before Tier 2

After Tier 1 fails, and the requests alone solve, `solve_conda` asks `Facts` if the requests solve with `Pinned(r-base)`. If they do not, the result is the conflict of the requests and that pin. The path is the one of Tier 4 (`CondaRoot::conflict`): the same minimal chain, the same derivation.

The solver decides, not a list of names or a look at `depends`. Thus a request that excludes R through a library (`icu <78`) also stops.

The pin has no build. `r-base` 4.6.2 has other builds on conda-forge, and a request can still change the build.

Alternatives:

- A faster `keep_maximal`, for example a drop of all packages that need `r-base` in one step. The result is then a project with another R and without 748 packages. The issue wants an error there.
- A limit of time or of solves. It gives no reason, and it depends on the machine.

### 2. Tier 2 holds R

`keep_maximal` gets the pin of R as a fixed item, thus a package that needs another R is dropped, and R stays. The kept set does not change for a request whose result today has the R of the base: that solution also proves each set with the pin.

The explanation of a drop gets the pin as its last candidate. QuickXplain prefers the first candidates, thus `needed_by` has the pin only when the cause of today is not sufficient.

`settle` gets R as `held`. When R stays moved after the passes, they run again with the pin in pass 2. When R has its version in the end, nothing is different, also when pass 2 moved it for a time. A pin in each pass 2 is simpler, but it changes the input of the solver, and no proof says that the solver then takes the same versions.

### 3. Only a base with R packages holds R

The rule applies when a package of the base has `r-base` in its `depends`. In a base without R packages, `r-base` is a package as each other one, and the solve moves it as today.

Tier 1 does not hold R. When the channel has each package of the base for a new R, the solve moves them together and reports each move. No package is lost.

### 4. The hint names PyPI

The hint of a conda conflict with one request tries `tools` today. A Python package gets no hint there. For the conflict of this change, the hint takes the PyPI name of the conda record that the requests get when they solve without the base, and solves the environment with the request in its PyPI section. That solve drops no package of the base. When it fails, there is no hint. A request that gives no Python package gets the trial of `tools`, as today.

Only that solution knows the version and the channel of the request: strict channel priority can exclude a record that the repodata has. It costs one more solve of the requests.

The trial can have another order of the PyPI requests than `project.toml`. It permits no drop, thus it only asks if a solution exists, and the order cannot change that answer.

A conda specifier with a build, or with `|`, has no form in PyPI, and gives no hint.

### 5. More than 20 dropped R packages stop

A request that solves with this R can still need the drop of some hundred R packages: `r-sf` drops 204 of them in 479 s on `linux-aarch64`. Such a project has no more use of the base, and `--cran sf` builds the package beside all of them. Thus Tier 2 has a limit, `MAX_DROPPED_R_PACKAGES` = 20, and more is a conflict.

- **Evidence for 20.** 97 runs end on `main` (two platforms). The one with the most dropped R packages is conda `scipy <1.12` on `linux-aarch64`: 6. The next ones that we know drop 132 and more: `r-stars` and `r-lwgeom` 132 (673 s and 668 s on `main`, `linux-64`), `r-terra` 145 (857 s, `linux-64`), and `r-sf` 204 (479 s, `linux-aarch64`, with R held). These requests are conflicts now. This is the one exception to "a request that solves today keeps its result", and Linus accepted it on 2026-12-28. "Drop no R package" would change `scipy <1.12`.
- **What counts.** Each solve is for one environment and one platform, and has its own count. Only a package with `r-base` in its `depends`. `pandas ==1.5.3` drops 12 conda packages and 8 wheels, and stays as it is.
- **The count is exact.** Tier 2 decides the names in their order, and each decision is final. `keep_maximal` reads the names in groups (the names before the first R package, then 32, 64, 128, and so on R packages). After a group, its kept names are final. An R package that fails beside final names only must leave, at each later place too. When there are 21 such names, the search stops. The count does not depend on the time or on the count of the solves.
- **The next guess.** When an R package must leave, the packages of the base that need it are the next ones to try, each with one small solve. A solve decides, not the list: an older version in the channel can have no such need. A conflict can also name R packages with no part in it. After 4 wrong guesses, the search makes no more of them, and Tier 2 decides as before. One function (`Guesses::fails`) runs each guess and has the count. An answer that is known costs no solve, thus it does not count.
- **Each part is necessary for 60 s.** `linux-64`, wall time and CPU time, 3 runs at a time, load 11 to 18:

  | Request | All parts | No groups | No next guess |
  | --- | --- | --- | --- |
  | `r-stars` | 15 s, 13 s | 91 s, 65 s | more than 120 s, 51 s |
  | `libprotobuf <6` | 27 s, 24 s | 23 s, 21 s | more than 120 s, 53 s |
  | `r-sf` | 14 s, 14 s | 62 s, 40 s | not measured |

- **The message.** `chain` explains the first of these R packages, with the path of the other conflicts. A line of `reason` gives the limit and the R packages that the search found. The message names no command of `install`: whether `--cran` accepts a name, and whether the build then solves, only a run of the generator and one more solve can tell. `README.md` gives the way out. `install plan --cran` for `sf`, `terra`, `stars`, and `lwgeom` solves on the two platforms.

Alternatives:

- A stop at the count of the names that the loop removes. A removed name can still stay (`pandas ==1.5.3`: 17 removed, 12 dropped), thus it can refuse a request with fewer drops.
- A limit of time. The result then depends on the machine.

### 6. The text

- `chain`: the minimal set of the requests, and `r-base ==4.6.2` with the source `base.lock`.
- `reason`: the derivation, and a last line: the base has R 4.6.2 with packages for it, and `solve` drops no package for another version of R.
- When the query for the other versions of the requests fails, `chain` has each request, and what a known failed set takes from the base. Thus the chain still cannot solve.
- No `tools` trial for the name of an R package: `tools` refuses each solution that has it. For `r-rcpp <1`, this trial was 93 of 104 solves.
- `suggestion`: `relax-pin` counts only a pin of the project. The person cannot relax the pin of the base.

## Responsibility map

### Rules

The files are in `crates/inflexa-pkg/src/solve/`. The tests are in `conda.rs`, `explain.rs`, `explain_random.rs`, and in `solve_local.rs` and `install.rs` of `crates/inflexa-pkg/tests/`.

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | A solve that drops a package of the base never changes the version of R, when a package of the base needs `r-base`. One value (`r_base` in `solve_conda`) decides if the base holds R. | `conda.rs:223` | `scenario_a_library_does_not_stay_in_place_of_r` | |
| R2 | The stop comes from a failed solve of the requests with the pin of R. No name and no list decides it. | `conda.rs:229` | `scenario_a_request_that_needs_another_r_stops` (`left` and `right`) | |
| R3 | The stop for another R costs a count of solves that does not grow with the count of the R packages. | `conda.rs:229` (before Tier 2) | `scenario_the_count_of_solves_for_another_r_does_not_grow` (300 and 700 packages, equal counts, and less than 60 s) | C4, C18 |
| R4 | The conflict names R, also when the search for a minimal chain fails: `chain` has `r-base ==<version>` with the source `base.lock`, beside a minimal set of the requests. `reason` has the derivation and the last line. | `conda.rs:229`, `conda.rs:506`, `conda.rs:587` | `scenario_a_request_that_needs_another_r_stops` | |
| R5 | A request that ends today with the R of the base, and with 20 dropped R packages at most, gives the same lock and the same JSON. A request with more such drops is a conflict (R13). | R1, R6, R13, and `explain.rs:691` | `a_held_package_and_a_limit_give_the_result_of_the_reference`, and the comparison with `main` (below) | K2, K9, C1 |
| R6 | Tier 2 holds R in the search, in the explanation of a drop, and in the last solve. | `conda.rs:250`, `conda.rs:262`, `conda.rs:295`, `explain.rs:691` | `scenario_a_library_does_not_stay_in_place_of_r`, and the random test | C1 |
| R7 | A base without R packages, and `tools`, do as today. | `conda.rs:223`, `conda.rs:308` | `scenario_a_base_without_r_packages_moves_r`, `gdal_moves_many_libraries_with_a_known_count_of_solves` | |
| R8 | Tier 1 can move R together with each R package. | `conda.rs:203` | `scenario_each_r_package_moves_with_r` | |
| R9 | A hint is true: it comes from a solve of the environment with the request in the PyPI section, on each platform, with no dropped package. The order of the requests cannot change that answer. | `hint.rs:179` | `scenario_a_request_that_needs_another_r_stops`: with a hint, no wheel, a wheel that needs a drop, a build string | K12, C3, K18 |
| R10 | The stop writes no file, and the project does not change. | `mod.rs:216` (each environment solves before the first write) | `scenario_a_request_that_needs_another_r_stops`, `scenario_a_request_that_drops_many_r_packages_stops` | K8 |
| R11 | `suggestion` is `relax-pin` only for a pin of the project. | `result.rs:206` | `scenario_a_request_that_needs_another_r_stops` (`r-base ==4.5.3` and `r-base <4.6`) | K4 |
| R12 | A trial of a hint stops in the same way, and explains nothing. | `conda.rs:506`, `conda.rs:587` | the silent runs of the two tests of the stops | |
| R13 | More than 20 dropped R packages stop, and 20 do not. The count is the one of Tier 2 without the limit, and only a solve decides that a package must leave. | `conda.rs:41`, `explain.rs:439` | `scenario_more_dropped_r_packages_than_the_limit_stop`, `scenario_an_r_package_that_needs_a_dropped_one_can_stay`, and the random test | S1 |
| R14 | Only a guess that costs a solve and is wrong counts, and a search makes at most 4 of them: a name of a conflict, and a package that needs a dropped one. One function runs each guess and has the count. | `explain.rs:146` | `scenario_an_r_package_that_needs_a_dropped_one_can_stay`, `wrong_guesses_in_the_names_of_a_conflict_have_a_limit`, and `a_known_answer_does_not_end_the_limit_of_the_wrong_guesses` (exact counts) | K3, S2, C2, K15, C15 |
| R15 | `tools` gets no trial for the name of an R package. | `hint.rs:156` | none for the count: the result is the same, and only the time changes | |
| R16 | The chain of the stop for many R packages has a minimal set of the requests that force the drop. Each set gets each version of the requested packages. A request with no part in it is not in the chain or in the hint. | `conda.rs:506` | `scenario_a_request_that_drops_many_r_packages_stops` (`atool`) | K1 |
| R17 | The message of a stop names no flag of `install`. | `conda.rs:556` | `a_request_that_drops_many_r_packages_names_no_flag`, `scenario_a_request_that_drops_many_r_packages_stops` | K5, K16, K17, K21, K22, C22, S22, S23, C24, K24, K25, K27 |
| R18 | The PyPI name of the hint is the one of the record that the requests get in their own solution. | `conda.rs:602` | `scenario_the_hint_names_the_python_package_of_the_record_that_conda_takes` | C16, S15 |
| R19 | The chain is a set that cannot solve, also when the query for the other versions fails. | `conda.rs:529` | `scenario_a_failed_query_of_the_explanation_keeps_the_kept_packages_in_the_chain` | C17 |

### Access

`solve` reads the base lock, the manifest, and the public channels. No caller, right, or owner changes.

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The answer "the requests with R fail" in `Facts` | the set of the items | `Facts::record` | dropped at the end of `solve_conda` | none: the candidates do not change in one call |

### Concurrency

| Pair | Result |
| --- | --- |
| Two solves of one project | Each one has its own `Facts` and its own output path. This change adds no shared state. |
| Two solves with one cache folder | As today: the gateway owns the cache. |

### Questions

Linus accepted the map and answered: named environments stop too, a base without R packages does as today, and the requests with many drops are part of this change.

## Results

Release build, the real `pixi.lock`, the public channel, 3 runs at a time on a shared Mac (load 11 to 30). Wall time (CPU time):

| Request | `linux-64` | `linux-aarch64` |
| --- | --- | --- |
| `prophet` | 7 s (6 s) | 5 s (2 s) |
| `[envs.fc.dependencies] prophet` | 15 s (7 s) | 6 s (2 s) |
| `r-base <4.6` | 3 s (2 s) | 3 s (1 s) |
| `gdal 3.9.*` | 10 s (3 s) | 7 s (2 s) |
| `r-rcpp <1` | 11 s (3 s) | 8 s (1 s) |
| `rpy2` | 8 s (4 s) | 3 s (2 s) |
| `icu <78` | 12 s (3 s) | 9 s (2 s) |
| `openssl 3.4.*` | 15 s (4 s) | 8 s (2 s) |
| `imagemagick <7.1.2` | 12 s (3 s) | 9 s (2 s) |
| `r-sf` | 14 s (14 s) | 11 s (10 s) |
| `r-stars` | 15 s (13 s) | 10 s (10 s) |
| `r-lwgeom` | 31 s (12 s) | 23 s (8 s) |
| `r-terra` | 34 s (16 s) | 6 s (3 s), solves as on `main` |
| `libarrow <18` | 14 s (14 s) | 10 s (9 s) |
| `libprotobuf <6` | 27 s (24 s) | 21 s (18 s) |

`install plan` on `linux-64`: `--conda prophet` 22 s, `--conda r-sf` 31 s, `--pypi prophet` 1 s, and `--cran sf` 6 s (without the build). `--cran terra`, `--cran stars`, and `--cran lwgeom` take 5 to 23 s on the two platforms.

The comparison with `main`: 97 of 97 runs that end on `main` in 90 s (solved or conflict, two platforms) have an equal JSON, lock, named locks, and stderr. `pandas ==1.5.3` on `linux-64` needs more time, and it is equal too.

## Risks / Trade-offs

- [A request with more than 20 dropped R packages can solve today after many minutes, for example `r-sf`] → it stops now. `README.md` gives the way out, `--cran`.
- [The limit fits the base of 2026-12-28] → the evidence is in decision 5, and the limit is one constant.
- [A request that today ends after many minutes with another R] → it stops now. This is the purpose.
- [The channel gets R packages for a new R beside the old ones] → Tier 1 moves them together. When one package has no build for the new R, the request stops, and the message names R.
