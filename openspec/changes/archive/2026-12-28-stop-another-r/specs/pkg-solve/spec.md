## ADDED Requirements

### Requirement: A request that needs another version of R stops
When a package of the base needs `r-base`, and `inflexa-pkg solve` cannot keep each package of the base, `solve` SHALL NOT change the version of `r-base`. The version counts, and not the build. This applies to `default` and to each named environment. When the conda requests solve, but not together with the version of `r-base` in the base, `solve` SHALL fail with exit code `3` and the outcome `conflict`, and SHALL write no lock. The count of the solves for this conflict SHALL NOT depend on the count of the R packages in the base.

`chain` SHALL hold a minimal set of the requests that cannot solve with that version, and `r-base` with `==<version>` and the source `base.lock`. When the query for the other versions of the requested packages fails, `chain` SHALL hold each request and `r-base`, and `reason` SHALL say that the chain is not minimal. The last line of `reason` SHALL name the version of R in the base, and SHALL say that `solve` drops no package for another version of R.

When the chain has one request of the project, and its conda package gives a Python package, the hint SHALL name that Python package and the section for PyPI requests of the environment. The Python package SHALL be the one of the conda record that the requests of the project get when they solve without the base, and not of another version or of another channel. This hint SHALL come only from a complete solve of the environment with the request in that section, for each platform, that drops no package of the base. When that solve fails, or the request has no form in PyPI, the hint SHALL be null. Else the rules of Tier 4 decide the hint. A request for an R package SHALL get no hint for `tools`, because `tools` refuses each R package.

When the requests solve with the R of the base, Tier 2 SHALL drop each package that needs another version of R, and `r-base` SHALL keep its version.

When no package of the base needs `r-base`, and when `solve` keeps each package of the base, a solve SHALL move `r-base` as each other package.

#### Scenario: A request for another version of R stops
- **WHEN** the base has `r-base` 4.6.2 and some hundred packages that need it, a channel has `r-base` 4.5.3, and `[dependencies]` requests `r-base <4.6`
- **THEN** `solve --json` exits `3`, `chain` holds `r-base <4.6` from the project and `r-base ==4.6.2` from `base.lock`, `suggestion` is `replace-or-remove`, `hint` is null, and no lock exists

#### Scenario: A package that needs another version of R names PyPI
- **WHEN** the same base gets the request `forecast`, whose conda package needs `r-base <4.6`, and PyPI has a wheel `forecast`
- **THEN** `solve --json` exits `3`, `chain` holds `forecast` and `r-base ==4.6.2`, `reason` names R 4.6.2, and `hint` names `forecast` and `[pypi-dependencies]`

#### Scenario: Two requests need another version of R together
- **WHEN** the requests `left` and `right` each solve with the R of the base, and they solve together only with another version of R
- **THEN** `chain` holds the two requests and `r-base ==4.6.2`, `suggestion` is `named-environment`, and `hint` names one of them and `[envs.<name>.dependencies]`

#### Scenario: PyPI does not have the package
- **WHEN** the same request has no usable wheel on PyPI
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: The hint has the Python package of the record that conda takes
- **WHEN** an older version of the request gives the Python package `old-name`, and the version that conda takes gives `new-name`
- **THEN** `hint` names `new-name`
- **WHEN** the package of the request in the first channel is no Python package, and a later channel has a Python package with the same name
- **THEN** `hint` is null

#### Scenario: A named environment also stops
- **WHEN** `[envs.fc.dependencies]` requests `forecast`
- **THEN** `solve --json` exits `3`, and `hint` names `[envs.fc.pypi-dependencies]`

#### Scenario: The count of the solves does not grow
- **WHEN** two bases have a different count of R packages, and each one gets the request `r-base <4.6`
- **THEN** the two conflicts need the same count of solves, and each one ends in less than 60 seconds

#### Scenario: A library does not stay in place of R
- **WHEN** a request makes the library `aaa` of the base conflict with `r-base` 4.6.2, and the request solves with that `r-base`
- **THEN** `solve` drops `aaa`, and keeps `r-base` 4.6.2 and each R package

#### Scenario: A base without R packages moves R
- **WHEN** no package of the base needs `r-base`, and `[dependencies]` requests `r-base <4.6`
- **THEN** `solve` succeeds, and `moved` has `r-base`

