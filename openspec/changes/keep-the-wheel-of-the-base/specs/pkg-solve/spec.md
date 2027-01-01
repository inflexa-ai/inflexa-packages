## ADDED Requirements

### Requirement: A conda package uses a wheel that the environment has
The conda solve of `default` and of each named environment SHALL have each wheel of the project and of the base as a package with the conda names and the version of the wheel, which needs the minor version of the Python of that environment. Two conda names of one wheel are two such packages. The version of such a package SHALL be a base version of the conda solve: Tier 1 pins it, and Tier 2 does not. No pin SHALL make an environment need such a package. A conda package that needs the name and permits the version then uses the wheel, and `solve` SHALL put no conda package of that name into the lock. The requirements of the conda packages on the wheel SHALL be limits of the PyPI solve, and the PyPI solve SHALL keep the wheel in the environment.

The conda package SHALL take the place of the wheel, as in the requirement of a base package that changes its source, when one of these is true:
1. A conda package of the solution does not permit the version of the wheel.
2. A conda request of the environment names the package.
3. A package that is not a Python package needs it, or a requirement on it is more than a version, for example a build. The conda package SHALL then have the version of the wheel, if the solve permits it.
4. Another conda package of the solution gives the same Python package.
5. The PyPI solve has a conflict with the wheels that the conda packages use. `solve` SHALL then solve the environment again with no wheel in the conda solve.
6. The wheels cost a conda request a newer version. When the solution with the wheels has an older version or build of a conda request than a candidate of the request, `solve` SHALL do one conda solve with no wheel. When this solve gives a newer version of a conda request, `solve` SHALL solve the environment with no wheel, and this solution SHALL be the result. When it is a conflict, the solution with the wheels SHALL be the result.

A name SHALL have no such package when conda gives the name in the base or in the project, and when the channels have packages of this name and none of them depends on `python` or `python_abi`. The conda package `igraph` is a C library, and the wheel `igraph` is not that library.

#### Scenario: A conda package uses a wheel of the base
- **WHEN** the base has the wheels `docs 22.4` and `book`, which needs `docs <23`, the channel has `docs 23.2`, and a conda request of `default` or of a named environment needs `docs >=20`
- **THEN** the environment has the wheel `docs 22.4`, the wheel `book`, and no conda package `docs`, and `moved` is empty

#### Scenario: A conda package excludes a wheel of the base
- **WHEN** the conda request needs `docs >=23`
- **THEN** the environment has the conda package `docs 23.2`, and `moved` has one entry for `docs`, from `pypi` to `conda`

#### Scenario: A library has the name of a wheel of the base
- **WHEN** the base has the wheel `graph 0.10`, the packages `graph` of the channel do not depend on Python, and a conda request needs `graph`
- **THEN** the environment has the library `graph` of conda in the version that the solve gives without the wheel, and also the wheel, and `moved` is empty

#### Scenario: A wheel of the base costs a request its newest version
- **WHEN** the version `2.0` of a conda request needs `docs >=23`, its version `1.0` needs `docs`, and the request has no version or `>=1.0`
- **THEN** the environment of the request, `default` or a named one, has the version `2.0`, and `moved` has an entry for `docs`, from `pypi` to `conda`
- **WHEN** the request is `<2`
- **THEN** the environment has the version `1.0`, and `moved` is empty

#### Scenario: The move of a wheel gives no newer version
- **WHEN** the version `2.0` of the request needs a package that no channel has, or a PyPI request excludes the conda package `docs` that `2.0` needs
- **THEN** the environment has the version `1.0` and the wheel `docs 22.4`, `moved` is empty, and `older` names `2.0`

#### Scenario: A package needs the conda package itself
- **WHEN** a conda request that is no Python package needs `docs`, or a Python package needs a build of `docs`
- **THEN** the environment has the conda package `docs 22.4`, and no wheel `docs`

#### Scenario: Another conda package gives the wheel of the base
- **WHEN** the base has the wheel `seaborn`, and a conda request needs `seaborn` and a build of `seaborn-base`, which gives the same Python package
- **THEN** the environment has the two conda packages and no wheel `seaborn`

#### Scenario: A PyPI request obeys the users of a wheel
- **WHEN** a conda request needs `docs >=20`, and a PyPI request needs `docs <22`
- **THEN** the environment has the wheel `docs` in a version that the two permit

#### Scenario: A request moves Python and a wheel has a conda user
- **WHEN** the base has Python 3.12, and the conda requests are `python 3.13.*` and a package that needs `docs`
- **THEN** the environment has the conda package `docs 22.4`

