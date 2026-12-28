## MODIFIED Requirements

### Requirement: The check loads what is new and what needs a moved package
`install check` SHALL take each environment of the new generation whose archives or requested names differ from the ones of the active generation, at the prefix of its use, SHALL materialize it there, except an environment of `--ready`, and SHALL run `load-check` for each package whose archive the base does not have and for each package that directly requires a package that moved, with each marker of the requirement. Each prefix without an environment of `--ready` SHALL be empty, else `check` SHALL exit `2` and delete nothing. A row of the exceptions SHALL accept a failure of its target in each version when its package owns the target, also when the base or a request owns it too, and a row without a failure SHALL be no error. `check` SHALL name each accepted failure on stderr. A `.dist-info` folder that the record of a conda package lists SHALL need no `RECORD`. The detail of a failure SHALL name its environment. The result SHALL have the sha256 of the content of the new generation. After each environment that it materialized, also after an error in it, `check` SHALL delete the content of the prefix, also of a folder that the code of the package made read-only or shut, and SHALL touch nothing outside the prefix. When the prefix is not a folder any more, `check` SHALL exit `1` and delete nothing. A package SHALL be a dependency only when each of these is true: no request of `project.toml` for the environment names it, it has neither the program `bin/<name>` nor the top-level module `<name>` of such a request, no request with nothing to load and without such a program or module in a package that `check` loads requires it, directly or through packages with nothing to load, the project did not build it, and it passes the rule of its environment. In a named environment, the rule is that the base has the package, or that it does not come from the Inflexa channel (`r2_channel`). In `default` and `tools`, the rule is that the base does not have the package, and that it does not come from the Inflexa channel. The base has a package when a package of the base has one of its names, in any version and from any source: the name in conda, or a name on PyPI. A package that is no dependency SHALL have main parts and side parts. Its main parts SHALL be its R namespaces, and the top-level modules and the programs whose name is a name of the package (in conda or on PyPI), where upper case is equal to lower case and `_` is equal to `-`. A module below a top-level module SHALL have the name of the top-level module. When no part has a name of the package, its main parts SHALL be each part except the modules with the top-level name `doc`, `docs`, `example`, `examples`, `test`, or `tests`, and when there is no other part, each part. A module or a program with the name of a request of the environment SHALL be a main part too, in each package that is no dependency. The name of a request SHALL make no main part a side part. A regular file of `bin/`, also behind a link, that has no execute bit, or that has content that is no program, SHALL be no part and no side part: `check` SHALL pass over it, or refuse it, and the refusal SHALL count as the failure of a main part. A link of `bin/` with no target, or to a folder, SHALL be a part that does not load. Each other part SHALL be a side part. A target SHALL be a main part when it is a main part of one of its owners. `check` SHALL load the side parts and the dependencies after the main parts, in a run of their own, and SHALL NOT load them when a main part of the environment failed. A failure SHALL be a warning when each package that owns its target is a dependency, also when the target is a file that `check` cannot read, and when its target is a side part. A file that `check` cannot read, and that is no module, no namespace, and no program, SHALL be no side part. `check` SHALL find the targets and their owners before it runs the code of a package. When the prefix has no record of a package that `check` loads, also of a dependency, `check` SHALL exit `1` and name the package. The owners of a target SHALL include a package whose file another package replaced. The result of `check` SHALL have each warning in `warnings`, with the environment, the packages that own the target, the target, and the cause. The cause SHALL be one line without a traceback, without a control character, and without a Unicode format character, and `check` SHALL write each other warning as one line to stderr. For the side parts of the same packages, `check` SHALL write one line together, with the environment, the packages, each part, the text that they do not stop the install, and the first cause. For the warnings of a named environment whose packages the base has, `check` SHALL write one line together, with the environment, the count and the names of these packages, and the text that no request of this environment names them. No warning SHALL say anything about another environment. A line SHALL hold no control character and no Unicode format character, also when the name of a package has one. The warning of a batch of R packages SHALL have a line of its own, because packages of the batch can load. A failure without an owner, and a failure of `check` itself, for example an interpreter that does not start, SHALL be no warning. When another package fails, the outcome SHALL be `failed` with that failure and without `warnings`, also when an error stops `check` after it, and `check` SHALL write that error to stderr. An error with no failure before it SHALL be the error of `check`, and no failure of a package. The check finds a broken package, and it is no security gate.

#### Scenario: A package that does not load
- **WHEN** a requested package fails to load, or a dependency that the project built fails to load, or a dependency that comes from the Inflexa channel and that the base does not have fails to load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with the package

#### Scenario: A package that the check does not find
- **WHEN** the metadata folder of a requested wheel has another name than the project
- **THEN** `check` exits `1` and names the package

#### Scenario: A moved package breaks a package of the base
- **WHEN** a request of `default` or `tools` moves a package of the base, and a package of the base that requires it does not load with the new version
- **THEN** `check` exits `1` and names the package of the base

#### Scenario: A request of a named environment breaks a package of the base
- **WHEN** a request of a named environment moves packages of the base, and two packages of the base that no request names do not load there
- **THEN** `check` exits `0`, `warnings` has an entry for each failure, and stderr has one line with the count and the two names, also when one of them comes from the Inflexa channel or a request requires it. When a request of this environment names one of them, `check` exits `1`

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
- **WHEN** a dependency that the base does not have has a program or a module that a package of the base also has, and this target does not load
- **THEN** in `default` and `tools`, when the target is a main part of one of them, `check` exits `1`, and the result has the outcome `failed` with the target. In a named environment, `check` exits `0`, and `warnings` has one entry with the two packages, which has a line of its own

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

#### Scenario: A side part of a request does not load
- **WHEN** a requested package has a part with its name that loads, and two other programs that do not start
- **THEN** `check` exits `0`, `warnings` has an entry with `side_part` true for each of the two programs, and stderr has one line that names the package and the two programs

#### Scenario: The main part of a request does not load
- **WHEN** the module or the program with the name of a requested package does not load, and its other parts load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that part

#### Scenario: No part has the name of the request
- **WHEN** a requested package has no part with its name, and a program or a module of it does not load
- **THEN** `check` exits `1`. When the part is a module below the top-level name `tests`, and the package has another part, `check` exits `0` with a warning

#### Scenario: A request has the name of a part of another package
- **WHEN** a requested package has no part with its own name, one of its modules does not load, and one of its programs has the name of another request
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that module

#### Scenario: The content of a request is in another package
- **WHEN** a requested package has no part, a package that it requires has the program with the name of the request, and this program does not start
- **THEN** `check` exits `1`. When only another program of that package does not start, `check` exits `0` with a warning if a part of that package has the name of the package, else `check` exits `1`

#### Scenario: A file with the name of a request that nothing starts
- **WHEN** a requested package has a file `bin/<name>` with only data, and a module with the name of the request in another package does not load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that module

#### Scenario: A helper program is a link with no target
- **WHEN** a requested package has a program with its name that starts, and another file of `bin/` that is a link with no target
- **THEN** `check` exits `0` with a warning that names the link

#### Scenario: A link to a file that nothing starts leads out of the prefix
- **WHEN** a file of `bin/` of a requested package is a link to a file with only data outside a ready prefix
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that file

#### Scenario: An R namespace of a request does not load
- **WHEN** a requested package has a program with its name that starts, and an R namespace that does not load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with that namespace

#### Scenario: A dependency replaces a side part of the base
- **WHEN** a dependency has a program that a package of the base also has, this program is a side part, and it does not start
- **THEN** `check` exits `0`, and `warnings` has one entry with the two packages and `side_part` true
