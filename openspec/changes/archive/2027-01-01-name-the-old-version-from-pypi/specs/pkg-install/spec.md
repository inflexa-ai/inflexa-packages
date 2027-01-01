## MODIFIED Requirements

### Requirement: An install names the older version of its request
The results of `install plan` and `install activate` SHALL have `older`, as the result of `solve`, with an entry only for a request of this install. The text of the two steps SHALL start with one line for each entry. `plan` gives it before the build, and `activate` SHALL give the list of `plan`. No step SHALL decide with it. In an install with a request for an R package from source (`--cran`, `--bioc`, or `--github`), `request` of each entry SHALL be null and `searched` SHALL be false, because one solve does not decide such an install.

#### Scenario: The person learns about a newer version
- **WHEN** an install requests `old`, the base holds it at 1.0, and `old` 2.0 of the channel solves when a package of the base moves
- **THEN** `plan` and `activate` name the version 2.0 and the request `old >=2.0`, and an install with this request gives `old` 2.0

#### Scenario: An install with an R package
- **WHEN** an install gets `--cran demo --conda old`, and the release of `demo` on CRAN does not permit a package that `old` 2.0 needs
- **THEN** the entry has the newest version 2.0, and `request` is null

#### Scenario: An install from PyPI gets an old version
- **WHEN** an install gets `--pypi fish`, and only `fish` 0.0.0a0 of PyPI solves
- **THEN** the first line of `plan` and of `activate` names 0.0.0a0 and the newest version, and says that the solve found no newer version that fits

#### Scenario: Only a request of the install names a newer version
- **WHEN** the project has the request `old` with an older version than the channel, and an install requests only `tiny`
- **THEN** `older` is empty, and an install that requests `old` again has the entry of `old`
