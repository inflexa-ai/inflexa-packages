## RENAMED Requirements

- FROM: `### Requirement: An install is five steps, and only the last one changes what is active`
- TO: `### Requirement: Only the last step of an install changes what is active`

## MODIFIED Requirements

### Requirement: Only the last step of an install changes what is active
`inflexa-pkg install` SHALL have the steps `plan`, `build`, `lock`, `check`, and `activate`, and the step `layer` before `check`, which an install can leave out. `plan`, `lock`, `layer`, `check`, and `activate` SHALL take `--project <dir>` and `--id <id>`, and SHALL work in `<project>/.install-<id>/`. The active generation of a project SHALL be its directory `gen-<N>` with the highest number. Only `activate` SHALL make a `gen-<N>`, with one rename of a complete directory. A generation SHALL hold `project.toml`, `project.lock`, `envs/<name>.lock` for each named environment, and `custom-pkgs/<env>/` for each environment. No step SHALL change the content of a generation.

#### Scenario: The first install makes the first generation
- **WHEN** the steps run for a project directory without a generation
- **THEN** `gen-1/` has the request in `project.toml`, its solved `project.lock`, and each archive that the base does not have, and `.install-<id>/` is gone

#### Scenario: Each other step leaves the list of generations
- **WHEN** an install stops after `plan`, `build`, `lock`, `layer`, or `check`
- **THEN** the project has the same generations as before, and a later install with another id succeeds

#### Scenario: A second install keeps the first generation
- **WHEN** a second install succeeds
- **THEN** `gen-2/` has the requests of the two installs, and each file of `gen-1/` has the same content, mode, and modification time as before

### Requirement: The check loads what is new and what needs a moved package
`install check` SHALL take each environment of the new generation whose archives or requested names differ from the ones of the active generation, at the prefix of its use, SHALL materialize it there, except an environment of `--ready`, and SHALL run `load-check` for each package whose archive the base does not have and for each package that directly requires a package that moved, with each marker of the requirement. Each prefix without an environment of `--ready` SHALL be empty, else `check` SHALL exit `2` and delete nothing. A row of the exceptions SHALL accept a failure of its target in each version when its package owns the target, also when the base or a request owns it too, and a row without a failure SHALL be no error. `check` SHALL name each accepted failure on stderr. A `.dist-info` folder that the record of a conda package lists SHALL need no `RECORD`. The detail of a failure SHALL name its environment. The result SHALL have the sha256 of the content of the new generation. After each environment that it materialized, also after an error in it, `check` SHALL delete the content of the prefix, also of a folder that the code of the package made read-only or shut, and SHALL touch nothing outside the prefix. When the prefix is not a folder any more, `check` SHALL exit `1` and delete nothing. A package SHALL be a dependency only when each of these is true: no request of `project.toml` for the environment names it, it has neither the program `bin/<name>` nor the top-level module `<name>` of such a request, no request with nothing to load and without such a program or module in a package that `check` loads requires it, directly or through packages with nothing to load, the project did not build it, it does not come from the Inflexa channel (`r2_channel`), and the base has no package of its name. `check` SHALL load the dependencies after the other packages, in a run of their own, and SHALL NOT load them when another package of the environment failed. A failure SHALL be a warning when each package that owns its target is a dependency, also when the target is a file that `check` cannot read. `check` SHALL find the targets and their owners before it runs the code of a package. When the prefix has no record of a package that `check` loads, also of a dependency, `check` SHALL exit `1` and name the package. The owners of a target SHALL include a package whose file another package replaced. The result of `check` SHALL have each warning in `warnings`, with the environment, the packages that own the target, the target, and the cause. The cause SHALL be one line without a traceback, without a control character, and without a Unicode format character, and `check` SHALL write each warning as one line to stderr. A failure without an owner, and a failure of `check` itself, for example an interpreter that does not start, SHALL be no warning. When another package fails, the outcome SHALL be `failed` with that failure and without `warnings`, also when an error stops `check` after it, and `check` SHALL write that error to stderr. An error with no failure before it SHALL be the error of `check`, and no failure of a package. The check finds a broken package, and it is no security gate.

#### Scenario: A package that does not load
- **WHEN** a requested package fails to load, or a dependency that the project built or that comes from the Inflexa channel fails to load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with the package

