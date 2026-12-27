## ADDED Requirements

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

## MODIFIED Requirements

### Requirement: One envelope for each result, with the error outcome
Each result SHALL be a JSON object with the fields `schema` (the number `1`) and `outcome`. The values of `outcome` SHALL be:
- `solve`: `solved`, `conflict`, or `error`
- `fetch`: `fetched` or `error`
- `materialize`: `materialized` or `error`
- `extract`: `extracted` or `error`
- `load-check` and `elf-audit`: `passed`, `failed`, or `error`
- `sbom`: `written` or `error`
- `install plan`: `planned`, `conflict`, or `error`
- `install build`: `built` or `error`
- `install lock`: `locked`, `conflict`, or `error`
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

### Requirement: `install` results
`planned` SHALL have the number of the next generation, `requests` (see its requirement), and the packages to build, each with its name and version. `built` SHALL have the file names of the archives. `locked` SHALL have the environments, each with the count and the bytes of its archives in `custom-pkgs/`, and the `moved` and `dropped` lists of `solve`. `passed` of `install check` SHALL have the packages that the check loaded in each environment, the reports of `load-check`, `content`, the sha256 of the new generation, and `warnings`, the dependencies that did not load, each with its environment, its packages, its target, and its cause. `failed` SHALL be the one of `load-check`, over all environments. `activated` SHALL have the number and the path of the generation, the `warnings` of `passed`, `removed`, the requests that left with their packages that stay, `left`, the other packages that left, and `changed`, the packages with another version, archive, or source. `conflict` SHALL be the one of `solve`. The steps of `install` SHALL have one JSON Schema.

#### Scenario: Each step validates
- **WHEN** a test runs each step of an install with `--json`, and `plan` also with a conflict
- **THEN** each document validates against the schema of `install`
