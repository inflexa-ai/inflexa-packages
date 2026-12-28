# pkg-solve

## ADDED Requirements

### Requirement: A PyPI request replaces a conda package that only Python packages need
When a request of `[pypi-dependencies]` does not permit the version of the conda package that gives its Python package, `inflexa-pkg solve` SHALL take the wheel and leave the conda package out of the environment, when each of these is true:
1. The conda package is a Python package (it depends on `python` or `python_abi`), it gives this Python package only, and no other conda package of the solution gives it.
2. No request of the conda section of the environment names the conda package.
3. Each conda package of the solution that depends on it is a Python package.
4. Each requirement of a conda package on it (`depends` and `constrains`) is a name with or without a version, and PEP 440 can state this version. A requirement on a build, on a channel, or on `1.0|2.0` is not one of them.

A package that another PyPI request of the same solve replaces SHALL set no condition and no bound.

Each version of these requirements SHALL be a bound of the wheel, and also each requirement of a wheel of the base on this Python package, with a marker that is true for the platform and the extras of this wheel that a request or another wheel of the base asks for. A wheel of the base SHALL set no bound when a request does not permit its version, or when conda gives its package and no wheel replaces that conda package. When no version satisfies the request and the bounds, the request SHALL stop with a conflict (exit code `3`). The last line of `reason` SHALL then name each package whose bound permits no version of the request, and its requirement. When there is none, the line SHALL name each package whose bound excludes a part of the request.

When a condition is false, `solve` SHALL hold the version of the conda package, and the last line of `reason` SHALL name the condition: the package that needs the conda package, the other Python packages, or the conda request.

`moved` SHALL have one entry for each replaced package of the base, from the version of the base in `conda` to the version of the wheel in `pypi`, with the PyPI request in `needed_by`. No entry SHALL name a conda package that a wheel replaces as the new package, and such a package SHALL add no conda request to `needed_by`. A request without a version and a request that permits the version of the conda package SHALL replace nothing.

#### Scenario: A PyPI request replaces a conda package that nothing needs
- **WHEN** the base has the conda package `pybigwig 0.3.30`, no package needs it, and `[pypi-dependencies]` requests `pyBigWig ==0.3.24`, which PyPI has as a wheel
- **THEN** `solve --json` exits `0`, the environment has the wheel `0.3.24` and no conda package `pybigwig`, and `moved` has one entry from `0.3.30` of `conda` to `0.3.24` of `pypi` with the request in `needed_by`

#### Scenario: The requirement of another package is a bound
- **WHEN** the base has the conda packages `hmmlearn 0.3.3` and `macs3`, which needs `hmmlearn >=0.3.2`, and `[pypi-dependencies]` requests `hmmlearn <0.3.3`
- **THEN** the environment has the wheel `hmmlearn 0.3.2` and the conda package `macs3`

#### Scenario: Another package of the base needs the version of the base
- **WHEN** the same base gets the request `hmmlearn ==0.3.0`, or a wheel of the base needs `hmmlearn >=0.3.3` and the request is `hmmlearn ==0.3.2`
- **THEN** `solve --json` exits `3`, writes no lock, and the last line of `reason` names the package that needs `hmmlearn`, and its requirement

#### Scenario: A bound comes from an extra
- **WHEN** the wheel `viewer` of the base needs `zarr >=3` for its extra `plot`, another wheel of the base needs `viewer[plot]`, the base has the conda package `zarr 3.0`, and the request is `zarr ==2.0`
- **THEN** `solve --json` exits `3`, and the last line of `reason` names `viewer` and its requirement

#### Scenario: A bound has a part that is not a release number
- **WHEN** a wheel of the base needs `qdldl >=0.1.7.post0`, and the request is `qdldl ==0.1.7`
- **THEN** `solve --json` exits `3`, and the last line of `reason` names that wheel and its requirement

#### Scenario: A wheel replaces the conda copy of a wheel of the base
- **WHEN** the base has the wheel `free 1.0`, a conda request brings the conda package `free 3.0`, and the PyPI request is `free ==1.0`
- **THEN** the environment has the wheel `free 1.0` and no conda package `free`, and `moved` is empty
- **WHEN** the PyPI request is `free ==2.0`
- **THEN** `moved` has one entry, from `1.0` to `2.0` of `pypi`, with only the PyPI request in `needed_by`

#### Scenario: Something needs the conda package itself
- **WHEN** a package that is not a Python package needs the conda package, a requirement on it names a build, the conda package gives two Python packages, or `[dependencies]` requests it
- **THEN** `solve --json` exits `3`, and the last line of `reason` names the package, the other Python package, or the conda request

#### Scenario: Two requests replace a package and the one that it needs
- **WHEN** the conda package `numba` needs `llvmlite >=0.50,<0.51`, and `[pypi-dependencies]` requests an older version of each one
- **THEN** the environment has the two wheels and none of the two conda packages

