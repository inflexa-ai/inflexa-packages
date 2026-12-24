## MODIFIED Requirements

### Requirement: The build gets only its recipes and its channels
`install build --in <dir> --out <dir>` SHALL run `rattler-build` one time for each recipe of `--in`, in the order that `plan` wrote, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. The channels of a recipe SHALL be, in this order: the packages that this run of `build` made, the packages of `host` of this recipe that `plan` solved, the packages of `default` of the lock that `plan` solved, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. `plan` SHALL solve `host` of each recipe before the first build, with the packages of the new generation, the packages that the project built before and that no request of the install names, the packages that this install builds, and the channels. A package of `host` SHALL have another version than the lock that `plan` solved only when no solution of this `host` has the version of that lock. When `host` takes the version of that lock for a package that the install builds in another version, `plan` SHALL exit `1`, SHALL name the recipe, the package, and the two versions, and SHALL remove `.install-<id>/`. When `host` has no solution, `plan` SHALL exit `1`, SHALL name the recipe and the reason, and SHALL remove `.install-<id>/`. When an archive says that its build used another version of a package than `default` of the new generation, `lock` SHALL exit `1` and SHALL name the build, the package, and the two versions, unless `plan` found that no solution of this `host` has the version of its lock and the new generation still has that version. When an archive does not say what its build used, `lock` SHALL exit `1` and SHALL name the build. A package that the new generation does not have SHALL be no error. `plan` SHALL write a recipe for each R request, and for each other R package that a written recipe needs, unless one of these gives it: the lock of the R packages, a conda request of the install, `default` of the project in a version that the requirements of each written recipe permit, or a channel. The project has a package also when it came from a conda channel or from the base. A recipe SHALL come after the recipe of each package of its solved `host`. When a package that the install builds and a package of the `host` need each other, `plan` SHALL exit `1`, SHALL name the two packages, and SHALL remove `.install-<id>/`.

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

### Requirement: The check loads what is new and what needs a moved package
`install check` SHALL materialize each environment of the new generation whose archives differ from the ones of the active generation, at the prefix of its use, and SHALL run `load-check` for each package whose archive the base does not have and for each package that directly requires a package that moved, with each marker of the requirement. The two prefixes SHALL be empty, else `check` SHALL exit `2` and delete nothing. A row of the exceptions SHALL accept a failure of its package and its target in each version, and a row without a failure SHALL be no error. `check` SHALL name each accepted failure on stderr. A `.dist-info` folder that the record of a conda package lists SHALL need no `RECORD`. The detail of a failure SHALL name its environment. The result SHALL have the sha256 of the content of the new generation. After each environment, `check` SHALL delete the content of the prefix, also of a folder that the code of the package made read-only or shut, and SHALL touch nothing outside the prefix. When the prefix is not a folder any more, `check` SHALL exit `1` and delete nothing. When a package fails, the outcome SHALL be `failed` with that failure, also when an error stops `check` after it, and `check` SHALL write that error to stderr. An error with no failure before it SHALL be the error of `check`, and no failure of a package. The check finds a broken package, and it is no security gate.

#### Scenario: A package that does not load
- **WHEN** the new package fails to load
- **THEN** `check` exits `1`, and the result has the outcome `failed` with the package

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

### Requirement: A channel gives an R package before a build
`install plan` SHALL write no recipe for a package of CRAN or Bioconductor that a channel of `[default]` has. A channel has the package when it is the first channel with its name, and the newest version of its records that are for `noarch` or the platform of the install and that name the `r-base` of the base is the version of CRAN or Bioconductor. A package that only packages of the channels need SHALL also come from a channel, in the version that the solver takes. A package that the project built before, and that the install does not request or build, SHALL not hide a newer version of a channel, and the solver SHALL prefer the one of the project. No channel SHALL give such a package in the version that the project has or in an older one, except in the version of the base. When a conflict comes from this rule, and requests `--conda <name>` for such packages solve it, the hint of the conflict SHALL name these requests, and `plan` SHALL have run the install with them. When no such request solves it, the conflict SHALL have no hint of this kind. When the solve then has a conflict, or drops an R package of the base, or moves an R package to a version that is neither the one of the project nor the one of the base, and no conda request and no recipe that the install uses names that package, `plan` SHALL solve one more time and take no package in this way. It SHALL do the same when the lock has a package of a channel in the version of its recipe, and a dependency that a run requirement of the recipe does not permit. When the second solve moves or drops the same packages, `plan` SHALL take the first solve. A `--github` request SHALL always be built. With `--build`, no channel SHALL replace a build.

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

## ADDED Requirements

### Requirement: An install names each package that goes to a lower version
`install lock` SHALL name each conda package that has a lower version in an environment of the new generation than in the same environment of the active generation, also when the new version is the one of the base. It SHALL name them in the field `lowered` of its result and on stderr, with the two versions and the environment. A lower version SHALL be no error.

#### Scenario: A package goes back to the version of the base
- **WHEN** the base has `r-dep` 1.0, an install built `r-more` 1.0, which needs `r-dep >=2.0`, and `r-demo` with `r-dep` 2.0, and the next install takes `r-more` 2.0, which does not need `r-dep`
- **THEN** `lock` exits `0`, the generation has `r-dep` 1.0 and `r-demo`, and `lock` names `r-dep` with 2.0 and 1.0
