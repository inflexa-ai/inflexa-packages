# pkg-solve

## ADDED Requirements

### Requirement: A defective build leaves the project
An archive is defective when the index of the Inflexa channel (`r2_channel`) names its URL in `removed`, also when this index gives another place of its archives, and when the channel has no index for `noarch`. `inflexa-pkg solve` SHALL NOT prefer a defective archive of `project.lock` or of the base. In its place it SHALL prefer the same version: the archive of the base when that one is not defective, else the highest build number of the channel. The versions of the base SHALL stay pinned. The list `removed` of another channel SHALL change nothing, also when it gives URLs of the Inflexa channel.

When the correction needs another version of a package of the base, that package SHALL move, and `moved` SHALL name it. A defective package that the same solve with the defective archives keeps in the version of the base SHALL keep this version when a solution with it exists, also when a request moves another defective package. Then each other package that this solve keeps in the version of the base SHALL stay there before a package that it moves. For a defective package in another version, the versions of the base come first, as for each request.

The result SHALL have an entry in `corrected` for each defective archive that the active generation has, or that the base has when the active generation does not have the environment, and whose place another archive takes. The entry SHALL have the fields `name`, `environment`, `platform`, `from` and `to` (the URLs of the two archives), and `reason`. A later solve of a project that has the correction SHALL have no entry. The text report SHALL have one line for each entry. The field is additive, and the `schema` number of the result SHALL not change for it.

#### Scenario: The base has a defective build
- **WHEN** the base has `r-foo 1.0` build 0, and our channel has the builds 0 and 1 of 1.0 and the version 2.0, and names build 0 in `removed`
- **THEN** the lock has build 1 of 1.0, with no request, with another request, and with a request for `r-foo`, and `corrected` has one entry with the two archives and the reason

#### Scenario: A named environment has a defective build
- **WHEN** a project on this base also has a named environment
- **THEN** `corrected` has one entry for `default` and one for the named environment

#### Scenario: The project has an earlier install
- **WHEN** the project has build 0 and a new base has build 1, or the project has build 1 and the base has build 0, or the project has build 0 of a package that the base does not have
- **THEN** the lock has build 1 of the same version, and `corrected` has an entry only when the project had build 0

#### Scenario: A version of the project is defective
- **WHEN** the base has `r-foo 0.9`, the project has the defective build of 1.0 from the request `>=1.0`, and the correction cannot install beside the base
- **THEN** `solve` succeeds with `r-foo 1.1` of the channel, and `corrected` names it

#### Scenario: A request moves one of two defective packages
- **WHEN** `r-foo` and `r-bar` of the base are defective, the correction of `r-bar` needs `lib >=2`, and the request is `r-foo ==2.0`
- **THEN** the lock has the correction of `r-bar` in the version of the base, and `lib 2.0`

#### Scenario: The corrections change the version of a request
- **WHEN** `r-foo` and `r-bar` of the base are defective, the request is `r-foo >=2`, and the correction of `r-bar` changes which version of `r-foo` solves
- **THEN** `solve` succeeds with a version that the request permits, and `corrected` names the two packages

#### Scenario: A request moves a defective package
- **WHEN** a request moves `r-foo` of the base also with the defective archive, and the correction of `r-foo` needs another version of `r-base`, of a package that a wheel of the base needs, or of another defective package
- **THEN** `solve` succeeds with another version of `r-foo`, and the other package stays in the version of the base

#### Scenario: Another channel names a build of the base
- **WHEN** the index of `conda-forge` names an archive of the base in `removed`, or gives the URL of the Inflexa channel as its place and names an archive of it
- **THEN** the archive stays, and `corrected` is empty

#### Scenario: Our channel has no noarch packages
- **WHEN** the Inflexa channel has no index for `noarch`, and its index for the platform names an archive of the base in `removed`
- **THEN** the lock has the correction

#### Scenario: The correction moves a package of the base
- **WHEN** build 1 needs `lib >=2`, the base has `lib 1.0`, and the channel has `lib 2.0`
- **THEN** the lock has build 1 and `lib 2.0`, `moved` names `lib`, and `corrected` names `r-foo`

