# Design

## Context

`settle` in `solve/explain.rs` owns the two passes, the trials that pin each moved package again, and the search of `needed_by` (QuickXplain). Tier 2 of `conda.rs` and of `pypi.rs` finds the kept packages with a binary split, and explains each drop with the same QuickXplain. Each step runs its own solves and forgets the answers.

Measured (release build, `pixi.lock`, `linux-aarch64`, loaded Mac; the count of solves by phase):

| Case | Tier 1 and Tier 2 | Trials | Explanations of moves | Pin search |
| --- | --- | --- | --- | --- |
| `gdal 3.9.*`, conda | 132 (7 drops) | 82 | 792 (78 moves) | 2 |
| `pandas ==1.5.3`, conda | 50 (2 drops) | 13 | 120 (12 moves) | 0 |
| `pandas ==1.5.3`, PyPI | 203 (17 drops) | 63 | 124 (62 moves) | 0 |
| `numpy <2`, conda | 50 (2 drops) | 5 | 50 (5 moves) | 0 |
| `numpy <2`, PyPI | 85 (5 drops) | 42 | 107 (42 moves) | 0 |

- A profile shows that the time is in the search of resolvo (`propagate_impl`), not in the load of the repodata (about 57 ms for each solve). A solve with the complete catalog costs 0.2 to 1 s, a small one 0.06 to 0.2 s. Thus the count decides, first of all the count of the solves with the complete catalog.
- The failure of a solver names few root requirements: `ms_peak_picker` and `pandas ==1.5.3` of 433, `libpango-devel` and `gdal 3.9.*` of 433, `airr` of 337.

## Goals / Non-Goals

**Goals:** the same output with less solves. The exact cause of each move and drop, as today.

**Non-Goals:** no limit on the explanations, no approximate cause, no parallel solve, no change to resolvo or uv, no change to the behavior of `host.rs`, no new option.

## Decisions

### 1. `Facts` owns each answer

`Facts` (in `explain.rs`) replaces `Counted`. It holds the solver, the count of solves, the solved sets, and the failed sets. Each question "does this set solve?" goes through its lookup:

- A solved set `W` answers "solves" for each set in the closure of `W`. The closure holds the project requirements of the solve and, for each base package in the solution, its name, and its pin when it is at its base version.
- A failed set `F` answers "fails" for each set that implies `F`. A pin implies the requirement by name.
- Else it runs the solve and records the answer.

The two rules are true because the candidates are the same for each solve of one `Facts`. Conda reads one `repodata`. For PyPI, uv 0.0.107 keeps pre-releases in the candidates of each solve. It permits a yanked version for a preference or for an exact pin of the root requirements, and it decides this when it makes the version list of a package. Each solve shares one `InMemoryIndex` with these lists. The first solve that reads the list of a base package pins that package, or the request of the package excludes its base version, and that solve has the request. The first solve that reads the list of another requested package has each project requirement. Thus each solve has the version that the first one permits, also a solve without the pin. `project.toml` refuses a URL, which is the other requirement that changes the candidates of uv. QuickXplain needs the same property today. Thus the answers are the same as with a solve, and each search over them gives the same result.

A relaxed solve has other candidates (`relaxed_repodata`). `Facts` counts it and does not record it. The solver that explains a Tier 4 conflict (`with_each_version`) gets its own `Facts`.

### 2. The failure names a guess, a solve proves it

After `fails` runs a solve that fails, it takes the items whose packages the failure names (`RootSolver::named_in`). If they are fewer than the items, it solves them. If they fail, `Facts` has a small failed set, which answers for most of the later sets. If they solve, nothing is lost but one solve.

- PyPI: `NoSolutionError::packages()`.
- Conda: `rattler_solve` gives only a text. Each root requirement of the conflict is one line of its first level (`├─ ` or `└─ `, with an optional label `(A) `, then the name). A change of this text makes `solve` slower, and not wrong. The test of the count finds it.

Alternative: use `resolvo` directly for the graph of the conflict. It needs a copy of the code of `rattler_solve::resolvo::Solver::solve` and a direct dependency, for the same guess.

### 3. A move tries the cause of the move before it

