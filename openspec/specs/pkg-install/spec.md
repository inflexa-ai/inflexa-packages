# pkg-install Specification

## Purpose
Defines `inflexa-pkg install` and `scripts/project-install.sh`, which install packages that the base catalog does not have into one project, and make a new generation of the project active only after its checks.

## Requirements

### Requirement: An install is five steps, and only the last one changes what is active
`inflexa-pkg install` SHALL have the steps `plan`, `build`, `lock`, `check`, and `activate`. `plan`, `lock`, and `activate` SHALL take `--project <dir>` and `--id <id>`, and SHALL work in `<project>/.install-<id>/`. The active generation of a project SHALL be its directory `gen-<N>` with the highest number. Only `activate` SHALL make a `gen-<N>`, with one rename of a complete directory. A generation SHALL hold `project.toml`, `project.lock`, `envs/<name>.lock` for each named environment, and `custom-pkgs/<env>/` for each environment. No step SHALL change the content of a generation.

#### Scenario: The first install makes the first generation
- **WHEN** the steps run for a project directory without a generation
- **THEN** `gen-1/` has the request in `project.toml`, its solved `project.lock`, and each archive that the base does not have, and `.install-<id>/` is gone

#### Scenario: Each other step leaves the list of generations
- **WHEN** an install stops after `plan`, `build`, `lock`, or `check`
- **THEN** the project has the same generations as before, and a later install with another id succeeds

#### Scenario: A second install keeps the first generation
- **WHEN** a second install succeeds
- **THEN** `gen-2/` has the requests of the two installs, and each file of `gen-1/` has the same content, mode, and modification time as before

### Requirement: A project request goes into its section of project.toml
`install plan` SHALL take these repeatable requests, and at least one of them: `--conda <spec>` and `--pypi <requirement>` for `/opt/env`, `--tool <spec>` for `/opt/tools`, and `--cran <name>`, `--bioc <name>`, and `--github owner/repo[/subdir][@ref]` for an R package. With `--env <name>`, `--conda` and `--pypi` SHALL go to `[envs.<name>]`, and each other request SHALL be a usage error. A request SHALL replace the request of an earlier install for the same package in the same section. Two requests of one run for one package in one section SHALL be a usage error. An R package SHALL be `r-<name>` in `[dependencies]` with `>=<version>` for `--cran` and `--bioc`, and with `==<version>` for `--github`.

#### Scenario: Each kind of request has its section
- **WHEN** a plan gets `--conda 'numpy >=2.5.5'`, `--pypi 'polars[numpy]>=1'`, and `--tool seqkit`
- **THEN** `project.toml` has `numpy` in `[dependencies]`, `polars` with its extra in `[pypi-dependencies]`, and `seqkit` in `[tools.dependencies]`

#### Scenario: An R request goes with no named environment
- **WHEN** a plan gets `--env legacy --cran dbscan`
- **THEN** it exits `2` and writes nothing

#### Scenario: Two requests for one package
- **WHEN** a plan gets `--conda 'numpy >=2'` and `--conda 'numpy <3'`
- **THEN** it exits `2`, names `numpy`, and writes nothing

### Requirement: An impossible request stops in plan
`install plan` SHALL solve the project without the packages that this install builds, before it writes a recipe for `build`. When the solve has a conflict, `plan` SHALL exit `3` with the conflict of `solve`, and SHALL remove `.install-<id>/`.

#### Scenario: A conflict leaves the project as it was
- **WHEN** a request conflicts with another request of the project
- **THEN** `plan` exits `3`, the result has the chain, and the project directory has the same content as before

### Requirement: The build gets only its recipes and its channels
`install build --in <dir> --out <dir>` SHALL run `rattler-build` for the recipes of `--in`, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. Its channels SHALL be, in this order: the packages that the project built before, the packages of `default` in the versions of the lock that `plan` solved, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. `plan` SHALL write a recipe for each R request, and for each other R package that the request needs, unless the lock of the R packages or the project has it in that version, or the install has a conda request for it. The project has a package also when it came from a conda channel. A package that the install builds again SHALL stay in these channels in its old version.

