# pkg-solve Specification

## Purpose
Defines `inflexa-pkg solve`, which reads a base lockfile in `pixi.lock` format and a project manifest (`project.toml`) to produce ABI-consistent lockfiles for `default`, `tools`, and named Tier 3 environments under the Tier 1 through Tier 4 conflict ladder.

## Requirements

### Requirement: Base lockfile reading and separate `default`/`tools` solving
`inflexa-pkg solve` SHALL read the base lockfile (`base.lock` in `ARCHITECTURE.md`, stored in `pixi.lock` format), read `project.toml`, solve the `default` and `tools` environments separately using each environment's isolated channel set, and write the resulting `project.lock` atomically in `pixi.lock` format without leaving partial output on failure.

#### Scenario: Separate environment isolation during solve
- **WHEN** `inflexa-pkg solve` runs on a base lockfile containing `default` and `tools` environments
- **THEN** `default` resolves only against `default` channels (plus optional R2 and PyPI), `tools` resolves only against `tools` channels (`conda-forge` and `bioconda`) with no PyPI packages, and `project.lock` preserves both solved environments

#### Scenario: Failed solve leaves no partial lockfile
- **WHEN** `inflexa-pkg solve` fails due to a conflict or network error in `default`, `tools`, or a Tier 3 named environment
- **THEN** all environments solve in memory before any write, so neither `project.lock` nor any `envs/<name>.lock` is written or truncated at the destination path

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

### Requirement: Tier 3 solves named per-project environments into `envs/<name>.lock`
`inflexa-pkg solve` SHALL support named per-project environments declared under `[envs.<name>]` in `project.toml`, validating environment names against path traversal and reserved names (`default`, `tools`) and writing each solved named environment to `envs/<name>.lock`.

#### Scenario: Conflicting active packages separated into a named environment
- **WHEN** `project.toml` requests one package set in the primary environment and a conflicting package set under `[envs.legacy]`
- **THEN** `inflexa-pkg solve` succeeds with exit code `0`, writes `project.lock` for the primary environment, and writes a valid solved lockfile at `envs/legacy.lock` for the named environment

#### Scenario: Unsafe or reserved named environment name is rejected
- **WHEN** `project.toml` declares an environment named `../escape`, `default`, or `tools`
- **THEN** `inflexa-pkg solve` rejects `project.toml` with exit code `2` before solving or writing any file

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

### Requirement: Regression of the scanpy, anndata, and numpy conflict
`inflexa-pkg solve` SHALL solve, or explain before any download, the request that the old package store refused: a base catalog with `pandas 2.3.3` and `numpy 2.5.5`, and a plan that adds `scanpy`, `anndata 0.13.2`, `h5py`, `contourpy`, and `matplotlib`, where `anndata 0.13.2` needs `numpy ==2.5.2`. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: The plan solves onto one numpy
- **WHEN** `project.toml` requests the plan with `anndata ==0.13.2`
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `numpy` (`2.5.2`) and one `matplotlib`, `moved` holds exactly `numpy` from `2.5.5` to `2.5.2` with `needed_by` `anndata` (`==0.13.2`, source `project`) and the suggestion `pin-base` with the `pin` `anndata` (`==0.13.5`), and no archive is downloaded

#### Scenario: A pinned numpy gives the chain
- **WHEN** `project.toml` requests the plan and pins `numpy ==2.5.5`
- **THEN** `solve --json` exits `3`, writes no lockfile, downloads no archive, `conflict.chain` holds exactly `anndata` (`==0.13.2`) and `numpy` (`==2.5.5`) with the source `project`, and `suggestion` is `relax-pin`

#### Scenario: A re-solve keeps no state from the earlier lock
- **WHEN** a `project.lock` from a solve of `pandas ==2.3.3` and `matplotlib ==3.11.2`, with `numpy 2.5.5`, exists at the `--output` path, and `project.toml` then requests the plan and `pandas ==2.3.3`
- **THEN** `solve --json` exits `0`, the new `project.lock` holds `numpy 2.5.2` and `matplotlib 3.11.1`, and it is equal to the lock that the same request writes where no earlier lock exists

