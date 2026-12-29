## ADDED Requirements

### Requirement: A request with an older version names the newest one
When the solution has a package of a conda request without a version, in `default`, in `tools`, or in a named environment, and the channel that gives the package has a newer version for the platform, the result SHALL have an entry in `older`. The entry SHALL name the version of the solution and the newest version of the channel. Two spellings of one version, such as `1.0` and `1.0.0`, SHALL count as equal. A pre-release SHALL count only when the solution has a pre-release. `request` SHALL be the request for a newer version, or null when `solve` found none: `>=<version>`, or `>=<version>,<=<newest>` when the first one gives a pre-release. A complete solve of the environment with this request SHALL prove it: it gives a newer version on each platform that has an entry of this request, and it drops no package of the base. The proof is for this request alone. `solve` SHALL search a request for the first 10 requests only, and `request` of each other entry SHALL be null. The entry SHALL change no package of the solution. A PyPI request and a request with a version SHALL have no entry.

#### Scenario: A package of the base holds a tool at an old version
- **WHEN** `tools` of the base has `lib` 2.0, the channel has `old` 1.0 and `old` 2.0, which needs `lib <2`, and `[tools.dependencies]` requests `old`
- **THEN** the solution has `old` 1.0 and `lib` 2.0, and the entry has the version `1.0`, the newest version `2.0`, and the request `old >=2.0`

#### Scenario: The newest version has no solution
- **WHEN** the channel also has `old` 3.0, which needs a package that no channel has
- **THEN** the entry has the newest version `3.0` and the request `old >=2.0`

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
