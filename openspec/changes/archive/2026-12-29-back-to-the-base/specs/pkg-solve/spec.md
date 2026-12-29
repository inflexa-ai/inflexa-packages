## ADDED Requirements

### Requirement: The archives of the base and of the project are candidates
`solve` SHALL take each conda archive of the base as a candidate, also when no channel lists it any more or strict channel priority hides it, and also when the project has another version of the package. An install SHALL do the same with each conda archive of the active generation, in each environment, unless the project built the archive. When the solver takes the archive with the same sha256 from a channel, this requirement SHALL add no candidate for it. An added candidate SHALL have no preference. The archive that the solve prefers, which is the one of the active generation, else the one of the base, SHALL stay a candidate with its record of the lockfile, also when a channel lists the same archive. A package that the project built SHALL hide it in the same way as it hides an archive of a channel. `solve` SHALL ask the channels for each package that such an archive needs, also when no archive of a channel needs it. The reason of a conflict, of a move, and of a drop SHALL see the same candidates as the solve.

#### Scenario: Only the base has the version that a request excludes
- **WHEN** the base has `numpy` 2.0, no channel lists it, and the project requests `numcodecs`, whose newer versions need `numpy >=2`, and `numpy <2`
- **THEN** the entry of `numcodecs` in `moved` names the two requests

### Requirement: One conda package is the provider of a PyPI name
When some conda packages of an environment give one PyPI package, the provider SHALL be the one whose name in conda is the first in the order of the names. A conda package whose version is not one of PEP 440 SHALL be no provider. The order in which the solver gives the packages SHALL not change the provider.

#### Scenario: Two conda packages give one PyPI name in different versions
- **WHEN** the environment has `demo` 1.0 and `demo-base` 2.0 of conda, which give the PyPI package `demo`
- **THEN** the PyPI request `demo ==1.0` is satisfied, also when the two versions are exchanged and the request has the other version
