## ADDED Requirements

### Requirement: An install names each package of the base that changes its version
The text report of `install lock` SHALL give one line for each move of `solve`, with the text of the line of `solve`: the two versions, the two sources when they differ, and the requests of `needed_by`. `install lock` SHALL write the warning of each move to stderr.

#### Scenario: An install replaces a wheel of the base
- **WHEN** an install requests a conda package that brings a lower major version of a package that the base has as a wheel
- **THEN** `install lock` exits `0`, the report has a line with the two versions, the source `conda`, and the request, stderr has the warning, and the entry of `moved` in the JSON result has it too
