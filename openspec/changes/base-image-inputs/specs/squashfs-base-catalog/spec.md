## ADDED Requirements

### Requirement: Each user can read the wheels of the image
A wheel can have files that only their owner can read, for example `palantir` with the mode `0660`, and the files of the image belong to root. `scripts/base-catalog/build.sh` SHALL give each user the right to read each file of `pkg-cache/wheels/` and to enter each directory of it, before `materialize` links the files into the prefixes.

#### Scenario: A wheel whose files have the mode 0640
- **WHEN** the lockfile has the wheel `patool-5.0.0-py2.py3-none-any.whl`, whose files have the mode `0640`
- **THEN** uid 1000 can read each file of the wheel in `pkg-cache/wheels/` and in `base-env/`
