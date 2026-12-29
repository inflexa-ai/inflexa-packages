## ADDED Requirements

### Requirement: A lost answer of PyPI is asked again
Each request for the metadata of a PyPI package SHALL come again after a failure that another attempt can correct, with the same rules as each other download of `inflexa-pkg`. After the last attempt, the error SHALL be a network error that names the address and the cause.

#### Scenario: The index refuses one time
- **WHEN** the index answers with HTTP 503 one time, and then with the metadata
- **THEN** the command uses the metadata

#### Scenario: The index does not answer
- **WHEN** the index answers each attempt with HTTP 503
- **THEN** the command exits non-zero, names the address and the status, and names no package without a license
