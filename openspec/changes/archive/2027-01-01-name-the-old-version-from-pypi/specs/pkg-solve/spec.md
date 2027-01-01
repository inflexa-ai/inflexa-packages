## MODIFIED Requirements

### Requirement: A request with an older version names the newest one
When the solution has a package of a conda request without a version, in `default`, in `tools`, or in a named environment, and the channel that gives the package has a newer version for the platform, the result SHALL have an entry in `older`. The entry SHALL name the version of the solution and the newest version of the channel. Two spellings of one version, such as `1.0` and `1.0.0`, SHALL count as equal. A pre-release SHALL count only when the solution has a pre-release. `request` SHALL be the request for a newer version, or null when `solve` found none: `>=<version>`, or `>=<version>,<=<newest>` when the first one gives a pre-release. A complete solve of the environment with this request SHALL prove it: it gives a newer version on each platform that has an entry of this request, and it drops no package of the base. The proof is for this request alone. `solve` SHALL search a request for the first 10 requests only, and `request` of each other entry SHALL be null. `searched` SHALL be true when the search of the request ran to its end. Without a `request`, it then found no newer version that fits. This SHALL be no proof that there is none: the search drops no package of the base, and a PyPI solve moves no conda package. When the solution of an environment drops a package of the base, `solve` SHALL search no request of this environment, because each such search fails. When the search ends with an error of the network, or when the request has no search, `searched` SHALL be false. `solve` SHALL ask an index for the versions of a PyPI request only when the result can name that request. The entry SHALL change no package of the solution. A request with a version SHALL have no entry.

A PyPI request without a version SHALL have an entry by the same rules, with `ecosystem` `pypi`. The package of the solution SHALL be the wheel, or the conda package that gives this Python package. The newest version SHALL be the newest release in the package list of the index that a file without `yanked` and with a permitted `requires-python` has. This file can be a source archive, because the absence of a wheel is a reason for an old version. A package that no index has SHALL have no entry. When the index does not answer the question for this list, the entry SHALL be absent, and `solve` SHALL keep its solution.

When the search of a PyPI request found no newer version, `hint` SHALL name a request for conda and the version that it gives, or be null. A complete solve with this request in place of the PyPI request SHALL prove it: conda gives this Python package in a version that is newer than the one of the solution, and the solve drops no package of the base. When the version of the Python package is not the one of the conda package that has it, `hint` SHALL be null. `hint` of each other entry SHALL be null.

The line of an entry SHALL be before each other line of the report. It SHALL name the package, its version, and the newest one. Then one sentence SHALL give `request`, or say that the solve found no newer version that fits, when `searched` is true. `hint` SHALL come after this sentence.

#### Scenario: A package of the base holds a tool at an old version
- **WHEN** `tools` of the base has `lib` 2.0, the channel has `old` 1.0 and `old` 2.0, which needs `lib <2`, and `[tools.dependencies]` requests `old`
- **THEN** the solution has `old` 1.0 and `lib` 2.0, and the entry has the version `1.0`, the newest version `2.0`, and the request `old >=2.0`

#### Scenario: The newest version has no solution
- **WHEN** the channel also has `old` 3.0, which needs a package that no channel has
- **THEN** the entry has the newest version `3.0` and the request `old >=2.0`

#### Scenario: Only an old version of PyPI fits
- **WHEN** the index has `fish` 0.0.0a0 and `fish` 0.5.0, which needs a package that has no wheel, and `[pypi-dependencies]` requests `fish`
- **THEN** the solution has `fish` 0.0.0a0, `searched` is true, `request` is null, and the first line of the report says that PyPI has 0.5.0 and that the solve found no newer version that fits

#### Scenario: Conda has a newer version than PyPI gives
- **WHEN** the index has `fish` 1.0 and `fish` 1.5, which has no solution, the channel has the Python package `fish` 1.4, and `[pypi-dependencies]` requests `fish`
- **THEN** `request` is null, and `hint` names `fish` 1.4 and the request `fish >1.0` in the conda section of the same environment
- **WHEN** `fish` 1.4 of the channel has no solution, or it drops a package of the base
- **THEN** `hint` is null

#### Scenario: The index fails after the solution
- **WHEN** the index gives the packages of the solution, and then it does not answer the question for the newest version
- **THEN** `solve` exits with `0`, and `older` has no entry for this request
- **WHEN** the index does not answer in the search for a newer version
- **THEN** the entry has no request, and `searched` is false

#### Scenario: Another request drops a package of the base
- **WHEN** a request drops a package of the base, and the requests `old` and `fish` get an older version than the newest one
- **THEN** the entries of `old` and `fish` name the two versions, `searched` is false, and the report does not say that the solve found no newer version

#### Scenario: A newer version of PyPI moves a wheel of the base
- **WHEN** the base has the wheel `lib` 2.0, the index has `tool` 1.0, `tool` 2.0, which needs `lib <2`, and `tool` 3.0, which has no solution, and `[pypi-dependencies]` requests `tool`
- **THEN** the entry has the newest version `3.0` and the request `tool >=2.0`

#### Scenario: More older versions than searches
- **WHEN** 11 requests have an older version than the channel on two platforms, and a newer version of each one solves
- **THEN** `older` has 22 entries, and only the two of the last request have no request

#### Scenario: The channel has a pre-release
- **WHEN** the solution has `old` 1.0, and the channel has only `old` 2.0rc1 as a newer version
- **THEN** `older` is empty

#### Scenario: A request would give a pre-release
- **WHEN** the solution has `old` 1.0, `old` 2.0 solves when a package of the base moves, and `old` 3.0rc1 solves too
- **THEN** the entry has the newest version `2.0` and the request `old >=2.0,<=2.0`

#### Scenario: A newer version drops a package of the base
- **WHEN** the base has `core`, which needs `lib >=2`, and `old` 2.0 needs `lib <2`
- **THEN** the entry has the newest version `2.0`, and `request` is null
