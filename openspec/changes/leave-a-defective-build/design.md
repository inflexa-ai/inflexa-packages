# Design

## Context

Two facts from a run with a local channel (`r-foo` 1.0 with the builds 0 and 1, `removed` names build 0, the base has build 0):

- Before the change, build 0 stays, also with a new request.
- Without a rule for a correction that cannot install, the solve drops `r-foo` and each package that needs it, with exit code 0.

The contract with the publication: the list `removed` of the index decides, and only that list. The reason is a text file beside the archive (`<archive without .conda>.defective.txt`). It decides nothing.

## Decisions

1. **One place finds the defective records** (`Preferred::new` in `solve/defective.rs`), from a query of our channel alone (`Candidates.own` in `solve/conda.rs`). conda-forge uses the list `removed` for its own reasons, and the index of any channel can give any URL as its place. Thus no URL decides which channel gave a mark. The query names each package of the base and of the project, thus each solve and each explanation has the same marks. The gateway has the records of the base already, thus only a package of the project that no request needs any more can cost a new request. The URLs are compared without a credential, because a lockfile has none.
2. **The version stays, the build does not.** The same version of the base, else the highest build of the channel, takes the place of the defective record. The solver pins the version of a base package as before. For a package that only the project has, this is a preference: the versions of the base come first, as for each request, and `corrected` names the new version.
3. **One reference: the solve with the defective archives.** Only this solve tells what the requests do without a defect. The base does not tell it, because a request can move a defective package itself. Thus `without_defects` (`solve/mod.rs`) solves with the defective archives first, without explanations. A solve without a mark has no such solve. The reference exists for each input:
   - It starts for each marked archive of the base or of the project. A project can have the correction already, and then the base still has the defective archive. Thus the reference has this archive as a candidate too, beside the one of the project. An archive that the project built is not a correction, and the defect of the base is not its cause.
   - A PyPI request can fail beside the defective archive and solve beside the correction. Then the reference has no solution, and the base takes its place. The project did not solve before the mark either, thus a stop loses no result. When the usual solve fails too, the requests are the cause, and the conflict does not name the defect.
4. **What the reference keeps in the version of the base stays first, and a loss stops.** `without_defects` is the one owner of this rule, for conda and PyPI together, because a conda correction can exclude a wheel.
   - The order (`Packages::stay_first`, `settle_first`): first `r-base` and each defective package of the base, then each other package. A correction can need a newer library than the base has, because it was built later. The minimal set of moves would then move the corrected package itself. With the order, the library moves, and the report names the move. A defective package that the reference moves has no place in the order. Without the second group, the names of the packages would decide which one of two packages moves.
   - Only a package that moved costs a solve. The ones that did not move are pinned together, because the solution proves them.
   - A loss (`Packages::lost`) is a package of the base that the reference has and the solution does not, or `r-base` or a defective package of the base that only the reference has in the version of the base. Then the defect is the cause, and the conflict names it. Each other drop or move comes from a request, and the report shows it, as today.
   - The drops need no order. The reference has the corrections as candidates too, and the two solves search the drops in the same order. Thus the solution keeps the packages that the reference keeps, when they can stay together.
5. **`install lock` alone decides what an install corrected.** The question is what the project had, and only the active generation knows that. The records that a solve prefers do not tell it: a removal lets go of archives, and a new base drops the old ones. Thus `lock` gives the active generation to its solve (`InstalledProject::active`), and the marks come from the query that the solve does already. An environment that the active generation does not have starts from the base, thus it had the archives of the base. No other solve of an install reports a correction, and `plan.json` knows nothing about it. `inflexa-pkg solve` has no active generation, thus it compares with the base.
6. **The message advises only what a solve proved.** The text says that a newer base can solve the conflict. A request for another version is a `hint`, from a trial. A named environment starts from the base too, and one install changes one environment. Thus the hint comes only for the last environment of the solve, and a conflict without a request in its chain has no `suggestion`. A hint that moves a request to another place needs an environment that solves without the request, and a defect can prevent this. Thus such a hint needs one more trial when a marked archive is there.
7. **The solve of the removals does not decide about a defect.** An install solves its removals first. A defect can stop this solve, although a new request of the same install moves the defective package. Then the install starts from the active generation without the removed requests, and the solve of the complete install decides. `lock` sees the same fact: the solve of the removals wrote no lockfile.
8. **The reason is a text from the network.** Only `solve` and `install lock` read it, for an entry or a stop. The size is bounded, all texts share one limit of time, one line is shown, control characters are escaped, and a redirect gives no text. An error gives an entry without a reason. There is no retry, because the text decides nothing.