#### Scenario: Each R package moves with R
- **WHEN** the channel has each R package of the base for `r-base` 4.6.3, and a request needs `r-base >=4.6.3`
- **THEN** `solve` succeeds, `moved` has `r-base`, and `dropped` is empty

### Requirement: A request that drops more than 20 R packages stops
An R package of the base is a package of the base with `r-base` in its `depends`. When Tier 2 must drop more than 20 R packages of the base from one environment on one platform, `inflexa-pkg solve` SHALL fail with exit code `3` and the outcome `conflict`, and SHALL write no lock. The count SHALL be the count of the R packages that Tier 2 without this limit drops. It SHALL NOT depend on time, on the machine, or on the count of the solves. A drop of a package that is no R package SHALL NOT count.

`chain` SHALL hold a minimal set of the requests and of the kept packages of the base that cannot solve with one of these R packages, and that R package. A line after the derivation in `reason` SHALL give the limit, and SHALL name more than 20 R packages that must leave. `reason` SHALL name no flag of `install`. When the query for the other versions of the requested packages fails, `chain` SHALL hold each request and the packages of the base of one set that cannot solve with them, and `reason` SHALL say that the chain is not minimal. The rules for `hint` are the ones of `A request that needs another version of R stops`.

This is an exception to the rule that a request that solves keeps its result: a request that solves only with more than 20 such drops is a conflict, for example `r-terra`, `r-stars`, `r-lwgeom`, and `r-sf` from conda-forge.

The requirements of the base SHALL only select the R package that `solve` tries next. Only a solve decides that a package must leave.

#### Scenario: The limit is exact
- **WHEN** a request makes 20 R packages of the base leave, and another base has 21 of them
- **THEN** the first `solve` succeeds with 20 entries in `dropped`, and the second one gives a conflict whose `reason` names the 21 R packages

#### Scenario: The chain names the request that causes the drops
- **WHEN** the base has `lib` 1 and more than 20 R packages that need `lib <3`, `atool` solves with `lib` 2, and `[dependencies]` requests `atool` and `lib >=3`
- **THEN** `solve --json` exits `3`, `chain` holds `lib >=3` and one of the R packages, `hint` does not name `atool`, and no lock exists

#### Scenario: `solve` names no command for an R package
- **WHEN** the request `r-new` of `[dependencies]` needs the drop of more than 20 R packages
- **THEN** the last line of `reason` names R packages that must leave, `reason` names no flag, and `hint` is null

#### Scenario: A failed query keeps a chain that cannot solve
- **WHEN** a request makes more than 20 R packages leave only because the library `aaa` of the base stays, and the query for the other versions of the request fails
- **THEN** `chain` holds each request, `aaa`, and one of the R packages

#### Scenario: An R package that leaves takes the ones that need it
- **WHEN** a request makes one R package leave, and more than 20 other R packages need that package
- **THEN** `solve` stops, and the count of the solves is exactly the count that the test states

#### Scenario: An R package that needs a dropped one can stay
- **WHEN** a request makes one R package leave, and the channel has older versions of some R packages, which do not need it
- **THEN** `solve` succeeds, drops only that package, and moves the other ones to the older versions

## MODIFIED Requirements

### Requirement: Tier 2 drops conflicting unused catalog packages and reports them
When a requested package conflicts with one or more unused catalog packages from the base lockfile, `inflexa-pkg solve` SHALL drop only the conflicting unused catalog packages, report each dropped package name, and produce an ABI-consistent `project.lock` keeping non-conflicting catalog packages intact.

The requirement `A request that drops more than 20 R packages stops` limits the drops, and the requirement `A request that needs another version of R stops` keeps the version of `r-base`.

For each dropped package, the report SHALL give its version in the base lockfile, a `reason`, and `needed_by`:
- `reason` SHALL be the derivation that the solver gives, as it gives it, for the dropped package with the requirements of `needed_by`.
- `needed_by` SHALL be a minimal set of the direct requirements of the solve (the project requirements of the same environment and ecosystem, then the kept catalog packages) that cannot solve with the dropped package. Minimal means that each proper subset solves with the dropped package. Each entry SHALL name the requirement and its source (`project` or `base.lock`). For a dropped PyPI package, `needed_by` SHALL also hold the conda requests of the requirement of the conda request that changes a wheel.

