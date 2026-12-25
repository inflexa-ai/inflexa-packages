## MODIFIED Requirements

### Requirement: The check loads what is new and what needs a moved package
`install check` SHALL materialize each environment of the new generation whose archives or requested names differ from the ones of the active generation, at the prefix of its use, and SHALL run `load-check` for each package whose archive the base does not have and for each package that directly requires a package that moved, with each marker of the requirement. The two prefixes SHALL be empty, else `check` SHALL exit `2` and delete nothing. A row of the exceptions SHALL accept a failure of its target in each version when its package owns the target, also when the base or a request owns it too, and a row without a failure SHALL be no error. `check` SHALL name each accepted failure on stderr. A `.dist-info` folder that the record of a conda package lists SHALL need no `RECORD`. The detail of a failure SHALL name its environment. The result SHALL have the sha256 of the content of the new generation. After each environment, also after an error in it, `check` SHALL delete the content of the prefix, also of a folder that the code of the package made read-only or shut, and SHALL touch nothing outside the prefix. When the prefix is not a folder any more, `check` SHALL exit `1` and delete nothing. A package SHALL be a dependency only when each of these is true: no request of `project.toml` for the environment names it, it has neither the program `bin/<name>` nor the top-level module `<name>` of such a request, no request with nothing to load and without such a program or module in a package that `check` loads requires it, directly or through packages with nothing to load, the project did not build it, it does not come from the Inflexa channel (`r2_channel`), and the base has no package of its name. `check` SHALL load the dependencies after the other packages, in a run of their own, and SHALL NOT load them when another package of the environment failed. A failure SHALL be a warning when each package that owns its target is a dependency, also when the target is a file that `check` cannot read. `check` SHALL find the targets and their owners before it runs the code of a package. When the prefix has no record of a package that `check` loads, also of a dependency, `check` SHALL exit `1` and name the package. The owners of a target SHALL include a package whose file another package replaced. The result of `check` SHALL have each warning in `warnings`, with the environment, the packages that own the target, the target, and the cause. The cause SHALL be one line without a traceback, without a control character, and without a Unicode format character, and `check` SHALL write each warning as one line to stderr. A failure without an owner, and a failure of `check` itself, for example an interpreter that does not start, SHALL be no warning. When another package fails, the outcome SHALL be `failed` with that failure and without `warnings`, also when an error stops `check` after it, and `check` SHALL write that error to stderr. An error with no failure before it SHALL be the error of `check`, and no failure of a package. The check finds a broken package, and it is no security gate.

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

### Requirement: Activation needs a passed check of the same bytes
`install activate --check <file>` SHALL activate only when the file is a result of `check` with the outcome `passed`, whose sha256 is the one of the new generation now, and when the highest generation is still the one that `plan` read. Else it SHALL exit `1` and change no generation. It SHALL sync each file before the rename. Its result SHALL have the `warnings` of the result of `check`.

#### Scenario: A result that is not for these bytes
- **WHEN** the result failed, is of a generation with other bytes, or one byte of the new generation changed after the check
- **THEN** `activate` exits `1`, and the project has the same generations as before

#### Scenario: Two installs from one generation
- **WHEN** two installs are planned and checked, and then the two run `activate`
- **THEN** the first one makes the new generation, and the second one exits `1`, changes no generation, and says that the install must run again

#### Scenario: A check with a warning
- **WHEN** the result of `check` passed with a warning
- **THEN** `activate` makes the generation, and its result has the same warning