## Responsibility map

### Rules

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| D1 | Only `removed` of our channel makes a record defective: with a credential in the URL of the channel, with another place of the archives, and without an index for `noarch`. | `own_repodata` (`solve/conda.rs`), `Preferred::new` (`solve/defective.rs`) | `scenario_another_channel_names_a_build_of_the_base`, `another_channel_with_the_urls_of_our_channel_marks_nothing`, `our_channel_with_its_archives_at_another_place_marks_a_build`, `scenario_our_channel_has_no_noarch_packages`, `a_channel_with_a_credential_marks_a_build` | T14, T15 |
| D2 | A defective record is no preferred candidate, in each solve and in each explanation. | `Preferred::new`, whose `locked` each `CondaRoot` has, also the one of `find_holders` | `scenario_the_base_has_a_defective_build`, `scenario_a_named_environment_has_a_defective_build`, `the_reason_of_a_move_does_not_count_a_defective_build` | K10, T16 |
| D3 | The same version takes its place: the base, else the highest build of the channel. | `Preferred::new`, `corrections` | `scenario_the_project_has_an_earlier_install` | X15 |
| D4 | No package of the base, conda or wheel, is lost only because of a defect of the base, also when the project has the correction already. The solve stops, and the text names the defect. | `without_defects` (`solve/mod.rs`), `Packages::lost`, `Preferred::new` | `scenario_the_correction_cannot_install`, `scenario_no_package_of_the_base_leaves_for_a_defect`, `scenario_a_package_of_the_base_excludes_the_correction`, `scenario_no_wheel_of_the_base_leaves_for_a_defect`, `a_correction_does_not_move_r`, `scenario_a_request_excludes_the_correction_that_the_project_has`, `scenario_a_request_excludes_the_correction` | X14, K2, K27 |
| D5 | The reference of a loss is the solve with the defective archives, and the base when this one does not solve. A loss or a move that the reference has too comes from a request and does not stop. | the first solve in `without_defects`, `Packages::lost`, `is_other_build` (`solve/defective.rs`) | `scenario_the_corrections_change_the_version_of_a_request`, `scenario_a_request_moves_a_defective_package`, `a_request_moves_a_defective_package_and_a_wheel_of_the_base_stays`, `scenario_a_request_and_not_the_defect_drops_a_package`, `scenario_no_wheel_of_the_base_leaves_for_a_defect`, `a_wheel_takes_the_place_of_a_package_whose_correction_cannot_install`, `the_correction_replaces_a_wheel_of_the_base`, `scenario_a_request_solves_only_without_the_defective_package`, `a_request_excludes_a_package_that_the_project_built` | K17, X21, K21, K28 |
| D6 | What the reference keeps in the version of the base stays there before another package does: first `r-base` and the defective packages of the base, then the other ones. | `Packages::stay_first`, `settle_first` (`solve/explain.rs`) | `scenario_the_correction_moves_a_package_of_the_base`, `a_request_drops_a_package_and_the_correction_moves_another_one`, `a_request_moves_one_defective_package_and_the_other_one_keeps_its_version`, `a_request_moves_one_defective_package_and_its_correction_needs_another_one`, `a_request_moves_a_defective_package_and_a_wheel_of_the_base_stays`, `scenario_a_version_of_the_project_is_defective`, `a_defect_of_the_base_comes_before_one_of_the_project`, `a_package_of_first_that_did_not_move_costs_no_solve`, `scenario_a_request_solves_only_with_the_correction` | K1, K2, K11, T18, K21, K29 |
| D7 | The report names each marked archive of the active generation (of the base, for an environment that it does not have) whose place another archive takes, one time for each environment. No other archive comes. | `install lock` gives the active generation, and `corrected` (`solve/defective.rs`) compares it with the solution | `scenario_the_project_has_an_earlier_install`, `scenario_an_install_with_a_removal`, `scenario_a_removal_after_the_correction`, `scenario_a_correction_becomes_defective_during_an_install`, `scenario_a_removal_and_a_second_defect`, `scenario_a_new_base_and_a_defect`, `a_new_base_without_the_defective_package`, `a_wheel_takes_the_place_of_a_defective_package` | X16, X17, K5, X19, K20 |
| D8 | The reason decides nothing, is bounded in size and time, is one line without control characters, comes only from the host of the archive, and each text is requested one time. | `reasons`, `reason` (`solve/defective.rs`) | `a_reason_is_one_line_with_a_limit`, `silent_servers_share_one_timeout`, `a_reason_comes_only_from_the_host_of_the_archive`, `scenario_a_named_environment_has_a_defective_build` | X18, K7, K8, K9, K13, T17 |
| D9 | Without a mark: the same result, no new solve, and no request for a text. | `without_defects` solves one time when `defective` is empty | `scenario_no_mark_gives_no_request_for_a_text`, and the comparison with `main` | K16 |
| D10 | The correction loads before the generation becomes active, and the generation has its archive. | `packages_to_check` and `fetch_archives`, as for each new archive | `scenario_an_install_takes_the_correction` | |
| D11 | A message advises only an install that a solve proved. Without a request in the chain, a defect has no `suggestion`. When a conflict names two or more defective archives, it has no hint. A hint that moves a request to another place needs an environment that solves without it. | `hint`, `version_hint`, and `solves_without` (`solve/hint.rs`), `with_defects` (`solve/mod.rs`) | `scenario_the_correction_cannot_install`, `a_hint_names_a_version_that_solves_on_each_platform`, `scenario_the_corrections_of_two_packages_cannot_install`, `a_hint_for_another_place_needs_a_project_that_solves_without_the_request`, `a_defect_that_drops_many_r_packages_has_no_suggestion` | K3, K18, K22, X24, K30, K31 |
| D12 | A defect in the solve of the removals does not stop an install. The solve of the complete install decides. | `solve_removals` (`install/plan.rs`), `Installed::read` (`install/channels.rs`) | `scenario_a_removal_when_the_correction_cannot_install`, `scenario_a_request_excludes_the_correction` | K4, K19, X20 |

