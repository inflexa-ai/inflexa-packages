# pkg-install Specification

## Purpose
Defines `inflexa-pkg install` and `scripts/project-install.sh`, which install packages that the base catalog does not have into one project, and make a new generation of the project active only after its checks.

## Requirements

### Requirement: Only the last step of an install changes what is active
`inflexa-pkg install` SHALL have the steps `plan`, `build`, `lock`, `check`, and `activate`, and the step `layer` before `check`, which an install can leave out. `plan`, `lock`, `layer`, `check`, and `activate` SHALL take `--project <dir>` and `--id <id>`, and SHALL work in `<project>/.install-<id>/`. The active generation of a project SHALL be its directory `gen-<N>` with the highest number. Only `activate` SHALL make a `gen-<N>`, with one rename of a complete directory. A generation SHALL hold `project.toml`, `project.lock`, `envs/<name>.lock` for each named environment, `custom-pkgs/<env>/` for each environment, and `attestations.json` when it has an attestation. No step SHALL change the content of a generation.

#### Scenario: The first install makes the first generation
- **WHEN** the steps run for a project directory without a generation
- **THEN** `gen-1/` has the request in `project.toml`, its solved `project.lock`, and each archive that the base does not have, and `.install-<id>/` is gone

#### Scenario: Each other step leaves the list of generations
- **WHEN** an install stops after `plan`, `build`, `lock`, `layer`, or `check`
- **THEN** the project has the same generations as before, and a later install with another id succeeds

#### Scenario: A second install keeps the first generation
- **WHEN** a second install succeeds
- **THEN** `gen-2/` has the requests of the two installs, and each file of `gen-1/` has the same content, mode, and modification time as before

### Requirement: A project request goes into its section of project.toml
`install plan` SHALL take these repeatable requests, and at least one of them: `--conda <spec>` and `--pypi <requirement>` for `/opt/env`, `--tool <spec>` for `/opt/tools`, `--cran <name>`, `--bioc <name>`, and `--github owner/repo[/subdir][@ref]` for an R package, and `--remove <name>` for a request that leaves the project. `--build` SHALL make `plan` build each R package that the project does not have. With `--env <name>`, `--conda` and `--pypi` SHALL go to `[envs.<name>]`, `--remove` SHALL take a request out of it, and each other request SHALL be a usage error. A request SHALL replace the request of an earlier install for the same package in the same section. Two requests of one run for one package in one section SHALL be a usage error. An R package SHALL be `r-<name>` in `[dependencies]` with `>=<version>` for `--cran` and `--bioc`, and with `==<version>` for `--github`.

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
`install plan` SHALL solve the project before the build, with all requests and with one record for each package that this install builds. The record SHALL have the name, the version, the platform, and the `run` requirements of the recipe. The solve of `lock` SHALL have the same requests, and the archives of the build in the place of these records. No record SHALL be in a channel of the build or in the new generation. When the solve has a conflict, `plan` SHALL exit `3` with the conflict of `solve`, and SHALL remove `.install-<id>/`.

#### Scenario: A conflict leaves the project as it was
- **WHEN** a request conflicts with another request of the project
- **THEN** `plan` exits `3`, the result has the chain, and the project directory has the same content as before

#### Scenario: A recipe excludes a request
- **WHEN** one install requests `--conda 'r-dep ==1.0'` and an R package of CRAN whose recipe needs `r-dep >=1.1`
- **THEN** `plan` exits `3`, the chain names the two requests, and no build starts

#### Scenario: Only a planned package permits a request
- **WHEN** a conda package needs `r-new >=2.0`, no channel has it, and the same install builds `r-new` 2.0
- **THEN** `plan` and `lock` succeed, and the two locks have the same version of each package

### Requirement: The build gets only its recipes and its channels
`install build --in <dir> --out <dir>` SHALL run `rattler-build` one time for each recipe of `--in`, and one more time only as "A build uses the cores and the memory of its container" says, in the order that `plan` wrote, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. The channels of a recipe SHALL be, in this order: the packages that this run of `build` made, the packages of `host` of this recipe that `plan` solved, the packages of `default` of the lock that `plan` solved, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. `plan` SHALL solve `host` of each recipe before the first build, with the packages of the new generation, the packages that the project built before and that no request of the install names, the packages that this install builds, and the channels. A package of `host` SHALL have another version than the lock that `plan` solved only when no solution of this `host` has the version of that lock. When `host` takes the version of that lock for a package that the install builds in another version, `plan` SHALL exit `1`, SHALL name the recipe, the package, and the two versions, and SHALL remove `.install-<id>/`. When `host` has no solution, `plan` SHALL exit `1`, SHALL name the recipe and the reason, and SHALL remove `.install-<id>/`. When an archive says that its build used another version of a package than `default` of the new generation, `lock` SHALL exit `1` and SHALL name the build, the package, and the two versions, unless `plan` found that no solution of this `host` has the version of its lock and the new generation still has that version. When an archive does not say what its build used, `lock` SHALL exit `1` and SHALL name the build. A package that the new generation does not have SHALL be no error. `plan` SHALL write a recipe for each R request, and for each other R package that a written recipe needs, unless one of these gives it: the lock of the R packages, a conda request of the install, `default` of the project in a version that the requirements of each written recipe permit, or a channel. `plan` SHALL also write each recipe that "A build links the libraries of the project" names. The project has a package also when it came from a conda channel or from the base. A recipe SHALL come after the recipe of each package of its solved `host`. When a package that the install builds and a package of the `host` need each other, `plan` SHALL exit `1`, SHALL name the two packages, and SHALL remove `.install-<id>/`.

#### Scenario: The input folder has special characters in its path
- **WHEN** the path of `--in` has a space, `#`, `?`, or `%41`
- **THEN** each local channel of the build is the folder of that path

#### Scenario: A dependency that the project built before
- **WHEN** the project built an R package from a commit of GitHub, and a new R request needs the same version of that package from CRAN
- **THEN** `plan` writes no recipe for it, and the new generation has the archive of the commit

#### Scenario: A conda request for a dependency of an R request
- **WHEN** one install requests `r-demo` from conda and an R package of CRAN that needs `r-demo`
- **THEN** the plan has no build of `r-demo`, and the project has the archive of the channel

#### Scenario: A package of a channel needs a package that is built again
- **WHEN** the project has `r-x`, which needs `r-zdep`, and an install builds `r-zdep` 1.1 and a package that needs only `r-x`
- **THEN** `r-zdep` is built first, and the build environment of the other package has `r-zdep` 1.1

#### Scenario: Only host needs a newer version of a package of the base
- **WHEN** the base has `r-lib` 1.0, a channel has `r-lib` 2.0, and `host` of a recipe needs `r-lib >=2.0`
- **THEN** the build environment has `r-lib` 2.0, and the new generation has `r-lib` 1.0

#### Scenario: No channel has the version that host needs
- **WHEN** `host` of a recipe needs `r-lib >=2.0`, a conda request names `r-lib`, and the channels have only `r-lib` 1.0
- **THEN** `plan` exits `1` and names `r-lib >=2.0`, no build starts, and the active generation stays

#### Scenario: A package that only host needs leaves the project
- **WHEN** the project built `r-dep`, an install replaces the only package that needs it at run time, and `host` of a recipe needs it
- **THEN** the build environment has `r-dep` of the project

#### Scenario: Two packages need each other
- **WHEN** the project has `r-old`, which needs `r-new` 1.0, and an R request is `r-new` 2.0, whose recipe needs `r-old`
- **THEN** `plan` exits `1` and names `r-new` and `r-old`, no build starts, and the project has the same content as before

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

#### Scenario: CRAN has a newer version of a dependency than the project
- **WHEN** the project has `r-dep` 1.0, CRAN has `r-dep` 1.1, and an R request needs any `r-dep`
- **THEN** `plan` writes no recipe for `r-dep`, and the new generation has `r-dep` 1.0

#### Scenario: A dependency that the project has needs a newer package in its new version
- **WHEN** the project has `r-dep` 1.0 and `r-low` 1.0, `r-dep` 2.0 of CRAN needs `r-low >=2.0`, and an R request needs any `r-dep`
- **THEN** `plan` writes no recipe for `r-dep` and for `r-low`

#### Scenario: A recipe needs a newer version of a dependency than the project
- **WHEN** the project has `r-dep` 1.0, no channel has `r-dep` 1.1, and an R request needs `r-dep >=1.1`
- **THEN** `plan` writes the recipe of `r-dep` 1.1, and the new generation has it

#### Scenario: The lock has another version than the recipe of a channel package
- **WHEN** the base has `r-low` 1.0, the lock has `r-dep` 1.0 of a channel, the recipe of `r-dep` 2.0 needs `r-low >=2.0`, a channel has `r-low` 2.0, and the install builds `r-other`, which needs `r-low`
- **THEN** the build of `r-other` sees `r-low` 1.0, the version of the new generation

#### Scenario: A package of a channel that leaves the project orders two builds
- **WHEN** the project has `r-dep` and `r-zdep` 1.0 of a channel, `r-dep` needs `r-zdep`, and an install builds `r-zdep` 2.0 and `r-demo` 2.0, which needs `r-dep` in `host` only
- **THEN** `r-zdep` is built before `r-demo`, and the build of `r-demo` sees `r-zdep` 2.0

#### Scenario: Only a recipe of another version needs a package
- **WHEN** the base has `r-low` 1.0, the lock has `r-dep` 1.0 of a channel, only the recipe of `r-dep` 2.0 needs `r-new`, the recipe of `r-new` needs `r-low >=2.0`, a channel has `r-low` 2.0, and the install builds `r-other`, which needs `r-low`
- **THEN** the build of `r-other` sees `r-low` 1.0

#### Scenario: The build gets a newer version of a package, which needs a newer version of another one
- **WHEN** the base has `r-headers` 1.0 and `r-low` 1.0, only `host` of a recipe needs `r-headers >=2.0`, and `r-headers` 2.0 of a channel needs `r-low >=2.0`
- **THEN** the build sees `r-headers` 2.0 and `r-low` 2.0, and the new generation has the two in 1.0

#### Scenario: A channel has an older package than its recipe
- **WHEN** the project has `r-low` 1.0, `host` of a recipe needs `r-headers`, a channel has `r-low` 2.0 and `r-headers`, which needs `r-x`, and the channel has only `r-x` 1.0, which permits each `r-low`, and the recipe of `r-x` 2.0 needs `r-low >=2.0`
- **THEN** the build sees `r-x` 1.0 and `r-low` 1.0, the version of the new generation

#### Scenario: Only an older package of a channel permits the version of the project
- **WHEN** the project has `r-low` 1.0, `host` of a recipe needs `r-headers` and `r-low`, and a channel has `r-headers` 3.0, which needs `r-low >=2.0`, and `r-headers` 2.0, which does not
- **THEN** the build sees `r-headers` 2.0 and `r-low` 1.0

#### Scenario: The project built a newer version than the base
- **WHEN** the base has `r-dep` 1.0, the project built `r-dep` 2.0, the new generation goes back to `r-dep` 1.0, and `host` of a recipe needs `r-dep >=2.0`
- **THEN** the build sees `r-dep` 2.0 of the project

#### Scenario: A build used another version than the new generation has
- **WHEN** the new generation has `r-dep` 1.0, `host` permits it, and the archive says that the build used `r-dep` 2.0
- **THEN** `lock` exits `1` and names the build, `r-dep`, and the two versions

#### Scenario: A channel changes after the plan
- **WHEN** a build used `r-dep` 1.0 of a channel, and the channel gets `r-dep` 2.0 before `lock`, which takes it
- **THEN** `lock` exits `1` and names the build, `r-dep`, and the two versions

#### Scenario: An archive has a pin that its recipe does not have
- **WHEN** a build used `r-dep` 1.0, and its archive needs `r-dep >=2.0`
- **THEN** `lock` exits `1` and names the build, `r-dep`, and the two versions

#### Scenario: An archive does not say what its build used
- **WHEN** an archive has no `rendered_recipe.yaml`, or one with no package of `host`
- **THEN** `lock` exits `1` and names the build

#### Scenario: A build permits the version that the project keeps
- **WHEN** a request keeps `r-dep` 1.0, and the install builds `r-dep` 2.0 for the `host` of one package, and `host` of another package permits each version
- **THEN** `plan` exits `1`, names the other package and the two versions, and leaves the project as it was

#### Scenario: A package adds a requirement to a build
- **WHEN** the archive says that the build used a package that the new generation does not have
- **THEN** `lock` exits `0`

### Requirement: The outputs of a build are not trusted
`install lock` SHALL take from the output of `build` exactly one regular file for each planned recipe, with the name and the version of the recipe in its file name, and with the name, the version, and the platform in its `info/index.json`. Any other archive, a symbolic link, and an absent archive SHALL exit `1`, and the message SHALL name the file or the package. A file of more than 1 GiB SHALL exit `1` before a copy of it. Each archive SHALL be readable for each user of the project.

