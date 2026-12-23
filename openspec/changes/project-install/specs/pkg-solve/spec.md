## ADDED Requirements

### Requirement: A source archive of the base serves only the Python of the base
`inflexa-pkg solve` SHALL permit a PyPI source archive only when `default` of the base lock has it, because `pkg-cache/` has its wheel for the Python of the base only. When the solved environment has another `major.minor` of Python than the base, `solve` SHALL permit no source archive, and SHALL give each such package in `dropped`.

#### Scenario: A named environment with another Python
- **WHEN** the base has Python 3.12 and a source archive of `annoy`, and a request moves Python of the environment to 3.13
- **THEN** the lock of the environment does not have `annoy`, and `dropped` names it
