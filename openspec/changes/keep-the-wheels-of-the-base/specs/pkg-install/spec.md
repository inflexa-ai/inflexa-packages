## ADDED Requirements

### Requirement: A later install uses the wheels of the project
A later install SHALL use a wheel that an earlier install brought, as a wheel of the base. A conda package that the project has in place of a wheel of the base SHALL stay, also when the request for it leaves and another package needs it.

#### Scenario: A conda package uses a wheel of an earlier install
- **WHEN** a PyPI request brought the wheel `docs 1.0` into the project, the channel has `docs 2.0`, and an install requests a conda package that needs `docs`
- **THEN** the new generation has the wheel `docs 1.0` and no conda package `docs`

#### Scenario: A conda package of an earlier install stays in place of a wheel
- **WHEN** the base has the wheel `docs 1.0`, the project has the conda requests `docs` and `snake`, which needs `docs`, and an install removes the request for `docs` and adds a request that needs `book`, of which the base has a wheel
- **THEN** the new generation has the conda package `docs` and the wheel `book`

#### Scenario: A removal keeps a wheel that a conda package uses
- **WHEN** the base has no wheel, an install requests the PyPI package `tool`, which needs `docs`, the next one requests a conda package that needs `docs`, and the last one removes `tool`
- **THEN** the last generation has the wheel `docs`

#### Scenario: A PyPI request names the wheel of an earlier conda request
- **WHEN** an install requests a conda package that uses the wheel `docs 1.0` of the base, and a later one has the PyPI request `docs`, of which PyPI has `2.0`
- **THEN** the new generation has the wheel `docs 1.0`, `changed` is empty, and `older` names `2.0`

#### Scenario: A conda package of the base comes back in place of a wheel
- **WHEN** a PyPI request of the project replaced the conda package `hmm` of the base, a conda package uses the wheel `docs` of the base, and an install removes the PyPI request
- **THEN** the new generation has the conda packages `hmm` and `docs`

#### Scenario: A package that is older because of a wheel is named
- **WHEN** an install requests a conda package that needs `boto`, whose version `2.0` excludes the wheel `docs 1.0` of the base
- **THEN** `older` of `plan` and of `activate` has one entry for `boto`, with `docs` 1.0 in `because`

## MODIFIED Requirements

### Requirement: The result names what left and what changed
The result of `install activate` SHALL have `removed`, with each removed request, its section and its environment, its package in the new generation or null, whether this is the package of the base or one that the project built, and the requests that need it, in the form `<section>:<name>`. A conda package and a PyPI package with one name SHALL be two packages, unless the conda package gives the PyPI package. A package that the active generation has too SHALL not be the new state of another package. A request or a requirement that names an extra SHALL need the package and what the extra adds. One that does not name the extra SHALL need only the package, also when another package of the environment names it. The lock does not tell what an extra of a conda package adds, thus such an extra SHALL need only the package. A requirement for another platform or Python SHALL not count. Each PyPI package SHALL need the Python of its environment. A conda package that uses a wheel in place of a conda package SHALL need the wheel. The wheel SHALL not be the package that took the place of a removed conda package only because it has its name. For each install, the result SHALL have `left`, with each other package that the active generation has and the new generation does not have in the same environment, from conda or from PyPI. It SHALL have `changed`, with each package that has another version, archive, or source than in the active generation, and its two states, each one with the file name and the sha256 of its archive. An environment that the active generation does not have, thus each environment of the first install, SHALL have the environment of the base in the place of the one of the active generation. For such a new environment, a package that `left_out` names SHALL not be in `left`. `lock` SHALL calculate the three from the base of its solve, and `activate` SHALL read no base. `activate` SHALL also write the three as text.

#### Scenario: The result names what left
- **WHEN** an install removes `app`, which alone needed `lib`
- **THEN** `removed` has `app` without a package, `left` has `lib` with its version, and the text names the two

#### Scenario: A conda package needs a wheel
- **WHEN** the base has the wheel `msgpack`, the conda request `sound` needs `msgpack-python`, and an install removes the PyPI request for `msgpack`
- **THEN** `removed` has the wheel `msgpack` with `conda:sound` in `needed_by`

#### Scenario: A removed library has the name of a wheel
- **WHEN** the base has the wheel `graph`, and an install removes the conda request for the library `graph`
- **THEN** `removed` has no package for the request, and `changed` is empty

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

### Requirement: An install names the older version of its request
The results of `install plan` and `install activate` SHALL have `older`, as the result of `solve`, with an entry only for a request of this install and for a package that is older because of a wheel. The text of the two steps SHALL start with one line for each entry. `plan` gives it before the build, and `activate` SHALL give the list of `plan`. No step SHALL decide with it. In an install with a request for an R package from source (`--cran`, `--bioc`, or `--github`), `request` of each entry SHALL be null and `searched` SHALL be false, because one solve does not decide such an install.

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