#### Scenario: A build leaves an archive that is not planned
- **WHEN** the output has an archive of `python`, a symbolic link with the name of a planned package, or another version of it
- **THEN** `lock` exits `1` and `gen/` has no archive of the output

### Requirement: A generation holds the archives of its lock
`install lock` SHALL solve the project with all requests, and SHALL write `project.lock`, each `envs/<name>.lock`, and in `custom-pkgs/<env>/` exactly the archives that the base does not give to this environment. An archive that the base has only for another environment SHALL be there too. The sha256 of the lock SHALL decide each archive. An archive that the active generation has SHALL not be downloaded again. The lock of an environment SHALL name an archive that the project built with its place in `custom-pkgs/<env>/` of the new generation. A package that an earlier install added SHALL keep its version, unless a request needs another one. The locked archive of each request for `default` SHALL come from the source of the request: the archive that this install built, or an archive that the project did not build. When the solver takes another source, `lock` SHALL exit `1`, and the message SHALL name the package, the source of the request, and the source that the solver took.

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

#### Scenario: A package that the base has for another environment
- **WHEN** the project has a package in `tools`, only `default` of the base has the same archive, the channel gets a newer version, and a later install requests another package
- **THEN** `custom-pkgs/tools/` has the archive, and the package keeps its version

### Requirement: The check loads what is new and what needs a moved package
`install check` SHALL take each environment of the new generation whose archives or requested names differ from the ones of the active generation, at the prefix of its use, SHALL materialize it there, except an environment of `--ready`, and SHALL run `load-check` for each package whose archive the base does not have and for each package that directly requires a package that moved, with each marker of the requirement. Each prefix without an environment of `--ready` SHALL be empty, else `check` SHALL exit `2` and delete nothing. A row of the exceptions SHALL accept a failure of its target in each version when its package owns the target, also when the base or a request owns it too, and a row without a failure SHALL be no error. `check` SHALL name each accepted failure on stderr. A `.dist-info` folder that the record of a conda package lists SHALL need no `RECORD`. The detail of a failure SHALL name its environment. The result SHALL have the sha256 of the content of the new generation. After each environment that it materialized, also after an error in it, `check` SHALL delete the content of the prefix, also of a folder that the code of the package made read-only or shut, and SHALL touch nothing outside the prefix. When the prefix is not a folder any more, `check` SHALL exit `1` and delete nothing. A package SHALL be a dependency only when each of these is true: no request of `project.toml` for the environment names it, it has neither the program `bin/<name>` nor the top-level module `<name>` of such a request, no request with nothing to load and without such a program or module in a package that `check` loads requires it, directly or through packages with nothing to load, the project did not build it, and it passes the rule of its environment. In a named environment, the rule is that the base has the package, or that it does not come from the Inflexa channel (`r2_channel`). In `default` and `tools`, the rule is that the base does not have the package, and that it does not come from the Inflexa channel. The base has a package when a package of the base has one of its names, in any version and from any source: the name in conda, or a name on PyPI. A package that is no dependency SHALL have main parts and side parts. Its main parts SHALL be its R namespaces, and the top-level modules and the programs whose name is a name of the package (in conda or on PyPI), where upper case is equal to lower case and `_` is equal to `-`. A module below a top-level module SHALL have the name of the top-level module. When no part has a name of the package, its main parts SHALL be each part except the modules with the top-level name `doc`, `docs`, `example`, `examples`, `test`, or `tests`, and when there is no other part, each part. A module or a program with the name of a request of the environment SHALL be a main part too, in each package that is no dependency. The name of a request SHALL make no main part a side part. A regular file of `bin/`, also behind a link, that has no execute bit, or that has content that is no program, SHALL be no part and no side part: `check` SHALL pass over it, or refuse it, and the refusal SHALL count as the failure of a main part. A link of `bin/` with no target SHALL be a part that does not load. Each other part SHALL be a side part. A target SHALL be a main part when it is a main part of one of its owners. `check` SHALL load the side parts and the dependencies after the main parts, in a run of their own, and SHALL NOT load them when a main part of the environment failed. A failure SHALL be a warning when each package that owns its target is a dependency, also when the target is a file that `check` cannot read, and when its target is a side part. A file that `check` cannot read, and that is no module, no namespace, and no program, SHALL be no side part. `check` SHALL find the targets and their owners before it runs the code of a package. When the prefix has no record of a package that `check` loads, also of a dependency, `check` SHALL exit `1` and name the package. The owners of a target SHALL include a package whose file another package replaced. The result of `check` SHALL have each warning in `warnings`, with the environment, the packages that own the target, the target, and the cause. The cause SHALL be one line without a traceback, without a control character, and without a Unicode format character, and `check` SHALL write each other warning as one line to stderr. For the side parts of the same packages, `check` SHALL write one line together, with the environment, the packages, each part, the text that they do not stop the install, and the first cause. For the warnings of a named environment whose packages the base has, `check` SHALL write one line together, with the environment, the count and the names of these packages, and the text that no request of this environment names them. No warning SHALL say anything about another environment. A line SHALL hold no control character and no Unicode format character, also when the name of a package has one. The warning of a batch of R packages SHALL have a line of its own, because packages of the batch can load. A failure without an owner, and a failure of `check` itself, for example an interpreter that does not start, SHALL be no warning. When another package fails, the outcome SHALL be `failed` with that failure and without `warnings`, also when an error stops `check` after it, and `check` SHALL write that error to stderr. An error with no failure before it SHALL be the error of `check`, and no failure of a package. The check finds a broken package, and it is no security gate.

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

### Requirement: Activation needs a passed check of the same bytes
`install activate --check <file>` SHALL activate only when the file is a result of `check` with the outcome `passed`, whose sha256 is the one of the new generation now, and when the highest generation is still the one that `plan` read. Else it SHALL exit `1` and change no generation. It SHALL sync each file before the rename. Its result SHALL have the `warnings` of the result of `check`.

#### Scenario: A result that is not for these bytes
- **WHEN** the result failed, is of a generation with other bytes, or one byte of the new generation changed after the check
- **THEN** `activate` exits `1`, and the project has the same generations as before

#### Scenario: Two installs from one generation
- **WHEN** two installs that request different packages are planned and checked, and then the two run `activate`
- **THEN** the first one makes the new generation, and the second one exits `1` with the class `project-changed`, changes no generation, and says that the install must run again. The same requests with a new id then succeed, and the project has the packages of the two installs

#### Scenario: A check with a warning
- **WHEN** the result of `check` passed with a warning
- **THEN** `activate` makes the generation, and its result has the same warning

### Requirement: One command runs the steps in two images
`scripts/project-install.sh --project <dir> --base <dir> [--cache <dir>] [--config <file>] [--provisioner-image <image>] [--runtime-image <image>] [--json] <request>...` SHALL run the steps `plan`, `build`, and `lock` in the provisioner image, and `check` and `activate` in the runtime image. When `build` exits `7`, it SHALL run `plan --after` with the result of this `build`, and `build` again, each time with a new `.install-<id>/`. It SHALL run `build` a maximum of 3 times, whatever a result says. `--repair <package>=<repair>` SHALL go to `plan`. `--base` SHALL have `base.lock` and `pkg-cache/`. Each container SHALL run without capabilities, with a read-only root, and not as root. The container of `build` SHALL mount only `build/in` read-only and `build/out`. The container of `check` SHALL have no network, and the project read-only. `GITHUB_TOKEN` SHALL go to `plan` only. The script SHALL ask no question. Its exit code and its `--json` document SHALL be the ones of the step that ended the install, but the exit code SHALL be `1` when the third `build` exits `7`. A wrong argument and a start as root SHALL exit `2` before the first container, with a message and no document. When Docker cannot run a step, the exit code SHALL be the one of Docker, with no document. After a failure, it SHALL remove each `.install-<id>/` that it made.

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

#### Scenario: A build script forges the result
- **WHEN** a build script writes a result that asks for a repair, in each round
- **THEN** the script ends after the third `build`, and the project has the same content as before

### Requirement: A channel gives an R package before a build
`install plan` SHALL write no recipe for a package of CRAN or Bioconductor that a channel of `[default]` has, except for a package that "A build links the libraries of the project" names. A channel has the package when it is the first channel with its name, and the newest version of its records that are for `noarch` or the platform of the install and that name the `r-base` of the base is the version of CRAN or Bioconductor. A package that only packages of the channels need SHALL also come from a channel, in the version that the solver takes. A package that the project built before, and that the install does not request or build, SHALL not hide a newer version of a channel, and the solver SHALL prefer the one of the project. No channel SHALL give such a package in the version that the project has or in an older one, except in the version of the base. When a conflict comes from this rule, and requests `--conda <name>` for such packages solve it, the hint of the conflict SHALL name these requests, and `plan` SHALL have run the install with them. When no such request solves it, the conflict SHALL have no hint of this kind. When the solve then has a conflict, or drops an R package of the base, or moves an R package to a version that is neither the one of the project nor the one of the base, and no conda request and no recipe that the install uses names that package, `plan` SHALL solve one more time and take no package in this way. It SHALL do the same when the lock has a package of a channel in the version of its recipe, and a dependency that a run requirement of the recipe does not permit. When the second solve moves or drops the same packages, `plan` SHALL take the first solve. A `--github` request SHALL always be built. With `--build`, no channel SHALL replace a build.

#### Scenario: A channel has the package for our R
- **WHEN** a channel has the version of CRAN of the requested package for the R of the base
- **THEN** the plan has no build, and the new generation has the archive of the channel

#### Scenario: A channel does not have the same package
- **WHEN** the channel has the package only for an older R, only in an older version, also in a newer version, or only for another platform
- **THEN** the plan has a build of the package

#### Scenario: The first channel hides the package of the second one
- **WHEN** the first channel has the package in an older version, and the second channel has the version of CRAN
- **THEN** the plan has a build of the package

#### Scenario: The package of the channel moves the base
- **WHEN** the package of the channel needs a newer version of an R package of the base, and the recipe permits the one of the base
- **THEN** the plan has a build of the package, and the package of the base does not move

#### Scenario: The package of the channel drops a package of the base
- **WHEN** the package of the channel conflicts with an R package of the base that no request names, and the recipe does not
- **THEN** the plan has a build of the package, and the new generation keeps the package of the base

#### Scenario: Another request moves the base
- **WHEN** a channel has the version of CRAN of a package, and a conda request of the same install needs a newer version of an R package of the base
- **THEN** the plan has no build of the package

#### Scenario: A dependency of a package of the channel is older than the one of CRAN
- **WHEN** a channel has the version of CRAN of `r-demo`, and only an older version of `r-dep`, which its `r-demo` permits
- **THEN** the plan has no build, and the new generation has `r-dep` of the channel

#### Scenario: The project built an older version of a package of the channel
- **WHEN** the project built `r-dep` 1.0, a channel has `r-dep` 2.0, which is the version of CRAN, and an R request needs `r-dep >=2.0`
- **THEN** the plan has no build of `r-dep`, and the new generation has `r-dep` 2.0 of the channel

#### Scenario: The solver takes an older package that permits a commit
- **WHEN** the project built `r-dep` 1.0 from a commit of GitHub, a channel has `r-dep` 1.0 and 3.0, and `r-through` 1.0 that permits `r-dep` 1.0 and `r-through` 3.0 that does not, and an R request needs `r-through`
- **THEN** the new generation has the archive of the commit

#### Scenario: A package of the channel has a looser requirement than CRAN
- **WHEN** a channel has the version of CRAN of `r-demo` with the requirement `r-lib`, the release on CRAN needs `r-lib >=2.0`, and the base has `r-lib` 1.0
- **THEN** the new generation has `r-lib` 2.0

#### Scenario: Only host needs another version than a commit
- **WHEN** the project built `r-dep` 1.0 from a commit of GitHub, a channel has `r-dep` 1.0 and 2.0, and only `host` of a recipe needs `r-dep >=2.0`
- **THEN** the new generation has the archive of the commit

#### Scenario: A build is requested
- **WHEN** a plan gets `--build --cran sodium`, and a channel has `r-sodium` in the version of CRAN
- **THEN** the plan has a build of `r-sodium`

#### Scenario: Only a package of a channel solves a conflict with a package that the project built
- **WHEN** the project built `r-dep` 1.0 of CRAN, which needs `r-lib <2.0`, a channel has `r-dep` 0.9 and 1.0 without this limit, and a conda request needs `r-lib >=2.0`
- **THEN** `plan` exits `3`, the hint names `--conda r-dep`, and an install with this request gives `r-dep` 1.0 of the channel

#### Scenario: A package that `Remotes:` names is a commit
- **WHEN** a request for GitHub built `r-dep` 1.0 of its `Remotes:`, a channel then has `r-dep` 1.0 with a looser requirement, and a conda request conflicts with the requirement of the commit
- **THEN** `plan` exits `3`, and the project has the same content as before

### Requirement: An unknown system requirement stops before the build
When a compiled package that the install builds has a system requirement with no known package, `install plan` SHALL exit `2`, SHALL name each such package and requirement with the reason and the next step, and SHALL remove `.install-<id>/`. When the build is only necessary because the solve with the packages of the channels has a conflict, `plan` SHALL exit `3` with that conflict. For a `noarch` package, `plan` SHALL print the requirement on stderr and continue.

