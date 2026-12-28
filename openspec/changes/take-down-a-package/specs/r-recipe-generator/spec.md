## MODIFIED Requirements

### Requirement: An object with a path of the build is computed at its first use
An object that a package computes from a folder while it installs holds a path of the build machine. The generator SHALL correct such a package with a patch of its own source, which changes the assignment of the object to a `delayedAssign`. The patch SHALL be a file of the generator in the table of overrides, by the name of the package. The generator SHALL write it into the recipe directory as `compute-at-first-use.patch`, and SHALL list it after the patches of the published recipe. The packages are `Azimuth` (`AzimuthUI`), `RcppParallel` (`TBB_LIB`, `TBB_INC`), and `processx` (`client`).

For a source archive, the generator SHALL make sure that the patch applies after the published patches, with the patcher that reads them. For a git source, it does not read the tree: `rattler-build` applies the patch.

A file of the published recipe with the same name counts as a patch that does not apply, because one of the two would be lost.

- For a package of the catalog, a patch that does not apply SHALL fail the run and name the package and the patch.
- For an ad hoc package from an archive, a patch that does not apply SHALL stay out of the recipe, and the report SHALL name the package, the patch, and the effect.
- An ad hoc package from a git source SHALL never get the patch, and the report SHALL say so, because a user can ask for each commit.

#### Scenario: The patch goes into the recipe
- **WHEN** the catalog has `RcppParallel`, and its published recipe has the patch `fix.patch`
- **THEN** the recipe lists `fix.patch` and then `compute-at-first-use.patch`, and the recipe directory has the two files

#### Scenario: The patch applies to the result of the published patches
- **WHEN** a published patch changes the lines that `compute-at-first-use.patch` changes
- **THEN** the run passes only when `compute-at-first-use.patch` applies to the changed lines

#### Scenario: A patch that does not apply stops the catalog
- **WHEN** the source of `RcppParallel` in the lock has another text where the patch changes it
- **THEN** the run fails and names `RcppParallel`, `compute-at-first-use.patch`, and the version

#### Scenario: A published file with the name of the patch
- **WHEN** the published recipe of `RcppParallel` has a file `compute-at-first-use.patch`
- **THEN** a run of the catalog fails and names the package and the file

#### Scenario: A user gets another version without the patch
- **WHEN** an ad hoc run gets a version of `RcppParallel` to which the patch does not apply
- **THEN** the recipe has no patch, and the report says that the package installs without it

#### Scenario: A user gets another commit without the patch
- **WHEN** an ad hoc run gets `Azimuth` from a commit of GitHub
- **THEN** the recipe has no patch, and the report says that the patch is for the commit of the catalog