#### Scenario: Only the conda package solves with a PyPI request
- **WHEN** a conda request needs `docs`, and a PyPI request needs a version of `docs` that only conda has
- **THEN** `solve` exits `0`, and the environment has the conda package `docs`

## MODIFIED Requirements

### Requirement: A Python package comes from conda or from PyPI, and never from the two
When a conda package of a solution gives a Python package, `inflexa-pkg solve` SHALL put no wheel of that package into the same environment. When a PyPI request replaces the conda package, the environment SHALL have the wheel and not the conda package. These sources decide the Python packages of a conda package:
1. The PyPI names in its metadata (`purls`) in the lock or in the repodata. Metadata with an empty `purls` SHALL give no Python package. Only a package with no `purls` SHALL use the next sources.
2. The names of its row in the list of the repository, and also the name of the conda package itself when it depends on `python` or `python_abi`. A row SHALL only add names: PyPI can have one project under two names (`cvxpy` and `cvxpy-base`), and the metadata of the conda archive has only one of them.

`solve` SHALL read the list from the binary, with no network request. The list SHALL state its source and its date. For each conda package of `pixi.lock` that has PyPI names, source 2 SHALL give each name of source 1, and no other name than the one of the conda package. A test SHALL compare them, and it SHALL name each package that the source of the list does not know.

`inflexa-catalog conda-names` SHALL write the list. A package SHALL have a row only when it gives another name than its own. Each row SHALL have the names of one archive of the package on `linux-64`, `linux-aarch64`, or `noarch`: the first one whose names the source knows, of the five newest by the time of the build and then by the file name. When the source knows none of the five, the package SHALL have no row, and the command SHALL name it on stderr. When that archive has more than one name, a name SHALL stay out of the row when the channel has a conda package of that name now, and the map of all versions gives the name to it. An error of the source SHALL stop the command, and the list SHALL stay as it was.

#### Scenario: A conda package with another Python name replaces the wheel
- **WHEN** the base has the wheel `msgpack`, and `[dependencies]` requests `msgpack-python`, which has no PyPI names in its metadata
- **THEN** the solution has `msgpack-python` from conda and no wheel `msgpack`

#### Scenario: A package that PyPI has under two names replaces the wheel of its own name
- **WHEN** the base has the wheel `cvxpy-base`, and `[dependencies]` requests a conda package that needs `cvxpy-base`, whose row has only `cvxpy`
- **THEN** the solution has `cvxpy-base` from conda and no wheel `cvxpy-base`

#### Scenario: The metadata of a package wins over the list
- **WHEN** a conda record has PyPI names in its metadata, and the list has other names for that package
- **THEN** the names of the metadata count

#### Scenario: A vendored copy is not in a row
- **WHEN** the newest archive of `flit-core` holds the Python packages `flit-core` and `tomli`, and the conda package `tomli` gives `tomli`
- **THEN** the row of `flit-core` does not have `tomli`

#### Scenario: A name of an older version is not in a row
- **WHEN** the names of all versions of `jupyter-sphinx` have `fastjsonschema`, and its newest archive gives only `jupyter-sphinx`
- **THEN** `jupyter-sphinx` has no row, and `solve` keeps a wheel `fastjsonschema` beside it

#### Scenario: An error of the source keeps the list
- **WHEN** the source answers a request of `inflexa-catalog conda-names` with HTTP 500
- **THEN** the command fails, and the list does not change

### Requirement: A request that changes openblas to its OpenMP build stops
A forked R process crashes after a BLAS call with the OpenMP build of `libopenblas`, and R exits with code 0. When `default` of the base has a `libopenblas` build that starts with `pthreads`, and the conda solution of `default` or of a named environment has one that starts with `openmp`, `inflexa-pkg solve` SHALL fail with exit code `3` and the outcome `conflict`, and SHALL write no lock. The trial solve of a hint SHALL fail in the same way.

`chain` SHALL hold the first conda request that needs a package with a requirement on another build of `libopenblas` than the one of the base, and SHALL be empty when no request needs such a package. No trial solve makes this chain minimal. `reason` SHALL name each request that needs such a package, that package, and its requirement. For each of these requests, `reason` SHALL name the first Python package on the path from the request to that package, when there is one, and the PyPI package that can replace it, with the section for PyPI requests of that environment.

`suggestion` SHALL be `replace-or-remove`, also when the request has an exact pin, and null when the chain is empty. When `reason` names a Python package, the hint SHALL be null, because Python of the environment does not see a library of `tools`. Else the rules of Tier 4 decide the hint.

#### Scenario: A request for pytorch from conda stops
- **WHEN** the base has the pthreads build of `libopenblas`, and `[dependencies]` requests `pytorch`, which needs `libtorch`, which permits only the OpenMP build
- **THEN** `solve --json` exits `3`, `chain` holds `pytorch`, `reason` names `pytorch`, `libtorch`, `torch`, and `[pypi-dependencies]`, and no lock exists

