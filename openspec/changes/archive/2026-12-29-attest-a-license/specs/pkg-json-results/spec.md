## ADDED Requirements

### Requirement: `needs-attestation` names each license that is not clear
`needs-attestation` SHALL hold only `packages`, one entry for each ecosystem, name, version, and `license_sha256`, sorted by these fields. An entry SHALL have:
- `ecosystem`: `conda` or `pypi`
- `name` and `version`
- `license`: the text that the package states, or null
- `reason`: `limited`, `unknown`, or `not-stated`
- `detail`: what the check found, as one line
- `text`: the text that a person reads and attests. It SHALL have each field and each file that is not open. When a file is there, only these SHALL stay out: the `file X` of R, and an expression in which each term is open or is a `LicenseRef-` with no limit and no addition. With more than one part, each part SHALL be a line `==> <name> <==`, the text, and a line end if the text has none
- `license_sha256`: the SHA-256 of the UTF-8 bytes of `text`, in lower-case hex

`planned`, `locked`, and `activated` SHALL also have `open_not_stated`, each new package that its license files or one field cleared beside another field that is not open or has a license text, one time, with `ecosystem`, `name`, and `version`.

#### Scenario: The digest is the one of the text
- **WHEN** a caller computes the SHA-256 of `text` of an entry
- **THEN** it is equal to `license_sha256`

#### Scenario: The result validates
- **WHEN** `install plan --json` stops at a license
- **THEN** the document validates against the schema of `install`, and the exit code is `6`

## MODIFIED Requirements

### Requirement: One envelope for each result, with the error outcome
Each result SHALL be a JSON object with the fields `schema` (the number `1`) and `outcome`. The values of `outcome` SHALL be:
- `solve`: `solved`, `conflict`, or `error`
- `fetch`: `fetched` or `error`
- `materialize`: `materialized` or `error`
- `extract`: `extracted` or `error`
- `load-check` and `elf-audit`: `passed`, `failed`, or `error`
- `sbom`: `written` or `error`
- `install plan`: `planned`, `needs-attestation`, `conflict`, or `error`
- `install build`: `built`, `not-built`, or `error`
- `install lock`: `locked`, `needs-attestation`, `conflict`, or `error`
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