The explanation of a move `m` is a set `S` with `fixed(m) + S` that fails, where `fixed(m)` is the pin of `m` and each other moved unused package by name. In the trial loop, `settle` first solves `fixed(m) + S`, with the `S` of the last failed trial (at the start: the project requirements in the failure of pass 1), and the other candidates by name.

- If it fails, the trial of `m` fails too, because the trial holds each of these requirements or a pin that implies it. `S` holds kept pins only when they are in the trial. `Facts` decides this, and no rule in `settle` does.
- If it solves, the trial runs as today.

Then QuickXplain runs as today over `Facts`. Its answer is one exact set, the first one in the order of the candidates: `S` is that set if and only if `fixed + S` fails, and for each `c` of `S`, `fixed` with the candidates before `c` and the members of `S` after `c` solves. Thus a wrong guess cannot stay: a smaller or an earlier set shows itself in a set that `Facts` does not know, and a solve decides.

For the "solves" side, one solve holds each pin and the project requirements that are not in the smallest known conflict of pass 1 (`Facts::solve_unforced`). It answers for `fixed(m)` of each `m`, and for most sets without the forcing requirement. When it fails, the pins alone get a solve.

`Facts::explain` solves `fixed` with each of these sets until one fails:

1. The project requirements in the smallest known conflict of the trial (`forcing`). They are the complete cause of most moves.
2. The last 4 different causes that `explain` found, the newest one first.

When one of them is the answer, no other failure is necessary. When none is, the search finds the same set as without a guess. The limit of 4 bounds the waste when each move has its own cause.

The complete conflict of the trial is not a guess here. It comes from the names of a failure, thus it is often too large (4 to 7 members for `r-sf`, where the cause has 1 or 2). As a third guess, it did not change the count for `gdal`, `r-sf`, and `pandas ==1.5.3`.

The last solve of an explanation gives `reason`. `Facts` keeps the derivation of each failed solve with its items in their order. When the same items in the same order failed before, `reason` is that derivation, and no solve runs. When a trial kept a package after the guess of `m`, `fixed(m)` is smaller than at the time of the guess, and the derivation costs one more solve.

Alternative: prove `m` with only `[pin of m] + S`, without the other moved packages by name. Measured: it solves for 4 of the 121 moves of `pandas` and `numpy` (for example `scikit-learn`), and for the first move of `gdal`. The other names are a part of these conflicts.

### 4. Tier 2 removes the packages that the failures name

`Facts::keep_maximal(project, names)` replaces the binary split of `solve_conda` and the two searches of `solve_pypi`. Its result is the same: a name stays when it solves with the project and the names before it that stay.

It starts with a loop: while the project and the names fail, it takes the smallest failed set that `Facts` knows for them, and removes the last name of that set. It stops when they solve, or when no failed set is smaller than the items. The loop collects the names of the conflicts, and first removes the conflicts among them. All names get a solve only when these few have no conflict. For `numpy <1.20`, which drops more than 80 packages, a failed solve of all names costs 2 to 3 s and one of the few names 0.3 s. The loop only collects answers. Then the binary split decides as today, over `Facts`: a half with a removed name fails by its small set, and a half without one solves by the last solution. A name that the loop removed by mistake gets a real solve.

`solve_pypi` keeps its order of the names: first the ones that the failure of Tier 1 does not name, when these solve. A binary split gives the same result as its loop over one name at a time.

`keep_maximal_unused` moves to `host.rs`, its only caller, which has no root items.

### 5. The trial of a hint explains nothing

`solve` proves a hint with a complete solve of another manifest. The hint reads the packages and the outcome of that solve, and no `moved[]`, `dropped[]`, or chain. `explains: false` in the input of `solve_conda` and `solve_pypi` skips each search that only gives an explanation. The passes, the trials, and Tier 2 run as in a solve with explanations, thus the packages and the outcome are the same. `ProjectSolver::env` and `ProjectSolver::tools` take `Option<&mut Changes>`: `None` is a trial.

### 6. The count

For one `settle` whose pass 1 fails, with `N` moves of one cause and `K` packages that a trial keeps:

- pass 1 and its named set 2, pass 2 1, the unforced set 1
- `N - 1` guesses, and `K` guesses that solve with `K` trials
- one derivation for each move whose other moved packages changed after its guess: 1 when `K` is 0, at most `N` else
- for each other cause: its trial, its named set, and a search of about `2 log2` of the candidates, less the known answers
- the pin search, as before

