## ADDED Requirements

### Requirement: R finds the data of PROJ
When the assembled prefix has the directories `share/proj` and `lib/R/share`, `inflexa-pkg materialize` SHALL make the symlink `lib/R/share/proj` with the target `../../../share/proj`, unless a package has that path. If a symbolic link leads `lib/R/share` to another directory, `materialize` SHALL fail and name it. PROJ looks there when R loads it through the RPATH of a package. `materialize` SHALL make no such link in another prefix.

#### Scenario: A prefix with R and PROJ
- **WHEN** `inflexa-pkg materialize` assembles an environment with `r-base` and `proj`
- **THEN** `lib/R/share/proj/proj.db` is the database in `share/proj`

#### Scenario: The share folder of R is a link
- **WHEN** a package makes `lib/R/share` a symlink to another directory, and the environment has `proj`
- **THEN** `materialize` fails, and the error names `lib/R/share`

#### Scenario: A prefix without one of them
- **WHEN** the environment has only `r-base`, or only `proj`
- **THEN** the prefix has no `lib/R/share/proj`, and `materialize` makes no folder for it

#### Scenario: A package has its own data
- **WHEN** a package of the environment has a file below `lib/R/share/proj`
- **THEN** that file stays, and `materialize` makes no link

#### Scenario: sf measures a distance in metres
- **WHEN** a user installs `sf` into a project, and measures the distance between (0, 0) and (1, 0) with `crs = 4326` with `Rscript --vanilla` in `runtime`
- **THEN** the coordinate reference system is `EPSG:4326`, and the distance is 111195 metres