#### Scenario: A package that the check does not find
- **WHEN** the metadata folder of a requested wheel has another name than the project
- **THEN** `check` exits `1` and names the package

#### Scenario: A moved package breaks a package of the base
- **WHEN** a request moves a package of the base, and a package of the base that requires it does not load with the new version
- **THEN** `check` exits `1` and names the package of the base

#### Scenario: A row of the base for another version
- **WHEN** a request moves a package that has a row in the exceptions, and the new version loads
- **THEN** `check` exits `0`

#### Scenario: The code of a package shuts a folder or the prefix
- **WHEN** the code of a package sets a folder of the prefix, or the prefix, to the mode 0000, 0333, or 0555
- **THEN** a check that passes gives `passed`, a check that fails gives `failed` with its target, the prefix is an empty folder that its owner can use, and a folder that a link of the prefix names keeps its mode and its content

#### Scenario: The code of a package puts a link in place of the prefix
- **WHEN** the code of a package replaces the prefix with a link to another folder
- **THEN** `check` does not pass, and the other folder keeps its mode and its content

#### Scenario: An error comes after a failure
- **WHEN** a package of `default` does not load, and its code shuts the prefix of `tools`
- **THEN** the outcome is `failed` with the package of `default`

#### Scenario: A dependency that nobody asked for does not load
- **WHEN** a request loads, and a dependency from a public channel or PyPI that the base does not have fails to load
- **THEN** `check` exits `0` with the outcome `passed`, and `warnings` has one entry with the environment, the package, the target, and the cause in one line

#### Scenario: The program of a request is in a dependency
- **WHEN** the requested package has no program, and the program with its name in a dependency does not start
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that program

#### Scenario: A request with nothing to load
- **WHEN** a requested package has no program, no module, and no R namespace, and the first package with one of them that it requires does not load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that package

#### Scenario: A dependency replaces a file of the base
- **WHEN** a dependency has a program or a module that a package of the base also has, and this target does not load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with the target

#### Scenario: An interpreter does not start
- **WHEN** an install moves a package of the base, and the Python or the R of the environment does not start any more
- **THEN** `check` exits `1`, the outcome is `failed`, and there is no warning

#### Scenario: A file of a dependency that nobody can read
- **WHEN** the check cannot read a file of a dependency, and the request loads
- **THEN** `check` exits `0`, and `warnings` has one entry for the file

#### Scenario: A later request names a dependency that gave a warning
- **WHEN** the active generation has a dependency that gave a warning, and a request of the next install names it
- **THEN** `check` loads the environment again and exits `1` with the outcome `failed` and that package

#### Scenario: A dependency stops R
- **WHEN** the load of an R package that is a dependency ends the R process, and the requested R package does not load
- **THEN** the outcome is `failed` with the requested package

#### Scenario: A failure that belongs to no package
- **WHEN** a failure names a target that no package has
- **THEN** `check` exits `1`, and the failure is no warning

## ADDED Requirements

### Requirement: The layer of an install
`install layer --base <dir>` SHALL look at each environment that `install check` loads, with the same rule. For `default` it SHALL write the layer of `materialize --base` at `--env-prefix`, and for `tools` at `--tools-prefix`. When no layer is possible, it SHALL leave the prefix empty, exit `0`, and give the reason in its result. When `check` loads a named environment in the same install, `default` SHALL get no layer, because the two have the same prefix. The step SHALL run no code of a package, and SHALL need no network and no right to write the project. The two prefixes SHALL be empty, else it SHALL exit `2`.

#### Scenario: An install adds an R package
- **WHEN** an install adds a package to `default` and changes no package of the base
- **THEN** `--env-prefix` has only the files of the new package, `--tools-prefix` is empty, and the result names `default` without a reason

#### Scenario: An install moves a package of the base
- **WHEN** a request moves a package of the base
- **THEN** the two prefixes are empty, the exit code is `0`, and the result names `default` and the package

#### Scenario: A named environment needs the prefix
- **WHEN** an install changes `default` and a named environment
- **THEN** `--env-prefix` is empty, and the result has a reason for `default`

#### Scenario: The layer of an analysis
- **WHEN** `materialize --base` runs with the lockfile and the archives that `install layer` read
- **THEN** its layer has the paths and the bytes of the one of `install layer`

