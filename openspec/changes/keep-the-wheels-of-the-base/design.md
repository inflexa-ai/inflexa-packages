# Design

`ProjectSolver::env` solves as before. That is the **first solution**. A **copy** is a conda package of it that gives a Python package for which the environment had a wheel. With no copy, the first solution is the result.

With a copy, `solve` makes one conda record for each wheel that can stay (the name of the copy, the version of the wheel, the Python of the environment) and solves one more time. The conda solver prefers these records, and the pin of a wheel is a limit and not a requirement. The records leave the solution before the lock, and the PyPI solve gets each used wheel with the limits of its users. That is the **second solution**. One function, `is_not_worse`, compares the two, and it alone selects the result.

**The class of cases that no rule judges.** The rules judge the copies one time, in the first solution. The second solution can have a case that they did not see: another version of a package needs a build, a conda package gives the same Python package, or the search brings a new copy. No rule repairs such a case. The first solution counts, which is the one of `main`. Thus a gap of a rule costs the gain and never the environment.

One owner for each fact:

- What the wheels cost: the first solution. No rule guesses it.
- Which wheel can stay: `Wheels::new`.
- If a wheel can serve where the second solution uses it: `Wheel::bound`, for the two solutions.
- Which solution is the result: `is_not_worse`.

## Responsibility map

