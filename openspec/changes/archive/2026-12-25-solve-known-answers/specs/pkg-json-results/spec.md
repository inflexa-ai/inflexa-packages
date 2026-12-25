## ADDED Requirements

### Requirement: The JSON Schema states the limit of `pin`
The JSON Schema of the `solve` result SHALL describe `moved[].pin`: the forcing requirement with the newest version that the search found, which keeps the base version of the moved package. The description SHALL say that `pin` is not always the newest version that exists, because the search for a PyPI package skips each post-release and each local version (`+label`) of a version that it found.

#### Scenario: The schema describes `pin`
- **WHEN** a user runs `inflexa-pkg solve --json-schema`
- **THEN** the description of `pin` says that the search skips post-releases and local versions
