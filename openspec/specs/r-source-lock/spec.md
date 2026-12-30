# r-source-lock Specification

## Purpose
Defines `r-lock.json`, the committed lock of the R packages that the catalog builds, the command `inflexa-r-recipes lock` that writes it, and how `inflexa-r-recipes generate` and `inflexa-catalog check-r-sources` use it.

## Requirements

### Requirement: The lock has one row for each package of the closure
`r-lock.json` SHALL hold the Bioconductor release and one row for each R package of the closure of `r-sources.toml`, in name order, one row for each line. A row SHALL have the name, the version as R writes it, the source, the `Depends`, `Imports`, and `LinkingTo` packages with their constraints, and `published`. The source SHALL be `cran`, `bioc`, `data/annotation`, or `data/experiment` with a sha256, or the `[[github]]` or `[[git]]` entry of `r-sources.toml`. A row SHALL hold no URL of an archive.

#### Scenario: An unknown or absent field is refused
- **WHEN** a row has an unknown field, or has no `published` field
- **THEN** each command that reads the lock fails and names the file

### Requirement: The check makes sure that the lock agrees with the sources
`inflexa-catalog check-r-sources` SHALL read `r-sources.toml` and `r-lock.json` with no network and fail when they do not agree. `generate --sources` SHALL do the same check before it reads the network, and `lock` SHALL do it before it writes. The error SHALL name each problem and the command that corrects the lock.

#### Scenario: The committed files agree
- **WHEN** `check-r-sources` runs on the committed files
- **THEN** it exits with code `0`

#### Scenario: A root without a row is refused
- **WHEN** `r-sources.toml` names a package that has no row, or whose row has a source of another section
- **THEN** the check fails and names the package

#### Scenario: A git row without an entry is refused
- **WHEN** a `github` or `git` row is not equal to an entry of `r-sources.toml`, or an entry has no row
- **THEN** the check fails and names the repository

#### Scenario: A dependency without a row is refused
- **WHEN** a row needs a package that has no row and is not a base package of R
- **THEN** the check fails and names the dependency and the package that needs it

#### Scenario: A row that nothing needs is refused
- **WHEN** a row is not a root and no root reaches it
- **THEN** the check fails and names the package

#### Scenario: A constraint that the lock does not satisfy is refused
- **WHEN** a row needs `Rcpp >=2.0` and the row of `Rcpp` has the version `1.1.2`
- **THEN** the check fails and names the two packages, the constraint, and the version

#### Scenario: Two rows of one name are refused
- **WHEN** two rows have one name without regard to case
- **THEN** the check fails and names the package

#### Scenario: Another Bioconductor release is refused
- **WHEN** the lock and `r-sources.toml` name different Bioconductor releases
- **THEN** the check fails and names the two releases

#### Scenario: A malformed pin is refused
- **WHEN** a sha256 is not 64 lowercase hexadecimal digits, or `published` names an archive outside of the two channels
- **THEN** the check fails and names the package

### Requirement: A catalog run takes each package from its row
`generate --sources` SHALL need `--lock` and SHALL write one recipe for each row, except the packages that a `--channel` has. It SHALL read no `PACKAGES` index, no default branch, and no tag. It SHALL download the source of each row, and SHALL refuse a source whose sha256, name, version, or dependencies are not those of the row.

#### Scenario: A new upstream version changes no recipe
- **WHEN** the CRAN index has a newer version of a locked package, or answers HTTP 500
- **THEN** the recipes are equal to those of the run before, and the run did not request an index

#### Scenario: Different bytes stop the run
- **WHEN** the first URL of a locked source gives an archive with another sha256, also when the archive URL has the correct bytes
- **THEN** the run fails with exit code `2`, names the package and the two sha256 values, and writes no recipe

#### Scenario: A source that left its first URL comes from the archive URL
- **WHEN** the first URL of a locked CRAN or Bioconductor software package answers HTTP 404 and the `Archive/` folder has the archive
- **THEN** the run succeeds, and the recipe is equal to the recipe with the first URL available

#### Scenario: A source that is nowhere stops the run
- **WHEN** each URL of a locked source answers HTTP 404
- **THEN** the run fails with exit code `2`, names the package, and writes no recipe

#### Scenario: A row that does not agree with its source is refused
- **WHEN** the dependencies or the version of a row differ from the `DESCRIPTION` of its archive or of its git commit
- **THEN** the run fails with exit code `2` and names the package and the field

#### Scenario: A catalog run without the lock is a usage error
- **WHEN** `generate --sources` runs without `--lock`, or with an ad hoc root
- **THEN** the command exits with code `2` before it reads the network

