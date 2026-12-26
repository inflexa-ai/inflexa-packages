# pkg-fetch Specification

## Purpose
Defines `inflexa-pkg fetch`, which downloads the archives that one environment of a solved lockfile has and the base catalog does not give it, for the `--custom-pkgs` of `inflexa-pkg materialize`.

## Requirements

### Requirement: Fetch downloads each archive that the base does not have
`inflexa-pkg fetch` SHALL read `--lock` and `--base-lock` in `pixi.lock` format, and SHALL write to `--out` each conda and PyPI archive of the environment `--env` (default `default`) for `--platform` (default: the host) whose sha256 is not in the environment of the base lockfile that this environment starts from, for that platform. `tools` SHALL start from `tools`, and each other environment from `default`. An archive that the base has only for another environment SHALL be written. Each file SHALL have the percent-decoded file name of its URL. An archive with an `http`, `https`, or `file` URL, or with an absolute path, SHALL be accepted. `--out` SHALL be a directory that `materialize --custom-pkgs` takes for the same lockfile and environment. When the base gives each archive to this environment, `--out` SHALL be an empty directory.

#### Scenario: Only the new archives are downloaded
- **WHEN** a lock has a conda package, a wheel, and a local archive that the base lock does not have, a package that `default` of the base has, a package that only `tools` of the base has, and a package that only `build` of the base has
- **THEN** `fetch` writes the archives of the first three and of the last two, sends no request for the package of `default`, and `materialize --custom-pkgs` makes a prefix from them

#### Scenario: Another environment does not add its archives
- **WHEN** a lock has the environments `default` and `tools` with different new packages, and `--env tools` is given
- **THEN** `--out` has only the archives of `tools`

#### Scenario: The environment is absent
- **WHEN** `--lock` does not have the environment `--env` for the platform
- **THEN** `fetch` fails with exit code `2`, names the environment, and does not make `--out`

### Requirement: The sha256 of the lock decides each archive
`fetch` SHALL compare the sha256 of each archive with its lock entry while it reads it, and SHALL stop at 1 GiB for one archive. It SHALL refuse a lock entry without a sha256, a PyPI source archive that the base does not have, a file name that is not one plain path component, a conda archive that is not `.conda` or `.tar.bz2`, and two archives of one environment with the same file name before it downloads an archive. Each failure SHALL name the package or the archive.

#### Scenario: Other bytes leave no file
- **WHEN** the server gives bytes with another sha256 for one of the archives
- **THEN** `fetch` fails with exit code `1`, names the archive, and `--out` does not exist

#### Scenario: A source archive is refused
- **WHEN** the lock has a PyPI source archive that the base does not have
- **THEN** `fetch` fails with exit code `2`, names the package, and sends no request

#### Scenario: A server error is a network error
- **WHEN** the server answers HTTP 404 for an archive
- **THEN** `fetch` fails with exit code `4`, names the archive and the status, and `--out` does not exist

#### Scenario: A file name cannot leave the directory
- **WHEN** the file name of an archive URL is `..%2Fdemo-1.0-py3-none-any.whl`
- **THEN** `fetch` fails with exit code `2`, sends no request, and writes no file

### Requirement: Fetch writes a complete directory or nothing
`fetch` SHALL write the archives beside `--out` and SHALL rename the directory to `--out` when each archive is complete. `--out` SHALL be absent or an empty directory. A failure SHALL leave `--out` as it was and SHALL leave no temporary directory.

#### Scenario: A directory with files is refused
- **WHEN** `--out` has a file
- **THEN** `fetch` fails with exit code `2`, sends no request, and the file stays