### Requirement: Regression of the inflexa-mdvtools and anndata conflict
`inflexa-pkg solve` SHALL keep one `anndata` for the request that the old package store refused: a base catalog with `scanpy 1.12.6` and `anndata 0.13.2`, and a plan that adds `inflexa-mdvtools`, which needs `anndata >=0.12.2,<0.14`, where `anndata 0.13.5` is in the index. A request that also adds the upstream `mdvtools` SHALL keep the base when a version of `mdvtools` fits it, and SHALL report each move when a pin of `mdvtools` forces one. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: inflexa-mdvtools keeps the base anndata
- **WHEN** `project.toml` requests `inflexa-mdvtools` with no pin
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `anndata` (`0.13.2`) and `inflexa-mdvtools 1.3.0.post1`, each base package keeps its base version, and no archive is downloaded

#### Scenario: mdvtools with no pin keeps the base
- **WHEN** `project.toml` requests `inflexa-mdvtools` and `mdvtools`, each with no pin
- **THEN** `solve --json` exits `0` with the outcome `solved`, an empty `moved`, and an empty `dropped`, each base package keeps its base version, the lock holds `mdvtools 1.2.4`, and no archive is downloaded

#### Scenario: A pin of mdvtools reports each move
- **WHEN** `project.toml` requests `inflexa-mdvtools` and `mdvtools ==1.4.0`
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, and `moved` holds exactly `anndata` (`0.13.2` to `0.12.2`), `numpy` (`2.5.2` to `2.2.6`), `pandas` (`2.3.3` to `2.3.2`), and `scanpy` (`1.12.6` to `1.11.4`), each with `needed_by` `mdvtools` (`==1.4.0`, source `project`), the suggestion `pin-base`, and the `pin` `mdvtools` (`==1.2.4`)

#### Scenario: A re-solve without mdvtools changes nothing else
- **WHEN** a `project.lock` from the request of `inflexa-mdvtools` and `mdvtools` with no pin exists at the `--output` path, and `project.toml` then requests only `inflexa-mdvtools`
- **THEN** `solve --json` exits `0` with an empty `moved`, the new lock has no `mdvtools`, and each other PyPI record of the new lock is equal to its record in the earlier lock

### Requirement: Tier 1 pins the base versions first and reports each move
`inflexa-pkg solve` SHALL solve each environment and ecosystem in two passes over the base packages of the base lockfile. The base packages of an ecosystem are its packages in the base lockfile, the requested ones and the unused ones. A PyPI package that the solved conda packages give is not a base package of the PyPI solve: see the requirement of a base package that changes its source.

- A base package whose project requirement has a version constraint that excludes its base version moves by the request, for example `matplotlib ==3.11.2` with the base version `3.11.1`. No pass SHALL pin it. A project requirement that admits the base version changes nothing.
- Pass 1 SHALL pin each other base package to its version in the base lockfile. A pin SHALL be a hard root requirement of the solver: for PyPI, a uv root requirement `name===<version>`, not a uv `Preference` (PEP 440 `==<version>` also admits each local variant `<version>+<label>`); for conda, a resolvo root spec `name ==<version>` in `specs`, not an entry of `locked_packages`. If pass 1 solves, its result is the result of the tier, and only the requests move base packages. If a solution that `solve` keeps moves a base package that `moved` does not report, `solve` SHALL stop with a solve error that names the package.
- Pass 2 SHALL run only when pass 1 has no solution. Pass 2 SHALL prefer the base versions and not pin them. An operational error of pass 1 SHALL stop the solve.
- If pass 2 solves, `solve` SHALL pin each base package that pass 2 moved again (except a move by a request), in the order of the names, and SHALL keep the pin when the solve still succeeds. The base packages that stay off their base versions are the moves, an inclusion-minimal set, and `solve` SHALL report each move. The lock SHALL be the last solve that succeeded.
- The final solve of Tier 2, over the project requirements and the kept catalog packages, SHALL obey the same two passes. Thus no tier changes the version of a base package without a report.

