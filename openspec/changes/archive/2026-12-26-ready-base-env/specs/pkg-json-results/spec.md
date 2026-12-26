## MODIFIED Requirements

### Requirement: `materialize` and `sbom` results
The `materialize` result SHALL hold `environment`, `platform`, `prefix`, `conda_packages`, `custom_conda_packages`, `pypi_packages`, `mode` (`reflink/hardlink`, `hardlink`, `symlink`, `copy`, `unpack`, or `none`), `copied_executable_bytes`, `prefix_bytes`, and `layer`, a boolean that is true when the prefix has only the files that the ready environment of `--base` does not have. The counts of a layer SHALL be the ones of its new packages. `copied_executable_bytes` and `prefix_bytes` are additive unsigned integer fields, and the `schema` number (`1`) SHALL not change. The `sbom` result SHALL hold `output` (the path of the SBOM), `components`, `conda`, and `pypi` (the counts).

#### Scenario: Materialize result gives the counts and the mode
- **WHEN** `materialize --json` assembles a prefix
- **THEN** the result gives `copied_executable_bytes` and `prefix_bytes` alongside the counts and the link mode that the text report gives, validates against `materialize --json-schema`, and keeps `"schema": 1`

#### Scenario: SBOM result gives the output path and the counts
- **WHEN** `sbom --json` writes an SBOM
- **THEN** the result gives the path and the counts that the text report gives

## ADDED Requirements

### Requirement: The results of an install name the ready base
`layered` of `install layer` SHALL have `environments`, one entry for each environment that `check` loads, with `environment` and `complete_because`, which SHALL be null when the environment has a layer, and else the reason in one line. Each entry of `environments` of `passed` SHALL have `ready`, a boolean that is true when `check` used `--ready` for it.

#### Scenario: A layer and its check
- **WHEN** `install layer --json` and `install check --ready default --json` run for an install that adds a package
- **THEN** the two documents validate against the schema of `install`, `complete_because` is null, and `ready` is true
