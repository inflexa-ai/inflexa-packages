# Design

## Context

Each ecosystem solve of `solve` (`solve_pypi` in `solve/pypi.rs`, `solve_conda` in `solve/conda.rs`) has the same shape:

- Tier 1 solves the project requirements and each unused base package by name. The base versions are only soft: uv `Preference` entries for PyPI, resolvo `locked_packages` for conda. A requested base package also has only the preference.
- Tier 4 runs when the project requirements alone cannot solve.
- Tier 2 finds a maximal set of unused base packages that solves (by name), drops the others, explains each drop with `explain` (QuickXplain), and does a final soft solve of the project and the kept packages.

Thus a request can change the version of a base package in Tier 1 and in the final solve of Tier 2, and nothing reports it. The fixture of #42 shows it: `mdvtools 1.4.0` pins `anndata ==0.12.2`, uv decides `mdvtools` first at its newest version, and four base packages move.

## Goals / Non-Goals

**Goals:**

- No tier changes the version of a base package without a report.
- When a fit exists, the base does not change.
- Each move names a minimal set of the requirements that forced it, and a pin that keeps the base when one exists.

**Non-Goals:**

- No fork of uv or resolvo, and no change to their order of candidates (user rule C255).
- No change to the drop rules of Tier 2: a package is dropped only when no version of it can stay.
- No change to `materialize` or to `elf-audit`.

## Decisions

### 1. A pin is an exact root requirement of the base version

Pass 1 adds one root requirement for each base package: a uv root requirement `name===<version>` for PyPI (not a uv `Preference`, and not `==`, which also admits each local variant `<version>+<label>`), a resolvo root spec `name ==<version>` in `specs` for conda (not an entry of `locked_packages`). For an unused package it replaces the requirement by name. For a requested package whose requirement admits the base version, it comes in addition to the project requirement, and the solver takes the intersection.

A requested package whose requirement excludes the base version (`matplotlib ==3.11.2` with the base version `3.11.1`) moves by the request (user decision C270). No pass pins it, and no trial pins it again. Its move names the request as `needed_by`, its `reason` is the derivation of the solve of the request with the base pin, and it has no suggestion. `RootSolver::excluding_request` finds the request: PyPI tests the version specifiers of the request against the base version, conda tests the version spec. A request that admits the base version changes nothing. Without this rule, the pin of the request fails pass 1, and pass 2 then frees each other base package too.

A pin fixes the version, not the artifact. The solver can select a different build (conda) or a different wheel or sdist (PyPI) of the base version, and that is not a move. A PyPI local variant `<version>+<label>` is a different version, thus its selection is a move.

Alternatives:

- uv `Constraints` and resolvo `pinned_packages`. They pin as well, but `explain` searches over root items. A pin that is not a root item cannot be in `needed_by`.
- A conda pin with the build string. A build change at the same version then fails pass 1, and `from` and `to` show the same version. `dropped[].version` of conda has no build either. Thus conda compares versions.

The preferences stay in both passes. They do not change a pinned solve, and pass 2 keeps the behavior of the old Tier 1.

### 2. One generic function owns the two passes

`settle` in `solve/explain.rs` owns the two passes, the moves, and their explanations. It takes a `RootSolver`, the count of project requirements, the base packages, and the unused ones, a subset of the base packages. A root item is a project requirement (`Project`), a base package by name (`Base`), or a base package pinned to its base version (`Pinned`). `PypiRoot` and `CondaRoot` implement `RootSolver`: each has one builder that maps the root items to the requirements of its solver, and one mapper from a root item to a `Requirement` of the result. Tier 1 calls it with each base package, and the final solve of Tier 2 calls it with the requested base packages and the kept unused packages. Thus Tier 1, Tier 2, conda, and PyPI cannot differ in how they find or report a move.

The search for the kept set of Tier 2 stays by name, because a drop means that no version can stay.

### 3. Pin each moved package again, then explain it

Pass 2 keeps the order of candidates of uv or resolvo. It can move a package that does not need to move: in the fake solver of the tests, `{P}` conflicts only with the pin of `3`, but pass 2 moves `1` and `3`. Thus after pass 2, `settle` pins each moved package again, in the order of the names, and keeps the pin when the solve still succeeds. The last solve that succeeded is the output. The packages that stay moved are an inclusion-minimal set of moves, because the kept pins only grow, and one more requirement never makes a failed solve succeed.

