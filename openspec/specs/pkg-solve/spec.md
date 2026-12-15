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

### Requirement: Tier 1 soft-prefers base lockfile versions
When requested packages in `project.toml` are compatible with the base catalog, `inflexa-pkg solve` SHALL soft-prefer locked versions from the base lockfile so compatible additions keep existing base package pins intact.

#### Scenario: Compatible addition preserves base lockfile pins
- **WHEN** `project.toml` adds a package compatible with the base catalog (for example adding `polars` alongside a locked `numpy`)
- **THEN** `inflexa-pkg solve` succeeds with exit code `0`, includes the requested package and its dependencies, and keeps unchanged base catalog packages at their locked versions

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

### Requirement: Regression of the scanpy, anndata, and numpy conflict
`inflexa-pkg solve` SHALL solve, or explain before any download, the request that the old package store refused: a base catalog with `pandas 2.3.3` and `numpy 2.5.5`, and a plan that adds `scanpy`, `anndata 0.13.2`, `h5py`, `contourpy`, and `matplotlib`, where `anndata 0.13.2` needs `numpy ==2.5.2`. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: The plan solves onto one numpy
- **WHEN** `project.toml` requests the plan with `anndata ==0.13.2`
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `numpy` (`2.5.2`) and one `matplotlib`, and no archive is downloaded

#### Scenario: A pinned numpy gives the chain
- **WHEN** `project.toml` requests the plan and pins `numpy ==2.5.5`
- **THEN** `solve --json` exits `3`, writes no lockfile, downloads no archive, `conflict.chain` holds exactly `anndata` (`==0.13.2`) and `numpy` (`==2.5.5`) with the source `project`, and `suggestion` is `relax-pin`

#### Scenario: A re-solve keeps no state from the earlier lock
- **WHEN** a `project.lock` from a solve of `pandas ==2.3.3` and `matplotlib ==3.11.2`, with `numpy 2.5.5`, exists at the `--output` path, and `project.toml` then requests the plan and `pandas ==2.3.3`
- **THEN** `solve --json` exits `0`, the new `project.lock` holds `numpy 2.5.2` and `matplotlib 3.11.1`, and it is equal to the lock that the same request writes where no earlier lock exists

### Requirement: Regression of the inflexa-mdvtools and anndata conflict
`inflexa-pkg solve` SHALL keep one `anndata` for the request that the old package store refused: a base catalog with `scanpy 1.12.6` and `anndata 0.13.2`, and a plan that adds `inflexa-mdvtools`, which needs `anndata >=0.12.2,<0.14`, where `anndata 0.13.5` is in the index. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: inflexa-mdvtools keeps the base anndata
- **WHEN** `project.toml` requests `inflexa-mdvtools` with no pin
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `anndata` (`0.13.2`) and `inflexa-mdvtools 1.3.0.post1`, each base package keeps its base version, and no archive is downloaded