#### Scenario: A compiled package needs an unknown library
- **WHEN** a compiled package has a requirement that matches a rule with no `conda-forge` counterpart, and it has no usable published recipe
- **THEN** `plan` exits `2`, names the package and the rule, no build starts, and the project has the same content as before

#### Scenario: A channel gives the package
- **WHEN** a channel has a package with such a requirement for the R of the base
- **THEN** the install succeeds

#### Scenario: A conflict with an unknown library
- **WHEN** a channel has a package with such a requirement for the R of the base, and another request of the install is impossible
- **THEN** `plan` exits `3` with the conflict of that request

#### Scenario: A noarch package needs a program
- **WHEN** a `noarch` package has such a requirement
- **THEN** `plan` prints the package and the rule on stderr and exits `0`

### Requirement: An install names each package that goes to a lower version
`install lock` SHALL name each conda package that has a lower version in an environment of the new generation than in the same environment of the active generation, also when the new version is the one of the base. It SHALL name them in the field `lowered` of its result and on stderr, with the two versions and the environment. A lower version SHALL be no error.

#### Scenario: A package goes back to the version of the base
- **WHEN** the base has `r-dep` 1.0, an install built `r-more` 1.0, which needs `r-dep >=2.0`, and `r-demo` with `r-dep` 2.0, and the next install takes `r-more` 2.0, which does not need `r-dep`
- **THEN** `lock` exits `0`, the generation has `r-dep` 1.0 and `r-demo`, and `lock` names `r-dep` with 2.0 and 1.0

### Requirement: The layer of an install
`install layer --base <dir>` SHALL look at each environment that `install check` loads, with the same rule, and at `default` when `check` loads `tools`. For `default` it SHALL write the layer of `materialize --base` at `--env-prefix`, and for `tools` at `--tools-prefix`. When no layer is possible, it SHALL leave the prefix empty, exit `0`, and give the reason in its result. When `check` loads a named environment in the same install, `default` SHALL get no layer, because the two have the same prefix. The step SHALL run no code of a package, and SHALL need no network and no right to write the project. The two prefixes SHALL be empty, else it SHALL exit `2`.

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

### Requirement: The check of a ready environment
`install check --ready <environment>`, one time for `default` and one time for `tools`, SHALL load the packages of this environment in the prefix as it is. It SHALL not materialize it, and SHALL not change or delete a file of it. Before the code of a package runs, `check` SHALL compare the prefix with the lockfile: each conda package SHALL have one record with the same SHA-256, each PyPI package SHALL have its `.dist-info` folder with the same version, and the prefix SHALL have no other record and no other `.dist-info` folder that is not of a conda package. Else `check` SHALL exit `2` and name a package that differs. This rule SHALL be the same for the `default` that only the programs of `tools` use. A link that leads out of the prefix SHALL be a failure. `--ready` with a named environment SHALL be a usage error. So SHALL be `--ready default` when `check` loads a named environment in the same install, `--ready` for an environment in which this install has nothing to check, except `--ready default` when `check` loads `tools`, and `--ready` when the prefix is not a folder, for example a link to one. When the prefix is not a folder any more after the load, `check` SHALL exit `1`. The other rules of `check` SHALL be the same with `--ready` as without it. The result SHALL say for each environment if it was a ready one.

#### Scenario: The default below a tool is another environment
- **WHEN** an install adds only a tool, `--ready default` is present, and the prefix has not the packages of `default` of the lockfile
- **THEN** `check` exits `2`, names `default`, and runs no program of the tool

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

### Requirement: The main program of a tool starts
`install check` SHALL start each program of `tools` with the `PATH` of a session: `/opt/env/bin`, the folders of the system, and `/opt/tools/bin` last. The complete `default` of the new generation SHALL be at `--env-prefix` during this check, also when this install does not change `default`. Without `--ready default`, `check` SHALL materialize it there, and delete it after the check of `tools`. A program of `tools` SHALL be a failure when the system cannot start it or it is a link with no target, when it ends with `126` or `127`, and when it ends with another exit code than `0` and its output has the message of an interpreter that does not find the program or a part that the program loads: Python (a traceback that ends with `ModuleNotFoundError`, `ImportError`, `DistributionNotFound`, or `PackageNotFoundError`, a script or a module that is absent), Perl (`Can't locate ... in @INC`, a script that is absent), R (`there is no package called`, a script that is absent), Java (a main class or an archive that is absent), and Ruby (`cannot load such file`). Each other exit code SHALL be no failure. The cause of the failure SHALL be this message. When such a failure stops the install, its text SHALL first give the next step: add the conda package with the absent part to the same install with one more `--tool`, or request another version or another tool. The failure SHALL obey the rules for main parts, side parts, and dependencies: when no main program of a requested tool starts, the install stops, and each other program that does not start gives a warning. In `default` and in a named environment, such a program SHALL be no failure, because a program of a library can need a package that is a choice of the user.

#### Scenario: A script of a tool finds its own interpreter
- **WHEN** a tool has a script with the first line `#!/usr/bin/env python3`, the tool brings a Python with its modules, and the Python of `default` does not have them
- **THEN** the program starts, and `check` exits `0`

#### Scenario: The main program does not start
- **WHEN** the main program of a requested tool ends with `ModuleNotFoundError: No module named 'rich'`
- **THEN** `check` exits `1`, and the failure names the program, the next step, and this message

#### Scenario: Only another program of the tool does not start
- **WHEN** the program with the name of the tool starts, and another program of the tool ends with `ModuleNotFoundError`
- **THEN** `check` exits `0`, and `warnings` has the other program with its cause

#### Scenario: A tool has no program with its name
- **WHEN** a tool such as `entrez-direct` has no program with its name, one of its programs starts, and another one ends with `127` because no package has the program that it calls
- **THEN** `check` exits `0`, and `warnings` has the other program; AND when none of its programs starts, `check` exits `1`

#### Scenario: The system cannot start a program of a tool
- **WHEN** a tool without a program of its name has a link of `bin/` with no target, and a script with an absent interpreter
- **THEN** `check` exits `0` with a warning for each of the two when another program of the tool starts, else `check` exits `1`

#### Scenario: A script does not name the interpreter of another tool
- **WHEN** a script of a tool has the first line `#!/usr/bin/env py`, its package does not require `py`, and another tool brings a `py` without the modules of the script
- **THEN** the script starts with the `py` of `default`

#### Scenario: A tool uses an interpreter of default
- **WHEN** an earlier install put an interpreter into `default`, and an install adds only a tool whose script uses it
- **THEN** the program starts, with the complete environment and with `--ready`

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

### Requirement: An install names each package of the base that changes its version
The text report of `install lock` SHALL give one line for each move of `solve`, with the text of the line of `solve`: the two versions, the two sources when they differ, and the requests of `needed_by`. `install lock` SHALL write the warning of each move to stderr.

#### Scenario: An install replaces a wheel of the base
- **WHEN** an install requests a conda package that brings a lower major version of a package that the base has as a wheel
- **THEN** `install lock` exits `0`, the report has a line with the two versions, the source `conda`, and the request, stderr has the warning, and the entry of `moved` in the JSON result has it too

### Requirement: A request can leave the project
`--remove <name>` SHALL make a new generation without the request of the active generation for `<name>`, alone or together with new requests. Without `--env`, `plan` SHALL look for the name in `[dependencies]`, `[pypi-dependencies]`, and `[tools.dependencies]`, and with `--env <name>` only in the sections of that environment. An R package SHALL have its conda name, `r-<name>`. A conda name SHALL compare in its normalized form, and a PyPI name in the form of PEP 503. `conda:<name>`, `pypi:<name>`, and `tool:<name>` SHALL look only in that section. Two of these texts for one request SHALL count as one. When one name of an install is refused, no request SHALL leave. New requests SHALL go in after each removal. When the place has no such request, or has it in more than one section, `plan` SHALL exit `2` before the solve, SHALL list the requests in the form of the command line, and SHALL say what to give in place of the name. It SHALL change nothing and SHALL not make an environment. No file of an older generation SHALL change. An environment whose last request leaves SHALL stay, with the packages of the base.

#### Scenario: A request leaves the project
- **WHEN** a project has the requests `lib-a` and `lib-b`, and an install gets only `--remove lib-a`
- **THEN** `gen-2` has only the request `lib-b`, its lock and its archives do not have `lib-a`, and each file of `gen-1` is as before

#### Scenario: A request leaves a named environment
- **WHEN** `[dependencies]` and `[envs.legacy.dependencies]` have `lib-a`, and an install gets `--env legacy --remove lib-a`
- **THEN** only the request of `legacy` leaves

#### Scenario: Another source for a package
- **WHEN** the project has the request `--conda X`, and an install gets `--remove X --pypi X`
- **THEN** the new generation has the wheel of `X` and not the conda package

#### Scenario: A conda package stays for another one
- **WHEN** an install gets `--remove X --pypi X`, and a conda package that stays needs the conda package `X`
- **THEN** the conda package gives `X`, as for each PyPI request, and the result tells that it stays and for which requests

#### Scenario: A name that is no request
- **WHEN** `--remove` names a package that is only a dependency, that only another environment requests, or that no lock has
- **THEN** `plan` exits `2`, the message lists the requests of the project, and the project has the same content as before

#### Scenario: A name in two sections
- **WHEN** `[dependencies]` and `[pypi-dependencies]` have `X`, and an install gets `--remove X`
- **THEN** `plan` exits `2`, and the message has `--remove conda:X` and `--remove pypi:X`, and an install with one of them removes only that request

#### Scenario: The last request leaves
- **WHEN** an install removes the only request of a project
- **THEN** the install succeeds, and the environment has exactly the packages of the base

### Requirement: What a removed request leaves behind
A package that no request needs any more SHALL not be in the new generation, also not its archive. A package that another request needs SHALL stay in its version, unless a new request of the install needs another one. A package of the base SHALL come back in the version of the base, unless a request that stays needs another one. In an environment that a removal names, a package of the active generation with the version of the base SHALL come back as the archive of the base, unless a request that stays does not solve with it. A package that the project built SHALL come back in this way only when a removal names it or no request that stays needs it. In a named environment, the packages that the project built for `default` SHALL come before a channel, as without a removal.

#### Scenario: A built package leaves
- **WHEN** an install built `r-demo` and its dependency `r-dep`, and the next install removes `r-demo`
- **THEN** the new generation has no request, no locked package, and no archive of the two, and the archives of the older generation stay

#### Scenario: Another request needs the package
- **WHEN** an install removes `r-dep`, and the request `r-more` needs it
- **THEN** `r-dep` stays in its version with its archive, and the result names `r-more`

#### Scenario: A package of the base comes back
- **WHEN** a request moved a package of the base or dropped one, and an install removes this request
- **THEN** the new generation has the packages in the version of the base

#### Scenario: An archive with the version of the base
- **WHEN** a removed request needed another build of a package of the base, or was a fork of one, with an equal version
- **THEN** the new generation has the archive of the base

#### Scenario: A fork that no removal names
- **WHEN** the project built a fork of a package of the base with an equal version, and an install removes another request
- **THEN** the new generation has the fork

#### Scenario: A removal after a new release of the base
- **WHEN** the project has a package in `tools` that a request needs, the channel gets a newer version, a new base has the archive of the project in `default`, and an install gets only `--remove` for another request
- **THEN** the package keeps its version

### Requirement: The removals of an install come before its new requests
An install with removals and new requests SHALL give the same generation, and the same packages to its builds, as an install with the removals and then one with the new requests. `plan` SHALL solve all removals in one solve, and then all new requests in one solve that starts from the result. `lock` SHALL start from the same result. An install without a removal SHALL not do the first solve. When the project does not solve after the removals, `plan` SHALL exit as for each other install and SHALL change nothing. When it does not solve only because of an old request that the same install replaces or repeats, the message SHALL name the `--remove` of this request, if the install solves with it. When more than one request is replaced or repeated, the message SHALL name a set of them of which no member can be absent. After the solve without all of these requests, `plan` SHALL do at most 10 more solves to find this set. After them, the message can also name requests that are not necessary.

#### Scenario: A removed package does not block a new request
- **WHEN** the project built `r-fork` 2.0, the channel has `r-fork` 1.0, and an install gets `--remove r-fork` and a request that needs `r-fork <2`
- **THEN** the new generation has `r-fork` 1.0 of the channel

#### Scenario: A build does not get a removed package
- **WHEN** the project built `r-testthat` from GitHub, conda-forge has `r-testthat`, and an install gets `--remove r-testthat --cran catsim`, which has `testthat` only in `LinkingTo`
- **THEN** the build of `r-catsim` gets `r-testthat` of conda-forge

#### Scenario: A build needs a removed package that no channel has
- **WHEN** the project built `r-rcereal`, no channel has it, and an install gets `--remove r-rcereal --cran outliertree`, which has `Rcereal` only in `LinkingTo`
- **THEN** the install builds `r-rcereal` for the build of `r-outliertree`, and the new generation has only `r-outliertree`