For each move `m`, `explain` gets `fixed = [pin of m]` and `candidates = the project requirements, then the kept pins`. The other moved unused packages stay in each solve by name. The precondition holds: the trial of `m` failed with a subset of these pins. And the candidates solve without `m`: the output is a solution. Thus `m` is in each conflict that `needed_by` names.

Alternatives:

- Candidates = all pins of pass 1. The precondition holds, but QuickXplain can return a conflict without `m` (`{P, pin of 3}` for the move of `1`), and `needed_by` then names a wrong cause (Codex audit C1).
- Candidates by name, as for a drop. A package that uv moved only by its order then solves with its pin, the precondition fails, and `explain` returns its error "the solver is not deterministic".

### 4. `pin-base`: one pin search for each project requirement that forces a move

A project requirement `P` forces a move when `needed_by` of the move holds `P` and no other project requirement. After the explanations, `settle` runs one pin search for each `P` that forces a move, over the relaxed plan: the project requirements with `P` relaxed, the kept pins, the pins of the moves that `P` forces, and the other moved unused packages by name. A relaxed requirement is `P` without its version constraint, and with each other part of `P`: the extras and the marker for PyPI, each other field (the build included) for conda. The search finds the newest version of the package of `P` that the plan accepts: each solve asks for a version newer than the version of the last solve (`>v`), until a solve fails. Neither uv nor resolvo guarantees the newest feasible version for one solve, and this search does not change their order of candidates. A failed solve proves that no newer version fits, thus the last version is the newest. The count of solves is one more than the count of versions that the search finds; a test asserts it (as #39). If the plan accepts a version, `pin` of each move that `P` forces is `P` with only its version constraint replaced by `==<newest version>`. Thus two independent requirements each get their pin, and a move that a different requirement forces does not stop the pin of `P`.

The scope of each claim is the moves that `P` forces, not the whole base. The relaxed solve leaves each other move free. Thus `pin` keeps the base version of the moves that `P` forces, and the text line of a move says that the pin keeps that package at its base version. With two forcing requirements, a consumer that applies one pin still gets the moves of the other requirement.

`settle` does not search for a pin of `P` (`RootSolver::relaxable` is false) in two cases:

- `P` has no version constraint. The relaxed solve has the same items as the pin trial, which failed.
- `P` names a base package. A pin of `P` gives its base version, and undoes the request.

With two or more project requirements in `needed_by`, the search does not look for a pin, and the suggestion is null. A pin of one of them can still keep the base: this is a limit of the search.

A move can have an empty `needed_by`: the base version of the moved package does not solve alone. For example, a conda request changes `python`, and the PyPI base version has no wheel for the new `python`. The move has no pin, and the text report says that the base version does not solve alone.

Only a relaxed solve of conda queries the gateway for each relaxable request without its version. Else the records outside the version constraint of the request are not candidates, and the relaxed solve cannot select them. The other requests stay as they are, because no solve relaxes them. The query runs at most one time for each call of `solve_conda`, and a solve with no relaxed requirement does not run it.

A PEP 440 `>V` excludes the post-releases and the local variants of `V` (`newer_than` drops the local part, because PEP 440 refuses `>` with a local version). Thus the search does not find a post-release or another local variant (`2.5.1+cu121` after `2.5.1+cpu`) of a version that it found. The pin that it gives still keeps the base of its moves. The spec states this limit.

### 5. JSON: `suggestion` as a string, `pin` beside it

`moved[]` entries carry `suggestion` (`pin-base` or null) in the same form as `conflict.suggestion`, and `pin` (a requirement or null). The two fields are the private fields of `MoveAdvice`, and `MoveAdvice::new` sets both from one `Option<Requirement>`. Thus the two fields cannot disagree. The move suggestion is a type of its own, so that the schema of `conflict.suggestion` does not list `pin-base`.

### 6. The cost of the extra solves

- Pass 1 solves: one solve, as before.
- Pass 1 fails and pass 2 solves: one more solve, one trial for each package that pass 2 moved, a QuickXplain search for each move, and a pin search for each project requirement that forces a move: one more solve than the count of versions that it finds. A move by a request costs one solve, for its derivation.
- Pass 2 fails: one more solve than before, then Tier 2 as before. The final solve of Tier 2 adds the passes above.

A QuickXplain search grows with the size of the conflict times the log of the candidates. The fake-solver test bounds a search of one conflict member over 92 candidates. The conda unit test (as in #39) asserts the exact count of solves for one move. Measured on the offline fixture of #42 (a debug build): case E2, 7 base packages and 4 moves, takes 27 solves and 29 to 41 ms, before the pin search of C270 (c). A solve that pass 1 accepts takes 1 solve. No test asserts wall time.

Measured on the real base catalog (the `pixi.lock` of the repository, live PyPI with a warm cache, a debug build, `linux-64` and `linux-aarch64`), before the pin search of C270 (c). The pin search adds one solve for each project requirement that forces a move, when the solver selects the newest version first:

| Request | PyPI base packages | Moves | Solves of `settle` | Wall time |
| --- | --- | --- | --- | --- |
| `numpy >=2.0` (pass 1 solves) | 505, 491 | 0 | 1, 1 | 0.9 s |
| `numpy ==2.0.2` (Tier 2 drops one package, then the final solve moves) | 505, 491 | 9, 9 | 102, 103 | 4.0 to 4.3 s |
| `mdvtools ==1.4.0` (Tier 1 moves, with `pin-base`) | 506, 492 | 10, 10 | 114, 114 | 4.1 s |

Thus each move costs about 11 solves on 500 base packages: one trial and a QuickXplain search of about log2(500).

The same requests and two conda requests with a release build (both platforms, warm cache):

| Request | Conda base packages | Moves | Solves of `settle` | Wall time |
| --- | --- | --- | --- | --- |
| `mdvtools ==1.4.0` (PyPI) | | 10, 10 | 114, 114 | 1.0 s (0.1 s with no move) |
| `python 3.12.*` (conda, pass 1 solves) | 250 | 0 | 1, 1 | 0.3 s |
| `python 3.13.*` (conda) | 250 | 1, 1 | 12, 12 | 2.3 s, of which `settle` 0.3 to 0.4 s for each platform |
| `gdal 3.9.*` (conda, with `pin-base`) | 244 | 70, 71 | 720, 730 | 240 s, of which `settle` 93 to 126 s for each platform |

The cost is linear in the count of moves, and each move costs about 10 solves. No cap limits it. A conda request that moves many native libraries (`gdal 3.9.*` moves 70) costs minutes, where the old Tier 1 used one solve and reported nothing. A cap would stop the report of a move, which is the silent move of #43. Thus this change keeps no cap, and states the limit. The explanations of the moves of one forcing requirement repeat the same search; a reuse of a found `needed_by` can bring a move to about 2 solves. That is a follow-up.

## Responsibility map

### Rules

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | Pass 1 pins each base package of the ecosystem (requested and unused, minus the PyPI names that conda gives), except a move by a request (M16). If it solves, only the requests move base packages. | `settle` (pass 1); `extract_base_state` (PyPI), `solve_conda` (base versions) | `regression_mdvtools_with_no_pin_keeps_the_base`; `pass_one_keeps_the_base_with_one_solve`; `scenario_tier1_keeps_base_pins_and_resolves_locked_sdists` | K10 |
| M2 | Pass 2 runs only on "no solution" of pass 1. An operational error of pass 1 stops the solve. `settle` does not solve again an item set that failed: no pass 2 with an empty base, and no trial of the last candidate when no earlier candidate moved (its items are the items of pass 1). | `settle` (the `?` before the match of pass 1, the return when no package is pinnable, the skip of the single candidate) | `an_operational_error_of_pass_one_stops_before_pass_two`; `an_empty_base_does_not_solve_pass_one_again`; `a_single_move_is_not_tried_again`; `a_move_costs_a_known_count_of_solves` | K12, K17 |
| M3 | Tier 1 and the final solve of Tier 2 use the same function, for conda and for PyPI. | `solve_pypi`, `solve_conda` (`settle_base` in Tier 1 and in the final solve of Tier 2) | `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts` | |
| M4 | A move is each base package whose solved version differs from its base version, and that the trial cannot pin again. A different build, wheel, or sdist of the base version is not a move. A PyPI local variant `<version>+<label>` is a different version, thus its selection is a move. | `settle` (the trial loop); `PypiRoot::moved_in`, `CondaRoot::moved_in` | `a_move_that_uv_makes_by_its_order_is_pinned_again`; `regression_mdvtools_pin_reports_each_move`; `regression_scanpy_numpy_plan_solves_onto_one_numpy`; `a_build_change_at_the_base_version_is_not_a_move` | S1, K27 |
| M5 | `needed_by` of a move is minimal over the project requirements and the kept pins, and the moved package is in each conflict that it names. The moved package is `fixed`, thus never an entry of `needed_by`. An empty `needed_by` means that the base version does not solve alone. | `settle` (`explain` of each move) | `a_conflict_without_the_moved_package_is_not_its_explanation`; `a_move_that_a_kept_base_package_forces_names_that_package`; `scenario_conda_pypi_deduplication_multi_platform_extras_and_python_upgrade` | K15, K27 |
| M6 | `pin-base` and `pin` come from one constructor, only when `needed_by` holds exactly one project requirement `P`, `P` can relax, and the relaxed solve of `P` solves. A relaxed requirement loses only its version constraint. `pin` is `P` with only its version constraint replaced by `==<version>`: PyPI keeps the extras and the marker, conda keeps each other field. `pin` keeps the base version of the moves that `P` forces, and of no other move. | `MoveAdvice::new`; `settle` (`relaxable`, the pin search); `PypiRoot::requirements`, `moved_entries` of `pypi.rs`, `relaxed_spec`, `moved_entries` of `conda.rs` | `a_move_names_its_project_requirement_and_the_pin`; `a_move_that_a_kept_base_package_forces_names_that_package`; `two_project_requirements_give_no_pin`; `regression_scanpy_numpy_pin_keeps_the_extras_of_the_request`; `a_conda_pin_keeps_the_build_of_the_request` | K18, K21, S17 |
| M7 | The pin search runs at most one time for each project requirement in each call of `settle` (M17 gives its count of solves). It pins the moves that `P` forces, and leaves the other moves free. | `settle` (the pin search) | `one_pin_search_for_each_project_requirement`; `two_independent_pins_each_keep_their_own_moves` | K4, K26 |
| M8 | No relaxed solve and no pin for a requirement with no version constraint, or a requirement that names a base package. | `settle` (`relaxable`); `PypiRoot::relaxable`, `CondaRoot::relaxable` | `a_requirement_that_cannot_relax_gets_no_relaxed_solve`; `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts` | K3, K12, K29 |
| M9 | Only a relaxed solve queries the conda gateway, at most one time for each call of `solve_conda`. The query relaxes only the relaxable requests, and only their version. | `CondaRoot::relaxed_repodata` (`OnceCell`) | `a_move_costs_a_known_count_of_solves`; `two_relaxed_solves_share_one_relaxed_query`; `tier2_drop_explanation_costs_a_known_count_of_solves`; `a_build_change_at_the_base_version_is_not_a_move` | K7, K19, K20 |
| M10 | `moved[]` is additive; the `schema` number does not change; a conflict result has no `moved`. | `SolveSummary::moved` | the schema validation of each `solve --json` run (`tests/json`); the conflict tests of #35 | |
| M11 | The text report gives one line for each move. An empty `needed_by` gives "the base version does not solve alone". A pin says that it keeps the moved package at its base version, not the whole base. | `SolveSummary::format_report` | `a_move_gives_its_pin_and_one_text_line`; `regression_mdvtools_pin_reports_each_move`; `scenario_conda_pypi_deduplication_multi_platform_extras_and_python_upgrade` | K5, S17 |
| M12 | For conda, `from`, `to`, and `dropped[].version` give the version text of the lockfile and of the record, not a canonical form. For PyPI, they give the normalized PEP 440 form of the parsed version. The conda `pin` gives the canonical form of the version, which is equal in conda to the text of the record. | `solve_conda` (`base_versions`, `VersionWithSource`) | `a_move_gives_the_version_text_of_the_lockfile` | K1, S2, K28 |
| M13 | One builder maps the root items to the requirements of each solver, and one mapper maps a root item to a `Requirement` of the result. Each solve of `settle` goes through one counted path. | `RootItem`, `Counted`; `PypiRoot::requirements`, `requirement` of `pypi.rs`; `CondaRoot::resolve`, `requirement` of `conda.rs` | each test of `solve_local`; the exact solve counts of `a_move_costs_a_known_count_of_solves` and `one_pin_search_for_each_project_requirement` | K6, K30 |
| M14 | An unknown error of resolvo is an operational error. The match on `SolveError` is exhaustive. | `CondaRoot::resolve` (the match on `SolveError`) | the workspace lint `clippy::wildcard_enum_match_arm` | K9 |
| M15 | The unused packages are a subset of the base packages. | `settle` (`debug_assert`) | `an_unused_package_outside_the_base_is_a_bug` | S3 |
| M16 | A base package whose project requirement excludes its base version moves by the request: no pass and no trial pins it, `needed_by` is that request, and the suggestion is null. A request that admits the base version changes nothing. | `settle` (`requested`); `PypiRoot::excluding_request`, `CondaRoot::excluding_request` | `a_request_that_excludes_the_base_version_is_the_move`; `a_request_move_and_a_solver_move_keep_the_order_of_the_base`; `regression_scanpy_numpy_resolve_keeps_no_state_from_the_earlier_lock`; `scenario_tier2_pypi_polars_newer_numpy_and_conda_overlapping_conflicts` | C270 (b) |
| M17 | `pin` is the newest version that the relaxed plan accepts. The search asks for a newer version (`>v`) after each solve, and stops at the first failure. | `settle` (the `while let` of the pin search); `PypiRoot::requirements`, `newer_than` (without the local part), `CondaRoot::resolve` | `the_pin_is_the_newest_version_that_the_plan_accepts`; `newer_than_a_local_version_drops_the_local_part`; `a_move_costs_a_known_count_of_solves`; `one_pin_search_for_each_project_requirement` | C270 (c) |
| M18 | The solution of `settle` moves no base package that `moved` does not report. Each pin is exact (`===` for PyPI), and `settle` stops with a solve error that names each unreported move. | `reported`; `base_requirement` | `a_pin_that_admits_another_version_in_pass_one_is_an_error`; `a_pin_that_admits_another_version_after_pass_two_is_an_error`; `regression_pypi_base_pin_refuses_a_local_variant_of_the_base_version` | S38, S31 |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| Base versions of PyPI (pins, moves) | package name | `extract_base_state`, from the same loop that writes the uv preferences | none: one solve call | none |
| Base versions of conda (pins, moves) | package name | `solve_conda`, from `base_records` | none: one solve call | none |
| Relaxed version by project requirement | project index | `settle` | dropped at the end of the call | none |
| Conda repodata of the relaxed requests | none: one value | `CondaRoot::solve`, at the first relaxed solve | dropped at the end of `solve_conda` | none: one solve call |

### Concurrency

Each environment and platform solves in sequence, and each pass in sequence. The uv `InMemoryIndex` is shared by the resolves of one call, as before. No pair of operations runs at the same time.

### Answers

Linus answered for the user (2026-12-15, a card for the user is open):

1. Both ecosystems get the two passes and `moved[]`.
2. A requested base package is a base package: pass 1 pins it, and `solve` reports its move. C270 (b) refines it: when the request excludes the base version, no pass pins it, and its move names the request.
3. `suggestion` (string) and `pin` side by side. The shape of `conflict.suggestion` does not change.

## Risks / Trade-offs

- [A move search costs solves on a large base catalog] → a search grows with the conflict size times the log of the candidates, and the count of searches with the count of moves. The fake-solver test and the conda count test bound it. Section 6 gives the measurement on the real base catalog.
- [A solve that succeeds can now fail with "the solver is not deterministic"] → `explain` solves its result again to get the derivation. If uv or resolvo gives a different answer for the same items, `solve` stops with this error. Before this change, only Tier 2 and Tier 4 ran `explain`. Both solvers are deterministic for the same input and index, thus the error shows a defect.
- [When some sets of moves each fit, the order of the names decides which packages move] → the set is inclusion-minimal and deterministic. The spec states the limit.
- [A consumer that validates with the old schema refuses the new field] → the schema of #35 forbids unknown properties (`unevaluatedProperties: false`). The consumers of the result are not built yet, thus the additive field keeps the `schema` number, as the issue decides.
