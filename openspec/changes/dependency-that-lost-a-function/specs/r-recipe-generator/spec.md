## ADDED Requirements

### Requirement: A dependency that lost a function gets an older version
In a run for a user, the generator SHALL compare the names of `importFrom` in the `NAMESPACE` of each package that gets a recipe with the exports of the newest version of each dependency of CRAN that gets a recipe. A name is lost when an import that is not below `if` takes it, and the newest version of the dependency certainly does not export it. This is certain only when the `NAMESPACE` of the dependency has each of these properties:

- The generator can read it: it is UTF-8 text of at most 4 MiB, with the directives that R knows and at most 10000 arguments.
- It has no pattern, no argument that is not a plain name, and no name of more than 100 bytes.
- The name is in no `export`, `exportMethods`, `exportClass`, or `exportClasses`, also not below `if`.

The generator SHALL then take the newest file of the CRAN archive that has each of these properties:

- Its version is older than the newest version, and its `DESCRIPTION` has the same version as the name of the file.
- It has each lost name in an `export` or an `exportMethods` that is not below `if`.
- It can export each other name that the packages of the run import from it.
- It satisfies each constraint of the packages that get a recipe.

The generator SHALL read at most 10 files for one dependency, and SHALL look for an older version of at most 10 dependencies in one run, one time for each. A file that is no R package, or that is over a limit, SHALL give no version. A failure of the network SHALL stop the run with exit code `4`.

The recipe of each package that imports a lost name SHALL require at most the older version of the dependency. An older version can change the packages of the run. Thus the generator SHALL compare the names again with the packages that the older versions give. It SHALL go back to the newest version when no package imports a lost name any more, when the older version does not have a name, or when the older version and the packages of the run do not agree. When a run with an older version fails, but not with the network or the disk, the generator SHALL run again without an older version.

Without an older version, the generator SHALL keep the newest one, and SHALL also keep it when `--cran` names the dependency. In each case the report SHALL have the package, the dependency, its newest version, the older version if the run has one, and the lost names, at most 5 and the count of the others. A dependency of Bioconductor or of GitHub, and one that keeps its row of the lock, SHALL keep its version. A run for the catalog SHALL take no older version.

#### Scenario: The newest version of a dependency lost a function
- **WHEN** a package has `importFrom(rvest, "%>%")`, `rvest` 1.1.0 does not export `%>%`, and 1.0.5 in the CRAN archive exports it
- **THEN** the run writes the recipe of `rvest` 1.0.5, the package has `r-rvest <=1.0.5` in `host` and `run`, and the report says that the package imports `%>%`, that `r-rvest` 1.1.0 does not export it, and that the install takes 1.0.5

#### Scenario: It is not certain that a name is absent
- **WHEN** the newest version has `exportPattern`, exports the name below `if`, has more than 10000 arguments, or has a `NAMESPACE` that the generator cannot read
- **THEN** the run takes the newest version, reads no file of the CRAN archive, and the report has no text about it

#### Scenario: No older version has the name
- **WHEN** no older version certainly exports the lost name, the older version lacks another name that a package imports from it, or a constraint of the closure excludes it
- **THEN** the run takes the newest version, and the report names the lost name

#### Scenario: A damaged archive is no older version
- **WHEN** a file of the CRAN archive is no archive, or its `DESCRIPTION` has another version than its name
- **THEN** the run takes the next older version that has the name

#### Scenario: The older version cannot be in the run
- **WHEN** the older version needs a package that no source has, or a version of a package that a locked package does not permit
- **THEN** the run succeeds with the newest version, and the report names the lost name

#### Scenario: An older version changes the packages of the run
- **WHEN** the older version of `dep` needs `helper`, which the newest one does not need, and `helper` imports a name that the newest version of `bee` lost
- **THEN** the run takes an older version of `bee` only when it has the names for each package of the run, also for `helper`, and the recipe of each one of these packages has the bound