For each move, the report SHALL give `from`, the base version, and `to`, the solved version. For conda, each SHALL be the text of the lockfile or of the record. For PyPI, each SHALL be the normalized PEP 440 form of the version. A pin fixes the version, not the artifact: a different conda build, or a different wheel or sdist of the base version, is not a move. A PyPI local variant `<version>+<label>` is a different version, thus its selection is a move. `ecosystem` SHALL be the source of the base version, and `to_ecosystem` and `to_package` SHALL be the source of the solved version and the name of the package there. The report SHALL also give `reason` and `needed_by`:
- For a move by a request, `needed_by` SHALL hold exactly that request with the source `project`, and the suggestion and `pin` SHALL be null.
- For each other move, `needed_by` SHALL be a minimal set of the project requirements of the same environment and ecosystem and the kept base packages, each kept package pinned to its base version, that cannot solve with the base version of the moved package. Minimal means that each proper subset solves with that base version. Each entry SHALL name the requirement and its source (`project` or `base.lock`). A pinned base package has the specifier `==<base version>`.
- When the base version of the moved package does not solve alone, that minimal set is empty. `needed_by` SHALL then hold only the conda requests of the requirement of the conda request that changes a wheel, and SHALL be empty when there is none.
- `reason` SHALL be the derivation that the solver gives, as it gives it, for the base version of the moved package with the requirements of `needed_by`.

A project requirement forces a move when the minimal set of the move holds it and no other requirement with the source `project`. The conda requests of the requirement of the conda request that changes a wheel do not count here. For each project requirement that forces a move, `solve` SHALL search the relaxed plan: the project requirements with that requirement relaxed, each kept base package pinned, each move that the requirement forces pinned, and the other moved unused packages by name. A relaxed requirement has no version constraint, and keeps each other part of the requirement. A PyPI requirement keeps its extras and its marker. A conda requirement keeps each other field, its build included. The search SHALL find the newest version of the package of that requirement that the relaxed plan accepts. Each solve of the search asks for a version newer than the version of the last solve (`>`), and the search stops when a solve fails. Thus the count of solves is one more than the count of versions that the search finds. If the plan accepts a version, each move that the requirement forces SHALL get the suggestion `pin-base` and `pin`: the requirement with only its version constraint replaced by `==<newest version>`, and the source `project`. Else the suggestion and `pin` SHALL be null.

The claim of `pin` is scoped to the moves that its requirement forces: `pin` keeps the base version of those moves. The relaxed solve leaves each other move free, thus a move that a different requirement forces can stay.

`solve` SHALL not search for a pin, and the suggestion and `pin` SHALL be null, when:
- `needed_by` holds two or more project requirements.
- The forcing requirement has no version constraint.
- The forcing requirement names a base package. A pin of it gives its base version, and undoes the request.

`inflexa-pkg` does not change the order of candidates of the solver (uv for PyPI, resolvo for conda). Thus each `to` version is the version that the solver selects. A PEP 440 `>V` excludes the post-releases and the local variants of `V`, thus the search of `pin` does not find a post-release or another local variant of a version that it found. When different sets of moves each solve, the order of the names decides which base packages move. When the search does not look for a pin, a pin of one requirement can still keep the base.

#### Scenario: Compatible addition preserves base lockfile pins
- **WHEN** `project.toml` adds a package compatible with the base catalog (for example adding `polars` alongside a locked `numpy`)
- **THEN** `inflexa-pkg solve` succeeds with exit code `0`, includes the requested package and its dependencies, keeps each base catalog package at its locked version, and reports no move

#### Scenario: A request with no pin takes a version that fits the base
- **WHEN** a version of a requested package fits each base version, and a newer version of it needs a different version of a base package
- **THEN** `solve --json` exits `0` with an empty `moved` and an empty `dropped`, and the lock holds the version that fits

#### Scenario: A move names the requirement that forced it
- **WHEN** `project.toml` pins a package version that needs a different version of a base package, and an older version of that package fits each base version
- **THEN** `solve --json` exits `0` with the outcome `solved`, `moved` names the base package with its base version as `from` and its solved version as `to`, `needed_by` holds exactly the pin with the source `project`, the suggestion is `pin-base`, and `pin` names the older version of the pinned package

#### Scenario: A conda move names the requirement that forced it
- **WHEN** a conda request in `[dependencies]` needs a different version of a requested or unused conda base package
- **THEN** `solve --json` gives a `moved` entry with the ecosystem `conda`, the base version as `from`, the solved version as `to`, and the conda request with the source `project` in `needed_by`