#### Scenario: All removals leave in one solve
- **WHEN** a new base refuses the old requests `old-a` and `old-b`, and an install gets `--remove old-a --remove old-b`
- **THEN** the install succeeds, although the project does not solve with one of the two

#### Scenario: A refused request that a new one replaces
- **WHEN** a new base refuses the old requests `old-a` and `old-b <2`, and an install gets `--remove old-a --conda 'old-b >=2'`
- **THEN** `plan` exits `3`, the hint has `--remove conda:old-b`, and the install with it succeeds

#### Scenario: A refused request that a new one repeats
- **WHEN** the project built `r-one` and `r-two`, a new base with another minor version of R refuses the two, and an install gets `--remove r-one --cran two`
- **THEN** `plan` exits `3`, the hint has `--remove conda:r-two`, and the install with it builds `r-two` for the new R

#### Scenario: Only one of the replaced requests is refused
- **WHEN** a new base refuses the old requests `old-a` and `old-b <2`, and accepts `other`, and an install gets `--remove old-a --conda 'old-b >=2' --conda other`
- **THEN** the hint has `--remove conda:old-b`, and it does not name `other`

#### Scenario: A request is necessary only because another one leaves
- **WHEN** the project built `r-fork`, the old request `a-user` solves only with this build, a new base refuses only `old-c <2`, and an install repeats `a-user` and `r-fork` and replaces `old-c`, with a removal of `tiny`
- **THEN** the hint has only `--remove conda:old-c`

#### Scenario: A package whose archive another environment of the base has
- **WHEN** `default` of the base has `libz` 1.0, the project has `libz` 1.0 in `tools` for `aligner` 1.0, and an install gets `--remove extra --tool 'aligner ==2.0'`
- **THEN** the new generation has `libz` 1.0

### Requirement: The result names what left and what changed
The result of `install activate` SHALL have `removed`, with each removed request, its section and its environment, its package in the new generation or null, whether this is the package of the base or one that the project built, and the requests that need it, in the form `<section>:<name>`. A conda package and a PyPI package with one name SHALL be two packages, unless the conda package gives the PyPI package. A package that the active generation has too SHALL not be the new state of another package. A request or a requirement that names an extra SHALL need the package and what the extra adds. One that does not name the extra SHALL need only the package, also when another package of the environment names it. The lock does not tell what an extra of a conda package adds, thus such an extra SHALL need only the package. A requirement for another platform or Python SHALL not count. Each PyPI package SHALL need the Python of its environment. For each install, the result SHALL have `left`, with each other package that the active generation has and the new generation does not have in the same environment, from conda or from PyPI. It SHALL have `changed`, with each package that has another version, archive, or source than in the active generation, and its two states, each one with the file name and the sha256 of its archive. An environment that the active generation does not have, thus each environment of the first install, SHALL have the environment of the base in the place of the one of the active generation. For such a new environment, a package that `left_out` names SHALL not be in `left`. `lock` SHALL calculate the three from the base of its solve, and `activate` SHALL read no base. `activate` SHALL also write the three as text.

#### Scenario: The result names what left
- **WHEN** an install removes `app`, which alone needed `lib`
- **THEN** `removed` has `app` without a package, `left` has `lib` with its version, and the text names the two

#### Scenario: A request needs the package through an extra
- **WHEN** an install removes the request for `dep`, `tests[dev]` is a request, and `tests` needs `dep` for the extra `dev`
- **THEN** `removed` names `pypi:tests` as a request that needs `dep`. Without `[dev]` in the request, it does not

#### Scenario: A dependency gets another source
- **WHEN** an install replaces `--conda X` with `--pypi X`, and `dep`, which `X` needs, comes from PyPI too
- **THEN** `changed` has `dep` from conda to PyPI, and `left` does not have it

#### Scenario: Two conda packages give one PyPI package
- **WHEN** the base has `matplotlib-base`, and an install removes the request that alone needed `matplotlib` of conda
- **THEN** `left` has `matplotlib`, and `changed` does not have it

#### Scenario: A package goes back to the base
- **WHEN** an install removes a request that alone needed another version or another build of a package of the base
- **THEN** `changed` has the package with its two versions and archives, and the text names it

#### Scenario: The first install moves a package of the base
- **WHEN** the base has `lib` 1.0, and the first install of a project requests `app`, which needs `lib >=2`
- **THEN** `changed` has `lib` from 1.0 to 2.0, and the text names it

#### Scenario: A new environment in a later install
- **WHEN** a later install adds a named environment, and a package of the base moves there
- **THEN** `changed` has the package with the environment and its two versions

#### Scenario: The first install drops a package of the base
- **WHEN** the first install moves `lib` of the base, and `old` of the base needs the old version
- **THEN** `left` has `old` with its version

#### Scenario: A named environment leaves out a package
- **WHEN** an install has a package in `left_out`, and the environment is new
- **THEN** `left` does not have the package. If the active generation has the environment with the package, `left` has it

### Requirement: A build uses the cores and the memory of its container
`install build` SHALL run each build with one number of jobs. Without a value in `CPU_COUNT`, this number SHALL be the smaller one of two: the cores that the container can use, with its affinity and its CPU limit, and the 3 GiB parts of the memory that the container can use, after 1 GiB for the other tools. This memory SHALL be the smallest one of the free memory of the machine and of each limit of its cgroup and of the parents of it. The number SHALL be at least one, and SHALL be one when the memory is not known. A number in `CPU_COUNT` SHALL win, an empty value SHALL be no value, and each other value SHALL exit `2` before the first build. The build script of each recipe SHALL get the number in `CPU_COUNT`, and `make` SHALL get it with no change of the recipe. When a build with more than one job fails, `build` SHALL run it one more time with one job and SHALL say so on stderr, and the result of the second build SHALL decide. It SHALL not do so when a library of our table is a possible repair, when the build wrote nothing for the limit, or when it was the third build of the package in the rounds where it failed. `scripts/project-install.sh` SHALL give `CPU_COUNT` of the caller to `build`.

#### Scenario: Each form of a recipe gets the jobs
- **WHEN** a recipe has a `build.sh`, and another one has only the command `R CMD INSTALL .`
- **THEN** `make` runs `CPU_COUNT` rules at the same time in each of the two

#### Scenario: The container has a limit
- **WHEN** a container with 2 cores has a memory limit of 7 GiB or of 6 GiB
- **THEN** the build has 2 jobs with the first limit, and 1 job with the second one

#### Scenario: A value of the user
- **WHEN** `CPU_COUNT` is `3`, is empty, or is `0`
- **THEN** the build has 3 jobs, has the number of the machine, or does not start, and `build` exits `2` for `0`

#### Scenario: A build fails only with parallel jobs
- **WHEN** a rule of `make` does not name a file that it needs, and the build fails with 3 jobs
- **THEN** the package builds with one job, and stderr names it one time

#### Scenario: A build fails with one job
- **WHEN** the second build also fails
- **THEN** `build` ends with the outcome `not-built`, names the recipe, and leaves no archive

### Requirement: A build links the libraries of the project
A library is a package of the lock that `plan` solved and that is no R package. When `host` of a recipe has no solution with the version of the lock for each package of the lock, `plan` SHALL take a solution from the packages of the channels and the recipes of the install that has the version of the lock for a maximal set of libraries, and then for a maximal set of R packages. A set is maximal when no solution also has one more package in the version of the lock. Another maximal set can have more packages. The recipes of the solution SHALL be a minimal set: with one of them absent, the other ones SHALL not be sufficient for these libraries. The set can have more recipes than another minimal set. `plan` SHALL build each recipe of the solution before the recipe that needs it, also when a channel has the package. These builds SHALL move no package of the project. `plan` SHALL write into `plan.json` which builds the solution of a `host` added, and `plan` and `lock` SHALL solve the project without them. A recipe SHALL not be in the solution when one of these is true:

- it is of a compiled package that has a system requirement with no known package
- the lock has a package with its name
- the solution has another version than the lock of a library that the recipe names in `host` or in `run`
- its own `host` has no solution with the version of the lock for each library
- with its build, the `host` of another build has no solution, or the builds have no order

A `host` that solves with the packages of the lock SHALL add no build. An error that is not the absence of a solution, such as a channel that gives no answer, SHALL stop `plan`.

#### Scenario: A package of a channel needs an older library than the project has
- **WHEN** the project has `libgsl` 2.8, `host` of a recipe needs `r-headers`, and `r-headers` of a channel needs `libgsl <2.8`
- **THEN** `plan` builds `r-headers` before the recipe, and the build of the recipe gets `libgsl` 2.8

#### Scenario: Only a package of a channel needs the package with the older library
- **WHEN** the project has `libgsl` 2.8, `host` of a recipe needs `r-mid` of a channel, and `r-mid` needs `r-headers` of a channel, which needs `libgsl <2.8`
- **THEN** `plan` builds `r-headers` before the recipe, and `r-mid` comes from the channel

#### Scenario: No channel has a package that only a package of a channel needs
- **WHEN** `host` of a recipe needs `r-mid` of a channel, `r-mid` needs `r-dep`, no channel has `r-dep`, and the install has a recipe of it
- **THEN** `plan` builds `r-dep` before the recipe, and `r-mid` comes from the channel

#### Scenario: Two packages of a channel need different versions of a library
- **WHEN** the project has `libgsl` 2.8, and `host` of a recipe needs `r-headers`, which needs `libgsl <2.8` in its channel, and `r-other`, which needs `libgsl >=2.8`
- **THEN** `plan` builds `r-headers` and the recipe, and takes `r-other` from the channel

#### Scenario: An older package of the channel uses the library of the project
- **WHEN** the newest `r-headers` of a channel needs `libgsl <2.8`, and an older one needs `libgsl >=2.8`
- **THEN** `host` of the recipe has the older `r-headers`, and `plan` adds no build

#### Scenario: Nothing can build the package of the channel
- **WHEN** the recipe of `r-headers` has a system requirement with no known package, or its `host` needs the package that needs `r-headers`
- **THEN** `host` of the recipe has `r-headers` of the channel with the version of the library that it needs

#### Scenario: The project has the package in another version
- **WHEN** the project has `r-headers` 1.0, `host` of a recipe needs `r-headers >=2.0`, and `r-headers` 2.0 of a channel needs `libgsl <2.8`
- **THEN** `plan` does not build `r-headers`, and the project keeps `r-headers` 1.0

#### Scenario: One recipe cannot link the library of the project
- **WHEN** `host` of one request needs `r-first` and `host` of another one needs `r-headers`, the two packages of the channel need `libgsl <2.8`, and only `r-headers` can be built with `libgsl` 2.8
- **THEN** `plan` builds `r-headers`, and takes `r-first` from the channel

#### Scenario: One recipe has a system requirement with no known package
- **WHEN** `host` of one request needs `r-first` and `host` of another one needs `r-headers`, the two packages of the channel need `libgsl <2.8`, and the recipe of `r-first` has a system requirement with no known package
- **THEN** `plan` builds `r-headers`, and takes `r-first` from the channel

#### Scenario: One recipe hides a package that another build needs
- **WHEN** `host` of three requests need `r-first >=2.0`, `r-first <2.0`, and `r-headers`, and `r-first` 2.0 and `r-headers` of the channel need `libgsl <2.8`
- **THEN** `plan` builds `r-headers`, and takes the two versions of `r-first` from the channel

#### Scenario: The recipe needs a newer package than the project has
- **WHEN** the project has `r-x` 1.0, `host` of a recipe needs `r-headers`, which needs `libgsl <2.8` in its channel, and the recipe of `r-headers` needs `r-x >=2.0`, which a channel has
- **THEN** `plan` builds `r-headers` and not `r-x`, and the project keeps `r-x` 1.0

#### Scenario: The project could use a build that only `host` needs
- **WHEN** the project has `libgsl` 2.8, `r-headers` of the channel needs `libgsl <2.8`, `plan` builds `r-headers` for the `host` of a recipe that needs `r-y`, and the channel has `r-y` 1.0 and `r-y` 2.0, which needs `r-headers`
- **THEN** the new generation has `r-y` 1.0, as the plan, and it does not have `r-headers`

#### Scenario: A build cannot go beside an older library
- **WHEN** the project has `libgsl` 2.8 and `libicu` 75, `r-headers` of the channel needs older versions of the two, its recipe names the two in `host`, and `r-other`, which nothing can build, needs `libgsl <2.8`
- **THEN** `plan` does not build `r-headers`, and `host` of the recipe has `r-headers` of the channel

#### Scenario: One library must move
- **WHEN** the project has `libgsl` 2.8 and `libicu` 75, `host` of a recipe needs `r-headers`, which needs `libgsl <2.8` in its channel, and `r-other`, which needs `libicu <74` and which nothing can build
- **THEN** `plan` builds `r-headers`, and the build of the recipe gets `libgsl` 2.8 and an older `libicu`

