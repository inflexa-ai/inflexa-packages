## MODIFIED Requirements

### Requirement: A correction of a public package has a higher build number
`corrections.toml` SHALL be the only source of the build number of a package. Each row SHALL give the conda name in `package`, the `version`, the `build` number, which is 1 or higher, and a `reason` that is not empty. The `reason` SHALL be one line of 500 characters at most, without a control character, a format character, or a separator of lines. A row can name in `dependents` the packages that compile the code of this package and build again. It can have `defective = true` (see "The channel marks a defective build"). A package without a row for its version SHALL have the build number 0. A package SHALL have one row at most.

`inflexa-catalog check-corrections` SHALL compare the rows with `r-lock.json` and `python-recipes/`, with no network. It SHALL fail and name the package when:

- the catalog does not have the package, or has another version of it
- an R package has the corrected package in `LinkingTo`, and the row of the corrected package has no `dependents`. A row of the R package is not sufficient, because it can be from an earlier correction
- `dependents` names a package without a row, or a package that does not have the corrected one in `LinkingTo`
- a recipe of `python-recipes/` has another build number than `corrections.toml` gives

With `--base <checkout of the base commit>`, `check-corrections` SHALL also compare the inputs of each package with the ones of the base: the source and the published recipe of its row in `r-lock.json`, the patch `<name>.patch` of the generator, and each file of the folder in `python-recipes/`. It SHALL fail and name each package that has other inputs, the version of the base, and a build number that is not higher than the one of the base. When the source of an R package changed, the error SHALL also tell that a public package needs a new version. `check-corrections` SHALL also fail, with and without `--base`, when a patch of the generator in the repository has the name of no package of `r-lock.json`. `ci.yml` SHALL run it in each pull request, with the first parent of the merge commit as the base.

The test suite SHALL run `check-corrections` on the files of the repository, and `packages.yml` SHALL run it before `generate`. A correction SHALL go beside the published archive, SHALL change no published file, and SHALL build no package without a row. When a build has the file name of a published archive with another build number, `verify-built-conda` SHALL fail, because the published archive must not take the place of the correction.

`scripts/acceptance/base.sh` SHALL give pixi no locked archive of the channel that the suite examines. Then the suite examines the correction and not the old build.

#### Scenario: A correction goes beside the published archive
- **WHEN** a package is public with the build number 0, and its recipe gets the build number 1 with the same version
- **THEN** the run builds only this package, the index has the two archives, and the stored bytes of the first archive and of its source do not change

#### Scenario: A new solve takes the correction, and an old lock does not
- **WHEN** the channel has the build numbers 0 and 1 of one version, and the dependencies of the correction solve
- **THEN** a solve without a base and without a lock installs the build number 1, an update of the package in an old lock gives the build number 1, and an install from a lock of the build number 0 installs the build number 0

#### Scenario: A row that does not fit the catalog
- **WHEN** `corrections.toml` has a row for an unknown package, for a version that the catalog does not have, with the build number 0, or without a reason, or with a reason of more than one line or of more than 500 characters, or with a malformed version, or two rows for one package
- **THEN** `check-corrections` exits non-zero and names the package or the absent field

#### Scenario: A package that others compile into their code
- **WHEN** a row corrects a package that is in `LinkingTo` of two R packages, and the row has no `dependents`
- **THEN** `check-corrections` exits non-zero and names the two packages, also when one of them has a row

#### Scenario: A dependent that builds again has a row
- **WHEN** `dependents` names a package that has no row, or a package that does not compile the code of the corrected one
- **THEN** `check-corrections` exits non-zero and names the two packages

#### Scenario: The acceptance suite after a promotion
- **WHEN** `pixi.lock` names the build number 0 of a package from the production channel, and the channel has the build number 1 too
- **THEN** the lock that `base.sh` gives to pixi names no archive of the production channel, and each other archive of `pixi.lock`

#### Scenario: A build with the file name of a published archive
- **WHEN** the channel has an archive with the build number 0, and a build of a recipe with the build number 1 has the same file name, also when the channel has another archive of this version with the build number 1
- **THEN** `verify-built-conda` exits non-zero, and names the file and the two numbers

#### Scenario: A Python recipe and its row have different numbers
- **WHEN** the recipe of a Python package has the build number 1 and no row, or a row with 1 and the build number 0
- **THEN** `check-corrections` exits non-zero, and names the package and the two numbers

#### Scenario: A build number that goes down
- **WHEN** a recipe has a lower build number than the channel has for this version in one of the subdirs
- **THEN** the run stops before a build, and names the package, the version, and the two numbers

#### Scenario: A changed recipe with the same number
- **WHEN** a pull request changes the source or the published recipe of a row, the patch, or a file of the recipe folder of a package, and the package keeps its version and its build number
- **THEN** `check-corrections --base` exits non-zero, and names the package, the version, and the number

#### Scenario: A changed recipe with a higher number
- **WHEN** the pull request also raises the build number of the package
- **THEN** `check-corrections --base` passes

#### Scenario: A new version
- **WHEN** the inputs of a package changed together with its version, or the base does not have the package
- **THEN** `check-corrections --base` passes with the build number 0

#### Scenario: A patch for no package
- **WHEN** the repository has `<name>.patch` of the generator, and `r-lock.json` has no package with this name
- **THEN** `check-corrections` exits non-zero and names the package. A pull request that deletes such a patch of the base passes
