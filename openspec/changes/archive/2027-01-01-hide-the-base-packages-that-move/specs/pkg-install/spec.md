## MODIFIED Requirements

### Requirement: The layer of an install
`install layer --base <dir>` SHALL look at each environment that `install check` loads, with the same rule. For `default` it SHALL write the layer of `materialize --base` at `--env-prefix`, and for `tools` at `--tools-prefix`. When no layer is possible, it SHALL leave the prefix empty, exit `0`, and give the reason in its result. When `check` loads a named environment in the same install, `default` SHALL get no layer, because the two have the same prefix. The step SHALL run no code of a package, and SHALL need no network and no right to write the project. The two prefixes SHALL be empty, else it SHALL exit `2`.

#### Scenario: An install adds an R package
- **WHEN** an install adds a package to `default` and changes no package of the base
- **THEN** `--env-prefix` has only the files of the new package, `--tools-prefix` is empty, and the result names `default` without a reason

#### Scenario: An install moves a package of the base
- **WHEN** a request moves a conda package of the base
- **THEN** `--env-prefix` has the layer with the whiteouts, and `check --ready` gives the answer of `check` with the complete environment

#### Scenario: A named environment needs the prefix
- **WHEN** an install changes `default` and a named environment
- **THEN** `--env-prefix` is empty, and the result has a reason for `default`

#### Scenario: The layer of an analysis
- **WHEN** `materialize --base` runs with the lockfile and the archives that `install layer` read
- **THEN** its layer has the paths and the bytes of the one of `install layer`

### Requirement: The script checks on the ready base first
After `lock`, `scripts/project-install.sh` SHALL run `layer` in the runtime image, with the project and the base read-only and without a network. For each folder that got a layer, the Docker daemon SHALL show the layer and the ready environment of the base as one read-only prefix, and `check --ready` SHALL run there. No container SHALL get a capability or another right for it. When this check passes, its result SHALL be the one of `check`. After each other result of the two steps, and when no folder got a layer, the script SHALL write one line to stderr (none when no environment has something to load), and `check` SHALL run with the complete environment, as without this requirement. Only that check SHALL decide then: the output of the earlier try SHALL not be in the result, and stderr SHALL show no failure of a package two times. When Docker refuses one of the two steps, stderr SHALL have the message of Docker. The script SHALL need no list of reasons. After an interrupt (`SIGINT`) in one of the two steps, the script SHALL exit `130` and start no other step.

#### Scenario: An R package is added
- **WHEN** a user installs a package that moves no package of the base, or that moves a conda package, and `--base` has `base-env/`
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
