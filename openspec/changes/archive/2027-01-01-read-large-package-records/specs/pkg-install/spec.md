## ADDED Requirements

### Requirement: The check names a record that it cannot read
When `install check` cannot read a `conda-meta` record of an environment, it SHALL exit `1` before the code of a package of this environment runs, and SHALL name the record, the environment, and the reason. This SHALL also be true with `--ready`, and for an entry with the name of a record that is not a file. It SHALL not say that a package is absent.

#### Scenario: A record that the check cannot read gives the reason
- **WHEN** the record of a package in the prefix is not a record of conda, or is a folder
- **THEN** `install check` exits `1`, and the message has the path of the record and the error of the read
