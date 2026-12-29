## MODIFIED Requirements

### Requirement: Documented exit codes and sanitized diagnostics
`inflexa-pkg` SHALL map every failure mode through one error type to documented exit codes (`0` success, `1` general error, `2` usage or validation error, `3` unsatisfiable dependency conflict, `4` network or channel error, `5` not implemented, `6` a license that a person must attest, `7` a failed build that `install plan --after` can repair) and SHALL escape terminal control characters (other than newline and tab) in external parse and network error diagnostics.

#### Scenario: Control characters in invalid input are escaped
- **WHEN** a malformed TOML or lockfile containing ANSI escape bytes is passed to `inflexa-pkg`
- **THEN** `inflexa-pkg` exits with code `2` and stderr contains no raw escape byte

#### Scenario: Each exit code has one meaning
- **WHEN** a test reads the list of the exit codes of `inflexa-pkg` and `inflexa-r-recipes`
- **THEN** no two outcomes have the same code