### Requirement: The check of a ready environment
`install check --ready <environment>`, one time for `default` and one time for `tools`, SHALL load the packages of this environment in the prefix as it is. It SHALL not materialize it, and SHALL not change or delete a file of it. Before the code of a package runs, `check` SHALL compare the prefix with the lockfile: each conda package SHALL have one record with the same SHA-256, each PyPI package SHALL have its `.dist-info` folder with the same version, and the prefix SHALL have no other record and no other `.dist-info` folder that is not of a conda package. Else `check` SHALL exit `2` and name a package that differs. A link that leads out of the prefix SHALL be a failure. `--ready` with a named environment SHALL be a usage error. So SHALL be `--ready default` when `check` loads a named environment in the same install, `--ready` for an environment in which this install has nothing to check, and `--ready` when the prefix is not a folder, for example a link to one. When the prefix is not a folder any more after the load, `check` SHALL exit `1`. The other rules of `check` SHALL be the same with `--ready` as without it. The result SHALL say for each environment if it was a ready one.

#### Scenario: The same answer as with the complete environment
- **WHEN** a package of an install loads, does not load, or gives a warning
- **THEN** `check --ready` gives the same outcome, the same packages, the same failures, and the same warnings as `check` with a complete environment

#### Scenario: The mount shows only one layer
- **WHEN** the prefix has only the files of the base, or only the ones of the layer
- **THEN** `check --ready` exits `2`, names a package, and runs no code of a package

#### Scenario: One record too many
- **WHEN** the prefix has a conda record or a wheel that the lockfile does not have, two records of one package, or a package of another version
- **THEN** `check --ready` exits `2` and names it

#### Scenario: The ready prefix is a link
- **WHEN** the prefix of `--ready` is a link to the ready environment
- **THEN** `check` exits `2`, and runs no code of a package

#### Scenario: Nothing to check
- **WHEN** `--ready tools` is present, and the install changes only `default`
- **THEN** `check` exits `2` and names `tools`

#### Scenario: The prefix stays as it is
- **WHEN** `check --ready` ends, with each exit code
- **THEN** each file of the prefix is as before

### Requirement: The script checks on the ready base first
After `lock`, `scripts/project-install.sh` SHALL run `layer` in the runtime image, with the project and the base read-only and without a network. For each folder that got a layer, the Docker daemon SHALL show the layer and the ready environment of the base as one read-only prefix, and `check --ready` SHALL run there. No container SHALL get a capability or another right for it. When this check passes, its result SHALL be the one of `check`. After each other result of the two steps, and when no folder got a layer, the script SHALL write one line to stderr (none when no environment has something to load), and `check` SHALL run with the complete environment, as without this requirement. Only that check SHALL decide then: the output of the earlier try SHALL not be in the result, and stderr SHALL show no failure of a package two times. When Docker refuses one of the two steps, stderr SHALL have the message of Docker. The script SHALL need no list of reasons. After an interrupt (`SIGINT`) in one of the two steps, the script SHALL exit `130` and start no other step.

#### Scenario: An R package is added
- **WHEN** a user installs a package that moves nothing, and `--base` has `base-env/`
- **THEN** the install activates the generation, and the result of `check` says that `default` was ready

#### Scenario: Docker refuses the mount
- **WHEN** Docker cannot mount the two layers, for example because the path of `--base` has a comma
- **THEN** stderr has the message of Docker and one line about the complete environment, and the install succeeds with it

#### Scenario: The runtime image does not have the step
- **WHEN** `--runtime-image` is from a release before `layer`
- **THEN** stderr has one line about it and no message of the step, and the install succeeds with the complete environment

#### Scenario: A package that does not load
- **WHEN** a requested package does not load
- **THEN** the install exits `1`, and its result and stderr have the failure one time

#### Scenario: The user stops the install
- **WHEN** the user pushes Ctrl-C in the check of the ready environment
- **THEN** the script exits `130`, no other check starts, and the project has no new generation

#### Scenario: A package writes into its prefix while it loads
- **WHEN** the load code of a package tries to write into `/opt/env` in the check of a ready environment
- **THEN** the try fails, and the layer and the base are as before
