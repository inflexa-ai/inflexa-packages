# pkg-install Delta

## ADDED Requirements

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

## MODIFIED Requirements

### Requirement: The build gets only its recipes and its channels
`install build --in <dir> --out <dir>` SHALL run `rattler-build` one time for each recipe of `--in`, and one more time only after a failure with more than one job, in the order that `plan` wrote, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. The channels of a recipe SHALL be, in this order: the packages that this run of `build` made, the packages of `host` of this recipe that `plan` solved, the packages of `default` of the lock that `plan` solved, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. `plan` SHALL solve `host` of each recipe before the first build, with the packages of the new generation, the packages that the project built before and that no request of the install names, the packages that this install builds, and the channels. A package of `host` SHALL have another version than the lock that `plan` solved only when no solution of this `host` has the version of that lock. When `host` takes the version of that lock for a package that the install builds in another version, `plan` SHALL exit `1`, SHALL name the recipe, the package, and the two versions, and SHALL remove `.install-<id>/`. When `host` has no solution, `plan` SHALL exit `1`, SHALL name the recipe and the reason, and SHALL remove `.install-<id>/`. When an archive says that its build used another version of a package than `default` of the new generation, `lock` SHALL exit `1` and SHALL name the build, the package, and the two versions, unless `plan` found that no solution of this `host` has the version of its lock and the new generation still has that version. When an archive does not say what its build used, `lock` SHALL exit `1` and SHALL name the build. A package that the new generation does not have SHALL be no error. `plan` SHALL write a recipe for each R request, and for each other R package that a written recipe needs, unless one of these gives it: the lock of the R packages, a conda request of the install, `default` of the project in a version that the requirements of each written recipe permit, or a channel. `plan` SHALL also write each recipe that "A build links the libraries of the project" names. The project has a package also when it came from a conda channel or from the base. A recipe SHALL come after the recipe of each package of its solved `host`. When a package that the install builds and a package of the `host` need each other, `plan` SHALL exit `1`, SHALL name the two packages, and SHALL remove `.install-<id>/`.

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
