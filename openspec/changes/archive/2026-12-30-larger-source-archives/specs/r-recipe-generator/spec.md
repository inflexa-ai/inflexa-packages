## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION`, the files that a published patch or the patch of an override names, and, in a source archive, the C and C++ files below `src`, of which it reads the names in `#include` in the first 4 MiB of each file. Of the rest of the tree it asks only for the paths, and whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 8 GiB unpacked, the limit of an unpacked package. A source archive that a patch changes SHALL unpack to at most 1 GiB, because an install has this tree in memory. A source archive over 1 GiB before the unpack SHALL stop at that limit. The error SHALL name the limit that stopped the run. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` stays until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. `rattler-build` renders each string of the recipe as a template on the build host. Thus a `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, except `Title` and `Description`: in these two fields, which are text for a person, the generator SHALL put a space between the two characters of each delimiter, so that no delimiter stays. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

#### Scenario: The indexes and the pinned sources load
- **WHEN** `inflexa-r-recipes lock` runs with no `r-lock.json`
- **THEN** it reads the CRAN and the three Bioconductor `PACKAGES` files, reads the `DESCRIPTION` of each `[[github]]` entry at `commit` through the GitHub contents API, and reads the `DESCRIPTION` of each `[[git]]` entry at `commit` with a shallow git fetch, and the `Package` field of each `[[git]]` `DESCRIPTION` equals the `name` of the entry

#### Scenario: A malformed record is refused with its position
- **WHEN** a `PACKAGES` file or a `DESCRIPTION` file has a record without `Package`, without `Version`, or with a dependency field that does not parse
- **THEN** the generator fails with exit code `2`, names the file and the record, and writes no recipe, also when the `DESCRIPTION` is in a source archive of the closure

#### Scenario: A `DESCRIPTION` that holds a template delimiter is refused
- **WHEN** a `DESCRIPTION` of a GitHub source or of a source archive holds `{{`, `{%`, or `{#` in a field other than `Title` and `Description`
- **THEN** the generator fails with exit code `2`, names the file, the record, and the field, and writes no recipe

#### Scenario: A git source over the limit fails the run
- **WHEN** the `DESCRIPTION` of a `[[git]]` source is larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the entry, `DESCRIPTION`, and the limit

#### Scenario: An archive document over the limit fails the run
- **WHEN** the `DESCRIPTION` of a source archive of the closure, or a license file that the generator reads from it, is larger than 4 MiB
- **THEN** the generator fails with exit code `2`, names the package, the file, and the limit, and writes no recipe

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

#### Scenario: A template delimiter in the Title or the Description is plain text
- **WHEN** the `DESCRIPTION` of `whisker` has `Title: {{mustache}} for R, Logicless Templating`
- **THEN** the run succeeds, and the recipe has the summary `{ {mustache}} for R, Logicless Templating`

#### Scenario: A source archive that unpacks to more than 1 GiB
- **WHEN** a source archive has 318 MiB and unpacks to 1.33 GiB, as `reactome.db` does
- **THEN** the generator writes its recipe

#### Scenario: A source archive over the unpacked limit
- **WHEN** a source archive unpacks to more than 8 GiB, also with bytes after the end marker of the tar
- **THEN** the generator fails with exit code `2`, writes no recipe, and the message says that the package unpacks to more than 8 GiB

#### Scenario: A source that a patch changes is too large for the patch
- **WHEN** a source archive unpacks to more than 1 GiB, and the catalog has a patch for the package
- **THEN** a run for the catalog fails with exit code `2`, a run for a user writes the recipe without the patch and a note, and each of the two texts says that the source unpacks to more than 1 GiB

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. It SHALL have `request`: the text of the argument of that flag, unchanged, or null when `root` is null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, `unmapped`, the rules of its `SystemRequirements` with no counterpart, `repairs`, the values of `--repair` that it took, and `from_published`, the files of the recipe directory that the published script names and the patches. The document SHALL have `libraries`: for each rule of the table with a library, the headers, the names of `-l`, and the modules of `pkg-config` that its packages have. A header that only another package has SHALL not be there, also when an include of it shows that a source needs the library. The document SHALL have `known`, the conda name of each R package of the indexes that the run read and of `--lock`, and `reasons`, why each rule of an `unmapped` has no package. A package with a recipe SHALL also have `libraries`, the rules whose packages its recipe has in `host`. It SHALL have `unpacked`, the bytes of its unpacked source archive, or null when the source is a git tree. Without `--json`, stdout SHALL not change.

#### Scenario: A GitHub root has the name of its DESCRIPTION
- **WHEN** a run gets `--github owner/Repo@<commit>` and `--json`
- **THEN** `packages` has `r-<package>` of its `DESCRIPTION` with its version, the root `github`, and the request `owner/Repo@<commit>`

#### Scenario: A root that the lock has
- **WHEN** a run gets `--cran <name>` for a package of `--lock` and `--json`
- **THEN** `packages` has the package with the version of its row, the kind `locked`, the root `cran`, and the request `<name>`

#### Scenario: The requirements of a recipe
- **WHEN** a run with `--json` writes the recipe of a compiled package with `Imports: dep (>= 1.1)`, `LinkingTo: headers`, and a requirement for CUDA
- **THEN** the package has `r-dep >=1.1` in `host` and `run`, `r-headers` in `host` only, and `cuda` in `unmapped`

#### Scenario: Two GitHub roots
- **WHEN** a run gets two `--github` roots whose packages have other names than the repositories, and `--json`
- **THEN** each package has the text of its own root in `request`

#### Scenario: The unpacked size of a source
- **WHEN** a run with `--json` writes the recipe of a package of CRAN and the recipe of a package of GitHub
- **THEN** `unpacked` of the first one is the size of its unpacked archive, and `unpacked` of the second one is null
