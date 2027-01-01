## ADDED Requirements

### Requirement: A conda package uses a wheel that the environment has
`inflexa-pkg solve` SHALL first solve `default` and each named environment without the wheels. This is the first solution. Its error SHALL be the error of the environment. A copy is a conda package of the first solution that gives one Python package, and no other one, for which the environment had a wheel before the solve. The wheels are the ones of the last lock of the project, and then the ones of the base. A package that the project has from conda is no wheel. When there is no copy, the first solution SHALL be the result, with no other solve.

With a copy, `solve` SHALL solve the environment again with one package for each wheel that can stay, in the name of the copy and the version of the wheel. No lock SHALL have such a package. This is the second solution. The PyPI solve of it SHALL keep each wheel that a conda package uses, and SHALL move it only in the limits of these conda packages.

`solve` SHALL judge each copy alone, one time, in the first solution. The copy stays, and no wheel takes its place, when one of these is true:
1. A conda request names the copy.
2. A package that is no Python package needs the copy, or a requirement on it is more than a version, for example a build.
3. The copy is compiled, and a compiled package needs it. The two can be linked to one library, and the wheel has its own copy of this library. A limit in `constrains` is no need.
4. The package of a conda request does not permit the version of the wheel.
5. The wheel is too new: a package that stays excludes its version, and one of the limits that exclude it names no higher version. An older release of this package can permit the version only because nobody knew it.
6. The list of the names in conda and PyPI does not lead from the Python package back to the copy. A later removal finds the wheel only with this list.
7. The first solution has another minor version of Python than the environment had.

The second solution SHALL be the result only when each of these is true. Else the first solution SHALL be the result. Thus a case that no rule can judge gives the first solution, and no error or limit of the second solve SHALL change the exit code:
1. Each wheel can serve each conda package that uses it there, by the rules 2 and 3, and no other conda package gives its Python package.
2. No conda request has a lower version than in the first solution, or a lower build number of the same version. No PyPI request has a lower version, except the version that the environment had before the solve.
3. Each package of the base and of the project that the first solution has is there: in the same version when the first solution has it in the same version, and else not below the two versions. This SHALL also be true for each Python package, from conda or from PyPI.
4. The second solve drops no package of the base, has no error, and ends in its limit of conda solves. This limit SHALL be a count, because `plan` and `lock` solve apart and must give one lock on each machine. A limit of time SHALL only end a second solution that does not stop.

A trial solve, for a hint or for a newer version of a request, SHALL use only the first solution.

#### Scenario: A conda package uses a wheel of the base
- **WHEN** the base has the wheels `docs 22.4` and `book`, which needs `docs <23`, the channel has `docs 23.2`, and a conda request of `default` or of a named environment needs `docs >=20`
- **THEN** the environment has the wheels `docs 22.4` and `book` and no conda package `docs`, and `moved` is empty

#### Scenario: A conda package excludes a wheel of the base
- **WHEN** the conda request needs `docs >=23`
- **THEN** the environment has the conda package `docs 23.2`, and `moved` has one entry for `docs`, from `pypi` to `conda`

#### Scenario: A library has the name of a wheel of the base
- **WHEN** the base has the wheel `graph 0.10`, the packages `graph` of the channel do not depend on Python, and a conda request needs `graph`
- **THEN** the environment has the library `graph` of conda and the wheel `graph 0.10`, and `moved` is empty

#### Scenario: A wheel of the base costs a request its newest version
- **WHEN** the version `2.0` of a conda request needs `docs >=23`, its version `1.0` needs `docs`, and the request has no version or `>=1.0`
- **THEN** the environment has the version `2.0`, and `moved` has an entry for `docs`, from `pypi` to `conda`
- **WHEN** the request is `<2`
- **THEN** the environment has the version `1.0`, and `moved` is empty

#### Scenario: Another package holds the request down
- **WHEN** the version `2.0` of the request needs a package that no channel has, and its version `1.0` needs `docs`
- **THEN** the environment has the version `1.0` and the wheel `docs 22.4`, and `older` names `2.0` for the request, with a null `because`

