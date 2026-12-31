# pkg-solve Delta

## ADDED Requirements

### Requirement: A tool uses the R of `default`
`inflexa-pkg solve` SHALL solve `tools` as if `r-base` is there, with the version and the build that the solved `default` of the same platform has, and as if no channel has an R package. The solution of `tools` SHALL contain no R package, and `default` SHALL be the same as without the request for the tool. When the solved `default` has no `r-base`, `tools` SHALL solve without this rule.

A tool SHALL stop only when the version that it has without this rule cannot use the R of `default`, and no solution of all requests with this R and without an R package has the tool in a version that is not lower, or when there is no solution at all. When a version or a build of a requested tool that is newer than the one of the solution is a candidate, from a channel or from an archive of the project, `solve` SHALL solve `tools` one time more without this rule. This solve SHALL permit the drop of base packages also in a trial. When that solution has a newer requested tool:
- `solve` SHALL stop with its conflict when it has an R package, and a requested tool obeys the two conditions: exactly its version and build number in that solution, as the only request, has no solution with the R of `default` and without an R package, and all requests together have no such solution in which this tool has no lower version or build.
- When it has no R package and no older requested tool, `solve` SHALL give a solution without this rule, with no R package and no older requested tool. It SHALL drop a package of the base only when the solution with the R of `default` drops one. When there is no such solution, the last rule applies.
- Else `solve` SHALL give the solution with the R of `default`, and `older` SHALL name the newer version.

When `tools` has no solution with this rule, and one without this rule that has no R package, `solve` SHALL give that one. Else `solve` SHALL stop.

A trial for a hint or for the request of a newer version SHALL give `tools` the R of the `default` of that trial. `tools` SHALL have a solution with it, else there is no such hint or request.

When `tools` resolves an R package, the conflict SHALL name an R package that is not a part of R itself (`r-base`, `r`, `r-recommended`, `_r-mutex`), when the solution has one, and first one that a requested tool needs. When the reason of a conflict of `tools` names `r-base` and `default` has R, a last line SHALL name the version of R in `default`.

#### Scenario: A tool that needs R installs with no R in `tools`
- **WHEN** `default` of the base has `r-base` 4.6.2, the channels of `tools` have `r-base` 4.3.3, `picard` 3.5.0, which needs `r-base`, and `picard` 2.20.4, which does not, and `[tools.dependencies]` requests `picard`
- **THEN** `solve` exits `0` on each platform, `tools` of `project.lock` has `picard` 3.5.0 and no R package, and `default` is the one of the base

#### Scenario: The channel has a newer R than the project
- **WHEN** the channels of `tools` also have `r-base` 4.6.3 and 4.7.0, and `[tools.dependencies]` requests a tool that needs `r-base`, or a tool that needs no R
- **THEN** `solve` exits `0`, and `tools` has no R package

#### Scenario: A tool needs another version of R
- **WHEN** `default` has `r-base` 4.6.2, and each version of the requested tool needs `r-base >=4.4,<4.5` or `r-base >=4.7`, which the channels of `tools` have
- **THEN** `solve --json` exits `3`, `reason` names `r-base`, says that `tools` must contain zero R packages, and names R 4.6.2 of `default`, and no lock exists

#### Scenario: A tool needs a version of R that `tools` cannot get
- **WHEN** each version of the requested tool needs `r-base >=4.4,<4.5` or `r-base >=4.7`, and no channel of `tools` has it
- **THEN** `solve --json` exits `3`, `chain` holds the request, `reason` is the derivation of the solver and names `r-base`, its last line names R 4.6.2 of `default`, and no lock exists

#### Scenario: The newest version of a tool cannot use the R of `default`
- **WHEN** `demo` 2.0 needs `r-base >=4.4,<4.5`, or `r-base >=4.7`, or an R package, `demo` 1.0 needs nothing, the channels of `tools` have these packages, and `[tools.dependencies]` requests `demo` with no version or with `>=1.0`
- **THEN** `solve --json` exits `3`, `reason` names `r-base` or the R package, and no lock exists
- **WHEN** the request is `demo ==1.0`
- **THEN** `solve` exits `0` with `demo` 1.0

#### Scenario: A tool that installs without the R of `default` also installs with it
- **WHEN** `demo` 2.0 needs `r-abc`, `r-abc` needs R 4.6, no channel of `tools` has an `r-base`, `demo` 1.0 needs nothing, and `[tools.dependencies]` requests `demo`
- **THEN** `solve` exits `0` with `demo` 1.0, and `older` names 2.0 with no request

