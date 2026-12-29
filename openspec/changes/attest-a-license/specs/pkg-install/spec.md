## ADDED Requirements

### Requirement: The script gives the attestations to plan only
`scripts/project-install.sh --attestations <file>` SHALL mount the file read-only into the container of `plan`, and into no other container. When a step exits `6`, the script SHALL exit `6`, and with `--json` it SHALL print the result of the step. The folder `.install-<id>/` SHALL not stay.

#### Scenario: A stop and the next run
- **WHEN** an install stops at a license, and the same command runs again with `--attestations`
- **THEN** the first run exits `6` with the result and the project is empty, and the second run activates a generation

## MODIFIED Requirements

### Requirement: Only the last step of an install changes what is active
`inflexa-pkg install` SHALL have the steps `plan`, `build`, `lock`, `check`, and `activate`, and the step `layer` before `check`, which an install can leave out. `plan`, `lock`, `layer`, `check`, and `activate` SHALL take `--project <dir>` and `--id <id>`, and SHALL work in `<project>/.install-<id>/`. The active generation of a project SHALL be its directory `gen-<N>` with the highest number. Only `activate` SHALL make a `gen-<N>`, with one rename of a complete directory. A generation SHALL hold `project.toml`, `project.lock`, `envs/<name>.lock` for each named environment, `custom-pkgs/<env>/` for each environment, and `attestations.json` when it has an attestation. No step SHALL change the content of a generation.

#### Scenario: The first install makes the first generation
- **WHEN** the steps run for a project directory without a generation
- **THEN** `gen-1/` has the request in `project.toml`, its solved `project.lock`, and each archive that the base does not have, and `.install-<id>/` is gone

#### Scenario: Each other step leaves the list of generations
- **WHEN** an install stops after `plan`, `build`, `lock`, `layer`, or `check`
- **THEN** the project has the same generations as before, and a later install with another id succeeds

#### Scenario: A second install keeps the first generation
- **WHEN** a second install succeeds
- **THEN** `gen-2/` has the requests of the two installs, and each file of `gen-1/` has the same content, mode, and modification time as before
