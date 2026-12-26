## MODIFIED Requirements

### Requirement: Tier 2 drops conflicting unused catalog packages and reports them
When a requested package conflicts with one or more unused catalog packages from the base lockfile, `inflexa-pkg solve` SHALL drop only the conflicting unused catalog packages, report each dropped package name, and produce an ABI-consistent `project.lock` keeping non-conflicting catalog packages intact.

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

## ADDED Requirements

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
For a wheel that a conda package replaces, `needed_by` SHALL hold the conda requests that lead to that package through the dependencies of the solution, and `reason` SHALL give the dependencies on the way. When a package on the way has a version in the base, and some of the requirements on it exclude that version, only these requirements count. At a conda package of the base that moved, the conda requests in `needed_by` of its move count. A conda package of the base with the same version and another build leads to each package of the solution that the requirements of its build in the base exclude. When there is none, `needed_by` SHALL hold each conda request, and `reason` SHALL say that the build does not tell the cause. `needed_by` can hold one request too many. When no way leads to a request, `needed_by` SHALL hold each conda request of the environment. `suggestion` and `pin` SHALL be null.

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