#### Scenario: A person requests the dependency that lost a function
- **WHEN** a run gets the package and `--cran dep`, and `dep` lost a name that the package imports
- **THEN** the run takes the newest version of `dep`, and the report names the lost name

#### Scenario: The lock has the dependency that lost a function
- **WHEN** `--lock` has the dependency
- **THEN** the dependency keeps its row, and the report has no text about it

#### Scenario: A dependency that lost a function left the lock
- **WHEN** `--lock` has version 1.0 of the dependency, the package needs at least 1.1, 1.5 exports the lost name, and the newest version 2.0 does not
- **THEN** the run writes the recipe of 1.5, and `moved` says that the dependency goes from 1.0 to 1.5

#### Scenario: A dependency of Bioconductor lost a function
- **WHEN** a package imports a name that its dependency of Bioconductor does not export, and the CRAN archive has a package with the name of the dependency
- **THEN** the dependency keeps its version, and the run reads no file of the CRAN archive

#### Scenario: The catalog has a dependency that lost a function
- **WHEN** a run for the catalog has a package that imports a lost name
- **THEN** the run writes the recipes of the lock

#### Scenario: The search for an older version ends
- **WHEN** the CRAN archive has 13 older versions, and only the oldest three export the lost name
- **THEN** the run reads the 10 newest ones, and takes the newest version of CRAN

#### Scenario: Many dependencies lost a function
- **WHEN** a package imports a lost name from each of 11 dependencies, and an older version of each one has the name
- **THEN** the run takes the older version of 10 of them, and the report names the lost name of each one

#### Scenario: CRAN does not answer for an older version
- **WHEN** the listing or a file of the CRAN archive fails with HTTP 500
- **THEN** the run stops with exit code `4`

## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION`, the `NAMESPACE` of a GitHub package and the license files of a package in a run for a user, the files that a published patch or the patch of an override names, and, in a source archive, its `NAMESPACE` and the C and C++ files below `src`, of which it reads the names in `#include` in the first 4 MiB of each file. Of the rest of the tree it asks only for the paths, and whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 8 GiB unpacked, the limit of an unpacked package. A source archive that a patch changes SHALL unpack to at most 1 GiB, because an install has this tree in memory. A source archive over 1 GiB before the unpack SHALL stop at that limit. The error SHALL name the limit that stopped the run. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` stays until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. `rattler-build` renders each string of the recipe as a template on the build host. Thus a `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, except `Title` and `Description`: in these two fields, which are text for a person, the generator SHALL put a space between the two characters of each delimiter, so that no delimiter stays. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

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

### Requirement: The NAMESPACE of a GitHub package gives its undeclared imports
In a run for a user, the generator SHALL read the `NAMESPACE` of each package that comes from GitHub, one time, at the commit of the package, and in its subfolder. This is a package of `--github` or of `Remotes:`, and not a package of the lock. The package SHALL need each package that `import`, `importFrom`, `importClassFrom`, `importClassesFrom`, or `importMethodsFrom` names there and that `Depends` and `Imports` do not name, in `host` and `run`, with no version. A package of `LinkingTo` or `Suggests` is not declared for this rule. The lock, an explicit source, CRAN, or Bioconductor SHALL give the package, in this order, thus a locked package keeps its version. A package that only the lock has is a package of the lock for this rule also when the run moves other locked packages.

The generator SHALL read the text of the file and SHALL evaluate no part of it. An import below `if` SHALL add nothing, because only R knows the condition. A file that is absent SHALL add nothing. A file that has a text other than the directives that R knows, an unclosed string, a bracket without its partner, more than 50 brackets, blocks, or branches in one another, or more than 10000 arguments SHALL add nothing, also not the imports that the reader can see in it. A file over 4 MiB, or one that imports from more than 100 packages that `Depends` and `Imports` do not name, SHALL stop the run with exit code `2`, because the run keeps each name. A failure of the network SHALL stop the run with exit code `4`. Each of these errors SHALL name the file.

