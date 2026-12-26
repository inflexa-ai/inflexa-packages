## Context

`plan` reads `project.toml` of the active generation, adds the requests of the run, and solves. `lock` solves again with the archives of the build. Each of the two reads `Installed` (`install/channels.rs`): the packages that the active generation has and the base does not have. The solver prefers these packages to the ones of the base.

A probe with the real binary took three requests out of `project.toml` of `gen-1`, and then ran an install of another package:

| `gen-1` | Base | `gen-2` without the request |
| --- | --- | --- |
| `lib` 2.0, from the request `lib >=2` | `lib` 1.0 | `lib` 1.0 of the base: correct |
| `blas` 1.0, build `omp`, which only the removed `torch` needs | `blas` 1.0, build `pth` | `blas` 1.0, build `omp`: **wrong** |
| `r-demo` 1.0, a fork of GitHub | `r-demo` 1.0 | the fork: **wrong** |

The solver pins the version of each base package, thus another version goes back alone. It does not pin the archive, thus the preference for the active generation keeps another archive of the same version, with no message. The second row is the real case of `pytorch` and `libopenblas`: `solve` stops each install whose solution has the OpenMP build (PR #112). Without a rule for this, `--remove pytorch` leads to the same stop again, and there is no way out.

## Goals / Non-Goals

**Goals:** the lines of "Done" of the issue, and no package that leaves, stays, or comes back in silence.

**Non-Goals:**

- To edit or delete an older generation, and to go back to one.
- To delete a named environment. After its last request leaves, it stays and is equal to the base.
- To name `--remove` in the text of a conflict. `solve/` belongs to another change. The README names it.
- To change what the solver prefers. An install without `--remove` changes only in one point: it keeps more packages of the project (decision 8).

## Decisions

**1. `--remove <name>` is one more request of `plan`.** `ProjectFile` finds the name in the project of the active generation, before a new request goes in. Without `--env`, it looks in `[dependencies]`, `[pypi-dependencies]`, and `[tools.dependencies]`. With `--env`, it looks in the two sections of that environment. A conda name compares in its normalized form, and a PyPI name in the form of PEP 503. An R package has its conda name, `r-<name>`. All lookups see the project before the first removal. Then the new requests go in, thus `--remove X --pypi X` replaces the source in one install.

**2. The refusals are usage errors (exit `2`), before the solve.** Each one lists the requests in the form of the command line, for example `--env legacy --conda 'pandas ==1.5.3'`, thus the person can copy the name.

**3. More than one section.** After `--conda X` and then `--pypi X`, the project has the two requests. This is the case of the issue, and a refusal alone has no way out. Thus the name can have its section as a prefix: `--remove conda:X`, `--remove pypi:X`, or `--remove tool:X`. The refusal gives these words. No conda name and no PyPI name has a `:`. Not chosen: to remove each of them, because the issue asks for a stop, and `tools` and `default` are different places.

**4. `plan.json` has the removals, and it is the only owner.** `plan` writes `removed`: the environment, the section, and the name. `lock` and `activate` read it there. `project.toml` of the new generation has the requests that stay.

**5. A base package comes back as the archive of the base.** `Installed::of_active` applies one rule for the solve of the removals, and only in an environment that a removal names. It forgets a package of the active generation when the base has the same version of it, and one of these is true:

- The project did not build it.
- The removal lets go of it: the removal names it, or no request that stays needs it.

The solver then sees the base. When a request that stays needs the other archive (`pytorch` needs the OpenMP build), the solver takes it again, because the archive of the base does not solve. A fork that a request needs leaves only when a removal names it, because a version tells nothing about a fork. Only `plan` does this solve, and `lock` reads its result.

Not chosen: to forget each package of the environment. Then a package of an earlier install can move to a newer version, which the spec forbids. Not chosen: to forget only the packages that no request needs. `numpy` needs `libblas`, which needs `libopenblas`, thus the OpenMP build would stay.

**6. The removals solve first, then the new requests.** One install with `--remove A` and a new request gives the same as two installs: `--remove A`, and then the request. The code makes this true by its order. `plan` solves the project after all removals, and writes the lockfiles into `removals/` of the install. `Installed::read` then takes this state in place of the active generation, in `plan` and in `lock`. From there, an install has the code of an install without a removal. `Installed::read` drops each package that the base gives to its environment, because `custom-pkgs/` of a generation does not have it either. Thus the state is the one that a generation gives to the next install.

- All removals are one solve. After one removal of two, the project can be one that a new base refuses, although the final one is good.
- All new requests are one solve. Two new packages can need different versions of a third one.
- Without `--remove`, the first solve does not run, thus the lock does not change.

Not chosen: one solve, with a rule at each place that reads the state before the removal. This was the first design. Each review found a place without its rule: a removed package blocked a new request, then a build did not get it, and then a build got it in place of the package of a channel. With the real packages, `--remove r-testthat --cran ANN2` compiled `ANN2` with the fork of `testthat` that it removed.

The order has one cost. A new base can refuse two old requests, and an install removes one of them and requests the other one again, with the same text or another one. The project after the removals still has the second one, thus it does not solve. `plan` then tries the install with the removal of the replaced request too. If it solves, the message names this `--remove`. Not chosen: to take each replaced request out before the first solve. A replaced request would then lose the version that the project has, also when the new request permits it.

**7. `activate` tells what happened.** It compares the packages of the active generation with the ones of the new generation. `project-install.sh --json` prints only its result, thus the fields go there, and the text goes to stderr. A key is a section and a name, and a conda package also has the keys of the PyPI packages that it gives. Thus `graphviz` of conda and `graphviz` of PyPI are two packages, and `six` that moves from conda to PyPI is one.

- `removed`: each removed request, with its package in the new generation or null, `is_of_base`, and `needed_by`, the requests that need it, in the words that `--remove` takes. A package of the base has no archive in `custom-pkgs/`.
- `changed`: each package with another version, archive, or source. `lowered` of `lock` stays: it is a warning about packages that a build used, before the generation is active.
- `left`: each other package that the active generation has and the new one does not have. A script of the person can import such a package, although no request named it. This list is for each install, because a replaced request can have the same effect.

**8. `custom-pkgs/<env>/` has each archive that the base does not give to this environment.** The next install reads this folder as the answer to one question: which packages are of the project, and not of the base? Before, `fetch` left out an archive that any environment of the base has. The answer was then wrong for `pandas`, which `streamlit` brings into `tools` and which the base has in `default`. The next install forgot its version, with and without `--remove`. Now only the environment of the base counts that the environment starts from: `tools` for `tools`, and `default` for each other one. `fetch` and `Installed::read` use one function for it.

Not chosen: to drop these packages from the state after the removals, too. One install then equals two, but only because the two lose the version. A removal alone then moved `imageio` 2.38.2 to 2.39.0 after a new release of the base. Not chosen: a second file with the origin of each package. The folder has this fact already.

The cost is more archives in a project. For `--tool 'streamlit ==1.52.2' --tool csvtk`, it is 102 archives with 100 MB, for 64 archives with 78 MB before.

## Risks / Trade-offs

- A package that stays can change its build when a removal lets go of a build with the version of the base, and a channel has a newer build now. Its version stays.
- The packages that the project built come before each other channel of a named environment, also without a removal. Thus `--env <name> --remove X` does not let an older `X` of a channel in while `default` has its own `X`. The README names this limit.
- The text can be long after a change of the base, because `changed` is for each install.
- `needed_by` does not count a requirement of an extra, because the lock does not say which extras are active. When only an extra needs the package, the list is empty, and the text says that the package stays for the other packages.
- The solver, not the removal, decides between a wheel and a conda package. When a conda package that stays needs the conda `X`, it also gives the PyPI request `X`, as today. The result names it.

- A generation of an older release does not have the archives of decision 8. The first install on it can still move such a package. The result names it.
- After the removal of a fork, the solve of a removal alone can take another solution than the solve in `removals/`. In the first solve, the fork still hides the older versions of the channel. The packages obey all requests, and the result names each move. One of 840 random cases shows it.

## Responsibility map

The paths are in `crates/inflexa-pkg/src/`. The tests go into `crates/inflexa-pkg/tests/install.rs`, if the table names no other place.

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | A removed request is not in `project.toml` of the new generation, and each other request is there as before | `project.rs:279` | `scenario_a_request_leaves_the_project` | |
| R2 | `--remove` works alone, with new requests, more than one time, and with `--env` | `install/plan.rs:137` | `scenario_a_request_leaves_the_project`, `scenario_a_request_leaves_a_named_environment`, `all_removals_of_an_install_leave_in_one_solve`, `a_removal_is_the_way_out_when_a_new_base_refuses_an_old_request` | X4 |
| R3 | A name that is not a request of the place stops before the solve with exit `2`, lists the requests, and changes nothing. An absent environment is not made | `project.rs:348` | `scenario_a_name_that_is_no_request` | K6, K20, T1 |
| R4 | A name in more than one section stops in the same way, and the message gives the exact words for each section | `project.rs:348` | `scenario_a_name_in_two_sections` | |
| R5 | One install replaces `--conda X` with `--pypi X`, and the new generation has only the wheel | `install/plan.rs:137` | `scenario_another_source_for_a_package`, `scenario_a_conda_package_stays_for_another_one`, `a_dependency_that_comes_from_another_source_did_not_leave`, `scripts/project-install/test.sh` | |
| R6 | An R package that the project built leaves with its archive, and with the built dependencies that nothing else needs | `solve/conda.rs` (a package that no root needs is absent), `install/lock.rs:145` | `scenario_a_built_package_leaves`, `scripts/project-install/test.sh` | |
| R7 | A package that another request needs stays in its version, and the result names that request: a conda package and a wheel with one name are two, and a requirement of an extra, of another platform, or of another Python does not count | `solve/conda.rs` (the preference for the active generation), `install/removed.rs:229` | `scenario_another_request_needs_the_package`, `a_conda_package_and_a_wheel_with_one_name_are_two_packages`, `a_requirement_for_another_platform_or_python_does_not_count`, `a_request_that_needs_a_package_for_an_extra_only_is_not_named` | X3, X5, K4, K5, K16 |
| R8 | A package of the base comes back in the version of the base, also a base package that only the removed request moved or dropped | `solve/explain.rs:523` | `scenario_a_package_of_the_base_comes_back`, `a_wheel_of_the_base_comes_back` | |
| R9 | A package of the base comes back as the archive of the base when the version is equal: another build of a channel, and a fork | `install/channels.rs:327` | `scenario_an_archive_with_the_version_of_the_base`, `an_archive_of_the_tools_comes_back`, `a_removal_changes_only_its_environment` | K8 |
| R10 | A fork that a request needs and that no removal names does not change, also when a wheel with its name leaves, and a request that stays keeps the build that it needs | `install/channels.rs:285`, `install/channels.rs:327` | `scenario_a_fork_that_no_removal_names`, `the_removal_of_a_wheel_does_not_replace_a_fork_with_its_name`, `scenario_an_archive_with_the_version_of_the_base` | K22, X2, T2 |
| R11 | `plan` and `lock` decide the same about each package: the two start from the same state | `install/channels.rs:54` | the locks of the two steps in each test of R5 to R10 and of R15 | |
| R12 | No package leaves in silence: `activated` has `removed` and `left`, and stderr has the same. A package that only changes its source did not leave. A package that the last generation had too is not the new form of another one (`matplotlib` and `matplotlib-base`) | `install/removed.rs:221`, `install/removed.rs:282` | `scenario_a_built_package_leaves`, `scenario_another_request_needs_the_package`, `a_dependency_that_comes_from_another_source_did_not_leave`, `a_conda_package_of_the_base_comes_back_for_a_wheel`, `a_package_that_left_did_not_change_into_another_one_that_was_there`, `a_package_of_the_base_still_gives_the_name_of_a_request_that_left` | K2, K17 |
| R13 | No file of an older generation changes, and a refused or failed removal changes nothing | `install/activate.rs:104`, `install/plan.rs:114` | `scenario_a_request_leaves_the_project`, `scenario_a_name_that_is_no_request`, `scenario_a_name_in_two_sections`, `a_removal_that_does_not_solve_changes_nothing` | K9 |
| R14 | An environment without a request is a correct generation, equal to the base, also when the base has no `tools` | `install/plan.rs`, `install/removed.rs:282` | `scenario_the_last_request_leaves`, `the_last_tool_leaves_when_the_base_has_no_tools` | X1, K7 |
| R18 | `custom-pkgs/<env>/` has exactly the archives that the base does not give to this environment, thus each package of the project keeps its version, also after a removal, and after a new release of the base | `fetch.rs:338` | `a_later_install_keeps_a_package_that_the_base_has_for_another_environment`, `a_removal_keeps_a_package_that_a_new_base_has_for_another_environment`, `a_removed_request_leaves_its_version_to_the_package_that_needs_it`, `scenario_only_the_new_archives_are_downloaded` in `fetch.rs`, and `assert_same_locks`: a removal alone gives the packages of `removals/` | K37, K39, X38 |
| R15 | One install with removals and new requests gives the same as an install with the removals and then one with the new requests: each file of the generation, and each file that the builds get. All removals are one solve, and all new requests are one solve | `install/plan.rs:321`, `install/channels.rs:54`, `install/channels.rs:349` | `random_removals_with_new_requests_are_as_two_installs` in `random/removals.rs` compares the two for random projects. `activated` compares the two in each test that has a removal and a new request: `a_removed_package_does_not_block_a_new_request`, `a_dependency_that_the_project_built_for_a_removed_package_does_not_block`, `a_channel_gives_the_package_that_a_recipe_needs_in_place_of_a_removed_one`, `a_channel_replaces_a_removed_package_for_a_package_that_the_project_cannot_build`, `a_removed_package_of_a_channel_does_not_block_a_new_request`, `a_package_of_the_base_stays_after_the_removal_of_its_fork`, `a_package_that_the_base_lost_before_a_removal_explains_no_build`, `a_removed_fork_that_a_new_request_permits_leaves`, `a_build_gets_the_archive_of_a_removed_package_that_stays`, `a_build_gets_a_removed_package_that_only_its_host_needs`, `a_build_gets_the_package_of_a_channel_and_not_a_removed_fork`, `an_archive_of_the_other_environment_of_the_base_is_as_after_two_installs`, `scripts/project-install/test.sh` | K1, K18, K21, K24, K25, K28, K36, X17, X24, X25, X28 |
| R16 | When the project after the removals does not solve only because of an old request that the install replaces or repeats, the message names the command that works. Else it names no such command | `install/plan.rs:218`, `install/plan.rs:321` | `a_refused_request_that_a_new_one_replaces_must_leave_too`, `a_request_with_the_same_text_as_the_old_one_must_leave_too`, `the_hint_names_the_old_request_in_each_place` | K29, K36, K38 |
| R17 | No package changes in silence: `changed` has each other version, archive, and source, for conda and PyPI, and the text tells two archives with one file name apart | `install/removed.rs:282` | `a_package_that_goes_back_to_the_base_is_named`, `a_dependency_that_comes_from_another_source_did_not_leave`, `another_commit_with_the_same_version_is_a_change`, `the_text_names_the_new_package_when_its_name_is_another_one`, `a_removed_fork_that_a_new_request_permits_leaves` | K3, K19, K27, X19 |

Copies of the state:

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| `project.toml` of a generation | the generation | `plan` | never, the generation does not change | none |
| `removed` in `plan.json` | the id of the install | `plan` | the end of the install deletes the folder | none: `activate` refuses when another generation is active |
| `removals/` of the install: the lockfiles after the removals | the id of the install | `plan` | the end of the install deletes the folder | none: `activate` refuses when another generation is active |

Concurrency:

| Operation | At the same time | Result |
| --- | --- | --- |
| An install with `--remove` | another install from the same generation | the first `activate` wins, and the second one stops with "run this install again" (as today) |
| An install with `--remove` | a sandbox on the active generation | the sandbox sees no change |

Access: the command has no caller that is not the owner of the project folder, as today.

Decided (2026-12-26): a name can have the prefix `conda:`, `pypi:`, or `tool:` (decision 3), and an empty named environment stays (non-goal). There is no open question.