#### Scenario: A request that the base satisfies moves nothing
- **WHEN** `[pypi-dependencies]` requests `pybigwig` without a version or with a version that the conda package has
- **THEN** the environment has the conda package, and `moved` is empty

#### Scenario: The request leaves
- **WHEN** a project has the wheel of such a request, and an install removes the request
- **THEN** the environment has the conda package of the base again

## MODIFIED Requirements

### Requirement: Tier 4 reports the conflict chain before download or compile
When a single-process request in `project.toml` is unsatisfiable even after dropping all unused catalog packages, `inflexa-pkg solve` SHALL fail with exit code `3` and print the PubGrub or Resolvo conflict chain to stderr before downloading or compiling any package archive.

The conflict SHALL give:
- `chain`: a minimal set of the project requirements of the failed environment and ecosystem that cannot solve together, sorted by name, each with the source `project`. When the final solve after Tier 2 fails, the chain can also hold kept catalog packages with the source `base.lock`. Minimal means that each proper subset solves when each requested package comes from the channel that the requests of the project select. A request of the chain can still fail in a project of its own.
- `reason`: the derivation that the solver gives for that minimal set, as it gives it. When a PyPI request of the chain does not permit the version of a conda package of the same solve that gives this Python package, a last line SHALL name the conda package, the version that this solve has, and what the requirement `A PyPI request replaces a conda package that only Python packages need` states: the cause why no wheel replaces it, or each package whose bound the request does not satisfy. When a wheel can replace the conda package and no bound excludes a version of the request, there SHALL be no such line. The reason of a conda conflict SHALL have no such line.
- `suggestion`: `relax-pin` when a request of the project in the chain pins one exact version, else `replace-or-remove` when exactly one requirement of the chain has the source `project`, alone or with `base.lock` requirements, else `named-environment` when the chain holds two or more requirements, else null.
- `hint`: one sentence that names a request and the section of `project.toml` for it, or null.

A hint is never false, because `solve` ran it. The chain and the reason help a person, and they carry no such promise. Each hint SHALL come only from a complete solve with the request in the section that the hint names, for each platform. That solve SHALL have the same input as a solve of a `project.toml` with the request in that section, also the order of the requests. The trial of a PyPI request in the requirement `A request that needs another version of R stops` is the one exception: it can have another order, because it permits no drop, and the order cannot decide if a solution without a drop exists. When that solve fails for any reason, the hint SHALL be null, and the conflict and its exit code SHALL stay.
  1. When the chain of a conda conflict has one request of the project, and `tools` solves with that request beside its other requests, the hint SHALL name `[tools.dependencies]`. A package that depends on `python` or `python_abi` SHALL not get this hint.
  2. When the chain of a PyPI conflict has one request of the project, and the environment solves with the request in its conda section, the hint SHALL name `[dependencies]` (`[envs.<name>.dependencies]` in a named environment, with quotation marks around a name that has a dot). The conda request SHALL name the conda package of the base that gives the Python package, or, when the base of no platform has one, the conda package with the name of the PyPI package. Conda SHALL give the same Python package in that solve. The requirement `A Python package comes from conda or from PyPI, and never from the two` states which Python packages a conda package gives. When the base has no such package, that solve SHALL drop no package of the base, and the hint SHALL not say that conda gives the requested project. A PyPI request with extras SHALL get no such hint.
  3. When the chain has two or more requests of the project, and an environment with only one of them solves, the hint SHALL name that request and `[envs.<name>.dependencies]` or `[envs.<name>.pypi-dependencies]`. An exact pin SHALL come before another request, then the order of the chain SHALL decide. `solve` SHALL try at most four requests. A conflict of `tools` SHALL not get this hint.

When the query for the other versions of the requested packages fails, `chain` SHALL list each request of the project, and `reason` SHALL say that the chain is not minimal.

The text on stderr SHALL end with the hint when it is not null.

The conflict of a request that changes `openblas` to its OpenMP build has its own rules for `chain`, `reason`, `suggestion`, and `hint`. The requirements `A request that needs another version of R stops` and `A request that drops more than 20 R packages stops` give more rules for `chain`, `reason`, and `hint` of their conflicts.

When the `tools` environment resolves an R package, the conflict SHALL name the R package and its version in `reason`, give an empty `chain`, give the suggestion null, and give the hint null.

#### Scenario: Impossible single-process request prints conflict chain and exits with conflict code
- **WHEN** `project.toml` requests incompatible versions or packages in one environment (for example incompatible `numpy` constraints or a conda dependency cycle/version contradiction)
- **THEN** `inflexa-pkg solve` exits with code `3`, prints the conflict derivation chain naming the conflicting packages to stderr, writes no `project.lock`, and downloads no package archive

