# pkg-solve Delta

## ADDED Requirements

### Requirement: The list of names has the packages of bioconda
`inflexa-catalog conda-names` SHALL write a row for each package of `conda-forge` and then for each package of `bioconda`, with the same rules for the two channels. A name that the source knows for `conda-forge` SHALL get no row for the package of `bioconda`, also when `conda-forge` has no Python package of this name. The list SHALL state the date of each of the two answers.

#### Scenario: A package that only bioconda has
- **WHEN** the source gives `edlib` for `python-edlib` of bioconda, and it does not know `python-edlib` of conda-forge
- **THEN** the list has the row `python-edlib edlib`

#### Scenario: A name that the two channels have
- **WHEN** the source gives another Python package for `tomli` of bioconda, and it knows `tomli` of conda-forge
- **THEN** the list has no row of bioconda for `tomli`
