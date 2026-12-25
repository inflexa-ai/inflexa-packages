## MODIFIED Requirements

### Requirement: The package gate installs the wheels that a built package needs
`gate.sh packages` SHALL install each wheel of `pixi.lock` that `run_constraints` of a built package names, and each package of the lock that these wheels need, with the versions of the lock, and from the index of its record when that is not PyPI. `inflexa-catalog gate-requirements` SHALL give them. `inflexa-catalog fetch-cache` SHALL take a wheel whose URL writes the `+` of a local version as `%2B`.

#### Scenario: A Python package of the channel that needs wheels
- **WHEN** a built package has the constraint `scvi-tools >=1.3.0`, and the lock has scvi-tools and torch as wheels and numpy from `conda-forge`
- **THEN** the gate installs scvi-tools and torch, each from the index of its record, and numpy from `conda-forge`, each in the version of the lock

#### Scenario: A requirement that the lock has only as a source archive
- **WHEN** a wheel of the gate needs a package that the lock has only as a source archive
- **THEN** the package gate does not build the archive

#### Scenario: An accepted failure of a wheel that a built package replaces
- **WHEN** `check-exceptions.toml` has a row for the package `sorted-nearest`, the lock takes it from PyPI, and the run builds `sorted_nearest`
- **THEN** the package gate does not use the row, and the built package must pass with no row

#### Scenario: A row for a package that only the channel has
- **WHEN** `check-exceptions.toml` has a row for a package that the run builds, and the lock does not take it from PyPI
- **THEN** the package gate refuses the row and fails

#### Scenario: Only R packages
- **WHEN** no constraint of a built package names a wheel of the lock
- **THEN** the gate installs no wheel

#### Scenario: A wheel of a different index
- **WHEN** a built package has the constraint `torch >=1.9.0`, and the lock has `torch 2.15.0+cpu` from the CPU index of PyTorch
- **THEN** `gate-requirements` names that index and that version for `torch`

#### Scenario: A wheel with a local version
- **WHEN** `fetch-cache` reads a record with the file `torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl`
- **THEN** it takes the wheel by its sha256, and it refuses a file name with a different percent escape
