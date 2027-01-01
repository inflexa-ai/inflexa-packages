## ADDED Requirements

### Requirement: The main program of a tool starts
`install check` SHALL start each program of `tools` with the `PATH` of a session: `/opt/env/bin`, the folders of the system, and `/opt/tools/bin` last. The complete `default` of the new generation SHALL be at `--env-prefix` during this check, also when this install does not change `default`. Without `--ready default`, `check` SHALL materialize it there, and delete it after the check of `tools`. A program of `tools` SHALL be a failure when it ends with `126` or `127`, and when it ends with another exit code than `0` and its output has the message of an interpreter that does not find the program or a part that the program loads: Python (a traceback that ends with `ModuleNotFoundError`, `ImportError`, `DistributionNotFound`, or `PackageNotFoundError`, a script or a module that is absent), Perl (`Can't locate ... in @INC`, a script that is absent), R (`there is no package called`, a script that is absent), Java (a main class or an archive that is absent), and Ruby (`cannot load such file`). Each other exit code SHALL be no failure. The cause of the failure SHALL be this message. The failure SHALL obey the rules for main parts, side parts, and dependencies: when no main program of a requested tool starts, the install stops, and each other program that does not start gives a warning. In `default` and in a named environment, such a program SHALL be no failure, because a program of a library can need a package that is a choice of the user.

#### Scenario: A script of a tool finds its own interpreter
- **WHEN** a tool has a script with the first line `#!/usr/bin/env python3`, the tool brings a Python with its modules, and the Python of `default` does not have them
- **THEN** the program starts, and `check` exits `0`

#### Scenario: The main program does not start
- **WHEN** the main program of a requested tool ends with `ModuleNotFoundError: No module named 'rich'`
- **THEN** `check` exits `1`, and the failure names the program and this message

#### Scenario: Only another program of the tool does not start
- **WHEN** the program with the name of the tool starts, and another program of the tool ends with `ModuleNotFoundError`
- **THEN** `check` exits `0`, and `warnings` has the other program with its cause

#### Scenario: A tool has no program with its name
- **WHEN** a tool such as `entrez-direct` has no program with its name, one of its programs starts, and another one ends with `127` because no package has the program that it calls
- **THEN** `check` exits `0`, and `warnings` has the other program; AND when none of its programs starts, `check` exits `1`

#### Scenario: A tool uses an interpreter of default
- **WHEN** an earlier install put an interpreter into `default`, and an install adds only a tool whose script uses it
- **THEN** the program starts, with the complete environment and with `--ready`

## MODIFIED Requirements

### Requirement: The layer of an install
`install layer --base <dir>` SHALL look at each environment that `install check` loads, with the same rule, and at `default` when `check` loads `tools`. For `default` it SHALL write the layer of `materialize --base` at `--env-prefix`, and for `tools` at `--tools-prefix`. When no layer is possible, it SHALL leave the prefix empty, exit `0`, and give the reason in its result. When `check` loads a named environment in the same install, `default` SHALL get no layer, because the two have the same prefix. The step SHALL run no code of a package, and SHALL need no network and no right to write the project. The two prefixes SHALL be empty, else it SHALL exit `2`.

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
`install check --ready <environment>`, one time for `default` and one time for `tools`, SHALL load the packages of this environment in the prefix as it is. It SHALL not materialize it, and SHALL not change or delete a file of it. Before the code of a package runs, `check` SHALL compare the prefix with the lockfile: each conda package SHALL have one record with the same SHA-256, each PyPI package SHALL have its `.dist-info` folder with the same version, and the prefix SHALL have no other record and no other `.dist-info` folder that is not of a conda package. Else `check` SHALL exit `2` and name a package that differs. A link that leads out of the prefix SHALL be a failure. `--ready` with a named environment SHALL be a usage error. So SHALL be `--ready default` when `check` loads a named environment in the same install, `--ready` for an environment in which this install has nothing to check, except `--ready default` when `check` loads `tools`, and `--ready` when the prefix is not a folder, for example a link to one. When the prefix is not a folder any more after the load, `check` SHALL exit `1`. The other rules of `check` SHALL be the same with `--ready` as without it. The result SHALL say for each environment if it was a ready one.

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
