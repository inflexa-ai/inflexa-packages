## ADDED Requirements

### Requirement: A Python package comes from conda or from PyPI, and never from the two
When a conda package of a solution gives a Python package, `inflexa-pkg solve` SHALL put no wheel of that package into the same environment. These sources decide the Python packages of a conda package:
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

### Requirement: A request that changes openblas to its OpenMP build stops
A forked R process crashes after a BLAS call with the OpenMP build of `libopenblas`, and R exits with code 0. When `default` of the base has a `libopenblas` build that starts with `pthreads`, and the conda solution of `default` or of a named environment has one that starts with `openmp`, `inflexa-pkg solve` SHALL fail with exit code `3` and the outcome `conflict`, and SHALL write no lock. The trial solve of a hint SHALL fail in the same way.

`chain` SHALL hold the first conda request that needs a package with a requirement on another build of `libopenblas` than the one of the base, and SHALL be empty when no request needs such a package. No trial solve makes this chain minimal. `reason` SHALL name each request that needs such a package, that package, and its requirement. For each of these requests, `reason` SHALL name the first Python package on the path from the request to that package, when there is one, and the PyPI package that can replace it, with the section for PyPI requests of that environment.

`suggestion` SHALL be `replace-or-remove`, also when the request has an exact pin, and null when the chain is empty. When `reason` names a Python package, the hint SHALL be null, because Python of the environment does not see a library of `tools`. Else the rules of Tier 4 decide the hint.

#### Scenario: A request for pytorch from conda stops
- **WHEN** the base has the pthreads build of `libopenblas`, and `[dependencies]` requests `pytorch`, which needs `libtorch`, which permits only the OpenMP build
- **THEN** `solve --json` exits `3`, `chain` holds `pytorch`, `reason` names `pytorch`, `libtorch`, `torch`, and `[pypi-dependencies]`, and no lock exists

#### Scenario: A request that needs pytorch stops in a named environment
- **WHEN** `[envs.deep.dependencies]` requests `timm`, which needs `pytorch`
- **THEN** `solve --json` exits `3`, `reason` names `timm`, `pytorch`, and `libtorch`, and `[envs.deep.pypi-dependencies]`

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

## MODIFIED Requirements

### Requirement: Tier 4 reports the conflict chain before download or compile
When a single-process request in `project.toml` is unsatisfiable even after dropping all unused catalog packages, `inflexa-pkg solve` SHALL fail with exit code `3` and print the PubGrub or Resolvo conflict chain to stderr before downloading or compiling any package archive.

The conflict SHALL give:
- `chain`: a minimal set of the project requirements of the failed environment and ecosystem that cannot solve together, sorted by name, each with the source `project`. When the final solve after Tier 2 fails, the chain can also hold kept catalog packages with the source `base.lock`. Minimal means that each proper subset solves when each requested package comes from the channel that the requests of the project select. A request of the chain can still fail in a project of its own.
- `reason`: the derivation that the solver gives for that minimal set, as it gives it.
- `suggestion`: `relax-pin` when a requirement of the chain pins one exact version, else `replace-or-remove` when exactly one requirement of the chain has the source `project`, alone or with `base.lock` requirements, else `named-environment` when the chain holds two or more requirements, else null.
- `hint`: one sentence that names a request and the section of `project.toml` for it, or null.

A hint is never false, because `solve` ran it. The chain and the reason help a person, and they carry no such promise. Each hint SHALL come only from a complete solve with the request in the section that the hint names, for each platform. That solve SHALL have the same input as a solve of a `project.toml` with the request in that section, also the order of the requests. When that solve fails for any reason, the hint SHALL be null, and the conflict and its exit code SHALL stay.
  1. When the chain of a conda conflict has one request of the project, and `tools` solves with that request beside its other requests, the hint SHALL name `[tools.dependencies]`. A package that depends on `python` or `python_abi` SHALL not get this hint.
  2. When the chain of a PyPI conflict has one request of the project, the base has that package from conda, and the environment solves with the request in its conda section, the hint SHALL name `[dependencies]` (`[envs.<name>.dependencies]` in a named environment, with quotation marks around a name that has a dot). Conda SHALL give the same Python package in that solve.
  3. When the chain has two or more requests of the project, and an environment with only one of them solves, the hint SHALL name that request and `[envs.<name>.dependencies]` or `[envs.<name>.pypi-dependencies]`. An exact pin SHALL come before another request, then the order of the chain SHALL decide. `solve` SHALL try at most four requests. A conflict of `tools` SHALL not get this hint.

When the query for the other versions of the requested packages fails, `chain` SHALL list each request of the project, and `reason` SHALL say that the chain is not minimal.

The text on stderr SHALL end with the hint when it is not null.

The conflict of a request that changes `openblas` to its OpenMP build has its own rules for `chain`, `reason`, `suggestion`, and `hint`.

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
- **WHEN** conda gives `numpy` in version `2.1.0`, no channel has `numpy >=2.5`, and `[pypi-dependencies]` requests `numpy >=2.5`
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A PyPI conflict beside a conda request
- **WHEN** `[pypi-dependencies]` requests `helper >=2` and `oldtool`, which needs `helper <2`, and the same environment has a conda request
- **THEN** `chain` holds the two PyPI requests, and `hint` names `helper >=2`, because an environment with only that request solves

#### Scenario: Another Python package of conda gets no hint
- **WHEN** conda gives `dist 1.0.0`, `[pypi-dependencies]` requests `dist >=2`, and `dist 2.0.0` of conda gives another Python package
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A PyPI request against a conda package gets a hint
- **WHEN** conda gives `numpy` in version `2.1.0`, a channel of `default` has `numpy 2.4.0`, and `[pypi-dependencies]` requests `numpy >=2.3`
- **THEN** `solve --json` exits `3`, and `hint` names `numpy >=2.3` and `[dependencies]`

#### Scenario: A request that solves alone gets the hint of a named environment
- **WHEN** the chain has the pin `legacy-pkg ==1.0.0` and `numpy >=2.3`, and each one solves alone
- **THEN** `suggestion` is `relax-pin`, `hint` names `legacy-pkg ==1.0.0` and `[envs.<name>`, and stderr has the hint

#### Scenario: A request that no version gives has no hint
- **WHEN** the chain has only `core >=99`, which no version gives
- **THEN** `hint` is null