#### Scenario: A drop does not hide a move
- **WHEN** a request drops an unused catalog package in Tier 2, and the final solve of Tier 2 also needs a different version of a kept base package
- **THEN** `solve --json` gives the drop in `dropped` and the kept base package in `moved`

#### Scenario: A pin of a base package to another version is the request
- **WHEN** `project.toml` pins a base package to a version that is not its base version, and pins another base package to its base version
- **THEN** `solve --json` exits `0`, `moved` holds exactly the first package with `needed_by` that holds only its pin with the source `project`, a null suggestion, and a null `pin`, and each other base package keeps its base version

#### Scenario: The pin is the newest version that the plan accepts
- **WHEN** a forcing requirement has some versions that the relaxed plan accepts, and the solver selects an older one first
- **THEN** `pin` names the newest of them, and the count of relaxed solves is one more than the count of versions that the search finds

#### Scenario: A request on a base package gets no pin
- **WHEN** a request with a version constraint names a base package, and the request needs a different version of that base package
- **THEN** `solve --json` gives the move with `needed_by` that holds the request, and the suggestion and `pin` are null

#### Scenario: A move whose base version does not solve alone
- **WHEN** a conda request changes `python`, and the PyPI base version of a package has no artifact for the new `python`
- **THEN** `solve --json` gives the PyPI move with `needed_by` that holds exactly the conda request, a null suggestion, and a null `pin`

### Requirement: A source archive of the base serves only the Python of the base
`inflexa-pkg solve` SHALL permit a PyPI source archive only when `default` of the base lock has it, because `pkg-cache/` has its wheel for the Python of the base only. When the solved environment has another `major.minor` of Python than the base, `solve` SHALL permit no source archive, and SHALL give each such package in `dropped`.

#### Scenario: A named environment with another Python
- **WHEN** the base has Python 3.12 and a source archive of `annoy`, and a request moves Python of the environment to 3.13
- **THEN** the lock of the environment does not have `annoy`, and `dropped` names it

### Requirement: A base package of its own index comes only from that index
The base lockfile names the indexes of its environment. When the record of a PyPI base package names another index, `inflexa-pkg solve` SHALL take that package only from the index of the record, in each tier, also when a project requirement names the package, when a new package needs it, and when it is not in the plan as a base package. If a solved conda package has the name of the package, or its record names it as its PyPI package, that conda package replaces it, as for each other base package. Each other package SHALL come from `pypi_indexes` of the configuration, also when they are not the indexes of the base. The output lockfile SHALL keep the index of the record.

#### Scenario: A user adds a package beside torch for the CPU
- **WHEN** the base has `torch 2.5.1+cpu` from its own index, the configured index has `torch` with newer versions, and the project adds a package that does not need `torch`, or one that `torch 2.5.1` satisfies
- **THEN** `solve` keeps `torch 2.5.1+cpu`, reports no move, and adds no package that only the `torch` of the configured index needs

#### Scenario: A request that needs a newer torch gets the newer CPU version
- **WHEN** the project needs `torch >=2.6`, and the index of the record has `2.6.0+cpu`
- **THEN** `solve` takes `2.6.0+cpu` and reports the move

#### Scenario: A version that only the configured index has is a conflict
- **WHEN** the project needs a version of `torch` that the index of the record does not have
- **THEN** `solve` exits with the conflict code and names the requirement, and does not take the package from the configured index

#### Scenario: A conda package replaces the package of its own index
- **WHEN** the project requests a conda package with the name `torch`
- **THEN** `solve` takes the conda package, and the lockfile has no `torch` from PyPI

### Requirement: An index without its package list stops the solve
Before the PyPI solve, `inflexa-pkg solve` SHALL ask each index that gives PyPI base packages for the locked version of one of them: the index of each record that is not an index of the base environment, and `pypi_indexes` of the configuration for the other base packages. When the answer does not list that version, or there is no answer, `solve` SHALL exit with the network code, write no lockfile, and drop no base package. The message SHALL name the index and the package, and say that probably the network or a proxy did not give the package list.

#### Scenario: A proxy refuses the index of a base package
- **WHEN** the index of the record of `torch`, or the configured index, answers HTTP 403 or 404 for the base package
- **THEN** `solve` exits with the network code, names the index and the package, and writes no lockfile

