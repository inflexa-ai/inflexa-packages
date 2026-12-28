# pkg-install

## ADDED Requirements

### Requirement: An install takes the correction of a defective build
`install lock` SHALL give the list `corrected` in its result and on stderr. It SHALL have an entry for each defective archive of the active generation whose place another archive takes, also when a removal lets go of the archive and when a new base has another one. A defect that an earlier install corrected SHALL not come again. The generation SHALL have the archive of the correction, and `install check` SHALL load the correction and each package that needs it.

#### Scenario: An install takes the correction
- **WHEN** the base has a defective build of `r-foo`, `r-user` needs `r-foo`, and an install asks for `extra`
- **THEN** `corrected` has `r-foo`, `custom-pkgs/default/` has its new archive, and `check` loads `extra`, `r-foo`, and `r-user`
- **AND** the next install keeps this archive and has an empty `corrected`

#### Scenario: An install with a removal
- **WHEN** an install removes one request and adds another one, and the channel marks an archive of the base as defective
- **THEN** `corrected` has one entry with the archive of the new generation

#### Scenario: A removal after the correction
- **WHEN** an install took the correction of `r-foo`, and the next install removes another request
- **THEN** the new generation has the correction, and `corrected` is empty

#### Scenario: A correction becomes defective during an install
- **WHEN** the solve of the removals takes build 1, and the channel then marks build 1 and has build 2
- **THEN** `corrected` has one entry, from build 0 to build 2

#### Scenario: A removal and a second defect
- **WHEN** an install took build 1 of `r-foo` for the defective build 0 of the base, the channel then marks build 1 too and has build 2, and the next install removes another request
- **THEN** `corrected` has one entry, from build 1 to build 2

#### Scenario: A new base and a defect
- **WHEN** the project has build 0 of `r-foo` from the old base, the new base has build 1, and the channel marks build 0, or the two builds
- **THEN** `corrected` has one entry, from build 0 to the build of the new generation

#### Scenario: A removal when the correction cannot install
- **WHEN** an install only removes a request, and the correction of `r-foo` cannot install
- **THEN** `plan` exits `3`, the last line of `reason` names the defect, and `hint` names the request `r-foo ==2.0`
- **AND** an install with the removal and this request succeeds

#### Scenario: A request excludes the correction
- **WHEN** a new request excludes the correction of `r-foo`, and the project has build 0 or build 1, or the install also removes another request
- **THEN** `plan` exits `3`, and `reason` names build 0

## MODIFIED Requirements

### Requirement: What a removed request leaves behind
A package that no request needs any more SHALL not be in the new generation, also not its archive. A package that another request needs SHALL stay in its version, unless a new request of the install needs another one. A package of the base SHALL come back in the version of the base, unless a request that stays needs another one. In an environment that a removal names, a package of the active generation with the version of the base SHALL come back as the archive of the base, unless the Inflexa channel marks this archive as defective, or a request that stays does not solve with it. A package that the project built SHALL come back in this way only when a removal names it or no request that stays needs it. In a named environment, the packages that the project built for `default` SHALL come before a channel, as without a removal.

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
An install with removals and new requests SHALL give the same generation, and the same packages to its builds, as an install with the removals and then one with the new requests. `plan` SHALL solve all removals in one solve, and then all new requests in one solve that starts from the result. `lock` SHALL start from the same result. An install without a removal SHALL not do the first solve. When the project does not solve after the removals, `plan` SHALL exit as for each other install and SHALL change nothing. But when only a defective build is the cause, the solve of all requests SHALL decide, and it SHALL start from the active generation without the removed requests. When it does not solve only because of an old request that the same install replaces or repeats, the message SHALL name the `--remove` of this request, if the install solves with it.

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