#### Scenario: Conflicting ranges suggest a named environment
- **WHEN** `[pypi-dependencies]` requests `legacy-pkg >=1.0` (which needs `numpy <2.2`), `numpy >=2.3`, and an unrelated third package
- **THEN** `solve --json` exits `3`, `chain` holds exactly `legacy-pkg` (`>=1.0`) and `numpy` (`>=2.3`) with the source `project`, and `suggestion` is `named-environment`

#### Scenario: A conflicting exact pin suggests relaxing the pin
- **WHEN** `[pypi-dependencies]` pins `legacy-pkg ==1.0.0` (which needs `numpy <2.2`) and requests `numpy >=2.3`
- **THEN** `solve --json` exits `3`, `chain` holds both requirements, and `suggestion` is `relax-pin`

#### Scenario: A single project requirement suggests replace-or-remove
- **WHEN** `[dependencies]` requests `core >=99`, which no package version gives, and an unrelated `stable`
- **THEN** `solve --json` exits `3`, `chain` holds exactly `core` (`>=99`) with the source `project`, and `suggestion` is `replace-or-remove`

#### Scenario: A conda conflict gives the chain as data
- **WHEN** `[dependencies]` requests `old-only >=1.0` (which needs `core <2.0`) and `core >=2.0`
- **THEN** `solve --json` exits `3`, `root.ecosystem` is `conda`, `solver` is `resolvo`, `chain` holds both requirements, and `reason` names `core`

#### Scenario: A version that another request excludes is still a candidate
- **WHEN** `[dependencies]` requests `old-only ==1.0.0` (which needs `core <2.0`) and `core >=2.0`, and the base lockfile does not have `core`
- **THEN** `chain` holds both requirements, `reason` names them, and `reason` does not say that `core <2.0` has no candidates

#### Scenario: A tool in the wrong section gets a hint
- **WHEN** `[dependencies]` requests a package that only the channels of `tools` have
- **THEN** `solve --json` exits `3`, and `hint` names the package and `[tools.dependencies]`

#### Scenario: An R package of the tools channels gets no hint
- **WHEN** `[dependencies]` requests a `bioconductor-` package that only the channels of `tools` have
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A package that does not work from `tools` gets no hint
- **WHEN** `[dependencies]` requests a package that only the channels of `tools` have, and the package depends on Python or on an R package
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A request that has no part in the conflict is not in the chain
- **WHEN** the first channel has only `demo 1.0.0`, a later channel has `demo 2.0.0`, and `[dependencies]` requests `demo >=2.0` beside `core >=2.0` and `old-only ==1.0.0`, which conflict
- **THEN** `chain` holds exactly `core` and `old-only`

#### Scenario: A failed query of the explanation keeps the conflict
- **WHEN** `[dependencies]` requests `core >=2.0` and `old-only ==1.0.0`, which conflict, and the query for each version of `core` fails
- **THEN** `solve --json` exits `3` with the outcome `conflict`, `chain` holds the two requests, and `reason` says that the chain is not minimal

#### Scenario: A pin that does not solve alone is not in the hint
- **WHEN** the first channel has only `aaa 1.0.0`, a later channel has `aaa 2.0.0`, and `[dependencies]` requests `aaa >=2.0`, `core >=2.0`, and `needs-aaa ==1.0.0`, which needs `aaa >=2.0.0` and `core <2.0.0`
- **THEN** `chain` holds `core` and `needs-aaa`, and `hint` names `core >=2.0`, which solves alone

#### Scenario: The trial of a hint has the order of the section
- **WHEN** `[dependencies]` requests `atool`, which only the channels of `tools` have, `[tools.dependencies]` requests `ztool`, and `tools` solves only when `ztool` comes first
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A PyPI request that conda cannot satisfy gets no hint
- **WHEN** conda gives `numpy` in version `2.1.0`, a package that is not a Python package needs it, no channel has `numpy >=2.5`, and `[pypi-dependencies]` requests `numpy >=2.5`
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A PyPI conflict beside a conda request
- **WHEN** `[pypi-dependencies]` requests `helper >=2` and `oldtool`, which needs `helper <2`, and the same environment has a conda request
- **THEN** `chain` holds the two PyPI requests, and `hint` names `helper >=2`, because an environment with only that request solves

#### Scenario: Another Python package of conda gets no hint
- **WHEN** conda gives `dist 1.0.0`, a package that is not a Python package needs it, `[pypi-dependencies]` requests `dist >=2`, and `dist 2.0.0` of conda gives another Python package
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A PyPI request against a conda package gets a hint
- **WHEN** conda gives `numpy` in version `2.1.0`, a package that is not a Python package needs it, a channel of `default` has `numpy 2.4.0`, and `[pypi-dependencies]` requests `numpy >=2.3`
- **THEN** `solve --json` exits `3`, and `hint` names `numpy >=2.3` and `[dependencies]`

