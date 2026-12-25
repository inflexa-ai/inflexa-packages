## ADDED Requirements

### Requirement: A base package of its own index comes only from that index
The base lockfile names the indexes of its environment. When the record of a PyPI base package names another index, `inflexa-pkg solve` SHALL take that package only from the index of the record, in each tier, also when a project requirement names the package, when a new package needs it, and when it is not in the plan as a base package. If a solved conda package has the name of the package, or its record names it as its PyPI package, that conda package replaces it, as for each other base package. Each other package SHALL come from `pypi_indexes` of the configuration, also when they are not the indexes of the base. The output lockfile SHALL keep the index of the record.

#### Scenario: A user adds a package beside torch for the CPU
- **WHEN** the base has `torch 2.5.1+cpu` from its own index, the configured index has `torch` with newer versions, and the project adds a package that does not need `torch`, or one that `torch 2.5.1` satisfies
- **THEN** `solve` keeps `torch 2.5.1+cpu`, reports no move, and adds no package that only the `torch` of the configured index needs

#### Scenario: A request that needs a newer torch gets the newer CPU version
- **WHEN** the project needs `torch >=2.6`, and the index of the record has `2.6.0+cpu`
- **THEN** `solve` takes `2.6.0+cpu` and reports the move

#### Scenario: A version that only the configured index has is a conflict
- **WHEN** the project needs a version of `torch` that the index of the record does not have
- **THEN** `solve` exits with the conflict code and names the requirement, and does not take the package from the configured index

#### Scenario: A conda package replaces the package of its own index
- **WHEN** the project requests a conda package with the name `torch`
- **THEN** `solve` takes the conda package, and the lockfile has no `torch` from PyPI

### Requirement: An index without its package list stops the solve
Before the PyPI solve, `inflexa-pkg solve` SHALL ask each index that gives PyPI base packages for the locked version of one of them: the index of each record that is not an index of the base environment, and `pypi_indexes` of the configuration for the other base packages. When the answer does not list that version, or there is no answer, `solve` SHALL exit with the network code, write no lockfile, and drop no base package. The message SHALL name the index and the package, and say that probably the network or a proxy did not give the package list.

#### Scenario: A proxy refuses the index of a base package
- **WHEN** the index of the record of `torch`, or the configured index, answers HTTP 403 or 404 for the base package
- **THEN** `solve` exits with the network code, names the index and the package, and writes no lockfile

#### Scenario: A login page takes the place of an index
- **WHEN** the index answers HTTP 200 with an HTML page that lists no file, or with a list that does not have the locked version, also when the project adds only a conda package
- **THEN** `solve` exits with the network code, names the index and the package, and writes no lockfile