#### Scenario: A login page takes the place of an index
- **WHEN** the index answers HTTP 200 with an HTML page that lists no file, or with a list that does not have the locked version, also when the project adds only a conda package
- **THEN** `solve` exits with the network code, names the index and the package, and writes no lockfile

### Requirement: A known answer replaces a solve
`inflexa-pkg solve` SHALL keep the answer of each solve of one environment, platform, and ecosystem, and SHALL not run a solve only to decide if a set of requirements solves when a kept answer decides it (a solve that gives the lock, a `reason`, or the names in a failure still runs):
- When a solution satisfies each requirement of a set, the set solves. A solution satisfies the project requirements of its own solve, each base package that it holds by name, and the pin of each base package that it holds at its base version.
- When each requirement of a set that cannot solve is in a larger set, the larger set cannot solve. The pin of a base package includes the requirement of that package by name.

An answer SHALL come only from a real solve. The text of a failure and the `needed_by` of an earlier move SHALL only select the set that `solve` tries next. An answer of a relaxed solve, and an answer of the solver that explains a Tier 4 conflict, SHALL not mix with the other answers, because those solves have other candidates.

`moved`, `dropped`, `needed_by`, `reason`, `suggestion`, `pin`, the lock, and the exit code SHALL be equal to the ones of a `solve` that runs each solve. The text of the solver in `reason` can list equal alternatives in another order in each run.

#### Scenario: The moves of one requirement share their cause
- **WHEN** one project requirement forces each of `N` moves alone, pass 2 moves only these packages, no other project requirement conflicts with the pin of a base package, and the failure of pass 1 names the requirement and the first of them
- **THEN** the trials and the explanations of the `N` moves cost exactly `N + 1` solves after pass 2, without the search of `pin`, and each move has its own `reason`

#### Scenario: A move with another cause does not get the cause of the move before it
- **WHEN** the request alone forces the move of one base package, and the request together with a kept base package forces the move of the next one
- **THEN** `needed_by` of the first move holds exactly the request, and `needed_by` of the second move holds the request and the pin of the kept base package

#### Scenario: The solver names no useful requirement
- **WHEN** the text of each failure names no requirement, or names wrong ones
- **THEN** the result is the same as with the correct names, and only the count of solves can grow

#### Scenario: A request that moves many native libraries
- **WHEN** a channel has the real records of the catalog and of the solution of `gdal 3.9.*`, and `[dependencies]` requests `gdal 3.9.*`
- **THEN** `solve` gives the drops and the moves of that request, each with its `needed_by`, and the count of solves is exactly the count that the test states

### Requirement: The trial of a hint explains nothing
The solve that proves a hint SHALL run no solve for a `needed_by`, a `reason`, a `pin`, or a minimal chain, because the hint reads only the packages and the outcome of that solve. Its packages and its outcome SHALL be equal to the ones of a solve with explanations, when no operational error stops an explanation.

#### Scenario: A solve without explanations gives the same packages
- **WHEN** the same request runs with and without explanations, for a request that moves a base package and for a request that drops some of them
- **THEN** the packages are equal, the solve without explanations gives no move and no drop, and the two counts of solves are exactly the counts that the test states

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

### Requirement: A base package that changes its source and its version is a move
After the solves of an environment, `inflexa-pkg solve` SHALL compare the Python packages of the base with the ones of the solution. When a Python package has another source, or another conda package gives it, and its version differs, `moved` SHALL have one entry for it. The entry of a conda package that moved already names its new version. A conda package whose version is not one of PEP 440 gives no Python package, as in the PyPI solve. Two versions that PEP 440 takes as equal are no move. A version with a local label differs from the version without it.

The version of a conda package SHALL count as the version of its Python package, also when the two names differ. When the PyPI names of a conda package (its `purls`, else its row in the list) have the name of the conda package and also other names, `moved` SHALL have no entry for the other names, because their versions are not in the metadata of the channel.

#### Scenario: A conda package replaces a wheel with an older version
- **WHEN** the base has the wheel `fsspec 2026.9.0`, and `[dependencies]` requests `s3fs ==2022.11.0`, which needs the conda package `fsspec 2022.11.0`
- **THEN** `solve --json` exits `0`, and `moved` has exactly one entry for `fsspec`, from `2026.9.0` of `pypi` to `2022.11.0` of `conda`, with `s3fs` (`==2022.11.0`) in `needed_by`

