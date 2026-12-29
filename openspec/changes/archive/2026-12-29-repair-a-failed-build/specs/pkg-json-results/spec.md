# pkg-json-results Delta

## MODIFIED Requirements

### Requirement: One envelope for each result, with the error outcome
Each result SHALL be a JSON object with the fields `schema` (the number `1`) and `outcome`. The values of `outcome` SHALL be:
- `solve`: `solved`, `conflict`, or `error`
- `fetch`: `fetched` or `error`
- `materialize`: `materialized` or `error`
- `extract`: `extracted` or `error`
- `load-check` and `elf-audit`: `passed`, `failed`, or `error`
- `sbom`: `written` or `error`
- `install plan`: `planned`, `conflict`, or `error`
- `install build`: `built`, `not-built`, or `error`
- `install lock`: `locked`, `conflict`, or `error`
- `install check`: `passed`, `failed`, or `error`
- `install activate`: `activated` or `error`

A result with the outcome `error` SHALL hold only `error`, with the fields `class` (`usage`, `io`, `network`, or `project-changed`), `message`, and, when the error names one, `target`. The class SHALL be `project-changed` when `install activate` stops because the active generation is not the one that `plan` read, and no other error SHALL have it. Each other class SHALL follow the exit code: `usage` for exit `2` and `5`, `network` for exit `4`, and `io` for each other exit code. `message` SHALL be the error text that stderr holds. A configuration error SHALL name the position of an entry and SHALL NOT quote the text of the entry, and a TOML error of the channel configuration SHALL give only its line and column. In the text of a third party, the user information of each URL with `://` SHALL be redacted, as a best effort. A channel SHALL appear by its label. `target` SHALL be the path of an I/O error or the redacted target of a network error.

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

### Requirement: `install` results
`planned` SHALL have the number of the next generation, `requests` (see its requirement), and the packages to build, each with its name and version. `planned` and `activated` SHALL have `repairs`, the repairs that the recipes of the install took, each one as the value of `--repair`. `built` SHALL have the file names of the archives. `not-built` SHALL have `failures`, one for each failed round of this install with the package, its version, the kind and the name of the cause, and the count of its builds, the last one at the end. It SHALL also have `candidates`, each possible repair as the value of `--repair`, `repair`, the one of them that `plan --after` takes, or null, `repairs`, the ones of this round that the active generation does not have, and `message`, the text of stderr. `locked` SHALL have the environments, each with the count and the bytes of its archives in `custom-pkgs/`, and the `moved` and `dropped` lists of `solve`. `passed` of `install check` SHALL have the packages that the check loaded in each environment, the reports of `load-check`, `content`, the sha256 of the new generation, and `warnings`, the dependencies and the side parts that did not load, each with its environment, its packages, its target, its cause, and `side_part`. `side_part` SHALL be true when the target is a side part of a package that must load. `failed` SHALL be the one of `load-check`, over all environments. `activated` SHALL have the number and the path of the generation, the `warnings` of `passed`, `removed`, the requests that left with their packages that stay, `left`, the other packages that left, and `changed`, the packages with another version, archive, or source. `conflict` SHALL be the one of `solve`. When `plan --after` ends with a conflict, its `reason` SHALL start with the failed build and the repair, before the derivation of the solver. The steps of `install` SHALL have one JSON Schema.

#### Scenario: Each step validates
- **WHEN** a test runs each step of an install with `--json`, and `plan` also with a conflict
- **THEN** each document validates against the schema of `install`

#### Scenario: A failed build validates
- **WHEN** a build fails with one possible repair, with two, and with none
- **THEN** each document validates against the schema of `install`
