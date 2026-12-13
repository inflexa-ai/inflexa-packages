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

#### Scenario: Newer requested dependency drops conflicting unused catalog package
- **WHEN** `project.toml` requests a package and newer dependency version (for example `polars` with a newer `numpy`) that conflicts with an unused catalog package pinning an older version
- **THEN** `inflexa-pkg solve` succeeds with exit code `0`, drops the conflicting unused catalog package, prints the dropped package name in its output, keeps non-conflicting catalog packages intact, and writes an ABI-consistent `project.lock`

#### Scenario: Overlapping conflicts drop an inclusion-minimal deterministic subset
- **WHEN** two unused catalog packages mutually conflict only after applying `project.toml`'s request (so dropping either one suffices)
- **THEN** `inflexa-pkg solve` drops only one (deterministic inclusion-minimal subset), reports its name, and retains the other unused catalog package in `project.lock`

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

#### Scenario: Impossible single-process request prints conflict chain and exits with conflict code
- **WHEN** `project.toml` requests incompatible versions or packages in one environment (for example incompatible `numpy` constraints or a conda dependency cycle/version contradiction)
- **THEN** `inflexa-pkg solve` exits with code `3`, prints the conflict derivation chain naming the conflicting packages to stderr, writes no `project.lock`, and downloads no package archive
