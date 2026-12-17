# Spec Delta: pkg-json-results

## ADDED Requirements

### Requirement: `extract` result
The `extract` result with the outcome `extracted` SHALL hold `out` (the path of the extracted `pkg-cache/` directory), `platform`, `environments`, `conda_packages`, and `pypi_wheels` (the counts), and `extract --json-schema` SHALL print its JSON Schema without reading any input file.

#### Scenario: Extract result gives output path and extracted counts
- **WHEN** `extract --json` extracts verified `.conda`/`.tar.bz2` and `.whl` archives for a lockfile
- **THEN** `outcome` is `extracted`, the result gives `out`, `platform`, `environments`, `conda_packages`, and `pypi_wheels`, and validates against `extract --json-schema` under `"schema": 1`

## MODIFIED Requirements

### Requirement: `--json` gives one result document on stdout
Each subcommand (`solve`, `materialize`, `extract`, `load-check`, `elf-audit`, `sbom`) SHALL accept `--json`. With `--json`, stdout SHALL hold exactly one JSON document, the result of the subcommand, followed by one newline, and the human text SHALL go to stderr. Without `--json`, stdout SHALL not change. `--help` and `--version` SHALL print their text on stdout also with `--json`, because they are not a run of a subcommand. The exit code SHALL be the same with and without `--json` for the same input.

#### Scenario: Successful subcommand with `--json`
- **WHEN** a subcommand succeeds with `--json`
- **THEN** it exits `0`, stdout parses as one JSON object, and stderr holds the human text that stdout holds without `--json`

#### Scenario: Failure that is a result
- **WHEN** `solve --json` fails with a Tier 4 conflict, or `load-check --json` or `elf-audit --json` finds a failure
- **THEN** stdout holds the result with the outcome `conflict` or `failed`, stderr holds the human error text, and the exit code is `3` for the conflict and `1` for the check failure

### Requirement: One envelope for each result, with the error outcome
Each result SHALL be a JSON object with the fields `schema` (the number `1`) and `outcome`. The values of `outcome` SHALL be:
- `solve`: `solved`, `conflict`, or `error`
- `materialize`: `materialized` or `error`
- `extract`: `extracted` or `error`
- `load-check` and `elf-audit`: `passed`, `failed`, or `error`
- `sbom`: `written` or `error`

A result with the outcome `error` SHALL hold only `error`, with the fields `class` (`usage`, `io`, or `network`), `message`, and, when the error names one, `target`. The class SHALL follow the exit code: `usage` for exit `2` and `5`, `network` for exit `4`, and `io` for each other exit code. `message` SHALL be the error text that stderr holds. A configuration error SHALL name the position of an entry and SHALL NOT quote the text of the entry, and a TOML error of the channel configuration SHALL give only its line and column. In the text of a third party, the user information of each URL with `://` SHALL be redacted, as a best effort. A channel SHALL appear by its label. `target` SHALL be the path of an I/O error or the redacted target of a network error.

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

### Requirement: `materialize` and `sbom` results
The `materialize` result SHALL hold `environment`, `platform`, `prefix`, `conda_packages`, `custom_conda_packages`, `pypi_packages`, `mode` (`reflink/hardlink`, `hardlink`, `symlink`, `unpack`, or `none`), `copied_executable_bytes`, and `prefix_bytes`. `copied_executable_bytes` and `prefix_bytes` are additive unsigned integer fields, and the `schema` number (`1`) SHALL not change. The `sbom` result SHALL hold `output` (the path of the SBOM), `components`, `conda`, and `pypi` (the counts).

#### Scenario: Materialize result gives the counts and the mode
- **WHEN** `materialize --json` assembles a prefix
- **THEN** the result gives `copied_executable_bytes` and `prefix_bytes` alongside the counts and the link mode that the text report gives, validates against `materialize --json-schema`, and keeps `"schema": 1`

#### Scenario: SBOM result gives the output path and the counts
- **WHEN** `sbom --json` writes an SBOM
- **THEN** the result gives the path and the counts that the text report gives

### Requirement: `load-check` and `elf-audit` results
The `load-check` and `elf-audit` results with the outcome `passed` or `failed` SHALL hold `prefixes`, a list with one entry for each checked prefix. A `load-check` entry SHALL have `prefix`, `python_modules_checked`, `r_namespaces_checked`, `r_batches_run`, and `cli_binaries_checked`. An `elf-audit` entry SHALL have `prefix`, `elf_files_audited`, and `elf_files` (an additive list of walked ELF entries including intra-prefix ELF symlink aliases, each holding `file`, `kind` as `executable` or `library`, `dynamic`, and `real_path`; the `schema` number `1` SHALL not change). A `failed` result SHALL also hold `failures`, which is not empty. A `load-check` failure SHALL have `prefix`, `category` (`python`, `r`, or `cli`), `target`, and `detail`. An `elf-audit` failure SHALL have `prefix`, `file`, and `detail`.

#### Scenario: Load-check failure as data
- **WHEN** `load-check --json` runs on a prefix where a CLI binary cannot load a shared library
- **THEN** it exits `1`, `outcome` is `failed`, and `failures` holds an entry with the category `cli`, the binary as `target`, and the absent SONAME in `detail`

#### Scenario: ELF audit failure as data
- **WHEN** `elf-audit --json` runs on a prefix where an ELF file needs an absent SONAME
- **THEN** it exits `1`, `outcome` is `failed`, and `failures` holds an entry with the file and the absent SONAME in `detail`

#### Scenario: ELF audit result emits walked ELF entries on passed and failed runs
- **WHEN** `elf-audit --json` runs on a prefix with ELF executables and shared libraries
- **THEN** each `prefixes` entry includes `elf_files` with `file`, `kind`, `dynamic`, and `real_path`, validates against `elf-audit --json-schema`, and keeps `"schema": 1`
