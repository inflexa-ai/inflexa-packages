# pkg-json-results Specification

## Purpose
Defines the machine contract of `inflexa-pkg`: the `--json` result and the `--json-schema` output of each subcommand, the stream rules, and the exit codes with `--json`.

## Requirements

### Requirement: `--json` gives one result document on stdout
Each subcommand (`solve`, `fetch`, `materialize`, `extract`, `load-check`, `elf-audit`, `sbom`, and each step of `install`) SHALL accept `--json`. With `--json`, stdout SHALL hold exactly one JSON document, the result of the subcommand, followed by one newline, and the human text SHALL go to stderr. Without `--json`, stdout SHALL not change. `--help` and `--version` SHALL print their text on stdout also with `--json`, because they are not a run of a subcommand. The exit code SHALL be the same with and without `--json` for the same input.

#### Scenario: Successful subcommand with `--json`
- **WHEN** a subcommand succeeds with `--json`
- **THEN** it exits `0`, stdout parses as one JSON object, and stderr holds the human text that stdout holds without `--json`

#### Scenario: Failure that is a result
- **WHEN** `solve --json` fails with a Tier 4 conflict, or `load-check --json` or `elf-audit --json` finds a failure
- **THEN** stdout holds the result with the outcome `conflict` or `failed`, stderr holds the human error text, and the exit code is `3` for the conflict and `1` for the check failure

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

### Requirement: Each result validates against its schema
`<subcommand> --json-schema` SHALL print the JSON Schema of the result of that subcommand, with each outcome of the subcommand, to stdout and exit `0`. It SHALL need no other argument and SHALL read no input file. Each result SHALL validate against the schema that the same binary prints for its subcommand.

#### Scenario: Schema without the required arguments
- **WHEN** `inflexa-pkg materialize --json-schema` runs without `--pkg-cache`, or `inflexa-pkg load-check --json-schema` runs without `--prefix`
- **THEN** it prints a JSON Schema document and exits `0`

#### Scenario: Each result validates
- **WHEN** a test runs each subcommand with `--json` on its success path, `solve`, `load-check`, and `elf-audit` also on their failure paths, and a subcommand on an error path
- **THEN** each stdout document validates against the schema that `--json-schema` prints for that subcommand

### Requirement: `solve` result
With the outcome `solved`, the `solve` result SHALL hold:
- `lock`: the path of the written `project.lock`
- `platforms`: the solved platforms
- `envs`: an object from each Tier 3 environment name to the path of its written lock
- `dropped`: one entry for each dropped catalog package (see the requirement of Tier 2 in `pkg-solve`), with the fields `name`, `version`, `ecosystem` (`conda` or `pypi`), `environment`, `platform`, `reason`, and `needed_by`, in the order of the solve
- `moved`: one entry for each base package that changed its version (see the requirement of Tier 1 in `pkg-solve`), with the fields `name`, `from`, `to`, `ecosystem` (the source of `from`: `conda` or `pypi`), `to_ecosystem` (the source of `to`), `to_package` (the name of the package in that source), `environment`, `platform`, `reason`, `needed_by`, `suggestion` (`pin-base` or null), `pin` (a requirement, or null when `suggestion` is null), and `warning` (a sentence or null), in the order of the solve
- `older`: one entry for each platform and request without a version whose package is older than the newest one of its channel or of its index (see the requirement in `pkg-solve`), with the fields `name`, `version`, `newest`, `ecosystem` (the one of the request), `environment`, `platform`, `request` (a requirement or null), `searched`, and `hint` (a sentence or null)

With the outcome `conflict`, the result SHALL hold `conflict` and, when a file exists at the `--output` path, `stale_lock` with that path. `conflict` SHALL have the fields:
- `root`: the `environment`, `platform`, and `ecosystem` of the solve that failed, and `requested`, the project requirements of that environment and ecosystem
- `solver`: `resolvo` for the ecosystem `conda`, `pubgrub` for the ecosystem `pypi`
- `chain`: a list of requirements (see the requirement of Tier 4 in `pkg-solve`)
- `reason`: the derivation of the solver, as the solver gives it
- `suggestion`: `relax-pin`, `replace-or-remove`, `named-environment`, or null
- `hint`: a sentence or null (see the requirement of Tier 4 in `pkg-solve`)

A requirement SHALL have the fields `name`, `specifier`, and `source`. `specifier` SHALL be the requirement as the solver saw it without the name, or `*` when it has no constraint. `source` SHALL be `project` for a requirement of `project.toml` and `base.lock` for a catalog package of the base lockfile.