#### Scenario: The conda package has another name
- **WHEN** the base has the wheel `msgpack`, and a conda request brings `msgpack-python` in another version
- **THEN** the entry has the name `msgpack` and the `to_package` `msgpack-python`

#### Scenario: A replacement with the same version is no move
- **WHEN** a conda package replaces a wheel, and PEP 440 takes the two versions as equal, for example `2026.9.3` and `2026.09.3`
- **THEN** `moved` has no entry for the package

#### Scenario: A second Python package of a conda package has no entry
- **WHEN** the base has the wheels `rpy2 3.6.9` and `rpy2-rinterface 3.6.7`, and conda gives the two with its package `rpy2 3.6.9`
- **THEN** `moved` has no entry for `rpy2-rinterface`

#### Scenario: A wheel takes the place of a conda package that Tier 2 dropped
- **WHEN** a conda request drops a conda package of the base, and a wheel of the base brings the same Python package from PyPI in another version
- **THEN** `dropped` has the conda package, and `moved` has an entry from `conda` to `pypi` with the `needed_by` of the drop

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

### Requirement: A wheel that changes because of conda names the conda request
When the derivation of a move or of a drop of a PyPI package names a Python package that conda gives in another version than the base, `needed_by` SHALL also hold the requests that cause the change of that conda package. When it names a Python package of a conda package that Tier 2 dropped, `needed_by` SHALL also hold the project requests in `needed_by` of that drop. When the minimal set has no PyPI request, the derivation names no such package, and Python has another `major.minor` than in the base, `needed_by` SHALL also hold the requests that cause the change of `python`. These requests take part in the derivation, and are not a minimal set.

#### Scenario: A conda request changes a dependency of a wheel
- **WHEN** the wheel `gcsfs` of the base needs `fsspec >=2026.9.0`, and a conda request brings `fsspec 2022.11.0`
- **THEN** the move or the drop of `gcsfs` has the conda request in `needed_by`

#### Scenario: A conda request drops the package that a wheel needs
- **WHEN** a conda request drops the conda package `flowio 1.4.0`, and the wheel `flowkit` needs `flowio >=1`, which PyPI does not have
- **THEN** the move or the drop of `flowkit` has the conda request in `needed_by`

#### Scenario: A conda request changes Python
- **WHEN** a conda request changes `python`, and the base version of a wheel does not permit the new one
- **THEN** the move or the drop of the wheel has the conda request in `needed_by`

#### Scenario: A conflict of PyPI alone does not name the change of Python
- **WHEN** a conda request changes `python`, and a PyPI request moves a wheel that also permits the new Python
- **THEN** `needed_by` of that move holds only the PyPI request

### Requirement: A move to a lower major version gives a warning
When the major version of `to` is lower than the one of `from`, the entry in `moved` SHALL have a `warning`, a sentence with the package and the two versions, and `inflexa-pkg` SHALL write it as one line to stderr, with and without `--json`. Each other entry SHALL have a null `warning`. A warning SHALL change neither the outcome nor the exit code. The major version is the first number of the version, after the epoch.

#### Scenario: A conda request brings a lower major version
- **WHEN** a request moves a package from `2026.9.0` to `2022.11.0`
- **THEN** `solve` exits `0`, the entry has a `warning`, and stderr has the line, with and without `--json`

#### Scenario: A lower minor version gives no warning
- **WHEN** a request moves a package from `1.43.117` to `1.27.59`
- **THEN** `warning` is null, and stderr has no warning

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

### Requirement: The archives of the base and of the project are candidates
`solve` SHALL take each conda archive of the base as a candidate, also when no channel lists it any more or strict channel priority hides it, and also when the project has another version of the package. An install SHALL do the same with each conda archive of the active generation, in each environment, unless the project built the archive. When the solver takes the archive with the same sha256 from a channel, this requirement SHALL add no candidate for it. An added candidate SHALL have no preference. The archive that the solve prefers, which is the one of the active generation, else the one of the base, SHALL stay a candidate with its record of the lockfile, also when a channel lists the same archive. A package that the project built SHALL hide it in the same way as it hides an archive of a channel. `solve` SHALL ask the channels for each package that such an archive needs, also when no archive of a channel needs it. The reason of a conflict, of a move, and of a drop SHALL see the same candidates as the solve.