#### Scenario: A request that needs pytorch stops in a named environment
- **WHEN** `[envs.deep.dependencies]` requests `pytorch-cpu`, which needs `pytorch` and does not need Python itself
- **THEN** `solve --json` exits `3`, `reason` names `pytorch-cpu`, `pytorch`, and `libtorch`, and `[envs.deep.pypi-dependencies]`

#### Scenario: A package that needs pytorch and gives no Python package
- **WHEN** `[dependencies]` requests `pytorch-cpu`, which needs `pytorch` and does not need Python itself
- **THEN** `solve --json` exits `3`, `reason` names `torch` for `pytorch` in `[pypi-dependencies]`, and `hint` is null

#### Scenario: A tool with the OpenMP build can go into tools
- **WHEN** `[dependencies]` requests `plumed`, which permits only the OpenMP build and gives no Python package, and `tools` solves with it
- **THEN** `hint` names `[tools.dependencies]`

#### Scenario: No hint leads to the OpenMP build
- **WHEN** `[dependencies]` requests `pytorch` and `torch-legacy`, which conflict, and only `pytorch` changes the build of `libopenblas`
- **THEN** `hint` names `torch-legacy` for an environment of its own, and not `pytorch`

#### Scenario: A base with the OpenMP build does not stop
- **WHEN** the base has the OpenMP build of `libopenblas`, and the solution has it too
- **THEN** `solve` succeeds

### Requirement: A replaced package names the requests that bring its conda package
For a wheel that a conda package replaces, `needed_by` SHALL hold the conda requests that lead to that package through the dependencies of the solution, and `reason` SHALL give the dependencies on the way. When a package on the way has a version in the base, and some of the requirements on it exclude that version, only these requirements count. When none excludes the version of a wheel of the base, only the requests that name the package and the requirements that need the conda package itself count, if there is one. At a conda package of the base that moved, the conda requests in `needed_by` of its move count. A conda package of the base with the same version and another build leads to each package of the solution that the requirements of its build in the base exclude. When there is none, `needed_by` SHALL hold each conda request, and `reason` SHALL say that the build does not tell the cause. `needed_by` can hold one request too many. When no way leads to a request, `needed_by` SHALL hold each conda request of the environment. `suggestion` and `pin` SHALL be null.

When the version is lower than the one of the wheel, no requirement on the package excludes the version of the wheel, and `needed_by` does not have each conda request of the environment, `needed_by` SHALL also hold a minimal set of the conda requests that cannot solve with the version of the wheel or a newer one, and `reason` SHALL have the derivation. The same counts for each package on the way. When the solver gives no such set, `reason` SHALL say that the requests bring the package, and that a different request or a package of the base can hold its version down. The solves for this SHALL have a limit for one run of `solve` and for one install. The limit or an error of these solves SHALL change neither the lock nor the exit code. `solve` SHALL run no other solve for these entries.

#### Scenario: Only the request that excludes the base version is named
- **WHEN** one conda request needs an older version of a replaced package, and a second conda request needs the same package and permits its base version
- **THEN** `needed_by` holds exactly the first request

#### Scenario: A request that holds the version down is named
- **WHEN** the base has the wheel `numcodecs 0.17.1`, the conda requests are `numcodecs` and `numpy <2`, and each `numcodecs` from `0.17.1` on needs `numpy >=2`
- **THEN** `needed_by` of `numcodecs` holds the two requests, and holds only `numcodecs` without the request `numpy <2`

#### Scenario: Another build of a package of the base brings the conda package
- **WHEN** the conda requests are `python 3.13.*`, `numlib <2`, and `tool`, and the build of `store` in the base needs `numlib >=2` and its other build needs a conda package that replaces a wheel
- **THEN** `needed_by` of the replaced package holds `numlib <2`, and not `python` and `tool`

#### Scenario: An old version brings another package
- **WHEN** a conda request holds a replaced package down, and only its old version needs another conda package that replaces a wheel
- **THEN** `needed_by` of the two replaced packages holds that request

#### Scenario: The solver does not find what holds the version down
- **WHEN** a package of the base holds the version down, or the limit of the solves is reached
- **THEN** `solve` exits `0`, `needed_by` holds the request that brings the package, and `reason` says that a different request or a package of the base can hold its version down

#### Scenario: A package of the base that moved brings the conda package
- **WHEN** a conda request moves a conda package of the base, and the new version of that package needs a conda package that replaces a wheel
- **THEN** `needed_by` of the replaced package holds the conda request
