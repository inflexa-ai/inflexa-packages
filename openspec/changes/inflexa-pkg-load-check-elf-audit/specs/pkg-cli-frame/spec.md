# Spec Delta

## REMOVED Requirements

### Requirement: Subcommand frame and version reporting
**Reason**: `load-check` and `elf-audit` (#14) are the last reserved subcommands. After #13 and #14, no subcommand is reserved, thus the scenario of a reserved subcommand has no subject.
**Migration**: The requirement "Subcommand frame with implemented subcommands" replaces it.

## ADDED Requirements

### Requirement: Subcommand frame with implemented subcommands
`inflexa-pkg` SHALL expose a static command-line interface with `--version`, `--help`, and the implemented `solve`, `materialize`, `load-check`, `elf-audit`, and `sbom` subcommands.

#### Scenario: Version and help succeed
- **WHEN** `inflexa-pkg --version` or `inflexa-pkg --help` runs
- **THEN** it prints version or usage output to stdout and exits with code `0`

#### Scenario: Invalid CLI usage fails with usage status
- **WHEN** an unknown subcommand, unknown flag, or missing required argument is passed
- **THEN** `inflexa-pkg` prints usage diagnostics to stderr and exits with code `2`
