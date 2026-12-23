## ADDED Requirements

### Requirement: `install` results
`planned` SHALL have the number of the next generation and the packages to build, each with its name and version. `built` SHALL have the file names of the archives. `locked` SHALL have the environments, each with the count and the bytes of its archives in `custom-pkgs/`, and the `moved` and `dropped` lists of `solve`. `passed` of `install check` SHALL have the packages that the check loaded in each environment, the reports of `load-check`, and `content`, the sha256 of the new generation. `failed` SHALL be the one of `load-check`, over all environments. `activated` SHALL have the number and the path of the generation. `conflict` SHALL be the one of `solve`. The steps of `install` SHALL have one JSON Schema.

#### Scenario: Each step validates
- **WHEN** a test runs each step of an install with `--json`, and `plan` also with a conflict
- **THEN** each document validates against the schema of `install`

## MODIFIED Requirements

### Requirement: `--json` gives one result document on stdout
Each subcommand (`solve`, `fetch`, `materialize`, `extract`, `load-check`, `elf-audit`, `sbom`, and each step of `install`) SHALL accept `--json`. With `--json`, stdout SHALL hold exactly one JSON document, the result of the subcommand, followed by one newline, and the human text SHALL go to stderr. Without `--json`, stdout SHALL not change. `--help` and `--version` SHALL print their text on stdout also with `--json`, because they are not a run of a subcommand. The exit code SHALL be the same with and without `--json` for the same input.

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
- `install plan`: `planned`, `conflict`, or `error`
- `install build`: `built` or `error`
- `install lock`: `locked`, `conflict`, or `error`
- `install check`: `passed`, `failed`, or `error`
- `install activate`: `activated` or `error`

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
