## ADDED Requirements

### Requirement: The record of a package with very many files
`inflexa-pkg load-check` SHALL read a `conda-meta` record of 256 MiB at most, and a larger one SHALL be a failure with its name and this limit. This is four times the limit of `materialize` for the `paths.json` of a package, because the record has each path two times and an indent.

#### Scenario: A package with very many files has its record read
- **WHEN** a package has 80000 files, and its record has more than 20 MiB
- **THEN** `load-check` reads the record and checks the programs of the package
