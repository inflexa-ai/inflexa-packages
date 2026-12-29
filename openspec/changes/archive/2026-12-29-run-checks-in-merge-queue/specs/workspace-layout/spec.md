## ADDED Requirements

### Requirement: The required checks run in the merge queue
`ci.yml`, `dco.yml`, and `version-guard.yml` SHALL run on `merge_group`, and no other workflow SHALL. None of the three SHALL have a secret, an environment, a write permission, or a self-hosted runner. In the queue, `ci.yml` SHALL run each of its steps. The checks of `dco.yml` and `version-guard.yml` are about the author of a pull request. They SHALL run on `pull_request` only, and their jobs SHALL pass in the queue.

#### Scenario: A pull request in the queue
- **WHEN** GitHub asks for the checks of a merge group
- **THEN** the jobs of `ci.yml` test the commit of the group, `dco` and `version-guard` pass, and no job publishes or uses a builder

#### Scenario: A pull request before the queue
- **WHEN** a pull request has a commit without a sign-off, or an author who is no maintainer changes the version of `inflexa-pkg` from a fork
- **THEN** `dco` or `version-guard` fails on the pull request, thus it does not go into the queue