#### Scenario: A newer tool that can use the R of `default` stops nothing
- **WHEN** `tools` of the base has `lib` 2.0, `r-base` 4.3.3 of the channels needs `lib <2`, `picard` needs `r-base`, `atool` 2.0 needs `lib <2`, `atool` 1.0 does not, and `[tools.dependencies]` requests `atool` and `picard`
- **THEN** `solve` exits `0` with the two tools, `atool` 1.0, and `lib` 2.0, and `older` has the request `atool >=2.0`
- **WHEN** `atool` needs `r-base` too, and it is the only request
- **THEN** `solve` exits `0` with `atool` 1.0, and `older` has the request `atool >=2.0`

#### Scenario: Two tools that exclude each other in their newest versions
- **WHEN** `tools` of the base has `lib` 2.0, `r-base` 4.3.3 of the channels needs `lib <2`, `picard` 3.0 needs `r-base` and `lib >=2`, `picard` 2.0 needs `r-base <4.4` and `lib <2`, `atool` 2.0 needs `lib <2`, `atool` 1.0 needs nothing, and `[tools.dependencies]` requests `picard` and `atool`
- **THEN** `solve` exits `0` with `picard` 3.0, `atool` 1.0, and `lib` 2.0
- **WHEN** `tools` of the base has no package, `old` 2.0 needs `lib >=2`, `old` 1.0 needs an R package, `atool` 2.0 needs `lib <2`, `atool` 1.0 needs `lib >=2`, and the requests are `old` and `atool`
- **THEN** `solve` exits `0` with `old` 2.0 and `atool` 1.0
- **WHEN** `tree` 2.0 needs `atool <2`, `tree` 1.0 needs an R package, and the requests are `tree` and `atool`
- **THEN** `solve` exits `0` with `tree` 2.0 and `atool` 1.0

#### Scenario: The version of another request leaves only an old version of a tool
- **WHEN** `tree` 2.0 needs `atool <2`, `tree` 1.0 needs an R package, `tree` 0.5 needs nothing, and `[tools.dependencies]` requests `tree` and `atool >=2.0`
- **THEN** `solve --json` exits `3`, `reason` names the R package, and no lock exists

#### Scenario: The need of another request leaves only an old version of a tool
- **WHEN** `sage` 5.0 needs `openjdk <=21`, `sage` 4.0 needs an R package, `sage` 2.2 needs `openjdk`, `trimmomatic` 0.42 needs `openjdk >=25`, `trimmomatic` 0.40 needs `openjdk`, and `[tools.dependencies]` requests `sage` and `trimmomatic >=0.42`
- **THEN** `solve --json` exits `3`, `reason` names the R package, and no lock exists
- **WHEN** the requests are `sage` and `trimmomatic` with no version
- **THEN** `solve` exits `0` with `sage` 5.0 and `trimmomatic` 0.40

#### Scenario: The version of another request selects the channel of a dependency
- **WHEN** the first channel of `tools` has only `zzz` 1.0, the second one has `zzz` 2.0, `bold` 2.0 needs `lib >=2` and `zzz >=2`, `bold` 1.0 needs an R package, `atool` 2.0 needs `lib <2`, `atool` 1.0 needs `lib >=2`, and `[tools.dependencies]` requests `zzz >=2.0`, `bold`, and `atool`
- **THEN** `solve` exits `0` with `zzz` 2.0, `bold` 2.0, and `atool` 1.0

#### Scenario: A newer version that cannot use the R needs a drop
- **WHEN** `tools` of the base has `lib2` 2.0 and a package that needs `lib >=2`, `demo` 1.0 needs nothing, `demo` 2.0 needs `r-base` and `lib2 <2`, `demo` 3.0 needs an R package and `lib <2`, and `[tools.dependencies]` requests `demo`
- **THEN** `solve` exits `0` with `demo` 1.0, and `older` has the newest version 3.0 and no request, because `demo >=2.0` stops

#### Scenario: A newer tool that needs no R does not drop the base
- **WHEN** `tools` of the base has a package that needs `lib >=2`, `picard` 3.5.0 needs `r-base`, `picard` 3.6.0 needs `lib <2`, and `[tools.dependencies]` requests `picard`
- **THEN** `solve` exits `0` with `picard` 3.5.0, no package of the base is dropped, and `older` has the newest version 3.6.0

#### Scenario: A newer tool does not take a tool that needs R back
- **WHEN** `tools` of the base has `openjdk` 25, `picard` 3.5.0 needs `r-base` and `openjdk >=17`, `picard` 2.20.4 needs only `openjdk <17`, `atool` 2.0 needs `openjdk <17`, `atool` 1.0 needs only `openjdk`, and `[tools.dependencies]` requests `picard` and `atool`
- **THEN** `solve` exits `0` with `picard` 3.5.0 and `atool` 1.0, and `older` names `atool`

