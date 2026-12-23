## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION` and the files that a published patch names: of the rest of the tree it asks only whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 1 GiB expanded. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` stays until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. A `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, because `rattler-build` renders each string of the recipe as a template on the build host. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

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

### Requirement: The command accepts roots next to the catalog
`inflexa-r-recipes generate` SHALL accept `--sources` together with `--lock` for the catalog, or ad hoc roots with an optional `--lock`: repeatable `--cran`, `--bioc`, and `--github owner/repo[/subdir][@ref]` roots, an optional `--channel` (an `https`, `http`, or `file` URL with no user name and no password), and `--out` (the default `recipes`). A `--cran` or `--bioc` root SHALL be a valid R package name. A `--github` repository SHALL obey the rule of the catalog for a GitHub repository, and a `--github` ref SHALL have segments of letters, digits, `-`, `_`, and `.`, with no segment that is empty, `.`, or `..`. The same rule SHALL hold for the ref of a `Remotes:` entry and for the `default_branch` of the API. A `--cran` root that the CRAN index lacks and that has no locked version in the run falls back to the newest archive of `https://cran.r-project.org/src/contrib/Archive/<name>/`. A `--github` ref that is not a commit SHALL resolve to the commit through the GitHub API, a root without a ref SHALL resolve through the default branch, and the recipe pins that commit. When `tag` is set on a new or changed `[[github]]` entry, `lock` SHALL make sure that `refs/tags/<tag>` resolves to `commit`. The usage errors of `--channel` SHALL not echo the URL. One function SHALL validate each argument, compare the names of the index roots with each other, and then make the `--out` directory, before the run reads the network: a run with no root or with an invalid argument SHALL fail with exit code `2` before it reads an index, and a `--out` that cannot be made SHALL fail with exit code `1` before it reads an index.

#### Scenario: A GitHub root by branch pins the commit
- **WHEN** `--github owner/repo@main` runs and `main` resolves to commit `abc…`
- **THEN** the recipe has `git: https://github.com/owner/repo` and `rev: abc…`, and the report names the resolved commit

#### Scenario: A GitHub root with a subdir enters it
- **WHEN** `--github owner/repo/pkg@main` runs
- **THEN** the generator reads `pkg/DESCRIPTION` at the resolved commit, the recipe has `git: https://github.com/owner/repo` and `rev: <commit>`, and its build script enters `pkg` before `R CMD INSTALL`

#### Scenario: A moved tag is refused
- **WHEN** `lock` runs, a new `[[github]]` entry sets `tag`, and `refs/tags/<tag>` resolves to another commit than `commit`
- **THEN** `lock` fails with exit code `2` and names the entry, the tag, and the two commits

#### Scenario: An answer of the API that is not a commit SHA fails the run
- **WHEN** `--github owner/repo@main` runs and the `sha` of the answer of the API is not a commit SHA
- **THEN** the generator fails with exit code `4`, names the repository and the answer, and writes no recipe

#### Scenario: A default branch that is not a reference fails the run
- **WHEN** the `default_branch` of the answer of the API is not a ref by the rule of `--github`
- **THEN** the generator fails with exit code `4`, names the repository and the answer, and no request carries the answer

#### Scenario: An output directory that cannot be made fails before the network
- **WHEN** `--out` names a path under a file
- **THEN** the command exits with code `1`, names the path, and reads no index

#### Scenario: A refused request makes no output directory
- **WHEN** `--cran alpha --bioc Alpha` runs with an `--out` that does not exist
- **THEN** the command exits with code `2`, names the two roots, makes no `--out`, and reads no index

#### Scenario: Usage errors exit with code 2
- **WHEN** `--sources` names a file that fails `check-r-sources`, an unknown flag is passed, no root is passed, `--github` names a repository that the rule of the catalog refuses or a ref with a `..` segment, or `--channel` has another scheme than `https`, `http`, or `file`, or has a user name or a password
- **THEN** the command exits with code `2`, names the error, echoes no credential, and reads no index

### Requirement: The published recipe gives the build facts of a compiled package
conda-forge and bioconda keep the recipe of each package in `info/recipe/` of the archive. For a package that has a row in the lock with a `published` archive, the generator SHALL take the system packages of `build`, `host`, and `run`, the script with its files, the patches, and the rpaths of a compiled package from its published recipe, and SHALL add only the fixed build set. It SHALL take no R package (`r-*`, `bioconductor-*`) from the published recipe: `DESCRIPTION` SHALL be the only source of the R dependencies. The recipe SHALL run a copied script as `script: {file: build.sh}`. The generator SHALL read the `SystemRequirements` rules for a compiled package only when the package has no published recipe, and `V8`, whose override replaces the published recipe, SHALL take none. The variables of an override SHALL apply to each form of the script: as `export` lines before the commands, or as `env` next to `file`. The override of `arrow` SHALL only add `LIBARROW_BUILD=false` and `LIBARROW_BINARY=false`: the published script does not apply to our source, and without them `configure` builds or downloads its own Arrow C++ library with no error when `libarrow` does not match. A noarch package SHALL never take a published recipe. A package with no row SHALL use the rules.

#### Scenario: A published script brings its files and its rpaths
- **WHEN** the published recipe of `rjags` has `build.sh`, `patches/Makevars`, the rpath `lib/JAGS/modules-5/`, and `jags >=5.0.0,<6` in `host` and `run`
- **THEN** the recipe directory has `build.sh` and `patches/Makevars`, and the recipe has `script: {file: build.sh}`, the three rpaths, and `jags >=5.0.0,<6` in `host` and `run`

#### Scenario: The R dependencies come from DESCRIPTION
- **WHEN** the published recipe lists `r-coda >=0.10-1` and `bioconductor-old`, and `DESCRIPTION` has `Depends: coda (>= 0.13)`
- **THEN** the recipe has `r-coda >=0.13` and no `bioconductor-old`

#### Scenario: arrow takes no other C++ library
- **WHEN** the published recipe of `arrow` builds the Apache source tree and has `libarrow {{ version }}` in `host`
- **THEN** the recipe has `libarrow 26.0.1.*` in `host`, and its script is `export LIBARROW_BUILD="false"`, `export LIBARROW_BINARY="false"`, and then `R CMD INSTALL --build .`

#### Scenario: The variables of an override reach a published script
- **WHEN** the published source of `arrow` is its R source archive, thus its `build.sh` applies
- **THEN** the recipe has `script: {file: build.sh, env: {LIBARROW_BUILD: "false", LIBARROW_BINARY: "false"}}`

#### Scenario: A noarch package takes no published recipe
- **WHEN** the row of a package without compiled code has a `published` archive
- **THEN** the generator does not read the published archive, and the recipe has `R CMD INSTALL --build .` as its script

#### Scenario: A package without a published recipe uses the rules
- **WHEN** `published` of a compiled package is `null`
- **THEN** its recipe has the libraries of the `SystemRequirements` rules and `zlib` in `host`

## REMOVED Requirements

### Requirement: A committed file pins each published recipe
**Reason**: The pin is a field of the row of the package in `r-lock.json`, so that one row decides the source and the recipe of a package.
**Migration**: The requirement `The lock pins each published recipe` of `r-source-lock` takes its place. `lock --update <name>` pins a recipe again.