#### Scenario: The solver prefers a recipe that is not necessary
- **WHEN** `host` of a recipe needs `r-headers`, which needs `libgsl <2.8` in its channel, and `r-other`, whose package in the channel fits, and the solver prefers the recipe of `r-other`
- **THEN** `plan` builds `r-headers`, and takes `r-other` from the channel

### Requirement: A failed build names its cause
When a build fails, `build` SHALL exit `1` or `7` with the outcome `not-built`, and SHALL leave no archive. The message SHALL name the package, its version, the probable cause, and the next step. `build` SHALL find the cause in the output of the last build of the package, and SHALL still write this output to stderr. The kinds of a cause SHALL be, and the first one with a fact SHALL win:

- `no-output`: the build wrote nothing for 60 minutes. `build` SHALL stop such a build
- `data-error`, `data-time`, `data-size`, or `data-no-file`: the code of `--data` gave no data (see "The code of the caller gets the data of an R package"). Only a package with such a code SHALL have these causes
- `memory`: the kernel stopped a compiler or a linker, or it got no memory
- `library`: a header, a name of `-l`, or a module of `pkg-config` is absent, and our table has a library for it
- `file`: the same, and our table does not have it
- `r-package`: an R package is absent
- `compiler`: the compiler gave an error
- `download`: a source or a package did not download
- `unknown`: none of these, also an archive with another checksum than the recipe has

The message and the document SHALL have no text of the output, except the name of a file, a library, a module, or an R package. Such a name SHALL have a maximum of 100 characters of `[A-Za-z0-9._+/-]`, else the cause SHALL have no name. `build` SHALL keep a maximum of 4 KiB of one line and of 16 facts. A line of a source that a compiler quotes (`<line> | <source>`) SHALL be no fact.

#### Scenario: The compiler stops
- **WHEN** the output has an error of the compiler and no absent file
- **THEN** the cause is `compiler`, and the message names the package and says to look for another source with `--github`

#### Scenario: A download fails
- **WHEN** `rattler-build` cannot download the source or a package
- **THEN** the cause is `download`, and the message says to start the install again later

#### Scenario: The output has an instruction
- **WHEN** a build script writes a line with an instruction for the reader, also in the place of the name of an absent header
- **THEN** neither the message nor the document has it

#### Scenario: A compiler quotes the source
- **WHEN** the compiler shows the source line `yyerror (YY_("memory exhausted"));` below a warning, and then a header is absent
- **THEN** the cause is the absent header

#### Scenario: A line has no end
- **WHEN** a build writes 1 GiB with no end of a line
- **THEN** `build` reads it with a constant memory, and the output still goes to stderr

#### Scenario: A build waits without an end
- **WHEN** a build writes nothing for the limit
- **THEN** `build` stops it, and the cause is `no-output`

### Requirement: An install repairs one clear failure
A repair SHALL be `<package>=library:<rule>`, with a rule of the table of the generator, `<package>=package:<name>`, with an R package that the package uses and does not declare, `<package>=script`, which takes the build command of the generator and no script, file, or patch of the published recipe, or `<package>=data:<code>`, which only the caller gives. The possible repairs of a failed build SHALL be the library of each absent header, name of `-l`, and module of our table, each absent R package that the lock of the R packages, CRAN, or Bioconductor has, and `script` when the published recipe brought a script with a file, or a patch, and the cause is `library`, `file`, `compiler`, or `unknown`. No repair SHALL be possible for the causes `no-output` and `memory` and for the causes of `--data`, and `script` SHALL not be possible for an archive with another checksum than the recipe has. A repair that the recipe already has, a library or an R package that the recipe names without a repair, and a library for a `noarch` package SHALL not be possible. The message SHALL name the repairs of this install that the project does not have beside each possible one. When the project has a repair of the package that failed, and no round comes after, the message SHALL name this repair and the way to a build without it. The result SHALL have each possible repair, and `repair`, the one that the next round takes, or null.

`build` SHALL exit `7` only when there is exactly one possible repair, this repair is no R package or the lock that `plan` solved has the R package, the cause is not the one of the last build of the package in the round before, the package had less than 3 builds in the rounds where it failed, and this is not the third round. In each other case it SHALL exit `1`, and `repair` SHALL be null. `plan --after <file>` SHALL plan with the repairs of the active generation, with the ones of such a result, and with `repair`. It SHALL exit `2` for a result without `repair`, or with one for another package than the last failed one. An error for the file SHALL not quote its text. When the plan with a repair of `--after` fails, the message SHALL also name the failed build, the name of its cause, and the repair, for each kind of error. A conflict SHALL have them in `reason`, and its `hint` SHALL stay as the solve gave it. When a package failed two times in one round, its build in the next round SHALL have one job. `plan --repair <package>=<repair>` SHALL plan with the repair of the caller, and SHALL exit `2` when no package that the install builds takes it. `plan --after` SHALL exit `2` when no recipe of the install takes one of the repairs of the result. The recipe SHALL have the library of a repair as one of `SystemRequirements`, thus `plan` and `lock` treat the two in the same way.

#### Scenario: One library is absent
- **WHEN** a package links `-llzma`, does not declare it, and no `#include` shows it
- **THEN** the install builds it again with `liblzma`, succeeds, and names the repair

#### Scenario: An old file of a published recipe
- **WHEN** the published recipe of a package replaces a file of the source, and the package does not compile with it
- **THEN** the install builds it again with our own build command, succeeds, and names the repair

#### Scenario: The project has an R package that another one does not declare
- **WHEN** a package uses `ggrepel` and does not declare it, and the base or the project has `r-ggrepel`
- **THEN** the install builds it again with `package:r-ggrepel`, succeeds, and the archive names `r-ggrepel` in `run`

#### Scenario: The project does not have the R package
- **WHEN** a package uses `ggrepel` and does not declare it, and neither the base nor the project has it
- **THEN** the install stops after the first round, the result has `package:r-ggrepel` as a possible repair, and an install with it as `--repair` gets the two packages

#### Scenario: A log names an R package that does not exist
- **WHEN** the output names an absent R package that neither the lock of the R packages, CRAN, nor Bioconductor has, or a text that is no name
- **THEN** the result has no possible repair for it, and no round comes after

#### Scenario: Two possible repairs
- **WHEN** a build fails for an absent library, and its published recipe replaces a file of the source
- **THEN** the install stops after the first round, the result has the two repairs, and an install with one of them as `--repair` takes it

#### Scenario: The same cause comes back
- **WHEN** the header is absent also after the repair
- **THEN** the install stops after the second round, and the project has the same content as before

#### Scenario: The third build fails
- **WHEN** a package fails with more than one job, with one job, and after its repair
- **THEN** no fourth build starts, and the install stops

#### Scenario: A result that no round can follow
- **WHEN** `plan --after` gets the result of a `build` that exited `1`, also one with one possible repair
- **THEN** it exits `2`, and no build starts

#### Scenario: The file of the result has another text
- **WHEN** the file for `--after` has a text in the place of a repair, a kind, or a field
- **THEN** `plan` exits `1` or `2`, and neither stderr nor the document has this text

#### Scenario: The plan with the repair has no solution
- **WHEN** no channel has a package that the recipe needs after the repair
- **THEN** `plan --after` exits `1`, and the message names the package, the failed build, its cause, and the repair

#### Scenario: An index does not answer in the round of the repair
- **WHEN** the generator gets no answer from an index in `plan --after`
- **THEN** `plan` exits `4`, and the message names the index, the failed build, and the repair

#### Scenario: A result names another package
- **WHEN** the result of a failed `build` has a repair for a package that no recipe of the install has
- **THEN** `plan --after` exits `2`, and no build starts

#### Scenario: Another install becomes active between two rounds
- **WHEN** another install makes a new generation after the first round, and the second round succeeds
- **THEN** the new generation has the packages of the two installs

#### Scenario: A removal becomes active between two rounds
- **WHEN** the project keeps a repair of a package, and another install removes the package between two rounds of an install that builds it
- **THEN** the next round plans without the repair that the project kept

#### Scenario: A repair of the caller has no effect
- **WHEN** the caller gives a repair for a package that the install does not build, or a rule that the table does not have
- **THEN** `plan` exits `2` and names the repair

### Requirement: A project keeps its repairs
`project.toml` of the new generation SHALL have `repairs`: the ones of the active generation, and the ones of this install. Each later `plan` SHALL give them to the generator. A repair that no recipe takes SHALL be no error when it comes from the active generation. `lock` SHALL remove each repair whose package the lock of the new generation does not have, also when no request named the package. Thus a project keeps no repair of a package that only a `host` needs. `planned` and `activated` SHALL name each repair that a recipe of the install took, also the ones that the generator finds in a `NAMESPACE`. The project, the result of a failed `build`, and its message SHALL not have those: the generator finds them again in each run. When `--repair` gives the same package, the project SHALL keep this repair.

#### Scenario: A second install of the package
- **WHEN** an install repaired a package, and a later install builds the package again
- **THEN** the later install has one round, and its result names the repair

#### Scenario: A package leaves the project
- **WHEN** a package with a repair leaves the lock, because a removal names it or because no other package needs it
- **THEN** `project.toml` of the new generation does not have the repair, and a later install of the package builds without it

#### Scenario: A stored repair makes a build fail
- **WHEN** a build fails with a repair of the active generation, and no other repair is possible
- **THEN** the message names the repair and says to remove the package and to install it again

#### Scenario: A failed install stores nothing
- **WHEN** an install stops after a repair
- **THEN** `project.toml` of the active generation has no new repair

#### Scenario: A stored repair has no effect any more
- **WHEN** the active generation has a repair with a rule that the table does not have, or one that is no `data:<code>` for a package that a channel has now
- **THEN** the install succeeds without it

#### Scenario: A package that NAMESPACE adds
- **WHEN** the generator adds `r-extra` to `r-demo` because of its `NAMESPACE`, the first build of `r-demo` misses a library, and the second one succeeds
- **THEN** `planned` and `activated` name `r-demo=package:r-extra` and the repair of the library, and `project.toml` keeps only the repair of the library

### Requirement: A package comes back also when no channel gives its archive
When a channel does not list one archive of a package any more, and the base or the active generation has it, an install SHALL give the same generation as before, when the channel still lists another archive of the package that the requests permit. When it lists none, the next channel that has one SHALL count, as in a new project. A package of the base SHALL also come back when a channel with a higher priority has another version of it. In a named environment, a package that the project built for `default` SHALL still come before the one of the base, also when its request leaves. When the project had another version of a package, the version of the base SHALL come back, and its build can be another one of the same version. After the removals of an install, only the archives of the base and of the packages that stay SHALL count, as after an install with only the removals.

#### Scenario: The channel does not have the version of the base
- **WHEN** the base has `lib` 1.0, a request moved the project to `lib` 2.0, the channel withdraws `lib` 1.0, and an install removes the request
- **THEN** the new generation has `lib` 1.0 of the base

#### Scenario: Another channel hides the version of the base
- **WHEN** the base has `lib` 1.0, a request moved the project to `lib` 3.0 of a channel before the one of `lib` 1.0, and an install removes the request
- **THEN** the new generation has `lib` 1.0 of the base

#### Scenario: The channel withdraws the version of a request
- **WHEN** a request needs `lib` 2.0, the channel withdraws it, and an install removes another request
- **THEN** `lib` 2.0 stays with its archive

#### Scenario: The channel withdraws the build of a request
- **WHEN** a request in `default`, in a named environment, or in `tools` needs another build of the version of the base, the channel withdraws this build, and an install removes another request
- **THEN** this build stays with its archive

#### Scenario: Only a withdrawn archive needs a package of the channel
- **WHEN** the project has `tool` 2.0, which needs `helper`, the channel withdraws `tool` 2.0 and still has `tool` 1.0, and a new request permits only an older `helper`
- **THEN** the new generation has `tool` 2.0 and the older `helper` of the channel

### Requirement: The provider of a removed PyPI package
For a removed PyPI request, `removed` SHALL name the conda package that the solver takes as this PyPI package, and no other one. `changed` SHALL name a wheel as the successor of a conda package only when this package was the provider of the name. A request SHALL need this package for a PyPI name only when the package is the provider of this name.

#### Scenario: Two conda packages give the removed PyPI package
- **WHEN** the environment has `demo` and `demo-base` of conda, which give the PyPI package `demo`, and an install removes the PyPI request `demo`
- **THEN** `package` in `removed` is `demo`

#### Scenario: A conda package without a Python version is not the PyPI package
- **WHEN** the environment has the wheel `demo` and the conda package `demo` in the version `9e`, which is not one of PEP 440, and an install removes the PyPI request `demo`
- **THEN** `package` in `removed` is null

### Requirement: The hint for a package that the project built
When a conflict of `default` has a solution with the package of a channel in the place of a package that the project built, the hint of `plan` SHALL name the `--conda` request of this package. `plan` SHALL give this hint only when the install with this request solves and can build each of its packages. With `--env`, a `--conda` goes into the named environment, thus `plan` SHALL not give this hint.

