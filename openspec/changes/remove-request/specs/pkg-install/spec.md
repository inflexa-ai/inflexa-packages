## MODIFIED Requirements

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

## ADDED Requirements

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
An install with removals and new requests SHALL give the same generation, and the same packages to its builds, as an install with the removals and then one with the new requests. `plan` SHALL solve all removals in one solve, and then all new requests in one solve that starts from the result. `lock` SHALL start from the same result. An install without a removal SHALL not do the first solve. When the project does not solve after the removals, `plan` SHALL exit as for each other install and SHALL change nothing. When it does not solve only because of an old request that the same install replaces or repeats, the message SHALL name the `--remove` of this request, if the install solves with it.

#### Scenario: A removed package does not block a new request
- **WHEN** the project built `r-fork` 2.0, the channel has `r-fork` 1.0, and an install gets `--remove r-fork` and a request that needs `r-fork <2`
- **THEN** the new generation has `r-fork` 1.0 of the channel

#### Scenario: A build does not get a removed package
- **WHEN** the project built `r-testthat` from GitHub, conda-forge has `r-testthat`, and an install gets `--remove r-testthat --cran ANN2`, which has `testthat` only in `LinkingTo`
- **THEN** the build of `r-ann2` gets `r-testthat` of conda-forge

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

#### Scenario: A package whose archive another environment of the base has
- **WHEN** `default` of the base has `libz` 1.0, the project has `libz` 1.0 in `tools` for `aligner` 1.0, and an install gets `--remove extra --tool 'aligner ==2.0'`
- **THEN** the new generation has `libz` 1.0

### Requirement: The result names what left and what changed
The result of `install activate` SHALL have `removed`, with each removed request, its section and its environment, its package in the new generation or null, whether this is the package of the base or one that the project built, and the requests that need it, in the form `<section>:<name>`. A conda package and a PyPI package with one name SHALL be two packages, unless the conda package gives the PyPI package. A package that the active generation has too SHALL not be the new state of another package. A requirement that only an extra has, or that is for another platform or Python, SHALL not count. For each install, the result SHALL have `left`, with each other package that the active generation has and the new generation does not have in the same environment, from conda or from PyPI. It SHALL have `changed`, with each package that has another version, archive, or source than in the active generation, and its two states, each one with the file name and the sha256 of its archive. `activate` SHALL also write the three as text.

#### Scenario: The result names what left
- **WHEN** an install removes `app`, which alone needed `lib`
- **THEN** `removed` has `app` without a package, `left` has `lib` with its version, and the text names the two

#### Scenario: A dependency gets another source
- **WHEN** an install replaces `--conda X` with `--pypi X`, and `dep`, which `X` needs, comes from PyPI too
- **THEN** `changed` has `dep` from conda to PyPI, and `left` does not have it

#### Scenario: Two conda packages give one PyPI package
- **WHEN** the base has `matplotlib-base`, and an install removes the request that alone needed `matplotlib` of conda
- **THEN** `left` has `matplotlib`, and `changed` does not have it

#### Scenario: A package goes back to the base
- **WHEN** an install removes a request that alone needed another version or another build of a package of the base
- **THEN** `changed` has the package with its two versions and archives, and the text names it