### Requirement: The builder finds a source that moved to the archive
The source cache of a build SHALL also try the `Archive/` URL of a Bioconductor software package when the URL of the recipe does not give the archive, and SHALL accept only the sha256 of the recipe.

#### Scenario: The builder uses the archive of Bioconductor
- **WHEN** a recipe names a Bioconductor software archive that is only in the `Archive/` folder
- **THEN** the source cache has the archive with the sha256 of the recipe

### Requirement: The lock command adds what is absent and keeps each other row
`inflexa-r-recipes lock` SHALL be the only writer of `r-lock.json`. It SHALL keep each row that agrees with `r-sources.toml` byte for byte, SHALL resolve the absent packages in the live indexes, and SHALL drop the rows that no root reaches. A failure SHALL leave the file as it was. The report SHALL name each added, moved, and removed package.

#### Scenario: An added package changes only its own row and its new dependencies
- **WHEN** a person adds a root to `r-sources.toml`, and a locked package has a newer upstream version
- **THEN** the lock gets the row of the root and the rows of its new dependencies, and no other line changes

#### Scenario: A deleted package keeps its row
- **WHEN** no index has a locked package any more
- **THEN** `lock` keeps its row

#### Scenario: A locked name hides the live records of that name
- **WHEN** a Bioconductor package is locked, and CRAN gets a package with the same name
- **THEN** `lock` keeps the row

#### Scenario: A removed root drops its rows
- **WHEN** a person removes a root from `r-sources.toml`
- **THEN** the lock has no row for it and for the packages that only it needs

#### Scenario: A changed entry replaces its row
- **WHEN** a person changes the commit of a `[[github]]` entry, or removes the entry of a package that another package needs
- **THEN** `lock` makes the row again from the new entry, or from the index

#### Scenario: A new Bioconductor release makes the Bioconductor rows again
- **WHEN** `bioconductor` in `r-sources.toml` changes
- **THEN** `lock` makes each Bioconductor row again from the indexes of the new release and keeps each CRAN row that no requirement moves

#### Scenario: A failure changes no file
- **WHEN** the source archive of an added package is absent
- **THEN** `lock` fails and names the package, and `r-lock.json` has its old bytes

### Requirement: A row moves only with a request or a requirement
`lock` SHALL move a locked package without a request only when a package of the closure has a constraint that the locked version does not satisfy. It SHALL move only that package, and the report SHALL give the old version, the new version, and the requirement. When the newest version does not satisfy the constraint, or a `[[github]]` or `[[git]]` entry pins the package, `lock` SHALL fail and name the constraint.

#### Scenario: A requirement moves one locked package
- **WHEN** a new package needs `>=2.0` of a package that is locked at `1.0`, and CRAN has `2.0`
- **THEN** the row of that package has `2.0`, each other row stays, and the report names the two versions and the requirement

#### Scenario: A constraint that no version satisfies stops the command
- **WHEN** a package of the closure needs `<1.0` of a package, and the locked and the newest version are higher
- **THEN** `lock` fails with exit code `2`, names the requirement, and changes no file

#### Scenario: A package that leaves the closure moves no row
- **WHEN** `lib` needs `>=2.0` of a package that is locked at `1.0`, and `lib` is not in the final closure
- **THEN** the row of that package stays, and the report does not name it

#### Scenario: Two rows that agree only with each other
- **WHEN** a package moves two rows and then leaves the closure in the same command, and the old version of each row does not permit the new version of the other one
- **THEN** the two rows can stay moved, the report names each of them and tells to restore the lines from git together, and `lock` keeps the two old lines when a person restores them

#### Scenario: A requirement does not move a pinned commit
- **WHEN** a new package needs `>=2.0` of a package that a `[[github]]` entry pins at `1.0`, and CRAN has a newer version
- **THEN** `lock` fails with exit code `2`, names the requirement and the version of the commit, and changes no file

#### Scenario: An update moves only the named packages
- **WHEN** two locked packages have newer versions and `lock --update <one of them>` runs
- **THEN** only the row of the named package changes, with the newest published recipe

#### Scenario: An update of all moves each package
- **WHEN** `lock --update-all` runs
- **THEN** each row is made again from the live indexes and the entries

#### Scenario: An update of an unknown package is a usage error
- **WHEN** `lock --update <name>` names a package that has no row
- **THEN** the command exits with code `2` before it reads the network

### Requirement: Only the sources file selects the commit of a repository
`lock` SHALL take code from a git repository only at a commit that `r-sources.toml` names. When only the `Remotes:` field of a package gives an absent dependency, `lock` SHALL fail and give the `[[github]]` lines to add. `lock` SHALL refuse a new or changed `[[github]]` entry whose `tag` does not resolve to its `commit`.

