## MODIFIED Requirements

### Requirement: Tier 4 reports the conflict chain before download or compile
When a single-process request in `project.toml` is unsatisfiable even after dropping all unused catalog packages, `inflexa-pkg solve` SHALL fail with exit code `3` and print the PubGrub or Resolvo conflict chain to stderr before downloading or compiling any package archive.

The conflict SHALL give:
- `chain`: a minimal set of the project requirements of the failed environment and ecosystem that cannot solve together, sorted by name, each with the source `project`. When the final solve after Tier 2 fails, the chain can also hold kept catalog packages with the source `base.lock`. Minimal means that each proper subset solves.
- `reason`: the derivation that the solver gives for that minimal set, as it gives it.
- `suggestion`: `relax-pin` when a requirement of the chain pins one exact version, else `replace-or-remove` when exactly one requirement of the chain has the source `project`, alone or with `base.lock` requirements, else `named-environment` when the chain holds two or more requirements, else null.
- `hint`: one sentence that names the way out, or null. The first of these that is true SHALL give it:
  1. A request of `[dependencies]` in the chain has no record in the channels of `default`, and the channels of `tools` have a record that it permits. The hint SHALL name `[tools.dependencies]`. An R package SHALL not get this hint.
  2. A PyPI request in the chain names a package that conda gives in a version that it excludes. The hint SHALL name the conda package, its version, and `[dependencies]` (`[envs.<name>.dependencies]` in a named environment).
  3. The chain has two or more requests of the project, and one of them solves alone. The hint SHALL name that request and `[envs.<name>]`. An exact pin comes before another request.

The text on stderr SHALL end with the hint when it is not null. When the query for a hint fails, the hint SHALL be null and the conflict SHALL stay.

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

#### Scenario: A tool in the wrong section gets a hint
- **WHEN** `[dependencies]` requests a package that only the channels of `tools` have
- **THEN** `solve --json` exits `3`, and `hint` names the package and `[tools.dependencies]`

#### Scenario: An R package of the tools channels gets no hint
- **WHEN** `[dependencies]` requests a `bioconductor-` package that only the channels of `tools` have
- **THEN** `solve --json` exits `3`, and `hint` is null

#### Scenario: A PyPI request against a conda package gets a hint
- **WHEN** conda gives `numpy` in version `2.1.0`, and `[pypi-dependencies]` requests `numpy >=2.3`
- **THEN** `solve --json` exits `3`, and `hint` names `numpy`, `2.1.0`, and `[dependencies]`

#### Scenario: A request that solves alone gets the hint of a named environment
- **WHEN** the chain has the pin `legacy-pkg ==1.0.0` and `numpy >=2.3`, and each one solves alone
- **THEN** `suggestion` is `relax-pin`, `hint` names `legacy-pkg ==1.0.0` and `[envs.<name>`, and stderr has the hint

#### Scenario: A request that no version gives has no hint
- **WHEN** the chain has only `core >=99`, which no version gives
- **THEN** `hint` is null
