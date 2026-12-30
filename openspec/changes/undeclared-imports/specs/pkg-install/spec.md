## MODIFIED Requirements

### Requirement: A project keeps its repairs
`project.toml` of the new generation SHALL have `repairs`: the ones of the active generation, and the ones of this install. Each later `plan` SHALL give them to the generator. A repair that no recipe takes SHALL be no error when it comes from the active generation. `lock` SHALL remove each repair whose package the lock of the new generation does not have, also when no request named the package. Thus a project keeps no repair of a package that only a `host` needs. `planned` and `activated` SHALL name each repair that a recipe of the install took, also the ones that the generator finds in a `NAMESPACE`. The project, the result of a failed `build`, and its message SHALL not have those: the generator finds them again in each run. When `--repair` gives the same package, the project SHALL keep this repair.

#### Scenario: A second install of the package
- **WHEN** an install repaired a package, and a later install builds the package again
- **THEN** the later install has one round, and its result names the repair

#### Scenario: A package leaves the project
- **WHEN** a package with a repair leaves the lock, because a removal names it or because no other package needs it
- **THEN** `project.toml` of the new generation does not have the repair, and a later install of the package builds without it

#### Scenario: A stored repair makes a build fail
- **WHEN** a build fails with a repair of the active generation, and no other repair is possible
- **THEN** the message names the repair and says to remove the package and to install it again

#### Scenario: A failed install stores nothing
- **WHEN** an install stops after a repair
- **THEN** `project.toml` of the active generation has no new repair

#### Scenario: A stored repair has no effect any more
- **WHEN** the active generation has a repair with a rule that the table does not have, or for a package that a channel has now
- **THEN** the install succeeds without it

#### Scenario: A package that NAMESPACE adds
- **WHEN** the generator adds `r-extra` to `r-demo` because of its `NAMESPACE`, the first build of `r-demo` misses a library, and the second one succeeds
- **THEN** `planned` and `activated` name `r-demo=package:r-extra` and the repair of the library, and `project.toml` keeps only the repair of the library
