## ADDED Requirements

### Requirement: A channel gives an R package before a build
`install plan` SHALL write no recipe for a package of CRAN or Bioconductor that a channel of `[default]` has. A channel has the package when it is the first channel with its name, and the newest version of its records that are for `noarch` or the platform of the install and that name the `r-base` of the base is the version of CRAN or Bioconductor. A package that only packages of the channels need SHALL also come from a channel, in the version that the solver takes. A package that the project built before, and that the install does not request or build, SHALL not hide another version of a channel, and no channel SHALL give it in the version that the project has. The solver SHALL prefer the one of the project. When the solve then has a conflict, or drops an R package of the base, or moves an R package to a version that is neither the one of the project nor the one of the base, and no conda request and no recipe that the install uses names that package, `plan` SHALL solve one more time and take no package in this way. It SHALL do the same when the lock has a package of a channel in the version of its recipe, and a dependency that a run requirement of the recipe does not permit. When the second solve moves or drops the same packages, `plan` SHALL take the first solve. A `--github` request SHALL always be built. With `--build`, no channel SHALL replace a build.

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

### Requirement: An unknown system requirement stops before the build
When a compiled package that the install builds has a system requirement with no known package, `install plan` SHALL exit `2`, SHALL name each such package and requirement, and SHALL remove `.install-<id>/`. When the build is only necessary because the solve with the packages of the channels has a conflict, `plan` SHALL exit `3` with that conflict. For a `noarch` package, `plan` SHALL print the requirement on stderr and continue.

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

## MODIFIED Requirements

### Requirement: A project request goes into its section of project.toml
`install plan` SHALL take these repeatable requests, and at least one of them: `--conda <spec>` and `--pypi <requirement>` for `/opt/env`, `--tool <spec>` for `/opt/tools`, and `--cran <name>`, `--bioc <name>`, and `--github owner/repo[/subdir][@ref]` for an R package. `--build` SHALL make `plan` build each R package that the project does not have. With `--env <name>`, `--conda` and `--pypi` SHALL go to `[envs.<name>]`, and each other request SHALL be a usage error. A request SHALL replace the request of an earlier install for the same package in the same section. Two requests of one run for one package in one section SHALL be a usage error. An R package SHALL be `r-<name>` in `[dependencies]` with `>=<version>` for `--cran` and `--bioc`, and with `==<version>` for `--github`.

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
`install build --in <dir> --out <dir>` SHALL run `rattler-build` one time for each recipe of `--in`, in the order that `plan` wrote, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. Its channels SHALL be, in this order: the packages that this run of `build` made, the packages of `default` of the lock that `plan` solved, first the ones that the project built before, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. These channels SHALL have no version of the lock that the recipe of a used package does not permit, and they SHALL also have each package that the project built before and that the lock does not have. `plan` SHALL write a recipe for each R request, and for each other R package that a written recipe needs, unless one of these gives it: the lock of the R packages, a conda request of the install, `default` of the project in a version that the requirements of each written recipe permit, or a channel. The project has a package also when it came from a conda channel or from the base. A recipe SHALL come after the recipe of each package that it needs, also when it needs that package through a package of the lock, or through a package of a channel that only its `host` needs. When a package that the install builds and a package of the lock need each other, `plan` SHALL exit `1`, SHALL name the two packages, and SHALL remove `.install-<id>/`.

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
- **THEN** `build` exits `1`, its log names `r-lib >=2.0`, and the active generation stays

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