`moved`, `older`, and `hint`, and `to_ecosystem`, `to_package`, and `warning` of `moved`, are additive fields, and the `schema` number of the `solve` result SHALL not change for them.

The text report of a solved result SHALL give one line for each move, with the ecosystem, the environment, the platform, the name, `from`, `to`, the requirements of `needed_by`, and `pin` when it is not null. When the source changes, the line SHALL name the new source and the package there. The line SHALL say that `pin` keeps the moved package at its base version, not the whole base. When `needed_by` is empty, the line SHALL say that the base version does not solve alone. The report SHALL also give one line for each entry of `older`, with each of its fields.

#### Scenario: Solved result names the written files
- **WHEN** `solve --json` succeeds for a project with the Tier 3 environment `legacy`
- **THEN** `outcome` is `solved`, `lock` is the path of `project.lock`, and `envs.legacy` is the path of `envs/legacy.lock`

#### Scenario: Conflict result has no lock
- **WHEN** `solve --json` fails with a Tier 4 conflict and no file exists at the `--output` path
- **THEN** `outcome` is `conflict`, the result has no `lock`, `envs`, `dropped`, `moved`, or `stale_lock` field, and no lockfile is written

#### Scenario: Conflict result names a stale lock
- **WHEN** `solve --json` fails with a Tier 4 conflict and an older `project.lock` exists at the `--output` path
- **THEN** the result holds `stale_lock` with that path, and the file does not change

#### Scenario: Solved result gives each move
- **WHEN** `solve --json` succeeds with a move of a base package
- **THEN** `moved` holds the entry with each field, the document validates against the schema that `--json-schema` prints, and the text report on stderr gives one line for the move

#### Scenario: Solved result gives the two sources of a move
- **WHEN** `solve --json` succeeds and a conda package replaces a wheel of the base in another version
- **THEN** the entry has the `ecosystem` `pypi`, the `to_ecosystem` `conda`, and the name of the conda package in `to_package`, the document validates against the schema, and the line on stderr names conda

### Requirement: `materialize` and `sbom` results
The `materialize` result SHALL hold `environment`, `platform`, `prefix`, `conda_packages`, `custom_conda_packages`, `pypi_packages`, `mode` (`reflink/hardlink`, `hardlink`, `symlink`, `copy`, `unpack`, or `none`), `copied_executable_bytes`, `prefix_bytes`, and `layer`, a boolean that is true when the prefix has only the files that the ready environment of `--base` does not have. The counts of a layer SHALL be the ones of its new packages. `copied_executable_bytes` and `prefix_bytes` are additive unsigned integer fields, and the `schema` number (`1`) SHALL not change. The `sbom` result SHALL hold `output` (the path of the SBOM), `components`, `conda`, and `pypi` (the counts).

#### Scenario: Materialize result gives the counts and the mode
- **WHEN** `materialize --json` assembles a prefix
- **THEN** the result gives `copied_executable_bytes` and `prefix_bytes` alongside the counts and the link mode that the text report gives, validates against `materialize --json-schema`, and keeps `"schema": 1`

#### Scenario: SBOM result gives the output path and the counts
- **WHEN** `sbom --json` writes an SBOM
- **THEN** the result gives the path and the counts that the text report gives

### Requirement: `load-check` and `elf-audit` results
The `load-check` and `elf-audit` results with the outcome `passed` or `failed` SHALL hold `prefixes`, a list with one entry for each checked prefix. A `load-check` entry SHALL have `prefix`, `python_modules_checked`, `r_namespaces_checked`, `r_batches_run`, `cli_binaries_checked`, and `accepted`. An `elf-audit` entry SHALL have `prefix`, `elf_files_audited`, `accepted`, and `elf_files` (an additive list of walked ELF entries including intra-prefix ELF symlink aliases, each holding `file`, `kind` as `executable` or `library`, `dynamic`, and `real_path`; the `schema` number `1` SHALL not change). A `failed` result SHALL also hold `failures`, which is not empty. A `load-check` failure SHALL have `prefix`, `category` (`python`, `r`, or `cli`), `target`, and `detail`. An `elf-audit` failure SHALL have `prefix`, `file`, and `detail`. `accepted` SHALL hold the failures that a row of `--exceptions` accepts, in the same form, and SHALL be empty without the option.

#### Scenario: Load-check failure as data
- **WHEN** `load-check --json` runs on a prefix where a CLI binary cannot load a shared library
- **THEN** it exits `1`, `outcome` is `failed`, and `failures` holds an entry with the category `cli`, the binary as `target`, and the absent SONAME in `detail`