#### Scenario: A PyPI package with no wheel gets the hint of its conda package
- **WHEN** the package index has no usable wheel of `no-wheel`, the base has no conda package that gives it, a channel of `default` has the Python package `no-wheel`, and `[pypi-dependencies]` requests `no-wheel`
- **THEN** `solve --json` exits `3`, and `hint` names `no-wheel` and `[dependencies]`

#### Scenario: A conda package that needs a drop gives no hint
- **WHEN** the package index has no usable wheel of `needs-drop`, and the conda package `needs-drop` solves only when `solve` drops a package of the base
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: The conda package of the base has priority over the same name
- **WHEN** the base has `lib 1.0.0` from the conda package `conda-lib`, a package that is not a Python package needs `conda-lib`, a channel of `default` has `conda-lib 2.0.0` and another conda package `lib 2.0.0`, and `[pypi-dependencies]` requests `lib >=2`
- **THEN** `hint` names `conda-lib >=2` and `[dependencies]`

#### Scenario: A conda package of the same name that is no Python package gives no hint
- **WHEN** the package index has no usable wheel of `no-python`, and the conda package `no-python` of a channel does not depend on Python
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A request that solves alone gets the hint of a named environment
- **WHEN** the chain has the pin `legacy-pkg ==1.0.0` and `numpy >=2.3`, and each one solves alone
- **THEN** `suggestion` is `relax-pin`, `hint` names `legacy-pkg ==1.0.0` and `[envs.<name>`, and stderr has the hint

#### Scenario: A request that no version gives has no hint
- **WHEN** the chain has only `core >=99`, which no version gives
- **THEN** `hint` is null

#### Scenario: The reason names the conda package that holds the version
- **WHEN** the base has the conda package `conda-lib` 1.0.0, which gives the Python package `lib` and which a package that is not a Python package needs, and `project.toml` requests `lib >=3` from PyPI
- **THEN** the last line of `reason` names `conda-lib` and 1.0.0
- **WHEN** no conda package gives the requested package
- **THEN** `reason` has no such line

#### Scenario: A conda request moves the package that holds the version
- **WHEN** the base has `numpy` 2.1.0 from conda, and `project.toml` requests `numpy >=2.3` from conda and `numpy <2.2` from PyPI
- **THEN** the last line of `reason` names the version that conda solved, and not 2.1.0

#### Scenario: A conda conflict says nothing about wheels
- **WHEN** `[dependencies]` and `[pypi-dependencies]` have the same request `numpy >=99`, which conda cannot satisfy
- **THEN** the conflict is of conda, and `reason` does not name a wheel

#### Scenario: The reason names the package of the platform that fails
- **WHEN** the base has `conda-lib` 2.0.0 on `linux-64` and 1.0.0 on `linux-aarch64`, a package that is not a Python package needs it, and `project.toml` requests `lib >=2` from PyPI
- **THEN** the conflict is for `linux-aarch64`, and the last line of `reason` names 1.0.0

### Requirement: A Python package comes from conda or from PyPI, and never from the two
When a conda package of a solution gives a Python package, `inflexa-pkg solve` SHALL put no wheel of that package into the same environment. When a PyPI request replaces the conda package, the environment SHALL have the wheel and not the conda package. These sources decide the Python packages of a conda package:
1. The PyPI names in its metadata (`purls`) in the lock or in the repodata. Metadata with an empty `purls` SHALL give no Python package. Only a package with no `purls` SHALL use the next sources.
2. The names of its row in the list of the repository, and also the name of the conda package itself when it depends on `python` or `python_abi`. A row SHALL only add names: PyPI can have one project under two names (`cvxpy` and `cvxpy-base`), and the metadata of the conda archive has only one of them.

`solve` SHALL read the list from the binary, with no network request. The list SHALL state its source and its date. For each conda package of `pixi.lock` that has PyPI names, source 2 SHALL give each name of source 1, and no other name than the one of the conda package. A test SHALL compare them, and it SHALL name each package that the source of the list does not know.

`inflexa-catalog conda-names` SHALL write the list. A package SHALL have a row only when it gives another name than its own. Each row SHALL have the names of one archive of the package on `linux-64`, `linux-aarch64`, or `noarch`: the first one whose names the source knows, of the five newest by the time of the build and then by the file name. When the source knows none of the five, the package SHALL have no row, and the command SHALL name it on stderr. When that archive has more than one name, a name SHALL stay out of the row when the channel has a conda package of that name now, and the map of all versions gives the name to it. An error of the source SHALL stop the command, and the list SHALL stay as it was.

#### Scenario: A conda package with another Python name replaces the wheel
- **WHEN** the base has the wheel `msgpack`, and `[dependencies]` requests a conda package that needs `msgpack-python`, which has no PyPI names in its metadata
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