### Requirement: No package of the base leaves for a defect
`solve` SHALL stop with a conflict (exit code `3`), also without a request, when each of these is true:
- The conda or the PyPI solve without the defective archives fails and the same solve with them succeeds, or a package of the base is absent that the reference keeps, or `r-base` or a defective package has another version and the reference keeps the version of the base. The reference is the solve with the defective archives. When this solve fails, the reference is the base. A conda package that a wheel replaces is not absent, and a wheel that a conda package replaces is not absent. A defective package counts only in the version of the base.

Each other conflict, drop, and move comes from a request, and `solve` SHALL report it as without a defect.

The last line of `reason` SHALL name the defective archive and the reason of the defect, and SHALL say that a newer base can solve the conflict. When the lost package is not defective, or when the solve fails, one such line SHALL come for each defective archive. When the chain has no request of the project, `suggestion` SHALL be null, also when the solve fails.

When one archive is defective, `hint` SHALL name a request for another version of its package, but only when `solve` found one version that solves on each platform without a drop, and when no later environment of the project exists. Else `hint` SHALL be null, also when the conflict names two or more defective archives: each environment starts from the base, and one install changes one environment. When the requests cause the conflict and the base or the project has a defective archive, a hint that moves a request to `tools` or to another environment SHALL come only when the environment solves without this request.

#### Scenario: The correction cannot install
- **WHEN** build 1 needs a package that no channel has
- **THEN** `solve --json` exits `3`, and the last line of `reason` names `r-foo`, build 0, and the reason of the defect
- **AND** `hint` names the request `r-foo ==2.0`, and this request solves
- **AND** when the project also has a named environment, `hint` is null for `default`

#### Scenario: The corrections of two packages cannot install
- **WHEN** two packages of the base are defective, no correction can install, and the request solves in `tools`
- **THEN** `reason` names the two archives, and `hint` is null

#### Scenario: The correction needs a package that another package of the base excludes
- **WHEN** build 1 needs `lib >=2`, and `r-user` of the base needs `r-foo` and `lib <2`
- **THEN** `solve --json` exits `3`, and `reason` names build 0

#### Scenario: The correction excludes a wheel of the base
- **WHEN** build 1 needs `numpy >=2`, and a wheel of the base needs `numpy <2`
- **THEN** `solve --json` exits `3`, the conflict is of `pypi`, and `reason` names the wheel and build 0
- **AND** with the request `numpy >=2`, `solve` succeeds, and `dropped` has the wheel

#### Scenario: A request excludes the correction that the project has
- **WHEN** build 1 needs `lib >=2`, the project has build 1 and `lib 2.0` from an earlier install, the base has build 0 and `lib 1.0`, and the request `new` needs `lib <2`
- **THEN** `solve` stops, and `reason` names build 0, as for a project without an earlier install

#### Scenario: A request solves only without the defective package
- **WHEN** `r-foo` of the base needs `numpy` of conda, the correction of `r-foo` cannot install, and the request is `numpy ==2.5` of PyPI
- **THEN** `solve --json` exits `3`, and `reason` names build 0

#### Scenario: A request solves only with the correction
- **WHEN** the correction of `r-foo` needs `numpy >=2`, the base has `numpy 1.0`, and the request is a wheel that needs `numpy >=2`
- **THEN** `solve` succeeds with the correction in the version of the base and `numpy 2.0`

#### Scenario: A request and not the defect drops a package
- **WHEN** the request `lib >=2` excludes `r-user` of the base, and `r-foo` of the base is defective
- **THEN** `solve` succeeds, `dropped` has `r-user`, and `corrected` has `r-foo`

### Requirement: The text about a defect decides nothing
The reason of a defect is the text at the URL of the archive with `.defective.txt` in place of `.conda`. `solve` SHALL request it only for an entry of `corrected` or for the conflict of a defect. It SHALL read at most 500 characters of the first line, and then escape control characters and Unicode format characters. It SHALL request each text one time, and SHALL not obey a redirect. All texts of one solve SHALL share one limit of time. When the text is absent, empty, or late, or when the request fails, the reason SHALL be null, and the outcome SHALL not change.

#### Scenario: The text of the reason is not usable
- **WHEN** the text is absent, has more than 500 characters, or has control characters, or the server does not answer or redirects
- **THEN** the reason is null, or one line with at most 500 characters of the text, whose control characters are escaped

#### Scenario: No mark gives no request for a text
- **WHEN** the index of our channel names no archive of the project in `removed`
- **THEN** `solve` requests no text, and `corrected` is empty