#### Scenario: ELF audit failure as data
- **WHEN** `elf-audit --json` runs on a prefix where an ELF file needs an absent SONAME
- **THEN** it exits `1`, `outcome` is `failed`, and `failures` holds an entry with the file and the absent SONAME in `detail`

#### Scenario: ELF audit result emits walked ELF entries on passed and failed runs
- **WHEN** `elf-audit --json` runs on a prefix with ELF executables and shared libraries
- **THEN** each `prefixes` entry includes `elf_files` with `file`, `kind`, `dynamic`, and `real_path`, validates against `elf-audit --json-schema`, and keeps `"schema": 1`

### Requirement: `extract` result
The `extract` result with the outcome `extracted` SHALL hold `out` (the path of the extracted `pkg-cache/` directory), `platform`, `environments`, `conda_packages`, and `pypi_wheels` (the counts), and `extract --json-schema` SHALL print its JSON Schema without reading any input file.

#### Scenario: Extract result gives output path and extracted counts
- **WHEN** `extract --json` extracts verified `.conda`/`.tar.bz2` and `.whl` archives for a lockfile
- **THEN** `outcome` is `extracted`, the result gives `out`, `platform`, `environments`, `conda_packages`, and `pypi_wheels`, and validates against `extract --json-schema` under `"schema": 1`

### Requirement: `fetch` result
The `fetch` result with the outcome `fetched` SHALL hold `out` (the path of the directory), `platform`, `environment`, `archives` (the count of the files), and `bytes` (their size).

#### Scenario: Fetch result gives the path and the counts
- **WHEN** `fetch --json` downloads two archives
- **THEN** `outcome` is `fetched`, `archives` is `2`, `bytes` is the sum of the file sizes, and the document validates against `fetch --json-schema`

### Requirement: `install` results
`planned` SHALL have the number of the next generation, `requests` (see its requirement), and the packages to build, each with its name, its version, and `source`, the address of its source. `planned` and `activated` SHALL have `older`, the list of `solve` for the requests of this install. They SHALL also have `repairs`, the repairs that the recipes of the install took, each one as the value of `--repair`, also the ones that the generator finds in a `NAMESPACE`, and `lost_names` (see "An install names each lost function"). `built` SHALL have the file names of the archives. `not-built` SHALL have `failures`, one for each failed round of this install with the package, its version, the kind and the name of the cause, and the count of its builds, the last one at the end. It SHALL also have `candidates`, each possible repair as the value of `--repair`, `repair`, the one of them that `plan --after` takes, or null, `repairs`, the ones that a person or a round of this install selected and that the active generation does not have, and `message`, the text of stderr. `locked` SHALL have the environments, each with the count and the bytes of its archives in `custom-pkgs/`, and the `moved` and `dropped` lists of `solve`. `passed` of `install check` SHALL have the packages that the check loaded in each environment, the reports of `load-check`, `content`, the sha256 of the new generation, and `warnings`, the dependencies and the side parts that did not load, each with its environment, its packages, its target, its cause, and `side_part`. `passed` SHALL also have `data`, each package of the checked `default` with data, with the count of its `files` and their `bytes`, and `gets_data`, each `package` that can get data at its first use, with its `namespace`, the name in R, and the `arguments` of the install that gets the data. `side_part` SHALL be true when the target is a side part of a package that must load, or a program of such a tool that has another program that starts. `failed` SHALL be the one of `load-check`, over all environments. `activated` SHALL have the number and the path of the generation, the `warnings` and the `gets_data` of `passed`, `data`, the entries of `passed` for the packages that this install built, each one also with its `version` and the `source` of the package, `removed`, the requests that left with their packages that stay, `left`, the other packages that left, and `changed`, the packages with another version, archive, or source. `conflict` SHALL be the one of `solve`. When `plan --after` ends with a conflict, its `reason` SHALL start with the failed build and the repair, before the derivation of the solver. The steps of `install` SHALL have one JSON Schema.

#### Scenario: Each step validates
- **WHEN** a test runs each step of an install with `--json`, and `plan` also with a conflict
- **THEN** each document validates against the schema of `install`

#### Scenario: A failed build validates
- **WHEN** a build fails with one possible repair, with two, and with none
- **THEN** each document validates against the schema of `install`

### Requirement: The JSON Schema states the limit of `pin`
The JSON Schema of the `solve` result SHALL describe `moved[].pin`: the forcing requirement with the newest version that the search found, which keeps the base version of the moved package. The description SHALL say that `pin` is not always the newest version that exists, because the search for a PyPI package skips each post-release and each local version (`+label`) of a version that it found.

