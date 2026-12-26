## ADDED Requirements

### Requirement: A build uses the cores and the memory of its container
`install build` SHALL run each build with one number of jobs. Without a value in `CPU_COUNT`, this number SHALL be the smaller one of two: the cores that the container can use, with its affinity and its CPU limit, and the 3 GiB parts of the memory that the container can use, after 1 GiB for the other tools. This memory SHALL be the smallest one of the free memory of the machine and of each limit of its cgroup and of the parents of it. The number SHALL be at least one, and SHALL be one when the memory is not known. A number in `CPU_COUNT` SHALL win, an empty value SHALL be no value, and each other value SHALL exit `2` before the first build. The build script of each recipe SHALL get the number in `CPU_COUNT`, and `make` SHALL get it with no change of the recipe. When a build with more than one job fails, `build` SHALL run it one more time with one job and SHALL say so on stderr. The result of the second build SHALL decide. `scripts/project-install.sh` SHALL give `CPU_COUNT` of the caller to `build`.

#### Scenario: Each form of a recipe gets the jobs
- **WHEN** a recipe has a `build.sh`, and another one has only the command `R CMD INSTALL --build .`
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
- **THEN** `build` exits `1`, names the recipe, and leaves no archive

## MODIFIED Requirements

### Requirement: The build gets only its recipes and its channels
`install build --in <dir> --out <dir>` SHALL run `rattler-build` one time for each recipe of `--in`, and one more time only after a failure with more than one job, in the order that `plan` wrote, and SHALL write the archives to `--out`. `--in` SHALL have no credential of a channel URL. The channels of a recipe SHALL be, in this order: the packages that this run of `build` made, the packages of `host` of this recipe that `plan` solved, the packages of `default` of the lock that `plan` solved, and the channels of the configuration. With no recipe, `build` SHALL exit `0`. `plan` SHALL solve `host` of each recipe before the first build, with the packages of the new generation, the packages that the project built before and that no request of the install names, the packages that this install builds, and the channels. A package of `host` SHALL have another version than the lock that `plan` solved only when no solution of this `host` has the version of that lock. When `host` takes the version of that lock for a package that the install builds in another version, `plan` SHALL exit `1`, SHALL name the recipe, the package, and the two versions, and SHALL remove `.install-<id>/`. When `host` has no solution, `plan` SHALL exit `1`, SHALL name the recipe and the reason, and SHALL remove `.install-<id>/`. When an archive says that its build used another version of a package than `default` of the new generation, `lock` SHALL exit `1` and SHALL name the build, the package, and the two versions, unless `plan` found that no solution of this `host` has the version of its lock and the new generation still has that version. When an archive does not say what its build used, `lock` SHALL exit `1` and SHALL name the build. A package that the new generation does not have SHALL be no error. `plan` SHALL write a recipe for each R request, and for each other R package that a written recipe needs, unless one of these gives it: the lock of the R packages, a conda request of the install, `default` of the project in a version that the requirements of each written recipe permit, or a channel. The project has a package also when it came from a conda channel or from the base. A recipe SHALL come after the recipe of each package of its solved `host`. When a package that the install builds and a package of the `host` need each other, `plan` SHALL exit `1`, SHALL name the two packages, and SHALL remove `.install-<id>/`.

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
