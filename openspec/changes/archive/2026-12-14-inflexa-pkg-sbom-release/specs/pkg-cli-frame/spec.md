# Spec Delta

## MODIFIED Requirements

### Requirement: Subcommand frame and version reporting
`inflexa-pkg` SHALL expose a static command-line interface with `--version`, `--help`, the implemented `solve` and `sbom` subcommands, and reserved placeholder subcommands (`materialize`, `load-check`, `elf-audit`) that report their tracking issue and exit with the not-implemented exit code.

#### Scenario: Version and help succeed
- **WHEN** `inflexa-pkg --version` or `inflexa-pkg --help` runs
- **THEN** it prints version or usage output to stdout and exits with code `0`

#### Scenario: Reserved subcommand exits cleanly with not-implemented status
- **WHEN** `inflexa-pkg materialize`, `load-check`, or `elf-audit` runs
- **THEN** it prints a clear message naming the subcommand and tracking issue to stderr and exits with code `5`

#### Scenario: Invalid CLI usage fails with usage status
- **WHEN** an unknown subcommand, unknown flag, or missing required argument is passed
- **THEN** `inflexa-pkg` prints usage diagnostics to stderr and exits with code `2`
