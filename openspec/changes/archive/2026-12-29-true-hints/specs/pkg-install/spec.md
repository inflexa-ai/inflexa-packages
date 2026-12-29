## ADDED Requirements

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
The results of `install plan` and `install activate` SHALL have `older`, as the result of `solve`, with an entry only for a request of this install. The text of the two steps SHALL have one line for each entry. `plan` gives it before the build, and `activate` SHALL give the list of `plan`. No step SHALL decide with it. In an install with a request for an R package from source (`--cran`, `--bioc`, or `--github`), `request` of each entry SHALL be null, because one solve does not decide such an install.

#### Scenario: The person learns about a newer version
- **WHEN** an install requests `old`, the base holds it at 1.0, and `old` 2.0 of the channel solves when a package of the base moves
- **THEN** `plan` and `activate` name the version 2.0 and the request `old >=2.0`, and an install with this request gives `old` 2.0

#### Scenario: An install with an R package
- **WHEN** an install gets `--cran demo --conda old`, and the release of `demo` on CRAN does not permit a package that `old` 2.0 needs
- **THEN** the entry has the newest version 2.0, and `request` is null

#### Scenario: Only a request of the install names a newer version
- **WHEN** the project has the request `old` with an older version than the channel, and an install requests only `tiny`
- **THEN** `older` is empty, and an install that requests `old` again has the entry of `old`

## MODIFIED Requirements

### Requirement: The removals of an install come before its new requests
An install with removals and new requests SHALL give the same generation, and the same packages to its builds, as an install with the removals and then one with the new requests. `plan` SHALL solve all removals in one solve, and then all new requests in one solve that starts from the result. `lock` SHALL start from the same result. An install without a removal SHALL not do the first solve. When the project does not solve after the removals, `plan` SHALL exit as for each other install and SHALL change nothing. When it does not solve only because of an old request that the same install replaces or repeats, the message SHALL name the `--remove` of this request, if the install solves with it. When more than one request is replaced or repeated, the message SHALL name a set of them of which no member can be absent. After the solve without all of these requests, `plan` SHALL do at most 10 more solves to find this set. After them, the message can also name requests that are not necessary.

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

#### Scenario: Only one of the replaced requests is refused
- **WHEN** a new base refuses the old requests `old-a` and `old-b <2`, and accepts `other`, and an install gets `--remove old-a --conda 'old-b >=2' --conda other`
- **THEN** the hint has `--remove conda:old-b`, and it does not name `other`

#### Scenario: A request is necessary only because another one leaves
- **WHEN** the project built `r-fork`, the old request `a-user` solves only with this build, a new base refuses only `old-c <2`, and an install repeats `a-user` and `r-fork` and replaces `old-c`, with a removal of `tiny`
- **THEN** the hint has only `--remove conda:old-c`

#### Scenario: A package whose archive another environment of the base has
- **WHEN** `default` of the base has `libz` 1.0, the project has `libz` 1.0 in `tools` for `aligner` 1.0, and an install gets `--remove extra --tool 'aligner ==2.0'`
- **THEN** the new generation has `libz` 1.0
