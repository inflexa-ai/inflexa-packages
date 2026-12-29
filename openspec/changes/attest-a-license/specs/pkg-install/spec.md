## ADDED Requirements

### Requirement: The script gives the attestations to plan only
`scripts/project-install.sh --attestations <file>` SHALL mount the file read-only into the container of `plan`, and into no other container. When a step exits `6`, the script SHALL exit `6`, and with `--json` it SHALL print the result of the step. The folder `.install-<id>/` SHALL not stay.

#### Scenario: A stop and the next run
- **WHEN** an install stops at a license, and the same command runs again with `--attestations`
- **THEN** the first run exits `6` with the result, and the second run activates a generation