#### Scenario: The schema describes `pin`
- **WHEN** a user runs `inflexa-pkg solve --json-schema`
- **THEN** the description of `pin` says that the search skips post-releases and local versions

### Requirement: The results of an install name the ready base
`layered` of `install layer` SHALL have `environments`, one entry for each environment that `check` loads, with `environment` and `complete_because`, which SHALL be null when the environment has a layer, and else the reason in one line. Each entry of `environments` of `passed` SHALL have `ready`, a boolean that is true when `check` used `--ready` for it.

#### Scenario: A layer and its check
- **WHEN** `install layer --json` and `install check --ready default --json` run for an install that adds a package
- **THEN** the two documents validate against the schema of `install`, `complete_because` is null, and `ready` is true

### Requirement: `planned` names the package of each request
`requests` of `planned` SHALL have exactly one entry for each `--conda`, `--pypi`, `--tool`, `--cran`, `--bioc`, and `--github` of the command line, in this order of the flags, and in the order of the command line inside of one flag. An entry SHALL have:
- `flag`: `conda`, `pypi`, `tool`, `cran`, `bioc`, or `github`
- `request`: the text of the argument, unchanged
- `environment`, `section`, and `name`: the place of the request in `project.toml` of the new generation, in the form of `removed` of `activated`
- `value`: the request that `project.toml` of the new generation has there, as text, such as `dep >=2` or `polars[all]>=1`
- `replaces`: the request that `project.toml` of the active generation has in the same place, in the same form, also when it is equal to `value`, or null. A removal of the same install SHALL not change it.

When the recipe generator does not name the package of each request, `plan` SHALL exit `1`. The text report SHALL have one line for each entry.

#### Scenario: Each kind of request
- **WHEN** an install has one request of each flag, or a conda and a PyPI request with `--env legacy`
- **THEN** each entry has the text of its request, and its place and its `value` are the ones of `project.toml` of the new generation

#### Scenario: Two repositories
- **WHEN** an install has two `--github` requests, and the name of a package is not the one of its repository
- **THEN** each entry has the name of the package that its own repository gave

#### Scenario: A report that does not name each request
- **WHEN** the report of the recipe generator has no package for a request, two packages for one request, or a package for no request of the command line
- **THEN** `plan` exits `1`, and the project has the same generations as before

#### Scenario: A request replaces an earlier one
- **WHEN** the active generation has `dep >=1`, and an install requests `--conda 'dep >=2'`
- **THEN** `value` is `dep >=2`, `replaces` is `dep >=1`, and after `plan` the project has the same generations as before

#### Scenario: The same request again
- **WHEN** the active generation has the same request
- **THEN** `replaces` is equal to `value`

#### Scenario: The same name in another place
- **WHEN** the active generation has `dep` in another section or another environment only
- **THEN** `replaces` is null

#### Scenario: A removal and a new request for one place
- **WHEN** an install has `--remove` for a request and a new request for the same place
- **THEN** `replaces` is the value that the active generation has

### Requirement: `needs-attestation` names each license that is not clear
`needs-attestation` SHALL hold only `packages`, one entry for each ecosystem, name, version, and `license_sha256`, sorted by these fields. An entry SHALL have:
- `ecosystem`: `conda` or `pypi`
- `name` and `version`
- `license`: the text that the package states, or null
- `reason`: `limited`, `unknown`, or `not-stated`
- `detail`: what the check found, as one line
- `text`: the text that a person reads and attests. It SHALL have each field and each file that is not open. When a file is there, only these SHALL stay out: the `file X` of R, and an expression in which each term is open or is a `LicenseRef-` with no limit and no addition. With more than one part, each part SHALL be a line `==> <name> <==`, the text, and a line end if the text has none
- `license_sha256`: the SHA-256 of the UTF-8 bytes of `text`, in lower-case hex

`planned`, `locked`, and `activated` SHALL also have `open_not_stated`, each new package that its license files or one field cleared beside another field that is not open or has a license text, one time, with `ecosystem`, `name`, and `version`. They SHALL also have `left_out`, each package that a named environment does not get, because no request needs it and a license is not clear, sorted by `environment`, `ecosystem`, `name`, and `version`. An entry SHALL have these fields and `needs`: null when the license of the package is not clear, or else the package of `left_out` that it needs, with `ecosystem`, `name`, and `version`.

#### Scenario: The digest is the one of the text
- **WHEN** a caller computes the SHA-256 of `text` of an entry
- **THEN** it is equal to `license_sha256`

#### Scenario: The result validates
- **WHEN** `install plan --json` stops at a license
- **THEN** the document validates against the schema of `install`, and the exit code is `6`