A solve with the unmoved packages pinned, to find the `K` packages in one step, found 1 of 4 for `gdal` and 0 of 2 for `pandas`. Thus it is not in the change.

Measured on hosted runners (`ubuntu-24.04`, glibc, warm cache), `main` and this change, conda + PyPI solves:

| Case | Solves before | After | Seconds before | After |
| --- | --- | --- | --- | --- |
| `gdal 3.9.*`, `linux-aarch64` | 1008 + 1 | 204 + 1 | 329 | 64 |
| `gdal 3.9.*`, `linux-64` | 1004 + 1 | 215 + 1 | 396 | 89 |
| `r-sf`, `linux-aarch64` | 433 + 1 | 118 + 1 | 136 | 34 |
| `r-sf`, `linux-64` | 461 + 1 | 102 + 1 | 198 | 43 |
| `pandas ==1.5.3`, `default` | 183 + 390 | 38 + 127 | 66 | 10 |
| `pandas ==1.5.3`, `legacy` | 183 + 390 | 38 + 127 | 71 | 11 |
| `numpy <2` | 105 + 234 | 18 + 117 | 29 | 6 |
| impossible | 183 + 12 | 22 + 8 | 47 | 5 |
| `numpy <1.20` with `pandas >=3`, `linux-64` | 1800 + 918 | 259 + 294 | 1393 | 201 |
| `numpy <1.20`, `linux-64` (284 moves, 72 drops) | no end in 1500 s | 403 + 446 | - | 374 |

`gdal`, `r-sf`, and the two requests with `numpy <1.20` stay above 30 s. Each move needs a failed solve for its trial, and a second one for its `reason` when a trial kept a package. One solve costs 0.25 to 0.45 s there.

The worst case is a solver that names wrong packages, and moves that share no cause:

- Each solve that fails costs at most one more solve, for its named set. Each move costs at most one more solve for the guess of its trial, and 5 for the guesses of its explanation.
- The loop of Tier 2 removes one name in each round, and a round costs at most 4 solves. Thus the loop is linear in the count of the names, where the binary split of `main` costs about `2 K log2` of it for `K` drops. With wrong names, a conda Tier 2 can thus cost more than on `main`. With the real names of the solver, a round removes a name of a real conflict, and each measured case costs less.

Each question scans the kept sets, thus its cost is the count of the solves times the count of the items. This cost needs no index. Measured on a loaded Mac, release build:

| Case | Solves | Seconds | Scans | Text of the failures |
| --- | --- | --- | --- | --- |
| `pandas ==1.5.3`, `linux-aarch64` | 38 + 127 | 8 | 1465 in 0.05 s | 0.006 s, 0.1 MB |
| `numpy <1.20`, `linux-64` | 403 + 446 | 311 | 6840 in 0.5 s | 0.08 s, 8 MB |

## Responsibility map