#### Scenario: Only the base has the version that a request excludes
- **WHEN** the base has `numpy` 2.0, no channel lists it, and the project requests `numcodecs`, whose newer versions need `numpy >=2`, and `numpy <2`
- **THEN** the entry of `numcodecs` in `moved` names the two requests

### Requirement: One conda package is the provider of a PyPI name
When some conda packages of an environment give one PyPI package, the provider SHALL be the one whose name in conda is the first in the order of the names. A conda package whose version is not one of PEP 440 SHALL be no provider. The order in which the solver gives the packages SHALL not change the provider.

#### Scenario: Two conda packages give one PyPI name in different versions
- **WHEN** the environment has `demo` 1.0 and `demo-base` 2.0 of conda, which give the PyPI package `demo`
- **THEN** the PyPI request `demo ==1.0` is satisfied, also when the two versions are exchanged and the request has the other version

### Requirement: A request with an older version names the newest one
When the solution has a package of a conda request without a version, in `default`, in `tools`, or in a named environment, and the channel that gives the package has a newer version for the platform, the result SHALL have an entry in `older`. The entry SHALL name the version of the solution and the newest version of the channel. Two spellings of one version, such as `1.0` and `1.0.0`, SHALL count as equal. A pre-release SHALL count only when the solution has a pre-release. `request` SHALL be the request for a newer version, or null when `solve` found none: `>=<version>`, or `>=<version>,<=<newest>` when the first one gives a pre-release. A complete solve of the environment with this request SHALL prove it: it gives a newer version on each platform that has an entry of this request, and it drops no package of the base. The proof is for this request alone. `solve` SHALL search a request for the first 10 requests only, and `request` of each other entry SHALL be null. The entry SHALL change no package of the solution. A PyPI request and a request with a version SHALL have no entry.

#### Scenario: A package of the base holds a tool at an old version
- **WHEN** `tools` of the base has `lib` 2.0, the channel has `old` 1.0 and `old` 2.0, which needs `lib <2`, and `[tools.dependencies]` requests `old`
- **THEN** the solution has `old` 1.0 and `lib` 2.0, and the entry has the version `1.0`, the newest version `2.0`, and the request `old >=2.0`

#### Scenario: The newest version has no solution
- **WHEN** the channel also has `old` 3.0, which needs a package that no channel has
- **THEN** the entry has the newest version `3.0` and the request `old >=2.0`

#### Scenario: More older versions than searches
- **WHEN** 11 requests have an older version than the channel on two platforms, and a newer version of each one solves
- **THEN** `older` has 22 entries, and only the two of the last request have no request

#### Scenario: The channel has a pre-release
- **WHEN** the solution has `old` 1.0, and the channel has only `old` 2.0rc1 as a newer version
- **THEN** `older` is empty

#### Scenario: A request would give a pre-release
- **WHEN** the solution has `old` 1.0, `old` 2.0 solves when a package of the base moves, and `old` 3.0rc1 solves too
- **THEN** the entry has the newest version `2.0` and the request `old >=2.0,<=2.0`

#### Scenario: A newer version drops a package of the base
- **WHEN** the base has `core`, which needs `lib >=2`, and `old` 2.0 needs `lib <2`
- **THEN** the entry has the newest version `2.0`, and `request` is null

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

### Requirement: The list of names has the packages of bioconda
`inflexa-catalog conda-names` SHALL write a row for each package of `conda-forge` and then for each package of `bioconda`, with the same rules for the two channels. A name that the source knows for `conda-forge` SHALL get no row for the package of `bioconda`, also when `conda-forge` has no Python package of this name. The list SHALL state the date of each of the two answers.

#### Scenario: A package that only bioconda has
- **WHEN** the source gives `edlib` for `python-edlib` of bioconda, and it does not know `python-edlib` of conda-forge
- **THEN** the list has the row `python-edlib edlib`

#### Scenario: A name that the two channels have
- **WHEN** the source gives another Python package for `tomli` of bioconda, and it knows `tomli` of conda-forge
- **THEN** the list has no row of bioconda for `tomli`