#### Scenario: A conflict of default in an install into a named environment
- **WHEN** the project built `r-dep` 1.0, which needs `r-lib <2.0`, a new base has `r-lib` 2.0, a channel has an `r-dep` 1.0 without this limit, and an install gets `--env x --conda tiny`
- **THEN** `plan` exits `3` with the conflict of `default`, and no hint names `--conda r-dep`

#### Scenario: The builds of the install are in a cycle
- **WHEN** an install solves with `--conda r-dep`, and two of its builds need each other
- **THEN** no hint names `--conda r-dep`

### Requirement: A hint for an environment prefers a request of the install
When two or more requests of a conflict exclude each other, the hint for an environment of its own SHALL name a request that the project does not have before one that it has, also when the second one has an exact version. The first one needs no removal.

#### Scenario: An old request and a new one exclude each other
- **WHEN** the project has the request `one ==1.0`, and an install requests `two`, which needs another version of a common package
- **THEN** the hint names an environment of its own for `two`, and not for `one`

### Requirement: An install names the older version of its request
The results of `install plan` and `install activate` SHALL have `older`, as the result of `solve`, with an entry only for a request of this install. The text of the two steps SHALL start with one line for each entry. `plan` gives it before the build, and `activate` SHALL give the list of `plan`. No step SHALL decide with it. In an install with a request for an R package from source (`--cran`, `--bioc`, or `--github`), `request` of each entry SHALL be null and `searched` SHALL be false, because one solve does not decide such an install.

#### Scenario: The person learns about a newer version
- **WHEN** an install requests `old`, the base holds it at 1.0, and `old` 2.0 of the channel solves when a package of the base moves
- **THEN** `plan` and `activate` name the version 2.0 and the request `old >=2.0`, and an install with this request gives `old` 2.0

#### Scenario: An install with an R package
- **WHEN** an install gets `--cran demo --conda old`, and the release of `demo` on CRAN does not permit a package that `old` 2.0 needs
- **THEN** the entry has the newest version 2.0, and `request` is null

#### Scenario: An install from PyPI gets an old version
- **WHEN** an install gets `--pypi fish`, and only `fish` 0.0.0a0 of PyPI solves
- **THEN** the first line of `plan` and of `activate` names 0.0.0a0 and the newest version, and says that the solve found no newer version that fits

#### Scenario: Only a request of the install names a newer version
- **WHEN** the project has the request `old` with an older version than the channel, and an install requests only `tiny`
- **THEN** `older` is empty, and an install that requests `old` again has the entry of `old`

### Requirement: The script gives the attestations to plan only
`scripts/project-install.sh --attestations <file>` SHALL mount the file read-only into the container of `plan`, and into no other container. When a step exits `6`, the script SHALL exit `6`, and with `--json` it SHALL print the result of the step. The folder `.install-<id>/` SHALL not stay.

#### Scenario: A stop and the next run
- **WHEN** an install stops at a license, and the same command runs again with `--attestations`
- **THEN** the first run exits `6` with the result and the project is empty, and the second run activates a generation

### Requirement: The disk has room for a large source before a build
When a source archive of a recipe unpacks to more than 1 GiB, `install build` SHALL compare the free disk of its work folder with one sum: 3 times the unpacked size of the source archives of all its recipes together, plus 4 times the size of the largest one. When the free disk is smaller, it SHALL exit `1`, SHALL name the two numbers, and SHALL start no build. The two numbers SHALL never be equal in the message. A git source has no known size and SHALL add nothing. An install without such a source archive SHALL not read the free disk.

#### Scenario: The disk is too small for the sources
- **WHEN** two sources unpack to 1 PiB each, and a third one comes from git
- **THEN** `build` exits `1`, says that the builds can use 10 PiB (in GiB), names the free disk, runs no build, and leaves no archive

#### Scenario: The disk is exactly large enough
- **WHEN** one source unpacks to 2 GiB, and the free disk is 14 GiB
- **THEN** the builds start

#### Scenario: Many small sources
- **WHEN** 20 sources unpack to 1 GiB each
- **THEN** the builds start with each free disk

### Requirement: An install names each lost function
`planned` and `activated` SHALL have `lost_names`: one object for each package and each of its dependencies whose newest version on CRAN does not export a name that the package imports. The object SHALL have the `package`, the `dependency`, `newest`, its newest version, `names`, the lost names, and `older`, the version that the new lock has in place of the newest one, or null when the generator found none. The list SHALL have the object when the install builds the package or the dependency, and not when it builds none of the two. The text output SHALL have one line for each object. Thus no install takes an older version in silence.

#### Scenario: A dependency lost a function
- **WHEN** the generator says that `r-demo` imports `%>%`, that `r-dep` 1.1.0 does not export it, and that the run takes 1.0.5, and the install builds the two
- **THEN** `lost_names` of `planned` and of `activated` has the object, and the text output of each has the line `` `r-demo` imports %>%, which `r-dep` 1.1.0 does not export, thus the install takes 1.0.5 ``

#### Scenario: A channel has the package that misses the name
- **WHEN** a channel gives `r-demo`, and the install builds `r-dep` 1.0.5
- **THEN** `lost_names` of `planned` and of `activated` has the same object

#### Scenario: The install takes another version of the dependency
- **WHEN** the recipe of `r-demo` permits at most `r-dep` 1.0.5, and a request gives `r-dep` 1.0.4 of a channel
- **THEN** `older` is 1.0.4

#### Scenario: The install builds none of the two packages
- **WHEN** a channel gives `r-demo` and `r-dep`
- **THEN** `lost_names` has no object

### Requirement: The code of the caller gets the data of an R package
`scripts/project-install.sh --data <package>=<code>` (repeatable) SHALL give the repair `<package>=data:<code>` to each `plan` of the install, also after a failed `build`, and also when the caller writes it as `--repair <package>=data:<code>`. The build of the package SHALL run the code, and the files that the code writes below its home folder SHALL be files of the archive, below `share/inflexa/home`. The package SHALL be built, also when a channel has it. A later install that does not build the package SHALL keep its archive.

Only the caller SHALL give code. The result of a failed `build` SHALL have no `data:<code>` in `repairs`, `candidates`, and `repair`. `plan --after` SHALL exit `2` when `repair` of the result has one, and SHALL ignore one in `repairs`. The message of a failed build SHALL name the `--data` of the package without the code, also when the project has the code from an earlier install. For a cause of `--data`, the message SHALL have the limit or the next step, no repair SHALL be possible, and `build` SHALL not build the package again with one job.

`plan` SHALL exit `2` when the install does not build the package of a `--data`, and when the project does not get the archive of this build, because only the build of another package needs it, in this version. The message SHALL name the package and the ways out, also for a package of the base, and SHALL not have the code. A code whose data the project keeps is no fault. `lock` SHALL exit `1` and name the package when the new lock does not have the archive of this build.

#### Scenario: An install puts data into the project
- **WHEN** an install has `--cran demo` and `--data r-demo=<code>`, and a later install has another request
- **THEN** the project has the archive with the data after the first install, the second install takes the same archive and runs no code, and `--remove r-demo` takes the archive and the code out of the project

#### Scenario: A channel has a package with data
- **WHEN** a channel has the same version of the package
- **THEN** the install builds the package

#### Scenario: A new version of a package with data
- **WHEN** a later install without `--data` builds a new version of the package
- **THEN** the build runs the stored code again, and when the check of the new data fails, the project does not change

#### Scenario: The code gives no data
- **WHEN** the code ends with an error, reaches the limit of the time or of the size, or writes no file
- **THEN** the cause is `data-error`, `data-time`, `data-size`, or `data-no-file`, the message names the next step and does not have the code, and the package has one build

#### Scenario: The result of a build has code
- **WHEN** a build script writes a result with `data:<code>` in `repair`, or in `repairs`
- **THEN** `plan --after` exits `2` for the first one, and gives no code to the generator for the second one

#### Scenario: A built archive needs less than its recipe

- **WHEN** an install gives `--data` for `r-demo`, which only the recipe of another package needs, and the built archive of that package does not need `r-demo`, or needs an older one that the project has without data
- **THEN** `lock` exits `1`, the message names `r-demo`, and the project does not change

#### Scenario: The install does not build the package of the code
- **WHEN** an install has `--data r-demo=<code>` with `--conda r-demo`, with no request that needs `r-demo`, or with a request whose build alone needs `r-demo`, also in another version than the one that the project keeps
- **THEN** `plan` exits `2` and names the package, `--cran`, `--bioc`, and `--github`

### Requirement: The check runs the code of `--data` with no network
When an install changes `default`, `check` SHALL run the code of each package with data of `default` again, also of a package that an earlier install built. The container has no network. The home folder SHALL be a copy of `share/inflexa/home` of the environment, and the codes SHALL run one after the other in this copy, each one with a limit of 30 minutes. When a code fails, `check` SHALL give `failed` with the package. The detail SHALL say that a session cannot use the data, and SHALL have the output of the code. When other packages have data too, the detail SHALL name them, and SHALL say that packages with one cache need their codes in one package. The detail SHALL also have the way out for a code of an earlier install. A package with a stored code whose archive has no file below `share/inflexa/home` SHALL fail the check too.

#### Scenario: The code needs the network each time
- **WHEN** the code of a package works in the build, and fails with no network
- **THEN** the check fails for the package, and the project does not change

#### Scenario: Two packages have one file
- **WHEN** the project has a package with data, and an install adds a package with data that has a file with the same path and other content
- **THEN** the check runs the codes of the two, and when one fails, the detail names the other package

#### Scenario: The code changes a file of another package
- **WHEN** the code of a build changes a data file of a package that the build uses, and needs the change in a session
- **THEN** the check fails, and the detail names the other package

#### Scenario: The script of a build ends before the code
- **WHEN** the archive of a package with a stored code has no data
- **THEN** the check fails, and the detail says that the script of the build ended before the code

### Requirement: No install loses data in silence
When the project has a `data:<code>` for a package, and the new lock takes this package from a channel, `plan` and `lock` SHALL exit `2`. The message SHALL name the package, the version, the channel, and the two ways out: a request for its source in the same install, or `--remove` of each request for the package and of each request that needs it, in an install of its own. The hint of a conflict SHALL name no install that stops for this reason.

#### Scenario: An install would lose data
- **WHEN** the project has data for `r-demo` 1.0, and an install requests `r-demo` with `--conda`, or a package that needs `r-demo >=1.1` of a channel, also with `--remove r-demo` in the same install
- **THEN** `plan` exits `2`, and after an install with `--remove r-demo` the same request succeeds

### Requirement: A person confirms the license of the data
Before a build gets data, `plan` SHALL exit `6` with one entry for each code that no claim of a person covers. The entry SHALL have the ecosystem `conda`, the package and its version, `license` null, and the reason `unknown`. Its `text` SHALL have the package, the version, the address of the source of the package, the code, and that the program does not know the license of the data. A claim SHALL count for this text only.

#### Scenario: A person confirms the license of the data
- **WHEN** an install has `--data` with no claim, and then with the claim of a person, and a later install has another code for the package
- **THEN** the first one exits `6` before a build, the second one activates a generation, and the later one asks for the other code only

### Requirement: An install names each package that gets data at its first use
`check` SHALL look at the functions of each R package that a request of this install names and that the base does not have, also at the methods of its S4, R5, and R6 classes. When they name a cache folder (`R_user_dir`, `user_cache_dir`, or `BiocFileCache`) and a function that gets a file from the network, `passed` and `activated` SHALL name the package in `gets_data`. The text SHALL say that a session has no network, that the code must write below `~`, and SHALL have the arguments of the install that gets the data, with one gap for the code, and for a package of GitHub one more for its repository. `activate` SHALL make these arguments from the requests of the plan, because the code of a package can forge the result of `check`. A package with a `data:<code>` SHALL not be there. A failure of this search SHALL be a warning on stderr and SHALL not stop the install.

#### Scenario: A plain request names the package that gets data
- **WHEN** an install requests `--cran demo`, and the functions of `demo` name a cache folder and a download
- **THEN** `gets_data` has `r-demo` with the arguments `--cran demo --data 'r-demo=<R code>'`, and the install succeeds

#### Scenario: The search fails
- **WHEN** R stops during the search
- **THEN** the install succeeds with a warning, and `gets_data` is empty

### Requirement: A package with no wheel comes from conda
When a `--pypi` request of this install has no solution on PyPI, `install plan` SHALL take the conda package of the same project, and SHALL solve the project with a conda request in the place of the PyPI request. The conda request SHALL have the version limits of the PyPI request, and its name, except for a package that `bioconda` has under another name. A request has no solution on PyPI only when a solve of this request alone, with the platform and the Python of the environment, fails also after each package of the environment that the failure names left. A package of the environment that gives a dependency of the request SHALL stay in this solve. After 16 such solves, the request SHALL count as one that has a solution.

