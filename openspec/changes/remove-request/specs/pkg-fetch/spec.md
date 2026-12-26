## MODIFIED Requirements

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
