# Design

`Wheels` makes one record of conda for each wheel. The solver sees it as a candidate and prefers it, and the Tier 1 pin of its version is a limit and not a requirement. After the solve, `used_in` takes the records out of the solution. Thus no lock has one, and the PyPI solve gets the used wheels with the limits of their users.

One fact decides where a Python package comes from: the conda solution that `ProjectSolver::env_on_platform` selects. `env_with` gives the solution for a set of wheels. Each pass of its loop takes at least one wheel away from the solver, or all of them, thus the loop ends. `env_on_platform` calls it with the wheels, and one more time without them when only that gives a newer version of a conda request (W11).

| Rule | Place | Test |
| --- | --- | --- |
| W1. A wheel stays when each conda package that needs it permits its version | `wheels.rs`, `Wheels::new` and `used_in`, `conda.rs`, `CondaRoot::resolve` | `scenario_a_conda_package_uses_a_wheel_of_the_base` |
| W2. Else the conda package takes its place, and `moved` names it | `conda.rs`, `settle`, and `replaced.rs`, `CondaChanges::moves` | `scenario_a_conda_package_excludes_a_wheel_of_the_base` |
| W3. A package that is no Python package, or that needs a build, gets the conda package, in the version of the wheel | `gives_way.rs`, `Need::bound`, and `mod.rs`, `env_with` | `scenario_a_package_needs_the_conda_package_itself` |
| W10. No Python package comes from the two sources | `wheels.rs`, `used_in` | `scenario_another_conda_package_gives_the_wheel_of_the_base` |
| W4. A wheel is no library of the same name | `wheels.rs`, `of_libraries` and `Wheels::new` | `scenario_a_library_has_the_name_of_a_wheel_of_the_base` |
| W5. A wheel is for the minor version of its Python | `wheels.rs`, `record` | `scenario_a_request_moves_python_and_a_wheel_has_a_conda_user` |
| W6. PyPI keeps a used wheel, and moves it only in the limits of its users | `pypi.rs`, `PypiRoot` | `scenario_a_pypi_request_obeys_the_users_of_a_wheel` |
| W7. A solve that works without the wheels works with them too | `mod.rs`, `env_with` | `scenario_only_the_conda_package_solves_with_a_pypi_request` |
| W8. `needed_by` of a replaced wheel has only the requests that need the conda package | `replaced.rs`, `deciding` | `scenario_each_request_that_brings_the_conda_package_is_named` |
| W9. A removal knows that a conda package needs a wheel | `removed.rs`, `Packages::new` | `scenario_a_conda_package_needs_a_wheel` |
| W11. No wheel costs a conda request a newer version. The base stays when that costs the person nothing | `mod.rs`, `env_on_platform` | `scenario_a_wheel_of_the_base_costs_a_request_its_newest_version`, `scenario_the_move_of_a_wheel_gives_no_newer_version` |

| Copy | Key | Writer | Life |
| --- | --- | --- | --- |
| The records of `Wheels` | The conda name | `Wheels::new`, from the base lock and the last lock of the project | One environment on one platform in one solve |

W4 has real cases in the base: the wheels `igraph` and `symengine` have the names of a C library and of a C++ library in conda. The channel decides, because the list of names does not tell what is a library.

W11 has a real case: `bioservices` 1.16.1 excludes the wheel `setuptools` 84.2.1. With the wheel, the solver gave 1.11.2, which imports `pkg_resources` and does not load. The conda packages of the base still hold a request at an older version, as before, and `older` names it.

Limits:

- W11 compares only the versions of conda requests. A PyPI request can get another version in the solution without the wheels, as before the change.
- A conda request for the name of a wheel gives the conda package, as before.
- The wheel has what its project puts into it. Conda `dask` also brings `bokeh` and `lz4`, and the wheel `dask` does not. A conda package that needs such a part and does not name it does not find it. The replacement of a conda package by a wheel has the same limit, and the check of the install loads each new package.
- `constrains` of a wheel does not exist, thus its requirements count only in the PyPI solve. A conflict there gives the solve without the wheels (W7).
