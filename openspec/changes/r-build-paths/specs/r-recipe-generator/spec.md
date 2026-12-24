## ADDED Requirements

### Requirement: An object with a path of the build is computed at its first use
An object that a package computes from a folder while it installs holds a path of the build machine. The generator SHALL correct such a package with a patch of its own source, which changes the assignment of the object to a `delayedAssign`. The patch SHALL be a file of the generator in the table of overrides, by the name of the package. The generator SHALL write it into the recipe directory as `compute-at-first-use.patch`, and SHALL list it after the patches of the published recipe. The packages are `Azimuth` (`AzimuthUI`), `RcppParallel` (`TBB_LIB`, `TBB_INC`), `infercnv` (`pargs`), and `processx` (`client`).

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

## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION` and the files that a published patch or the patch of an override names: of the rest of the tree it asks only whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 1 GiB expanded. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` stays until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. A `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, because `rattler-build` renders each string of the recipe as a template on the build host. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

#### Scenario: The indexes and the pinned sources load
- **WHEN** `inflexa-r-recipes lock` runs with no `r-lock.json`
- **THEN** it reads the CRAN and the three Bioconductor `PACKAGES` files, reads the `DESCRIPTION` of each `[[github]]` entry at `commit` through the GitHub contents API, and reads the `DESCRIPTION` of each `[[git]]` entry at `commit` with a shallow git fetch, and the `Package` field of each `[[git]]` `DESCRIPTION` equals the `name` of the entry

#### Scenario: A malformed record is refused with its position
- **WHEN** a `PACKAGES` file or a `DESCRIPTION` file has a record without `Package`, without `Version`, or with a dependency field that does not parse
- **THEN** the generator fails with exit code `2`, names the file and the record, and writes no recipe, also when the `DESCRIPTION` is in a source archive of the closure

#### Scenario: A `DESCRIPTION` that holds a template delimiter is refused
- **WHEN** a `DESCRIPTION` of a GitHub source or of a source archive holds `{{`, `{%`, or `{#` in a field
- **THEN** the generator fails with exit code `2`, names the file, the record, and the field, and writes no recipe

#### Scenario: A git source over the limit fails the run
- **WHEN** the `DESCRIPTION` of a `[[git]]` source is larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the entry, and names the limit

#### Scenario: An archive document over the limit fails the run
- **WHEN** the `DESCRIPTION` of a source archive of the closure is larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the package and the limit, and writes no recipe

#### Scenario: A record of an archive over the limit fails the run
- **WHEN** a source archive holds a PAX record, a GNU long name, or a GNU long link larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the package and the limit, and writes no recipe

#### Scenario: A sparse entry of an archive is refused
- **WHEN** a source archive holds a GNU sparse entry
- **THEN** the generator fails with exit code `2` and names the file under the archive URL

#### Scenario: A record of an archive at the limit passes
- **WHEN** a source archive holds a GNU long name of exactly 4 MiB that names `pkg/src/...` for the next entry
- **THEN** the generator writes an architecture recipe for the package

#### Scenario: A path form does not hide `src`
- **WHEN** a source archive names a file `pkg/./src/x.c`, `./pkg/src/x.c`, or `pkg//src/x.c`, and the record has `NeedsCompilation: no`
- **THEN** the recipe has the fixed build set of a compiled package

#### Scenario: The scan reads each gzip member
- **WHEN** a source archive is two gzip members, and the second member holds `src/x.c`
- **THEN** the recipe has the fixed build set of a compiled package

#### Scenario: A global record named `DESCRIPTION` does not replace the file
- **WHEN** a source archive holds the regular file `pkg/DESCRIPTION` and then a PAX global record named `pkg/DESCRIPTION`
- **THEN** the generator reads the regular file and writes the recipe

#### Scenario: The first failure stops the downloads
- **WHEN** the download of each archive of a closure of 6 index packages fails
- **THEN** the generator fails, no more archives than the 4 downloads in flight are requested, and no recipe is written

#### Scenario: Each archive is removed when its package is done
- **WHEN** the closure has 6 index packages, with or without a published recipe
- **THEN** at most the archives of the 4 packages in flight are on disk at one time

#### Scenario: Other dependencies in the index than in the archive fail the run
- **WHEN** the `PACKAGES` record of a package has `Imports: dep`, and the `DESCRIPTION` of its archive has `Imports: dep (>= 1.0)`
- **THEN** the generator fails with exit code `2`, names the package and `Imports`, and writes no recipe

#### Scenario: An `MD5sum` that is not 32 hex digits is refused
- **WHEN** a `PACKAGES` record has an `MD5sum` that is not 32 hex digits, also with a continuation line
- **THEN** the generator fails with exit code `2` and names the file and the record

#### Scenario: Upstream text cannot start a line of the log
- **WHEN** an error message holds upstream text with a line break, a tab, a format character such as U+202E, or a symbol such as `€`
- **THEN** the message shows each of them as its escape (`\n`, `\t`, `\u{202e}`, `\u{20ac}`), and the text of the operator (a usage error, a TOML error of `--sources`) keeps its lines