### Access

The index and the text are public. No caller, right, or owner changes.

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The index in the cache of the gateway | the URL of the subdir | the gateway | the cache headers of the channel, as today | as each new package of the channel |
| The text of the reason | none: `solve` keeps no copy | | | |

### Concurrency

| Pair | Result |
| --- | --- |
| Two installs of one project, and the mark comes between them | Each one solves with its own index. `activate` decides which generation wins, as today. |
| `plan` and `lock` of one install, and the mark comes between them | `lock` solves again with its own index, takes the correction, and reports it. |
| A publication and a solve | The text is in the channel before the mark. A solve with the old index sees no mark. |

### Limits

- When some archives are defective and the lost package is not one of them, the text names each defective archive, and not only the one that is the cause.

- When a correction cannot install and the project has a named environment, no request of one install ends the stop for `default`. The message says only that a newer base can solve it.
- A solve with a mark costs one more solve without explanations. A package of the base that the reference keeps and that the correction moves costs one solve, as each moved package does in `settle`.
- After a correction, each install solves two times, until a new base has the correction.
- A PyPI request moves no conda package, with and without a mark. Thus it can stop beside a correction that has another solution.
- The order knows no wheel. When two packages of the second group exclude each other, the order of their names decides which one moves, and a wheel can need the other one. Then the solve stops, although another choice exists.

### Questions

None now.
