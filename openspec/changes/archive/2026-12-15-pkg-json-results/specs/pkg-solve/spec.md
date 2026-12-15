## MODIFIED Requirements

### Requirement: Tier 2 drops conflicting unused catalog packages and reports them
When a requested package conflicts with one or more unused catalog packages from the base lockfile, `inflexa-pkg solve` SHALL drop only the conflicting unused catalog packages, report each dropped package name, and produce an ABI-consistent `project.lock` keeping non-conflicting catalog packages intact.

For each dropped package, the report SHALL give its version in the base lockfile, a `reason`, and `needed_by`:
- `reason` SHALL be the derivation that the solver gives, as it gives it, for the dropped package with the requirements of `needed_by`.
- `needed_by` SHALL be a minimal set of the direct requirements of the solve (the project requirements of the same environment and ecosystem, then the kept catalog packages) that cannot solve with the dropped package. Minimal means that each proper subset solves with the dropped package. Each entry SHALL name the requirement and its source (`project` or `base.lock`).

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
- `chain`: a minimal set of the project requirements of the failed environment and ecosystem that cannot solve together, sorted by name, each with the source `project`. When the final solve after Tier 2 fails, the chain can also hold kept catalog packages with the source `base.lock`. Minimal means that each proper subset solves.
- `reason`: the derivation that the solver gives for that minimal set, as it gives it.
- `suggestion`: `relax-pin` when a requirement of the chain pins one exact version, else `replace-or-remove` when exactly one requirement of the chain has the source `project`, alone or with `base.lock` requirements, else `named-environment` when the chain holds two or more requirements, else null.

When the `tools` environment resolves an R package, the conflict SHALL name the R package and its version in `reason`, give an empty `chain`, and give the suggestion null.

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
