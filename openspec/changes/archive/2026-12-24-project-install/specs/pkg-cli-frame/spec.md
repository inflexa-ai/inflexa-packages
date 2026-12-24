## MODIFIED Requirements

### Requirement: Subcommand frame with implemented subcommands
`inflexa-pkg` SHALL expose a static command-line interface with `--version`, `--help`, and the implemented `solve`, `fetch`, `materialize`, `extract`, `load-check`, `elf-audit`, `sbom`, and `install` subcommands.

#### Scenario: Version and help succeed
- **WHEN** `inflexa-pkg --version` or `inflexa-pkg --help` runs
- **THEN** it prints version or usage output to stdout and exits with code `0`

#### Scenario: Invalid CLI usage fails with usage status
- **WHEN** an unknown subcommand, unknown flag, or missing required argument is passed
- **THEN** `inflexa-pkg` prints usage diagnostics to stderr and exits with code `2`
