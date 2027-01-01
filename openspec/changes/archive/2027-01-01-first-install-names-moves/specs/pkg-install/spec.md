## MODIFIED Requirements

### Requirement: The result names what left and what changed
The result of `install activate` SHALL have `removed`, with each removed request, its section and its environment, its package in the new generation or null, whether this is the package of the base or one that the project built, and the requests that need it, in the form `<section>:<name>`. A conda package and a PyPI package with one name SHALL be two packages, unless the conda package gives the PyPI package. A package that the active generation has too SHALL not be the new state of another package. A request or a requirement that names an extra SHALL need the package and what the extra adds. One that does not name the extra SHALL need only the package, also when another package of the environment names it. The lock does not tell what an extra of a conda package adds, thus such an extra SHALL need only the package. A requirement for another platform or Python SHALL not count. Each PyPI package SHALL need the Python of its environment. For each install, the result SHALL have `left`, with each other package that the active generation has and the new generation does not have in the same environment, from conda or from PyPI. It SHALL have `changed`, with each package that has another version, archive, or source than in the active generation, and its two states, each one with the file name and the sha256 of its archive. An environment that the active generation does not have, thus each environment of the first install, SHALL have the environment of the base in the place of the one of the active generation. For such a new environment, a package that `left_out` names SHALL not be in `left`. `lock` SHALL calculate the three from the base of its solve, and `activate` SHALL read no base. `activate` SHALL also write the three as text.

#### Scenario: The result names what left
- **WHEN** an install removes `app`, which alone needed `lib`
- **THEN** `removed` has `app` without a package, `left` has `lib` with its version, and the text names the two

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
