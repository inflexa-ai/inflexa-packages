## MODIFIED Requirements

### Requirement: Activation needs a passed check of the same bytes
`install activate --check <file>` SHALL activate only when the file is a result of `check` with the outcome `passed`, whose sha256 is the one of the new generation now, and when the highest generation is still the one that `plan` read. Else it SHALL exit `1` and change no generation. It SHALL sync each file before the rename. Its result SHALL have the `warnings` of the result of `check`.

#### Scenario: A result that is not for these bytes
- **WHEN** the result failed, is of a generation with other bytes, or one byte of the new generation changed after the check
- **THEN** `activate` exits `1`, and the project has the same generations as before

#### Scenario: Two installs from one generation
- **WHEN** two installs that request different packages are planned and checked, and then the two run `activate`
- **THEN** the first one makes the new generation, and the second one exits `1` with the class `project-changed`, changes no generation, and says that the install must run again. The same requests with a new id then succeed, and the project has the packages of the two installs

#### Scenario: A check with a warning
- **WHEN** the result of `check` passed with a warning
- **THEN** `activate` makes the generation, and its result has the same warning
