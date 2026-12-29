## MODIFIED Requirements

### Requirement: Documented exit codes and sanitized diagnostics
`inflexa-pkg` SHALL map every failure mode through one error type to documented exit codes (`0` success, `1` general error, `2` usage or validation error, `3` unsatisfiable dependency conflict, `4` network or channel error, `5` not implemented, `6` a license needs an attestation) and SHALL escape terminal control characters (other than newline and tab) in external parse and network error diagnostics.

#### Scenario: Control characters in invalid input are escaped
- **WHEN** a malformed TOML or lockfile containing ANSI escape bytes is passed to `inflexa-pkg`
- **THEN** `inflexa-pkg` exits with code `2` and stderr contains no raw escape byte
