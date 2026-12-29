## MODIFIED Requirements

### Requirement: `solve` result
With the outcome `solved`, the `solve` result SHALL hold:
- `lock`: the path of the written `project.lock`
- `platforms`: the solved platforms
- `envs`: an object from each Tier 3 environment name to the path of its written lock
- `dropped`: one entry for each dropped catalog package (see the requirement of Tier 2 in `pkg-solve`), with the fields `name`, `version`, `ecosystem` (`conda` or `pypi`), `environment`, `platform`, `reason`, and `needed_by`, in the order of the solve
- `moved`: one entry for each base package that changed its version (see the requirement of Tier 1 in `pkg-solve`), with the fields `name`, `from`, `to`, `ecosystem` (the source of `from`: `conda` or `pypi`), `to_ecosystem` (the source of `to`), `to_package` (the name of the package in that source), `environment`, `platform`, `reason`, `needed_by`, `suggestion` (`pin-base` or null), `pin` (a requirement, or null when `suggestion` is null), and `warning` (a sentence or null), in the order of the solve
- `older`: one entry for each conda request without a version whose package is older than the newest one of its channel (see the requirement in `pkg-solve`), with the fields `name`, `version`, `newest`, `environment`, `platform`, and `request` (a requirement or null)

With the outcome `conflict`, the result SHALL hold `conflict` and, when a file exists at the `--output` path, `stale_lock` with that path. `conflict` SHALL have the fields:
- `root`: the `environment`, `platform`, and `ecosystem` of the solve that failed, and `requested`, the project requirements of that environment and ecosystem
- `solver`: `resolvo` for the ecosystem `conda`, `pubgrub` for the ecosystem `pypi`
- `chain`: a list of requirements (see the requirement of Tier 4 in `pkg-solve`)
- `reason`: the derivation of the solver, as the solver gives it
- `suggestion`: `relax-pin`, `replace-or-remove`, `named-environment`, or null
- `hint`: a sentence or null (see the requirement of Tier 4 in `pkg-solve`)

A requirement SHALL have the fields `name`, `specifier`, and `source`. `specifier` SHALL be the requirement as the solver saw it without the name, or `*` when it has no constraint. `source` SHALL be `project` for a requirement of `project.toml` and `base.lock` for a catalog package of the base lockfile.

`moved`, `older`, and `hint`, and `to_ecosystem`, `to_package`, and `warning` of `moved`, are additive fields, and the `schema` number of the `solve` result SHALL not change for them.

The text report of a solved result SHALL give one line for each move, with the ecosystem, the environment, the platform, the name, `from`, `to`, the requirements of `needed_by`, and `pin` when it is not null. When the source changes, the line SHALL name the new source and the package there. The line SHALL say that `pin` keeps the moved package at its base version, not the whole base. When `needed_by` is empty, the line SHALL say that the base version does not solve alone. The report SHALL also give one line for each entry of `older`, with each of its fields.

#### Scenario: Solved result names the written files
- **WHEN** `solve --json` succeeds for a project with the Tier 3 environment `legacy`
- **THEN** `outcome` is `solved`, `lock` is the path of `project.lock`, and `envs.legacy` is the path of `envs/legacy.lock`

#### Scenario: Conflict result has no lock
- **WHEN** `solve --json` fails with a Tier 4 conflict and no file exists at the `--output` path
- **THEN** `outcome` is `conflict`, the result has no `lock`, `envs`, `dropped`, `moved`, or `stale_lock` field, and no lockfile is written

#### Scenario: Conflict result names a stale lock
- **WHEN** `solve --json` fails with a Tier 4 conflict and an older `project.lock` exists at the `--output` path
- **THEN** the result holds `stale_lock` with that path, and the file does not change

#### Scenario: Solved result gives each move
- **WHEN** `solve --json` succeeds with a move of a base package
- **THEN** `moved` holds the entry with each field, the document validates against the schema that `--json-schema` prints, and the text report on stderr gives one line for the move

#### Scenario: Solved result gives the two sources of a move
- **WHEN** `solve --json` succeeds and a conda package replaces a wheel of the base in another version
- **THEN** the entry has the `ecosystem` `pypi`, the `to_ecosystem` `conda`, and the name of the conda package in `to_package`, the document validates against the schema, and the line on stderr names conda

### Requirement: `install` results
`planned` SHALL have the number of the next generation, `requests` (see its requirement), and the packages to build, each with its name and version. `planned` and `activated` SHALL have `older`, the list of `solve` for the requests of this install. They SHALL also have `repairs`, the repairs that the recipes of the install took, each one as the value of `--repair`. `built` SHALL have the file names of the archives. `not-built` SHALL have `failures`, one for each failed round of this install with the package, its version, the kind and the name of the cause, and the count of its builds, the last one at the end. It SHALL also have `candidates`, each possible repair as the value of `--repair`, `repair`, the one of them that `plan --after` takes, or null, `repairs`, the ones of this round that the active generation does not have, and `message`, the text of stderr. `locked` SHALL have the environments, each with the count and the bytes of its archives in `custom-pkgs/`, and the `moved` and `dropped` lists of `solve`. `passed` of `install check` SHALL have the packages that the check loaded in each environment, the reports of `load-check`, `content`, the sha256 of the new generation, and `warnings`, the dependencies and the side parts that did not load, each with its environment, its packages, its target, its cause, and `side_part`. `side_part` SHALL be true when the target is a side part of a package that must load. `failed` SHALL be the one of `load-check`, over all environments. `activated` SHALL have the number and the path of the generation, the `warnings` of `passed`, `removed`, the requests that left with their packages that stay, `left`, the other packages that left, and `changed`, the packages with another version, archive, or source. `conflict` SHALL be the one of `solve`. When `plan --after` ends with a conflict, its `reason` SHALL start with the failed build and the repair, before the derivation of the solver. The steps of `install` SHALL have one JSON Schema.

#### Scenario: Each step validates
- **WHEN** a test runs each step of an install with `--json`, and `plan` also with a conflict
- **THEN** each document validates against the schema of `install`

#### Scenario: A failed build validates
- **WHEN** a build fails with one possible repair, with two, and with none
- **THEN** each document validates against the schema of `install`