#### Scenario: A package of Remotes needs an entry
- **WHEN** a dependency is in no index, and the `Remotes:` field of a package names a repository that has it
- **THEN** `lock` fails with exit code `2`, gives the repository, the commit, and the subfolder when the entry has one, as a `[[github]]` entry, and changes no file

### Requirement: A user install keeps the locked versions
`generate` with ad hoc roots and `--lock` SHALL resolve each locked package from its row and each other package from the live indexes, SHALL write a recipe only for a package that takes no row, and SHALL not write the lock. A locked package that a new package needs in another version SHALL move as in `lock`: it gets a recipe from the index, and the report names it. A `--github` root SHALL win over the row of the same name. A run that succeeds without `--lock` SHALL succeed with it, unless an import of a `NAMESPACE` or a repair needs a package that only the lock has: when the closure does not resolve with the locked packages, the run SHALL move the locked packages that prevent it, and the report SHALL name them. A locked package that no other source has SHALL keep its version, and so SHALL one whose newest version needs a package that no source has, and each locked package that agrees only with one of these. When a package that has no other version disagrees with one of these, the run SHALL fail with exit code `2`, and SHALL name the requirement and why the locked version stays.

#### Scenario: A dependency keeps its locked version
- **WHEN** `generate --cran new --lock r-lock.json` runs, `new` needs a locked package, and CRAN has a newer version of the locked package
- **THEN** the run writes the recipe of `new` and no recipe of the locked package

#### Scenario: A new compiled package and its new dependencies get recipes
- **WHEN** the root is compiled and needs a package that has no row
- **THEN** the run writes a recipe for each of the two

#### Scenario: A requirement of a user package moves a locked package
- **WHEN** the root needs `>=2.0` of a package that is locked at `1.0`
- **THEN** the run writes the recipe of version `2.0`, and the report names the package, the two versions, and the requirement

#### Scenario: An install that works without the lock works with it
- **WHEN** only the `Remotes:` field of the root or of a locked package gives the version that the root needs, or a locked package forbids the version that the root needs, or CRAN archived a locked root, or no live version satisfies a constraint between two packages that have no row
- **THEN** the run writes the recipes as it does without `--lock`, but no recipe for a locked package that the closure accepts at its locked version

#### Scenario: A dependency that only the lock has
- **WHEN** a new package needs `gone`, which only the lock has, and the closure does not resolve with another locked package, also when a repair gives `gone`
- **THEN** `gone` keeps its version, and only the packages that prevent the closure move

#### Scenario: A dependency that only the lock has needs another version
- **WHEN** `gone`, which only the lock has, needs `dep (< 2.0)`, and a new package needs `dep (>= 2.0)`
- **THEN** the run fails with exit code `2`, names the requirement of each of the two packages, and writes no recipe

#### Scenario: A new version needs a package that no source has
- **WHEN** the newest version of a locked package needs a package that no source has, and the closure does not resolve with another locked package
- **THEN** the locked package keeps its version, and the run fails only when a package that has no other version disagrees with it

#### Scenario: A locked root does not need the CRAN archive
- **WHEN** `generate --cran old --lock r-lock.json` runs, `old` has a row, and CRAN archived `old`
- **THEN** the run takes the row and does not read the archive

#### Scenario: An ad hoc run never writes the lock
- **WHEN** an ad hoc run with `--lock` succeeds
- **THEN** the bytes of the lock are the same

### Requirement: The lock pins each published recipe
The `published` field of a compiled package SHALL hold the `url` and the `sha256` of the published archive, or `null` when no usable recipe is published. It SHALL be `null` for a noarch package and for `V8`. Only a `.conda` archive of the subdirs `linux-64` and `noarch` of conda-forge and bioconda at `https://conda.anaconda.org` SHALL be accepted. A new row SHALL pin the newest published version, and conda-forge SHALL win for the same version.

#### Scenario: A published sha256 that disagrees fails the run
- **WHEN** the published archive has another sha256 than its row
- **THEN** the generator fails with exit code `2`, names the package, and writes no recipe

#### Scenario: A published archive of another package is refused
- **WHEN** the row of `any` pins an archive whose `info/index.json` has the name `r-other`
- **THEN** the generator fails with exit code `2` and names the two packages

#### Scenario: The newest published version wins
- **WHEN** a new package is on bioconda with version `2.0` and on conda-forge with version `1.0`
- **THEN** its row pins the archive of bioconda, and for the same version on both channels the archive of conda-forge

#### Scenario: A published archive without a usable recipe gives null
- **WHEN** the newest archive has no `meta.yaml.template`, or its recipe has `outputs`
- **THEN** `published` is `null`, and the report names the package and the reason