#### Scenario: A dependency that the project built before
- **WHEN** the project built an R package from a commit of GitHub, and a new R request needs the same version of that package from CRAN
- **THEN** `plan` writes no recipe for it, and the new generation has the archive of the commit

#### Scenario: A conda request for a dependency of an R request
- **WHEN** one install requests `r-demo` from conda and an R package of CRAN that needs `r-demo`
- **THEN** the plan has no build of `r-demo`, and the project has the archive of the channel

#### Scenario: A package of a channel needs a package that is built again
- **WHEN** the project has `r-x`, which needs `r-zdep` 1.0, and an install builds `r-zdep` 1.1 and a package that needs only `r-x`
- **THEN** the build succeeds in each order of the recipes

#### Scenario: A build takes the version of the project
- **WHEN** a channel has a newer version of a package than the lock of the project
- **THEN** the build environment of a recipe has the version of the lock

#### Scenario: A dependency that the project has from a channel
- **WHEN** the project has `r-dep` 1.1 from a channel, the base has no `r-dep` or an older one, and an R request needs `r-dep` 1.1
- **THEN** `plan` writes no recipe for `r-dep`, and the build environment has `r-dep` 1.1

#### Scenario: A request needs another version of a dependency that the project has
- **WHEN** the project has `r-dep` 1.1 from a channel, and one install requests an R package that needs any `r-dep` and a conda package that only `r-dep` 1.0 permits
- **THEN** the install succeeds with `r-dep` 1.0

#### Scenario: The lock of the R packages does not agree with the base
- **WHEN** an R request needs a package that `r-lock.json` and `base.lock` have in two versions
- **THEN** `plan` exits `2` and names the package and the two versions

### Requirement: The outputs of a build are not trusted
`install lock` SHALL take from the output of `build` exactly one regular file for each planned recipe, with the name and the version of the recipe in its file name, and with the name, the version, and the platform in its `info/index.json`. Any other archive, a symbolic link, and an absent archive SHALL exit `1`, and the message SHALL name the file or the package. A file of more than 1 GiB SHALL exit `1` before a copy of it. Each archive SHALL be readable for each user of the project.

#### Scenario: A build leaves an archive that is not planned
- **WHEN** the output has an archive of `python`, a symbolic link with the name of a planned package, or another version of it
- **THEN** `lock` exits `1` and `gen/` has no archive of the output

### Requirement: A generation holds the archives of its lock
`install lock` SHALL solve the project with all requests, and SHALL write `project.lock`, each `envs/<name>.lock`, and in `custom-pkgs/<env>/` exactly the archives of the environment that the base does not have. The sha256 of the lock SHALL decide each archive. An archive that the active generation has SHALL not be downloaded again. The lock of an environment SHALL name an archive that the project built with its place in `custom-pkgs/<env>/` of the new generation. A package that an earlier install added SHALL keep its version, unless a request needs another one. The locked archive of each request for `default` SHALL come from the source of the request: the archive that this install built, or an archive that the project did not build. When the solver takes another source, `lock` SHALL exit `1`, and the message SHALL name the package, the source of the request, and the source that the solver took.

#### Scenario: A fork in the version of the base
- **WHEN** the base has an R package, and `--github` requests a commit of it with the same version
- **THEN** the new generation has the archive of the commit

#### Scenario: Back from a fork to CRAN
- **WHEN** the project has an R package from GitHub in a higher version than CRAN, and a second install requests it with `--cran`
- **THEN** the new generation has the package of CRAN

#### Scenario: A new commit with the same version
- **WHEN** a second install requests another commit of an R package of GitHub, and the version is equal
- **THEN** the new generation has the archive of the new commit

#### Scenario: A second install downloads only what is new
- **WHEN** a second install runs and the server of the first archives is gone
- **THEN** `lock` succeeds, and `gen-2/custom-pkgs/` has the archives of the two installs