#### Scenario: A dependency with an R package gives way to an older one
- **WHEN** `demo` needs `r-base` and `helper`, `helper` 2.0 needs an R package, `helper` 1.0 needs nothing, and `[tools.dependencies]` requests `demo`
- **THEN** `solve` exits `0` with `demo` and `helper` 1.0

#### Scenario: A tool that only excludes the R of `default` installs
- **WHEN** `demo` 2.0 has `r-base <4.5` in `constrains` and needs no R, alone or beside `demo` 1.0, which needs nothing, and `[tools.dependencies]` requests `demo`
- **THEN** `solve` exits `0` with `demo` 2.0, and `older` is empty

#### Scenario: A withdrawn tool cannot use the moved R
- **WHEN** `tools` of the base has `demo` 2.0, which needs R 4.6 and which no channel has any more, the channels have `demo` 1.0, which needs nothing, `[dependencies]` requests R 4.7, and `[tools.dependencies]` requests `demo`
- **THEN** `solve --json` exits `3`, and `reason` names `r-base`

#### Scenario: The newest build of a tool needs an R package
- **WHEN** build 1 of `demo` 1.0 needs an R package, build 0 of `demo` 1.0 or 1.0.0 needs nothing, and `[tools.dependencies]` requests `demo ==1.0`, alone or beside another tool
- **THEN** `solve --json` exits `3`, and `reason` names the R package

#### Scenario: A tool needs an R package
- **WHEN** the requested tool needs `r-base` and `r-ggplot2`, and `default` has the same `r-ggplot2`
- **THEN** `solve --json` exits `3`, `reason` names `r-ggplot2` and not `r-base`, and no lock exists

#### Scenario: A tool needs R packages through another package
- **WHEN** the requested tool needs `r-recommended`, `helper`, and `r-direct`, and `helper` needs `r-abc`
- **THEN** `reason` names `r-direct`

#### Scenario: The two platforms have another R
- **WHEN** `default` has R 4.6.2 on `linux-64` and 4.6.3 on `linux-aarch64`, and the versions of the requested tool each need one of them
- **THEN** each platform gets the version of the tool for its R

#### Scenario: A request moves R in `default`
- **WHEN** the base has no package that needs `r-base`, `[dependencies]` requests a newer `r-base`, and `[tools.dependencies]` requests a tool that needs this newer version
- **THEN** `solve` exits `0`, and `tools` has the tool and no R package

#### Scenario: A tool that needs R is in the wrong section
- **WHEN** `[dependencies]` requests a tool that needs `r-base` and that only the channels of `tools` have
- **THEN** `solve --json` exits `3`, and `hint` names the tool and `[tools.dependencies]`. When the base has no `r-base`, or the tool also needs an R package, `hint` is null

#### Scenario: Another request moves R, and a tool is in the wrong section
- **WHEN** the base has R 4.6.2, `[dependencies]` requests R 4.7 and a tool of the channels of `tools`, and the tool needs R 4.6
- **THEN** `hint` is null
- **WHEN** the tool needs R 4.7
- **THEN** `hint` names the tool and `[tools.dependencies]`

#### Scenario: A newer version in `default` moves R away from a tool
- **WHEN** a newer version of a package of `[dependencies]` needs R 4.7, and a tool of the project needs R 4.6
- **THEN** `older` has the package, and its request is null. Without the tool, `older` has the request

#### Scenario: A conda package in place of a PyPI one moves R away from a tool
- **WHEN** a PyPI request has no solution, the conda package of the same name needs R 4.7, and a tool of the project needs R 4.6
- **THEN** `hint` is null. Without the tool, `hint` names the conda package

#### Scenario: A tool of the project cannot use the R of the base
- **WHEN** a PyPI request has no solution, the conda package of the same name needs no R, the base has R 4.6, and a tool of the project needs R 4.5
- **THEN** `hint` is null. With a tool that needs R 4.6, `hint` names the conda package

#### Scenario: The newer version of an old tool needs R
- **WHEN** `tools` of the base has `lib` 2.0, `[tools.dependencies]` requests `atool`, `atool` 1.0 needs nothing, and `atool` 2.0 needs `r-base` and `lib <2`
- **THEN** `older` has `atool` with the version 1.0, the newest version 2.0, and the request `atool >=2.0`, and a solve with this request gives `atool` 2.0 and no R package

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
- **WHEN** `[dependencies]` requests a package that only the channels of `tools` have, and the package depends on Python or on an R package other than `r-base`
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