| Rule | Place | Test | Findings (#221 / #228) |
| --- | --- | --- | --- |
| G1. The first solution is the one of main. With no copy it is the result, with no more solves. When the first solve fails, its error is the result | `mod.rs`, `env_on_platform` | each scenario of `solve_local.rs` with no copy, `scenario_a_request_that_changes_openblas_to_openmp_stops`, and the logged requests | K7, K11 / |
| G2a. The conda package stays when a user is no Python package, or needs more than a version, for example a build | `gives_way.rs`, `Need::bound`, and `wheels.rs`, `Wheel::bound` | `scenario_a_package_needs_the_conda_package_itself` | W3 / K2 |
| G2b. It stays when it is compiled and a compiled package needs it. The two can be linked to one library, and the wheel has its own copy of it, in its own version. A limit in `constrains` is no need: `pandas` limits `pyarrow` so | `wheels.rs`, `Wheel::bound` | `scenario_a_compiled_package_needs_the_library_of_a_conda_package`, `scenario_a_compiled_package_only_limits_a_conda_package` | K1 / K1 |
| G2c. It stays when a requested package does not permit the version of the wheel | `wheels.rs`, `Wheels::new` | `a_wheel_that_a_request_excludes_is_not_in_the_second_solve`, `scenario_a_conda_package_excludes_a_wheel_of_the_base`, `scenario_a_wheel_is_too_old_for_a_package_without_a_request` | W11 / |
| G2d. It stays when the wheel is too new for a user that stays: a limit of the user excludes the version and names no higher one. A copy that leaves for its wheel is no user | `wheels.rs`, `is_too_new`, and the loop of `Wheels::new` | `scenario_a_wheel_is_too_new_for_a_package`, `scenario_a_conda_package_that_comes_back_excludes_another_wheel`, `scenario_a_conda_package_that_leaves_needs_nothing` | K3 / K2, K11 |
| G2e. Only a conda package with exactly one Python package is a copy, and only when `conda_names` leads back to it. When another conda package of the second solution gives the Python package of a used wheel, the first solution counts | `wheels.rs`, `Wheels::new` and `used_in` | `scenario_a_conda_package_gives_more_than_the_wheel`, `scenario_the_list_of_names_does_not_know_the_conda_package`, `scenario_another_conda_package_gives_the_wheel_of_the_base` | W10 / A8 |
| G2f. Each copy is judged alone, one time. One wheel that cannot stay in the first solution does not take another one with it. One that cannot serve in the second solution does, and the first solution counts | `wheels.rs`, `Wheels::new` and `used_in` | `scenario_one_wheel_stays_and_another_one_leaves`, `scenario_a_wheel_is_too_new_for_a_package`, `scenario_a_conda_package_of_the_base_comes_back_in_place_of_a_wheel` | K4 / K2, K5, K7 |
| G3. No request, of conda or of PyPI, has a lower version than in the first solution. The version that the environment had is not lower for a PyPI request, because `solve` also keeps it without a conda request | `wheels.rs`, `is_not_lower`, and `conda.rs`, `not_lower` (the version and the build number) | `scenario_a_wheel_of_the_base_costs_a_request_its_newest_version`, `scenario_a_kept_wheel_costs_a_pypi_request_its_version`, `scenario_a_pypi_request_names_the_wheel_that_a_conda_package_uses`, `scenario_a_pypi_request_names_the_wheel_of_an_earlier_conda_request` | W11, K9 / K4, K17 |
| G4. The second solution can only win. An error of any kind, a drop, or a limit gives the first solution. Each package of the base and of the project that the first solution has is there: in the same version if the first one keeps it, and else not below the two versions. The base and the project are compared apart, each one by package and by Python package | `mod.rs`, `env_on_platform`, `conda.rs`, `with_limit` and `until`, and `wheels.rs`, `keeps` and `is_not_worse` | `scenario_the_second_solve_has_an_error`, `scenario_only_the_conda_package_solves_with_a_pypi_request`, `the_second_solve_ends_at_each_of_its_limits`, `the_second_solution_keeps_what_the_first_one_keeps`, `the_version_of_the_project_does_not_hide_the_one_of_the_base`, `scenario_a_wheel_puts_no_package_of_the_base_below_its_version` | K2, C44, T43 / K3, K8, K19, A6 |
| G5. The wheels are the ones of the environment before the install: of the project, else of the base. A package that the project has from conda is no wheel. When the first solution has another minor version of Python, no wheel is a candidate | `wheels.rs`, `Before::wheels` and `Wheels::new` | `scenario_a_conda_package_uses_a_wheel_of_an_earlier_install`, `scenario_a_conda_package_of_an_earlier_install_stays_in_place_of_a_wheel`, `scenario_a_request_moves_python_and_a_wheel_has_a_conda_user` | K5, C42, C43, T42, W5 |
| G6. The conda name comes from the record of the copy. Thus a library with the name of a wheel is no copy | `pypi.rs`, `pypi_names`, in `Wheels::new` | `scenario_a_library_has_the_name_of_a_wheel_of_the_base` | K6, W4 |
| G7. The PyPI solve keeps each used wheel, and moves it only in the limits of its users. It runs when a wheel is used, also with no wheel of the base and no PyPI request | `pypi.rs`, `solve_pypi` and `used_wheels` of `PypiRoot` | `scenario_a_pypi_request_obeys_the_users_of_a_wheel`, `scenario_a_removal_keeps_a_wheel_that_a_conda_package_uses` | W6, C46 / A5 |
| G8. The result names each package that nobody requested and that is older than in the first solution, except one that keeps its version. A Python package counts as one package, from conda or from PyPI | `wheels.rs`, `Comparison::older` and `holding` | `scenario_a_wheel_is_too_old_for_a_package_without_a_request`, `a_package_of_the_project_that_gets_older_is_named`, `a_package_that_gets_older_in_another_source_is_named`, `a_wheel_with_two_conda_packages_is_named_once`, `scenario_a_package_that_is_older_because_of_a_wheel_is_named` | the answer of 2027-01-01 / K12, A9 |
| G9. `needed_by` of a copy has only the requests that need the conda package itself | `replaced.rs`, `deciding` | `scenario_each_request_that_brings_the_conda_package_is_named`, `scenario_a_package_needs_the_conda_package_itself` | K8, K10, W8 |
| G10. A removal knows that a conda package needs a wheel. The wheel is not the package of this conda name: only the requirements of conda packages use it | `removed.rs`, `Packages::nodes` | `scenario_a_conda_package_needs_a_wheel`, `scenario_a_removed_library_has_the_name_of_a_wheel` | T44, W9 / K6, A7 |
| G11. A trial (a hint, a search for a newer version) uses the first solution only: after G3 and G4, its answer is also true for the second one | `mod.rs`, `env_on_platform` (`explains`) | `scenario_the_trial_of_a_newer_version_has_no_wheel` | |

Access: no change. The records of the wheels have the scheme `wheel:`, no step downloads one, and no lock has one.

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The records of `Wheels` | The conda name | `Wheels::new`, from the first solution, the lock of the project, and the base | None: no record changes after `Wheels::new` | One environment on one platform in one solve |

| At the same time | Result |
| --- | --- |
| Two installs in one project | No change: each one solves in its own folder, and the second `activate` fails |
| `plan` and `lock` of one install | They solve one time each. The same channels give the same lock, because the limit of G4 is a count. The net of 60 s is the one exception: then the lock of `lock` counts |
| A channel or PyPI that changes, or an error of the network in only one of the two | The lock of `lock` counts, as before. Its result names its own moves |

## The limit of G4

A limit in seconds gives one lock on a fast machine and another one on a slow machine, also between `plan` and `lock`. Thus the limit is the count of the conda solves of the second solution.

Of 69 packages of conda-forge, each second solution had one solve, except three of them: 4, 5, and 151 (`cherab-nagdis`, 58 s). The limit is 20. The solves that only explain a move to a person count too, because `settle` makes them in one pass with the other ones. `sardana` has an error in its second solve, and its time is the one of before.

`rattler_solve` takes only a time for one solve, and the requests to PyPI have no count. 60 s is the net for the complete second solution.

## Limits

- A later install pays the second solve again, because the conda packages that use wheels still ask for the copies.
- When the first solution drops a package of the base, the second solve drops none, thus it can fail, and the copies stay.
- A request that main cannot solve fails as before, also when it would solve with the wheels (3 of the 60 of the sample).
- The wheel has what its project puts into it. Conda `dask` also brings `bokeh`. A conda package that needs such a part and does not name it does not find it. The check of the install loads each new package.
- When the net of 60 s ends one of the second solves of `plan` and `lock`, and not the other one, the two locks differ. The lock of `lock` counts.
- A compiled package that needs a compiled conda package gets it, also when the two share no library: the metadata does not say it. The wheel then leaves, as before.
- After an earlier install replaced a conda package of the base with a wheel, a removal of this request brings the conda package back, and no wheel stays in that install.
- `>22.4` names no higher version than the wheel `22.4`, thus this wheel counts as too new and the conda package stays.
- No rule limits how old a package without a request can get. `older` names it, and the check of the install loads it.
- The trial of a tool uses the R of the first solution of `default`. The second solution can have another R only when the first one moves the R of the base, and never one below it.
- A removal does not bring back a wheel of the base while a conda package needs the conda package that took its place.

## Answers of 2027-01-01

1. The limit of G4 is a count, with a time only as a net.
2. When a kept wheel holds a PyPI request for another package at a lower version, the first solution is the result, with all its copies. A PyPI request for the wheel itself keeps the version of the environment.
3. `older` has one more field, `because`: the wheels, or null for a request.
4. What the rules cannot judge gives the first solution. No finding gets a rule of its own.
