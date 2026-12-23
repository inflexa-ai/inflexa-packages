## MODIFIED Requirements

### Requirement: `--json` gives one result document on stdout
Each subcommand (`solve`, `fetch`, `materialize`, `extract`, `load-check`, `elf-audit`, `sbom`) SHALL accept `--json`. With `--json`, stdout SHALL hold exactly one JSON document, the result of the subcommand, followed by one newline, and the human text SHALL go to stderr. Without `--json`, stdout SHALL not change. `--help` and `--version` SHALL print their text on stdout also with `--json`, because they are not a run of a subcommand. The exit code SHALL be the same with and without `--json` for the same input.

#### Scenario: Successful subcommand with `--json`
- **WHEN** a subcommand succeeds with `--json`
- **THEN** it exits `0`, stdout parses as one JSON object, and stderr holds the human text that stdout holds without `--json`

#### Scenario: Failure that is a result
- **WHEN** `solve --json` fails with a Tier 4 conflict, or `load-check --json` or `elf-audit --json` finds a failure
- **THEN** stdout holds the result with the outcome `conflict` or `failed`, stderr holds the human error text, and the exit code is `3` for the conflict and `1` for the check failure

### Requirement: One envelope for each result, with the error outcome
Each result SHALL be a JSON object with the fields `schema` (the number `1`) and `outcome`. The values of `outcome` SHALL be:
- `solve`: `solved`, `conflict`, or `error`
- `fetch`: `fetched` or `error`
- `materialize`: `materialized` or `error`
- `extract`: `extracted` or `error`
- `load-check` and `elf-audit`: `passed`, `failed`, or `error`
- `sbom`: `written` or `error`

A result with the outcome `error` SHALL hold only `error`, with the fields `class` (`usage`, `io`, or `network`), `message`, and, when the error names one, `target`. The class SHALL follow the exit code: `usage` for exit `2` and `5`, `network` for exit `4`, and `io` for each other exit code. `message` SHALL be the error text that stderr holds. A configuration error SHALL name the position of an entry and SHALL NOT quote the text of the entry, and a TOML error of the channel configuration SHALL give only its line and column. In the text of a third party, the user information of each URL with `://` SHALL be redacted, as a best effort. A channel SHALL appear by its label. `target` SHALL be the path of an I/O error or the redacted target of a network error.

#### Scenario: Usage error as a result
- **WHEN** a subcommand runs with `--json` and an unknown flag or a missing required argument
- **THEN** it exits `2`, stdout holds a result with the outcome `error` and the class `usage`, and stderr holds the usage text

#### Scenario: Network error as a result
- **WHEN** `solve --json` fails because the R2 channel returns HTTP 500
- **THEN** it exits `4`, and stdout holds a result with the outcome `error`, the class `network`, and a `target` that names the channel without credentials

#### Scenario: Credentials stay out of an error result
- **WHEN** `solve --json` fails with a configuration error for an entry with a user name and a password, also an entry without `://` and a TOML syntax error on its line, or with a network error for a URL with a user name and a password
- **THEN** neither stdout nor stderr holds the user name or the password, and a configuration error names the position of the entry

#### Scenario: I/O error as a result
- **WHEN** `solve --json` runs with a base lockfile path that does not exist
- **THEN** it exits `1`, and stdout holds a result with the outcome `error`, the class `io`, the path as `target`, and the message of stderr

### Requirement: `solve` result
With the outcome `solved`, the `solve` result SHALL hold:
- `lock`: the path of the written `project.lock`
- `platforms`: the solved platforms
- `envs`: an object from each Tier 3 environment name to the path of its written lock
- `dropped`: one entry for each dropped catalog package (see the requirement of Tier 2 in `pkg-solve`), with the fields `name`, `version`, `ecosystem` (`conda` or `pypi`), `environment`, `platform`, `reason`, and `needed_by`, in the order of the solve
- `moved`: one entry for each base package that changed its version (see the requirement of Tier 1 in `pkg-solve`), with the fields `name`, `from`, `to`, `ecosystem` (`conda` or `pypi`), `environment`, `platform`, `reason`, `needed_by`, `suggestion` (`pin-base` or null), and `pin` (a requirement, or null when `suggestion` is null), in the order of the solve

With the outcome `conflict`, the result SHALL hold `conflict` and, when a file exists at the `--output` path, `stale_lock` with that path. `conflict` SHALL have the fields:
- `root`: the `environment`, `platform`, and `ecosystem` of the solve that failed, and `requested`, the project requirements of that environment and ecosystem
- `solver`: `resolvo` for the ecosystem `conda`, `pubgrub` for the ecosystem `pypi`
- `chain`: a list of requirements (see the requirement of Tier 4 in `pkg-solve`)
- `reason`: the derivation of the solver, as the solver gives it
- `suggestion`: `relax-pin`, `replace-or-remove`, `named-environment`, or null
- `hint`: a sentence or null (see the requirement of Tier 4 in `pkg-solve`)

A requirement SHALL have the fields `name`, `specifier`, and `source`. `specifier` SHALL be the requirement as the solver saw it without the name, or `*` when it has no constraint. `source` SHALL be `project` for a requirement of `project.toml` and `base.lock` for a catalog package of the base lockfile.

`moved` and `hint` are additive fields, and the `schema` number of the `solve` result SHALL not change for them.

The text report of a solved result SHALL give one line for each move, with the ecosystem, the environment, the platform, the name, `from`, `to`, the requirements of `needed_by`, and `pin` when it is not null. The line SHALL say that `pin` keeps the moved package at its base version, not the whole base. When `needed_by` is empty, the line SHALL say that the base version does not solve alone.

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

## ADDED Requirements

### Requirement: `fetch` result
The `fetch` result with the outcome `fetched` SHALL hold `out` (the path of the directory), `platform`, `environment`, `archives` (the count of the files), and `bytes` (their size).

#### Scenario: Fetch result gives the path and the counts
- **WHEN** `fetch --json` downloads two archives
- **THEN** `outcome` is `fetched`, `archives` is `2`, `bytes` is the sum of the file sizes, and the document validates against `fetch --json-schema`