`plan` SHALL take the conda package only when all of these are true:
- The request has no extras, and the environment has no conda request for this name that a person made.
- The archive in the solved lock has the metadata of a Python package with the requested name, directly in `site-packages` for a noarch Python package, and else directly in the `site-packages` of the Python of the environment.
- The recipe in this archive has the SHA-256 of a file of the PyPI project, or the conda package has the name of the PyPI project, and the metadata of the archive and of the PyPI project have one address in common. Only the home page and the labels `homepage`, `source`, `repository`, `sourcecode`, and `github` SHALL count, without capital letters, spaces, and punctuation. On a code host, the address SHALL be the path of the repository, and `github.com/pypa/sampleproject` and a page of an owner (`github.com/sponsors/<name>`, `github.com/orgs/<name>`, `gitlab.com/groups/<name>`) SHALL not count. On another host, the address SHALL be the host, and it SHALL count only when one of its labels before the last one is the name of the project.
- The version of the record of the conda package satisfies the PyPI request in PEP 440, and the version of its Python package does too. The version of the Python package SHALL be the one of the release of PyPI whose file has the SHA-256 in the recipe, else the one of the metadata. When PyPI has the version of the record and not the one of the metadata, the one of the metadata is a placeholder, and the version of the record SHALL count. When one of these candidates is equal to the version of the record in PEP 440, the version of the record SHALL count. When two or more other versions that are not equal are candidates, `plan` SHALL refuse the package. When only the version of the Python package does not satisfy the request, the last line of `reason` SHALL name the two versions.
- The install drops no package of the base that the project has after its removals and before its new requests.
- The environment keeps the minor version of the Python for which PyPI has no solution.
- The install has at most 10 such packages, without the packages of earlier installs that `plan` decides again.

The rules about a drop and about Python SHALL hold for each environment that has such a package, and each environment SHALL count alone.

Else `plan` SHALL exit `3` with the conflict of this PyPI request. The last line of `reason` SHALL say why the package of conda does not take the place. When no conda package of the name solves, this line SHALL have the reason. When the index gives an answer of no use, for example one over the limit or the facts of another project, this line SHALL have the cause. `hint` SHALL name another request only when a solve proves it: the request for the package that the base gives under another conda name, or, after a complete solve, the conda request of the package when the base has it under this conda name, and when the package of the base and the one of the solve give the PyPI name. `hint` SHALL be null when another package of the install comes from conda, when the project has an earlier request for the package, or when an earlier package gets an archive that is not the one of the project and not one of the base for this Python package. With two or more such requests, the conflict SHALL be the one of a request that cannot come from conda. `lock` SHALL exit `1` and name the package when its lock has another archive of a package of `from-pypi` than the one of `plan`. For each package that this install takes from conda, it SHALL also exit `1` when the environment has another minor version of Python, or drops a package of the base that `plan` kept. When the index or the channel gives no answer or a server error, `plan` SHALL exit with the code of a network error. When the configuration has two or more indexes, or its index gives no `/pypi/<name>/json`, there SHALL be no proof of the address and of the SHA-256.

`project.toml` of the new generation SHALL have the conda request and not the PyPI request, and the table `from-pypi` of the environment SHALL have the PyPI request with its name and its limit, under the conda name. A new `--pypi` request for a name of this table SHALL replace the conda request, and `plan` SHALL decide again. A `--conda` request and a `--remove` for the name SHALL delete it from the table.

In each later install, the version of each package of `from-pypi` SHALL satisfy its PyPI limit in PEP 440, and an archive that is not the one of `from-pypi` in the active generation for the same `site-packages` folder, and not one of the base that gives the Python package, SHALL have the proof of the same project. Else `plan` SHALL exit `3` with a conflict whose chain is this conda request, `reason` SHALL name the package, the PyPI request, and the cause, and `hint` SHALL name the removal of the package when the install solves with it, and be null when such packages are in two environments, or when one of them breaks its limit and another one needs a proof. A later install can change the minor version of Python and drop a package of the base, and its result SHALL name each one.

A requested package that another conda package brings as its dependency SHALL need no proof, and `from_conda` SHALL not have it. `replaces` SHALL give the earlier request, from PyPI or from conda. The results of `plan` and `activate` SHALL have `from_conda`, with one entry for each such package: the request, the environment, the platform, the conda package, its version, the version of its Python package, the newest version of the PyPI project, the Python for which PyPI has no solution, and the SHA-256 of the archive. The text of the two steps SHALL have one line for each entry.

#### Scenario: A package with no wheel
- **WHEN** PyPI has only source archives of `demo` 1.0 and 2.0, conda has `demo` 1.0 whose recipe has the SHA-256 of the first one, and an install gets `--pypi demo`
- **THEN** the install succeeds, `project.toml` has `demo` in `[dependencies]` and not in `[pypi-dependencies]`, and `plan` and `activate` name `demo`, the platform, conda, 1.0, and 2.0

#### Scenario: A dependency has no wheel
- **WHEN** `demo` has a wheel, its dependency `part` has only a source archive, and conda has the same project `demo`
- **THEN** `demo` comes from conda

#### Scenario: Two packages with no wheel in one install
- **WHEN** an install gets `--pypi one --pypi two`, and the two have no wheel and the same project in conda
- **THEN** the install succeeds, and `from_conda` has the two

#### Scenario: The Python package has another version than the conda package
- **WHEN** PyPI has only source archives of `demo` 1.0 and 2.0, the conda package `demo` 2.4 is the same project, its Python package has the version 1.0 by the SHA-256 or by its metadata, and an install gets `--pypi 'demo>=2'`
- **THEN** `plan` exits `3`, the last line of `reason` names 2.4 and 1.0, and the project does not change

#### Scenario: The Python package has another version, and the request permits it
- **WHEN** the conda package `demo` 1.0.post0 has the SHA-256 of the source archive of 1.0, and an install gets `--pypi demo`
- **THEN** the install succeeds, and `from_conda` and the text name the version 1.0 and the conda version 1.0.post0

#### Scenario: PyPI has no one of the two versions
- **WHEN** PyPI has only `demo` 1.0, the conda package `demo` 2.4 is the same project by its address, its metadata has the version 1.5, and an install gets `--pypi 'demo>=2'`
- **THEN** `plan` exits `3`, and the last line of `reason` names 2.4 and 1.5

#### Scenario: One of two packages has no proof
- **WHEN** an install gets `--pypi one --pypi two`, the two have no wheel, `one` of conda is the same project, and `two` of conda is another project
- **THEN** `plan` exits `3`, the chain names `two` and not `one`, and the project does not change

#### Scenario: The conda package excludes another request
- **WHEN** PyPI has no wheel of `demo`, `demo` of conda needs `lib <2`, and one install requests `--pypi demo` and `--pypi 'lib>=2'`
- **THEN** `plan` exits `3` with the conflict of `demo` with PyPI, and the last line of `reason` names `lib`

#### Scenario: Conda has no such package
- **WHEN** PyPI has no wheel of `demo`, and conda has no `demo`, or one that does not solve
- **THEN** `plan` exits `3`, and the last line of `reason` says that no `demo` of conda solves in the environment, with the reason of conda

#### Scenario: The base gives the package under another name
- **WHEN** the base has `python-demo` 1.1, which gives `demo`, conda has `python-demo` 1.0, PyPI has no wheel of `demo`, and an install gets `--pypi 'demo==1.0'`
- **THEN** `plan` exits `3`, and `hint` names the request `python-demo ==1.0`

#### Scenario: Two packages from conda, and one excludes another request
- **WHEN** one install requests `--pypi aaa`, `--pypi demo`, and `--pypi 'lib>=2'`, PyPI has no wheel of `aaa` and `demo`, and only `demo` of conda needs `lib <2`
- **THEN** `plan` exits `3`, the chain names `demo` and not `aaa`, and `reason` names `lib`

#### Scenario: Two other requests exclude each other
- **WHEN** PyPI has no wheel of `demo`, conda has the same project, and the same install requests `lib>=2` and `old`, which needs `lib<2`
- **THEN** `plan` exits `3`, and the chain has `lib` and `old`

#### Scenario: The channel changes between plan and lock
- **WHEN** `plan` took `demo` from conda, and the channel gets a newer build of `demo` before `lock`
- **THEN** `lock` exits `1` and names `demo`, or the new generation has the archive that `plan` proved

#### Scenario: Python changes between plan and lock
- **WHEN** `plan` took `demo` from conda with Python 3.12, and a new release of a dependency of `demo` needs Python 3.11 before `lock`
- **THEN** `lock` exits `1`, and the message names `demo` and the two versions of Python

#### Scenario: A named environment
- **WHEN** an install gets `--env x --pypi demo`, and `demo` has no wheel
- **THEN** `[envs.x.dependencies]` has `demo`, and `default` does not change

#### Scenario: Another project with the same name
- **WHEN** PyPI has only a source archive of `demo`, and `demo` of conda has another address and another source archive
- **THEN** `plan` exits `3` with the conflict of the PyPI request, `reason` says that nothing proves that the two are one project, `hint` is null, and the project does not change

#### Scenario: The address is the proof
- **WHEN** the recipe of `demo` has no SHA-256 of PyPI, and the metadata of the two name one repository
- **THEN** the install succeeds

#### Scenario: The address of an index is no proof
- **WHEN** the only address in common is `https://pypi.python.org/pypi/demo`
- **THEN** `plan` exits `3`

#### Scenario: An address that many projects have
- **WHEN** the only address in common is `https://opensource.org/licenses/MIT`, `https://example.com`, `https://github.com/pypa/sampleproject`, or an address with the label `Funding`
- **THEN** `plan` exits `3`

#### Scenario: Two repositories of one GitLab group
- **WHEN** the metadata of the two name `gitlab.com/group/sub/demo` and `gitlab.com/group/sub/other`
- **THEN** `plan` exits `3`

#### Scenario: The conda archive has the metadata of another Python package
- **WHEN** the metadata in the archive of `demo` names another Python package
- **THEN** `plan` exits `3`

#### Scenario: PyPI has a wheel that conflicts with the base
- **WHEN** `demo` has a wheel that needs `lib <2`, a package of the project needs `lib >=2`, and conda has the same project `demo`
- **THEN** `plan` exits `3`, and `demo` does not come from conda

#### Scenario: The base gives a dependency that has no wheel
- **WHEN** `demo` has a wheel that needs `part` and `lib <2`, PyPI has no wheel of `part`, and the base has `part` and a `lib` 2.0 that another package needs
- **THEN** `plan` exits `3`, and `demo` does not come from conda

#### Scenario: The conda package needs another Python
- **WHEN** the environment has Python 3.12, and `demo` of conda needs Python 3.11
- **THEN** `plan` exits `3`, and `reason` names the Python of the environment

#### Scenario: The conda package needs a drop
- **WHEN** the base has `demo` 2.0, an install gets `--pypi 'demo<2'`, and `demo` 1.0 of conda solves only when a package of the base leaves
- **THEN** `plan` exits `3`, `hint` names the request `demo <2` in `[dependencies]`, the project does not change, and an install with `--conda 'demo <2'` succeeds

#### Scenario: A package that the base does not have needs a drop
- **WHEN** the base has no `demo`, and `demo` of conda solves only when a package of the base leaves
- **THEN** `plan` exits `3`, and `hint` is null

#### Scenario: The project has an earlier request for the package
- **WHEN** the project has `demo>=3` from PyPI, the base has `demo` 2.0 of conda, and an install gets `--pypi 'demo<2'`, whose conda package needs a drop
- **THEN** `plan` exits `3`, and `hint` is null, because a conda request does not replace the one from PyPI, also when the base has the package under another conda name, or when the earlier request took the package from conda

#### Scenario: A new base has a library with the name of an earlier package
- **WHEN** the project has `demo` 1.0 of conda for `--pypi demo`, a new base has `demo` 1.1 of conda that is no Python package, and an install gets another request
- **THEN** `plan` exits `3`, the chain has `demo`, `hint` names `--remove conda:demo`, and the install with this removal succeeds

#### Scenario: The base has the package with no proof
- **WHEN** the base has `demo` 2.0 of conda, nothing proves that it is the project of PyPI, and an install gets `--pypi 'demo<2'`, for which PyPI has no wheel and conda has `demo` 1.0
- **THEN** `plan` exits `3`, and `hint` names the request `demo <2` in `[dependencies]`, also when `demo` 1.0 needs a drop

#### Scenario: Another request makes the drop
- **WHEN** an install gets `--pypi demo` and `--conda old`, `demo` comes from conda, and `old` alone drops a package of the base
- **THEN** `plan` exits `3`, the last line of `reason` names the package and says to install the other request first, and the install of `old` and then the one of `demo` succeed

#### Scenario: Another request needs the package
- **WHEN** an install gets `--pypi demo --pypi other`, the wheel `other` needs `demo`, and `demo` of conda needs a drop of a base package
- **THEN** `plan` exits `3`, the chain names `demo`, and the last line of `reason` names the package of the base

#### Scenario: Metadata in another folder
- **WHEN** the environment has Python 3.12, and `demo` of conda has the metadata of `demo` only in `share/app/lib/python3.12/site-packages` or in `lib/python3.11/site-packages`
- **THEN** `plan` exits `3`, and `reason` says that nothing proves that the two are one project