#### Scenario: A package needs the conda package itself
- **WHEN** a conda request that is no Python package needs `docs`, or a Python package needs a build of `docs`, and another request needs only `docs`
- **THEN** the environment has the conda package `docs` and no wheel `docs`, and `needed_by` of its move holds only the first request

#### Scenario: A compiled package needs the library of a conda package
- **WHEN** the base has the wheel `docs`, and a compiled conda request needs the compiled conda package `docs`
- **THEN** the environment has the conda package `docs` and no wheel `docs`
- **WHEN** the request or the conda package `docs` is `noarch`
- **THEN** the environment has the wheel `docs`

#### Scenario: A compiled package only limits a conda package
- **WHEN** the base has the wheel `docs 22.4`, a `noarch` request needs the compiled conda package `docs`, and a compiled package of the solution has `docs >=20` in `constrains`
- **THEN** the environment has the wheel `docs 22.4`

#### Scenario: A conda package that comes back excludes another wheel
- **WHEN** the base has the wheels `web`, `tools 84.2`, and `book`, and a compiled request needs the three, of which only the conda package `web` is compiled, and it needs `tools <82`
- **THEN** the environment has the conda packages `web` and `tools`, and the wheel `book`

#### Scenario: A wheel puts no package of the base below its version
- **WHEN** the base has the wheels `web 2.1` and `tools 81.0`, a request needs a build of `web`, and the conda package `web 2.2` needs `tools >=84` and `web 1.0` needs `tools`
- **THEN** the environment has the conda packages `web 2.2` and `tools 84.2`

#### Scenario: Another conda package gives the wheel of the base
- **WHEN** the base has the wheel `dask`, and a conda request needs `dask` and a build of `dask-core`, which gives the same Python package
- **THEN** the environment has the two conda packages and no wheel `dask`

#### Scenario: A conda package gives more than the wheel
- **WHEN** the metadata of the conda package `docs` has the Python packages `docs` and `extra`, the base has only the wheel `docs`, and a conda request needs `docs`
- **THEN** the environment has the conda package `docs` and no wheel `docs`

#### Scenario: The list of names does not know the conda package
- **WHEN** the metadata of the conda package `docs-of-conda` has the Python package `docs`, the list of the names does not have it, the base has the wheel `docs`, and a conda request needs `docs-of-conda`
- **THEN** the environment has the conda package `docs-of-conda` and no wheel `docs`

#### Scenario: A conda package that leaves needs nothing
- **WHEN** the base has the wheels `docs` and `book`, a conda request needs the two, and the conda package `book` needs a build of `docs`
- **THEN** the environment has the wheels `docs` and `book`

#### Scenario: One wheel stays and another one leaves
- **WHEN** the base has the wheels `tools` and `book`, a conda request needs the two, and it excludes the version of `tools`, or `tools` is a conda request too
- **THEN** the environment has the conda package `tools` and the wheel `book`

#### Scenario: A wheel is too new for a package
- **WHEN** the base has the wheels `tools 84.2` and `book`, and a request needs `book` and `web`, whose version `2.1` needs `tools <82` and whose version `2.0` needs `tools`
- **THEN** the environment has `web 2.1`, a conda package `tools` that it permits, and the wheel `book`

#### Scenario: A wheel is too old for a package without a request
- **WHEN** a request needs `boto`, whose version `2.0` needs `docs >=23` and whose version `1.0` needs `docs`
- **THEN** the environment has `boto 1.0` and the wheel `docs 22.4`, `moved` is empty, and `older` names `boto`
- **WHEN** `boto` is the request
- **THEN** the environment has `boto 2.0` and the conda package `docs 23.2`

#### Scenario: A PyPI request obeys the users of a wheel
- **WHEN** a conda request needs `docs >=20,<22.7`, and a PyPI request needs `docs !=22.4`
- **THEN** the environment has the wheel `docs` in a version that the two permit