#### Scenario: A newer version does not move the first package
- **WHEN** a channel gets a newer version of the package of the first install, and a second install requests another package that permits the older version
- **THEN** the two locks have the same version of the first package

#### Scenario: A built package that the lock does not use
- **WHEN** the solve does not select a package that the build made
- **THEN** `custom-pkgs/default/` does not have its archive

### Requirement: The check loads what is new and what needs a moved package
`install check` SHALL materialize each environment of the new generation whose archives differ from the ones of the active generation, at the prefix of its use, and SHALL run `load-check` for each package whose archive the base does not have and for each package that directly requires a package that moved, with each marker of the requirement. The two prefixes SHALL be empty, else `check` SHALL exit `2` and delete nothing. A row of the exceptions SHALL accept a failure of its package and its target in each version, and a row without a failure SHALL be no error. `check` SHALL name each accepted failure on stderr. A `.dist-info` folder that the record of a conda package lists SHALL need no `RECORD`. The detail of a failure SHALL name its environment. The result SHALL have the sha256 of the content of the new generation. The check finds a broken package, and it is no security gate.

#### Scenario: A package that does not load
- **WHEN** the new package fails to load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with the package

#### Scenario: A moved package breaks a package of the base
- **WHEN** a request moves a package of the base, and a package of the base that requires it does not load with the new version
- **THEN** `check` exits `1` and names the package of the base

#### Scenario: A row of the base for another version
- **WHEN** a request moves a package that has a row in the exceptions, and the new version loads
- **THEN** `check` exits `0`

### Requirement: Activation needs a passed check of the same bytes
`install activate --check <file>` SHALL activate only when the file is a result of `check` with the outcome `passed`, whose sha256 is the one of the new generation now, and when the highest generation is still the one that `plan` read. Else it SHALL exit `1` and change no generation. It SHALL sync each file before the rename.

#### Scenario: A result that is not for these bytes
- **WHEN** the result failed, is of a generation with other bytes, or one byte of the new generation changed after the check
- **THEN** `activate` exits `1`, and the project has the same generations as before

#### Scenario: Two installs from one generation
- **WHEN** two installs are planned and checked, and then the two run `activate`
- **THEN** the first one makes the new generation, and the second one exits `1`, changes no generation, and says that the install must run again

### Requirement: One command runs the steps in two images
`scripts/project-install.sh --project <dir> --base <dir> [--cache <dir>] [--config <file>] [--provisioner-image <image>] [--runtime-image <image>] [--json] <request>...` SHALL run the steps `plan`, `build`, and `lock` in the provisioner image, and `check` and `activate` in the runtime image. `--base` SHALL have `base.lock` and `pkg-cache/`. Each container SHALL run without capabilities, with a read-only root, and not as root. The container of `build` SHALL mount only `build/in` read-only and `build/out`. The container of `check` SHALL have no network, and the project read-only. `GITHUB_TOKEN` SHALL go to `plan` only. The script SHALL ask no question. Its exit code and its `--json` document SHALL be the ones of the step that ended the install. A wrong argument and a start as root SHALL exit `2` before the first container, with a message and no document. When Docker cannot run a step, the exit code SHALL be the one of Docker, with no document. After a failure, it SHALL remove the `.install-<id>/` that it made.

#### Scenario: A build script leaves a folder without rights
- **WHEN** a build script makes a folder with the mode 000 in its output
- **THEN** the install exits `1`, and the project has no `.install-<id>/`

#### Scenario: A build script looks for the files of the user
- **WHEN** a build script tries to read the project, the cache, and `GITHUB_TOKEN`, and to write its input
- **THEN** each try fails

#### Scenario: A package tries to write while it loads
- **WHEN** the load code of a package tries to write the project and to open a connection
- **THEN** each try fails

#### Scenario: A user installs an R package from GitHub
- **WHEN** a user runs the script with `--github <owner>/<repo>@<commit>`
- **THEN** a function of the package runs in the runtime image from the new generation, without a network
