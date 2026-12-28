## MODIFIED Requirements

### Requirement: `install` results
`planned` SHALL have the number of the next generation, `requests` (see its requirement), and the packages to build, each with its name and version. `built` SHALL have the file names of the archives. `locked` SHALL have the environments, each with the count and the bytes of its archives in `custom-pkgs/`, and the `moved` and `dropped` lists of `solve`. `passed` of `install check` SHALL have the packages that the check loaded in each environment, the reports of `load-check`, `content`, the sha256 of the new generation, and `warnings`, the dependencies and the side parts that did not load, each with its environment, its packages, its target, its cause, and `side_part`. `side_part` SHALL be true when the target is a side part of a package that must load. `failed` SHALL be the one of `load-check`, over all environments. `activated` SHALL have the number and the path of the generation, the `warnings` of `passed`, `removed`, the requests that left with their packages that stay, `left`, the other packages that left, and `changed`, the packages with another version, archive, or source. `conflict` SHALL be the one of `solve`. The steps of `install` SHALL have one JSON Schema.

#### Scenario: Each step validates
- **WHEN** a test runs each step of an install with `--json`, and `plan` also with a conflict
- **THEN** each document validates against the schema of `install`