#### Scenario: More than 10 packages
- **WHEN** an install gets 11 `--pypi` requests with no wheel, and conda has the same projects
- **THEN** `plan` exits `3`, and the last line of `reason` names the limit of 10

#### Scenario: The conda version does not satisfy the request
- **WHEN** an install gets `--pypi 'demo >1.0'`, and conda has only `demo` 1.0.post1, which conda permits and PEP 440 does not
- **THEN** `plan` exits `3`

#### Scenario: A limit that conda writes in another form
- **WHEN** an install gets `--pypi 'demo==1.0.*'` or `--pypi 'demo===1.0'`, and `demo` has no wheel
- **THEN** the conda request is `demo 1.0.*` or `demo ==1.0`

#### Scenario: A request with extras
- **WHEN** an install gets `--pypi 'demo[more]'`, and `demo` has no wheel
- **THEN** `plan` exits `3`, and the last line of `reason` names the extras

#### Scenario: A later request forces a version that the limit excludes
- **WHEN** the project has `demo` 1.1 from conda because of `--pypi 'demo>1.0'`, and a later install requests a package that needs `demo` 1.0.post1
- **THEN** `plan` exits `3`, the chain has `demo`, `reason` names 1.0.post1 and `>1.0`, `hint` names `--remove conda:demo`, and the install with this removal succeeds

#### Scenario: A later install drops a package of the base
- **WHEN** the project has `demo` from conda because PyPI had no wheel, and a later request solves only with a drop of a base package, also when `demo` is a cause of it
- **THEN** the install succeeds, and `dropped` names the package

#### Scenario: A later install needs another archive
- **WHEN** the project has `demo` 1.0 from conda because PyPI had no wheel, and a later request needs `demo` 1.1
- **THEN** the install succeeds when `demo` 1.1 of conda is the same project, and else `plan` exits `3`, the chain has `demo`, and `hint` names `--remove conda:demo`

#### Scenario: A removal brings another archive
- **WHEN** the project has Python 3.11 because of a request and `demo` from conda because of `--pypi demo`, conda has another project `demo` for Python 3.12, and an install removes the request for Python
- **THEN** `plan` exits `3`, and the chain has `demo`

#### Scenario: A person moves Python later
- **WHEN** the project has `demo` from conda because PyPI had no wheel for Python 3.12, and a later install gets `--conda 'python 3.11.*'`
- **THEN** the install succeeds when the files of `demo` are for each Python, and `moved` names Python, and else `plan` exits `3`, and the chain has `demo`

#### Scenario: A later install keeps the source
- **WHEN** the project has `demo` from conda because PyPI had no wheel, PyPI gets a wheel of a newer `demo`, and an install requests another package
- **THEN** the new generation has the same archive of `demo` of conda

#### Scenario: The same request again
- **WHEN** the project has `demo` from conda because PyPI had no wheel, and an install gets `--pypi demo` again
- **THEN** `demo` is only in `[dependencies]`, and `from_conda` has it

#### Scenario: A new version of a package from conda
- **WHEN** the project has `demo` 1.0 from conda because PyPI had no wheel, and an install gets `--pypi 'demo>=2'`
- **THEN** `demo` 2.0 comes from conda when only conda has it, and from PyPI when PyPI has a wheel of it, and `replaces` is `demo`

#### Scenario: A person requests the conda package
- **WHEN** the project has `demo` from conda because PyPI had no wheel, an install gets `--conda 'demo ==1.0'`, and a later one gets `--pypi 'demo>=2'`
- **THEN** the later `plan` exits `3`

#### Scenario: The index does not answer
- **WHEN** `demo` has no wheel, and the project address of the index gives a server error
- **THEN** `plan` exits with the code of a network error, and the project does not change

### Requirement: One requested package comes from bioconda
When a `--pypi` request of this install has no solution on PyPI, and the conda request in its place has no solution alone with the channels of `default`, `install plan` SHALL solve the project again with the archives of this one package from the bioconda channel of `[tools].conda_channels` as candidates. With no such channel in the configuration, `plan` SHALL not do this. No channel of an environment SHALL change, thus each other package SHALL come from the channels of `default`, from PyPI, or from the project. A package that solves alone and that another request excludes, or that a rule of the requirement for a package with no wheel stops, SHALL stay a stop, and `plan` SHALL not ask bioconda for it.

The names to ask for SHALL be the requested name, except when the list of names says that this conda package gives another project, and then each conda name whose row in the list has only the requested name. The requested name SHALL come first, and then the others in alphabetical order. The first name with a candidate SHALL count, and `plan` SHALL try no other one after it. When a person made a conda request for this name in the environment, `plan` SHALL exit `3`, and the last line of `reason` SHALL name that request. An archive SHALL be no candidate when its name is one of an R package (`r`, `r-*`, `_r-*`, `bioconductor-*`), when it depends on such a package, or when it does not depend on Python.

Each rule for a package with no wheel that comes from conda SHALL hold for this package. When the conda package has another name than the PyPI project, only the SHA-256 of a file of the PyPI project in its recipe SHALL be a proof, and not an address in common. When the package does not solve, the last line of `reason` SHALL name bioconda and have the reason of the solver, which names the dependencies that no channel of `default` has. When this package needs a drop or another Python, `hint` SHALL not name a `--conda` request for it, because such a request cannot give it. `older` SHALL not have this package while `from-pypi` has its request.

`[dependencies]` SHALL have the conda name. The value in `from-pypi` for this name SHALL be the PyPI request, with its name and its limit. A new `--pypi` request for the PyPI name SHALL replace the conda request.

When a `--pypi` request has no solution because it needs another `--pypi` request that PyPI cannot give, the other one SHALL ask conda, and the order of the two names SHALL have no effect. For a wheel of an earlier install, this SHALL also hold when it needs a dependency that the package of conda for the other request brings.

`lock` and each later install SHALL keep the archive while it solves. When a conda request of `from-pypi` has no solution alone any more, `plan` SHALL put its PyPI request back in its place, and SHALL decide as for a new `--pypi` request, with a new proof. But the package can drop a package of the base, as in each later install, and `dropped` SHALL name it. The solve of the project before the new requests SHALL decide in the same way, and it SHALL not have the package when nothing gives it. `from_conda` SHALL have the package when it comes from conda again, also beside a removal. When the PyPI request has no solution then, `plan` SHALL exit `3` with the conflict of this PyPI request, also when this install does not have it, and `hint` SHALL be null, except when the base has the conda package under another name and the solver proves a request for it. A `--conda` request SHALL take no new archive of bioconda, also when the solve of the removals took one for the PyPI request that it replaces.

Each entry of `from_conda` SHALL have `channel`, the URL of the channel of the archive, without credentials. The text of `plan` and `activate` SHALL have it. When bioconda does not answer, `plan` SHALL exit with the code of a network error.

#### Scenario: Only bioconda has the package
- **WHEN** PyPI has only a source archive of `demo`, conda-forge has no `demo`, bioconda has `demo` 1.0 of the same project, and an install gets `--pypi demo`
- **THEN** the install succeeds, `project.toml` has `demo` in `[dependencies]` and `demo = "demo"` in `from-pypi`, and the results of `plan` and `activate` name the bioconda channel

#### Scenario: The package has another name in bioconda
- **WHEN** PyPI has only a source archive of `demo`, bioconda has the C library `demo` and the Python package `python-demo` whose recipe has the SHA-256 of this source archive, and the list of names has the row `python-demo demo`
- **THEN** `[dependencies]` has `python-demo`, and `from-pypi` has `python-demo = "demo"`

#### Scenario: Another name with only an address in common
- **WHEN** `python-demo` of bioconda and `demo` of PyPI have one repository in common, and the recipe has no SHA-256 of PyPI
- **THEN** `plan` exits `3`, and the last line of `reason` says that nothing proves that the two are one project

#### Scenario: conda-forge has the package
- **WHEN** conda-forge and bioconda have `demo`, and the one of conda-forge solves
- **THEN** `demo` comes from conda-forge when it is the same project, and else `plan` exits `3`

#### Scenario: The package of conda-forge does not solve
- **WHEN** each `demo` of conda-forge needs an older Python than the one of the base can be, and `demo` of bioconda solves
- **THEN** `demo` comes from bioconda

#### Scenario: Another request excludes the package of conda-forge
- **WHEN** conda-forge has `demo`, which needs `lib <2`, bioconda has `demo` with no such limit, and an install gets `--pypi demo --pypi 'lib>=2'`
- **THEN** `plan` exits `3`, and the last line of `reason` names `lib`

#### Scenario: A person has a request for the other name
- **WHEN** the project has `python-demo` from conda because of `--conda python-demo`, and an install gets `--pypi demo`, whose package in bioconda is `python-demo`
- **THEN** the conda request of the person stays

#### Scenario: A dependency that only bioconda has
- **WHEN** `demo` of bioconda needs `helper`, which only bioconda has
- **THEN** `plan` exits `3`, the last line of `reason` names bioconda and `helper`, and the project does not change

#### Scenario: A dependency that the two channels have
- **WHEN** `demo` of bioconda needs `lib`, conda-forge has `lib` 1.0, and bioconda has `lib` 2.0
- **THEN** the new generation has `lib` 1.0 of conda-forge

#### Scenario: A package that needs R
- **WHEN** `demo` of bioconda depends on `r-base` or on `bioconductor-x`
- **THEN** `plan` exits `3`, and the project does not change

#### Scenario: A later install without bioconda
- **WHEN** the project has `demo` from bioconda, in `default` or in a named environment, and an install with no bioconda channel requests another package
- **THEN** the new generation has the same archive of `demo`

#### Scenario: A base with another Python
- **WHEN** the project has `demo` from bioconda for Python 3.12, the new base has Python 3.13, bioconda has a build of `demo` for it, and an install requests another package
- **THEN** the install succeeds with the new build of `demo`, and `from_conda` has it

#### Scenario: A base with another Python, a removal, and a wheel that needs the package
- **WHEN** the project has `demo` from bioconda, `other`, and the wheel `user`, which needs `demo`, a new base has another Python, bioconda has a build of `demo` for it, and an install gets `--remove other`
- **THEN** the install succeeds, and the project has the new build of `demo` and `user`

#### Scenario: The name of the wheel is before the name of the package
- **WHEN** the project has `demo` from bioconda, a new base has another Python, bioconda has a build of `demo` for it, and an install requests the wheel `a-user`, which needs `demo`
- **THEN** the install succeeds with the new build of `demo`, as for a wheel with the name `user`

#### Scenario: A base with another Python, and two environments
- **WHEN** `default` and a named environment each have a package from bioconda, the new base has another Python, and the new build of only one of the two needs a drop of a package of the base
- **THEN** the install succeeds, and `dropped` names the package

#### Scenario: A base with another Python, and another project
- **WHEN** the project has `demo` from bioconda for Python 3.12, the new base has Python 3.13, and the only `demo` for it in bioconda is another project
- **THEN** `plan` exits `3`, and the last line of `reason` says that nothing proves that the two are one project

#### Scenario: The same request again with another name
- **WHEN** the project has `python-demo` from bioconda because of `--pypi demo`, and an install gets `--pypi 'demo>=2'`
- **THEN** only one of `[dependencies]` and `[pypi-dependencies]` has the package, and `replaces` is `python-demo`

#### Scenario: The limit of the person in a later install
- **WHEN** the project has `python-demo` 1.1 from bioconda because of `--pypi 'demo>1.0'`, and a later request permits only a version that `>1.0` excludes in PEP 440
- **THEN** `plan` exits `3`, `reason` has `--pypi demo>1.0`, and `hint` names `--remove conda:python-demo`

#### Scenario: The package of bioconda needs a drop
- **WHEN** the base has `demo` 2.0 of conda-forge, an install gets `--pypi 'demo<2'`, and only bioconda has `demo` 1.0, which solves only when a package of the base leaves
- **THEN** `plan` exits `3`, `hint` is null, and the project does not change

#### Scenario: A conda request
- **WHEN** only bioconda has `demo`, and an install gets `--conda demo`
- **THEN** `plan` exits `3`

#### Scenario: A conda request beside a removal, and a base with another Python
- **WHEN** the project has `demo` from bioconda for Python 3.12, the new base has Python 3.13, only bioconda has a build of `demo` for it, and an install gets `--remove other --conda demo`
- **THEN** `plan` exits `3`, as it does with no removal

#### Scenario: bioconda does not answer
- **WHEN** PyPI and conda-forge have no solution for `demo`, and the bioconda channel gives a server error
- **THEN** `plan` exits with the code of a network error, and the project does not change

### Requirement: The check names a record that it cannot read
When `install check` cannot read a `conda-meta` record of an environment, it SHALL exit `1` before the code of a package of this environment runs, and SHALL name the record, the environment, and the reason. This SHALL also be true with `--ready`, and for an entry with the name of a record that is not a file. It SHALL not say that a package is absent.

#### Scenario: A record that the check cannot read gives the reason
- **WHEN** the record of a package in the prefix is not a record of conda, or is a folder
- **THEN** `install check` exits `1`, and the message has the path of the record and the error of the read