#### Scenario: Only the conda package solves with a PyPI request
- **WHEN** a conda request needs `docs`, and a PyPI request needs a version of `docs` that only conda has
- **THEN** `solve` exits `0`, and the environment has the conda package `docs`

#### Scenario: A kept wheel costs a PyPI request its version
- **WHEN** a conda request needs `docs`, and the version `2.0` of a PyPI request needs `docs >=23` and its version `1.0` does not
- **THEN** the environment has the version `2.0` and the conda package `docs 23.2`

#### Scenario: A PyPI request names the wheel that a conda package uses
- **WHEN** the base has the wheel `docs 22.4`, PyPI has `docs 23.2`, a PyPI request without a version names `docs`, and a conda request needs `docs`
- **THEN** the environment has the wheel `docs 22.4`, as without the conda request, and `older` names `23.2` for the PyPI request

#### Scenario: A request moves Python and a wheel has a conda user
- **WHEN** the base has Python 3.12, and the conda requests are `python 3.13.*` and a package that needs `docs`
- **THEN** the environment has the conda package `docs`

#### Scenario: The trial of a newer version has no wheel
- **WHEN** a conda request needs `docs`, and its newer version solves only when a package of the base moves
- **THEN** `older` has the request for the newer version, and a `solve` with this request gives that version and keeps the wheel `docs`

#### Scenario: The second solve has an error
- **WHEN** the index does not give the package list of the wheel, and only the second solve asks for it
- **THEN** `solve` exits `0` with the first solution

### Requirement: A package that is older because of a wheel is named
When the second solution is the result, `older` SHALL have an entry for each package that no request names and whose version is lower than in the first solution, where conda or PyPI can give a Python package. A package that keeps the version that the environment had SHALL have no entry. `newest` SHALL be its version in the first solution, and `because` SHALL have the wheels that the package of the first solution excludes, each one with the fields `name` and `version`. When it excludes no wheel itself, `because` SHALL have each wheel that a package of the first solution excludes, and when there is none, each wheel that the second solve has. Thus `because` is never empty. `request` and `hint` SHALL be null, `searched` SHALL be false, and no search SHALL run for the entry. `because` of an entry for a request SHALL be null. The line of the entry SHALL name the package, the two versions, and the wheels.

#### Scenario: The result names the wheel that holds a package
- **WHEN** a request needs `boto`, which has the version `1.0` in the result and `2.0` in the first solution, because `boto 2.0` excludes the wheel `docs 22.4`
- **THEN** `older` has one entry for `boto`, with the version `1.0`, the newest version `2.0`, and `docs` 22.4 in `because`

#### Scenario: A package of the project gets older
- **WHEN** the project has `kept 1.0` and `moved 1.0`, the first solution has the two in `2.0`, and the result has `kept 1.0` and `moved 0.9`
- **THEN** `older` has an entry for `moved` and none for `kept`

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
- **WHEN** the base has the wheel `cvxpy-base`, and `[dependencies]` requests `cvxpy`, which is no Python package and needs `cvxpy-base`, whose row has only `cvxpy`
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

### Requirement: A replaced package names the requests that bring its conda package
For a wheel that a conda package replaces, `needed_by` SHALL hold the conda requests that lead to that package through the dependencies of the solution, and `reason` SHALL give the dependencies on the way. When a package on the way has a version in the base, and some of the requirements on it exclude that version, only these requirements count. When none excludes the version of a wheel, only the requests that name the package and the requirements that need the conda package itself count, if there is one. At a conda package of the base that moved, the conda requests in `needed_by` of its move count. A conda package of the base with the same version and another build leads to each package of the solution that the requirements of its build in the base exclude. When there is none, `needed_by` SHALL hold each conda request, and `reason` SHALL say that the build does not tell the cause. `needed_by` can hold one request too many. When no way leads to a request, `needed_by` SHALL hold each conda request of the environment. `suggestion` and `pin` SHALL be null.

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