#### Scenario: Newer requested dependency drops conflicting unused catalog package
- **WHEN** `project.toml` requests a package and newer dependency version (for example `polars` with a newer `numpy`) that conflicts with an unused catalog package pinning an older version
- **THEN** `inflexa-pkg solve` succeeds with exit code `0`, drops the conflicting unused catalog package, prints the dropped package name in its output, keeps non-conflicting catalog packages intact, and writes an ABI-consistent `project.lock`

#### Scenario: Overlapping conflicts drop an inclusion-minimal deterministic subset
- **WHEN** two unused catalog packages mutually conflict only after applying `project.toml`'s request (so dropping either one suffices)
- **THEN** `inflexa-pkg solve` drops only one (deterministic inclusion-minimal subset), reports its name, and retains the other unused catalog package in `project.lock`

#### Scenario: A drop names the requirement and its source
- **WHEN** `project.toml` requests `numpy >=2.3` in `[pypi-dependencies]` with an unrelated second request, and the unused catalog package `legacy-pkg` needs `numpy <2.2`
- **THEN** `solve --json` gives a `dropped` entry for `legacy-pkg` with its base version, a `reason` that names `numpy`, and a `needed_by` that holds exactly `numpy` with the specifier `>=2.3` and the source `project`

#### Scenario: A conda drop names the requirement and its source
- **WHEN** a conda request in `[dependencies]` conflicts with an unused conda catalog package
- **THEN** `solve --json` gives a `dropped` entry with the ecosystem `conda`, the base version, the derivation of the solver as `reason`, and the conda request with the source `project` in `needed_by`

#### Scenario: A drop that a kept catalog package forces names that package
- **WHEN** two unused catalog packages conflict with each other only after the request applies, and solve drops one of them
- **THEN** `needed_by` of the dropped package names the kept catalog package with the source `base.lock`

### Requirement: Tier 4 reports the conflict chain before download or compile
When a single-process request in `project.toml` is unsatisfiable even after dropping all unused catalog packages, `inflexa-pkg solve` SHALL fail with exit code `3` and print the PubGrub or Resolvo conflict chain to stderr before downloading or compiling any package archive.

The conflict SHALL give:
- `chain`: a minimal set of the project requirements of the failed environment and ecosystem that cannot solve together, sorted by name, each with the source `project`. When the final solve after Tier 2 fails, the chain can also hold kept catalog packages with the source `base.lock`. Minimal means that each proper subset solves when each requested package comes from the channel that the requests of the project select. A request of the chain can still fail in a project of its own.
- `reason`: the derivation that the solver gives for that minimal set, as it gives it. When the chain is one PyPI request, and a conda package of the same solve gives this Python package in a version that the request does not permit, a last line SHALL name the conda package and the version that this solve has, and SHALL say that no wheel replaces a conda package. The reason of a conda conflict SHALL have no such line.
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

#### Scenario: A PyPI package with no wheel gets the hint of its conda package
- **WHEN** the package index has no usable wheel of `no-wheel`, the base has no conda package that gives it, a channel of `default` has the Python package `no-wheel`, and `[pypi-dependencies]` requests `no-wheel`
- **THEN** `solve --json` exits `3`, and `hint` names `no-wheel` and `[dependencies]`

#### Scenario: A conda package that needs a drop gives no hint
- **WHEN** the package index has no usable wheel of `needs-drop`, and the conda package `needs-drop` solves only when `solve` drops a package of the base
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: The conda package of the base has priority over the same name
- **WHEN** the base has `lib 1.0.0` from the conda package `conda-lib`, a channel of `default` has `conda-lib 2.0.0` and another conda package `lib 2.0.0`, and `[pypi-dependencies]` requests `lib >=2`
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
- **WHEN** the base has the conda package `conda-lib` 1.0.0, which gives the Python package `lib`, and `project.toml` requests `lib >=3` from PyPI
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
- **WHEN** the base has `conda-lib` 2.0.0 on `linux-64` and 1.0.0 on `linux-aarch64`, and `project.toml` requests `lib >=2` from PyPI
- **THEN** the conflict is for `linux-aarch64`, and the last line of `reason` names 1.0.0