### Rules

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| F1 | One owner decides if a set of root items solves: `Facts`, with one lookup for a solved set and one for a failed set. No other path decides it. Pass 2 always solves, because its caller needs the packages or the names in the failure. | `solve/explain.rs:130` | `random_conflicts_give_the_result_of_the_reference` | |
| F2 | An answer comes from a real solve, or follows from one. A guess (a name in a failure, the `needed_by` of an earlier move) never decides. | `solve/explain.rs:181` | `random_conflicts_give_the_result_of_the_reference` (a third of the solvers names wrong packages) | |
| F3 | A solution answers only for what it holds: the project requirements of its solve, a base package by name when it is in the solution, and its pin only at the base version. | `solve/explain.rs:181`, `solve/explain.rs:219` | `a_solution_answers_only_for_what_it_holds` | |
| F4 | A failed set answers for a set that holds each of its items, where a pin implies the name. A name never implies a pin. | `solve/explain.rs:227` | `a_failed_set_answers_only_for_a_stronger_set` | |
| F5 | A relaxed solve, and a solver with other candidates, never write to or read from the answers. | `solve/explain.rs:209`, `solve/conda.rs:322` | `a_relaxed_solve_leaves_no_answer` | |
| F6 | An operational error is no answer. It stops the search, and `Facts` records nothing. | `solve/explain.rs:185` | `an_operational_error_stops_the_search`; `an_operational_error_of_pass_one_stops_before_pass_two` | |
| F7 | `needed_by` is the minimal set that today's search gives, for each move and each drop. | `solve/explain.rs:274` | the random test; `a_conflict_without_the_moved_package_is_not_its_explanation`; `a_move_does_not_get_the_cause_of_the_move_before_it` | |
| F8 | `reason` is the derivation of exactly `fixed + needed_by`, in this order of the items. A kept derivation of other items, or of another order, is not `reason`. | `solve/explain.rs:248` | the random test (each list of items has its own derivation) | |
| F9 | The packages that Tier 2 keeps are the ones of today: in the order of the names (PyPI: its order of today), a name stays when it solves with the ones that stay before it. | `solve/explain.rs:349`, `solve/pypi.rs:273` | the random test; each Tier 2 test of `solve_local` | |
| F10 | The lock is the last solve that succeeded in the trial loop. An answer without a solve never replaces it: a trial that keeps a package always runs its solve. | `solve/explain.rs:594` | the random test (it compares the output); `scenario_tier2_*` | |
| F11 | The count of solves is exact and asserted. | `solve/explain.rs:215` | `a_move_costs_a_known_count_of_solves`; `tier2_drop_explanation_costs_a_known_count_of_solves`; `a_pypi_move_costs_a_known_count_of_solves`; `a_pypi_drop_costs_a_known_count_of_solves`; `the_last_causes_are_the_first_guesses`; `two_requests_that_force_each_move_share_the_solve_of_the_pins`; the `gdal` test | |
| F12 | A solver that names nothing useful changes only the count of solves. For each random catalog of the test, the count is at most `2 n + 4`, where `n` is the count of the reference, which keeps no answer and tries the names of Tier 2 one at a time. This is a measurement and not a guarantee for each catalog. Section 6 has the cost of the worst case. | `solve/explain.rs:165` | the random test | |
| F13 | The schema of `pin` states that the search of a PyPI package skips post-releases and local versions. | `solve/result.rs:260` | `scenario_schema_without_the_required_arguments` | |
| F14 | The trial of a hint runs no solve for an explanation, and its packages and its outcome are the ones of a solve with explanations, when no operational error stops an explanation. A network error of the relaxed query stops the full solve, and it is no answer to the request: a second run gives the solution. | `solve/explain.rs:614`, `solve/conda.rs:213`, `solve/pypi.rs:278`, `solve/hint.rs:86` | `a_solve_without_explanations_gives_the_same_records_with_fewer_solves`; the random test; each hint test of `solve_local` | |
| F15 | Each solve of one `Facts` has the same candidates. For PyPI, the shared `InMemoryIndex` gives that, also for a yanked version that the project pins: the first solve that reads the list of a base package pins it, or has the request that excludes its base version. | `solve/pypi.rs:623` | `a_pinned_yanked_version_stays_a_candidate_of_each_solve` | |
| F16 | The loop of Tier 2 only collects answers. It removes one name in each round, thus it ends after at most as many rounds as names, and a name that it removes can still stay: the split decides. | `solve/explain.rs:380` | the random test (a third of the solvers names wrong packages) | |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| Solved sets of `Facts` | the closure of the solution | `Facts::solve` | none: dropped at the end of `solve_conda` or `solve_pypi` | none: the candidates do not change in one call |
| Failed sets of `Facts`, with the derivation | the items in their order | `Facts::solve` | the same | none |

### Concurrency

Each solve of one `Facts` runs in sequence. Conda and PyPI, each platform, and each environment have their own `Facts`. No pair of operations runs at the same time.

### Questions for the user

None. The issue gives the contract: the output does not change.

## Risks / Trade-offs

- [A trial that keeps a package must give the lock of today] → its items and their order do not change, and it always runs. The acceptance check compares the JSON and the lock of each case of the issue with the ones of `main`, byte for byte, against the same repodata.
- [A later version of uv makes the candidates depend on the requirements of one solve] → an answer could then exclude a set that solves. F15 names the rule, and its test fails.
- [The text of `rattler_solve` changes] → more solves, the same result. The exact counts fail in CI.
- [Memory] → one solved set or failed set for each solve, of at most the count of base packages and of project requirements. A derivation of `gdal` has about 800 lines, and there is one for each solve that fails.