The report SHALL name each added package as the repair `<package>=package:<name>`. A name that no source has SHALL add nothing and SHALL not stop the run. A note SHALL give at most 5 such names of one package and the count of the others. A name of more than 100 bytes is no name of a package. A run for the catalog and `lock` SHALL not read the file, because the gate builds each package of the catalog.

#### Scenario: A GitHub package imports from a package that it does not declare
- **WHEN** `NAMESPACE` of a `--github` package has `importFrom(Plot, x)` and `importFrom(dep, y)`, `DESCRIPTION` has `Plot` only in `Suggests` and does not name `dep`, CRAN has `Plot`, and the lock has `dep`
- **THEN** its recipe has `r-plot` and `r-dep` in `host` and `run`, the run writes a recipe of `r-plot`, `dep` keeps its version of the lock, and `repairs` of the package has `package:r-dep` and `package:r-plot`

#### Scenario: A package of `Remotes:` imports from a package that it does not declare
- **WHEN** a package that only `Remotes:` gives imports from a package of another `--github` root, and does not declare it
- **THEN** its recipe has this package in `host` and `run`

#### Scenario: An import below `if`
- **WHEN** `NAMESPACE` has `if (getRversion() >= "4.0") import(maybe)`
- **THEN** the recipe does not have `r-maybe`

#### Scenario: A NAMESPACE that R does not read
- **WHEN** `NAMESPACE` has `import(Plot)`, and then `bogus()` or `export(c(x])`
- **THEN** the recipe does not have `r-plot`

#### Scenario: An import that only the lock has
- **WHEN** a `--github` package imports from `gone`, which only the lock has, and needs a version of `dep` that another locked package does not permit
- **THEN** its recipe has `r-gone`, `gone` keeps its version of the lock, and no note names `gone`

#### Scenario: No source has the package of an import
- **WHEN** `NAMESPACE` imports from `unknown.pkg`, and no source has it
- **THEN** the generator writes the recipe without it, and a note names the package and `unknown.pkg`

#### Scenario: A NAMESPACE that imports from many packages
- **WHEN** `NAMESPACE` of a `--github` package imports from 101 packages that `DESCRIPTION` does not name
- **THEN** the run fails with exit code `2` and names the file and the limit, and a file with 100 of them passes this check

#### Scenario: A NAMESPACE over the limit
- **WHEN** `NAMESPACE` of a `--github` package has more than 4 MiB
- **THEN** the run fails with exit code `2` and names the file and the limit

#### Scenario: GitHub does not answer for the NAMESPACE of a package
- **WHEN** GitHub answers HTTP 500 for the `NAMESPACE` of a `--github` package
- **THEN** the run fails with exit code `4` and names the file

#### Scenario: A run of the catalog reads no NAMESPACE
- **WHEN** `lock` and `generate --sources` run for a catalog with a `[[github]]` entry
- **THEN** no request asks for its `NAMESPACE`

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. It SHALL have `request`: the text of the argument of that flag, unchanged, or null when `root` is null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, `unmapped`, the rules of its `SystemRequirements` with no counterpart, `repairs`, the values of `--repair` that it took and each package that its `NAMESPACE` adds, in the same form, and `from_published`, the files of the recipe directory that the published script names and the patches. The document SHALL have `libraries`: for each rule of the table with a library, the headers, the names of `-l`, and the modules of `pkg-config` that its packages have. A header that only another package has SHALL not be there, also when an include of it shows that a source needs the library. The document SHALL have `known`, the conda name of each R package of the indexes that the run read and of `--lock`, and `reasons`, why each rule of an `unmapped` has no package. It SHALL have `lost_names`: for each package and each of its dependencies whose newest version lost a name, the `package`, the `dependency`, `newest`, `older`, the version that the run takes in its place or null, and `names`. `plan` makes the text from it, thus `report` SHALL not have this text. A package with a recipe SHALL also have `libraries`, the rules whose packages its recipe has in `host`. It SHALL have `unpacked`, the bytes of its unpacked source archive, or null when the source is a git tree. Without `--json`, stdout SHALL not change.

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
