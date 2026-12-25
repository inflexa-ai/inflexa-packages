## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION` and the files that a published patch or the patch of an override names: of the rest of the tree it asks only whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 1 GiB expanded. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` stays until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. `rattler-build` renders each string of the recipe as a template on the build host. Thus a `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, except `Title` and `Description`: in these two fields, which are text for a person, the generator SHALL put a space between the two characters of each delimiter, so that no delimiter stays. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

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

#### Scenario: A template delimiter in the Title or the Description is plain text
- **WHEN** the `DESCRIPTION` of `whisker` has `Title: {{mustache}} for R, Logicless Templating`
- **THEN** the run succeeds, and the recipe has the summary `{ {mustache}} for R, Logicless Templating`

### Requirement: SystemRequirements map to conda-forge host libraries through the rules
For a noarch package, and for a compiled package that takes no published recipe, the generator SHALL match the `patterns` of the vendored rules of `rstudio/r-system-requirements` case-insensitively against `SystemRequirements`, add the mapped `conda-forge` packages of each matched rule to `requirements.host` (and to `build` for the build tools of a compiled package), and list each matched rule that has no counterpart in its report. When no rule matches the text, the report SHALL have the text. A library counterpart SHALL be the `conda-forge` package that holds its headers and its configuration program, such as `libxml2-devel` for `libxml2`. A library that `conda-forge` publishes in some builds without `run_exports` SHALL be listed in `run` too, such as `imagemagick`, `libglu`, and `udunits2`. A header library, such as `eigen`, SHALL be in `host` alone, and the rule `boost` SHALL map to `libboost-devel`. The rule `rust` SHALL map to the Rust compiler of `conda-forge` in `build`, the rule `xz` to `xz` in `build`, and the rule `odbc` to `unixodbc` in `host`. The rule `rust` SHALL also give `xz` in `build`, because the packages keep their crates in a `.tar.xz` file. A noarch package SHALL get no package in `build`, and a rule that gives only packages of `build` SHALL be in its report as a rule with no counterpart, because the package can call the tool at run time. The commands that the generator writes for such a recipe SHALL unset `CARGO_BUILD_TARGET` first: the compiler package sets it, and Cargo then writes the library to a folder where the package does not look. They SHALL then set `LIBRARY_PATH` to `$PREFIX/lib`, because Cargo does not read `LDFLAGS` and does not find a library of `host` when no build script gives its path. A test SHALL read a recorded copy of the `conda-forge` `run_exports.json` index (CEP 12) for `linux-64` and `linux-aarch64`, and SHALL fail when a library that a rule or the fixed host set lists in `host` alone is absent from the record or has a build of its latest version without `run_exports`. A live test with `#[ignore]` SHALL write the record from the index and fail when the record changed.

#### Scenario: A matched rule adds its libraries to host
- **WHEN** a package has `SystemRequirements: libxml2 (>= 2.6.3), GNU make`
- **THEN** its recipe has `libxml2-devel` in `host` and `make` in `build`

#### Scenario: A library without run_exports is listed in run
- **WHEN** a package has `SystemRequirements: ImageMagick++: ImageMagick-c++-devel`
- **THEN** its recipe has `imagemagick` in `host` and in `run`

#### Scenario: A library in host alone has run_exports in each build
- **WHEN** a rule maps to a library in `host` alone, and the record shows a build of the latest version of that library without `run_exports`, as for `imagemagick` 7.1.2_31
- **THEN** the test fails, names the subdir, the library, the version, and the builds, and says that the rule must list the library in `run` too

#### Scenario: The patterns match without regard to case
- **WHEN** a package has `SystemRequirements: JAGS (>= 5.0.0)` or `CMake (>= 3.5)`
- **THEN** the rules `jags` and `cmake` match, and the recipe has `jags` in `host` and `run`, or `cmake` in `build`

#### Scenario: A rule without a conda-forge counterpart is reported
- **WHEN** a package has `SystemRequirements` that matches only rules with no `conda-forge` counterpart, such as `perl`
- **THEN** the recipe is written without a package for that rule, and the report names the package and the rule

#### Scenario: A text that no rule matches
- **WHEN** a package has `SystemRequirements: CmdStan`
- **THEN** the recipe is written, and the report names the package and the text

#### Scenario: A package with Rust code
- **WHEN** a compiled package without a published recipe has `SystemRequirements: Cargo (Rust's package manager), rustc`
- **THEN** its recipe has `${{ compiler('rust') }}` and `xz` in `build` and no Rust package in `host` or `run`, its script starts with `unset CARGO_BUILD_TARGET` and `export LIBRARY_PATH="$PREFIX/lib"`, and the report has no unknown requirement of the package

#### Scenario: A noarch package that calls Cargo
- **WHEN** a noarch package, such as `rextendr`, has `SystemRequirements: Rust 'cargo'; the crate 'libR-sys' must compile without error`
- **THEN** its recipe has no `build` requirement, and the report names the package and the rule `rust`

#### Scenario: xz and ODBC without Rust
- **WHEN** a compiled package without a published recipe has `SystemRequirements: xz, ODBC driver manager`
- **THEN** its recipe has `xz` in `build`, `unixodbc` in `host`, and no Rust compiler

### Requirement: The published recipe gives the build facts of a compiled package
conda-forge and bioconda keep the recipe of each package in `info/recipe/` of the archive. For a package that has a row in the lock with a `published` archive, and for a compiled package of an ad hoc run without a row, the generator SHALL take the system packages of `build`, `host`, and `run`, the script with its files, the patches, and the rpaths of a compiled package from its published recipe, and SHALL add only the fixed build set. It SHALL take no R package (`r-*`, `bioconductor-*`) from the published recipe: `DESCRIPTION` SHALL be the only source of the R dependencies. The recipe SHALL run a copied script as `script: {file: build.sh}`. The requirements that the `SystemRequirements` rules give SHALL be in the recipe of a compiled package only when it takes no published recipe, and `V8`, whose override replaces the published recipe, SHALL take none. The variables of an override SHALL apply to each form of the script: as `export` lines before the commands, or as `env` next to `file`. The override of `arrow` SHALL only add `LIBARROW_BUILD=false` and `LIBARROW_BINARY=false`: the published script does not apply to our source, and without them `configure` builds or downloads its own Arrow C++ library with no error when `libarrow` does not match. A noarch package SHALL never take a published recipe. A package whose `SystemRequirements` match the rule `rust` SHALL never take one either: the recipe can be older than the Rust code of the package, and its script can depend on a patch that does not apply to our version. The published archive of a package without a row SHALL be the one that `lock` pins for a new row. When that archive has no usable recipe, or its recipe does not render or does not apply, the report SHALL name the package and the reason, and the package SHALL use the rules.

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

#### Scenario: An ad hoc package takes the published recipe
- **WHEN** `generate --cran sodium --lock r-lock.json` runs, `sodium` has no row, and conda-forge has `r-sodium`
- **THEN** the recipe has `libsodium` in `host`, as the published recipe has it, and the report has no unknown requirement of `sodium`

#### Scenario: The published recipe of an ad hoc package does not render
- **WHEN** the newest published recipe of an ad hoc package has a template that the closed format refuses, or a patch that does not apply to the same version
- **THEN** the run succeeds, the recipe has the libraries of the rules, and the report names the package and the reason

#### Scenario: The published archive of an ad hoc package is another one
- **WHEN** the newest published archive of an ad hoc package has another sha256 than its record in the index, or holds another package
- **THEN** the run fails with exit code `2`, names the package and the difference, and writes no recipe

#### Scenario: A package with Rust code takes no published recipe
- **WHEN** a compiled package has `SystemRequirements: Cargo (Rust's package manager), rustc`, and its published recipe has no Rust compiler (`eulerr`), has `rust` and no `xz` (`gifski`), or has a script that needs a patch for another version (`b64`)
- **THEN** its recipe has the Rust compiler and `xz` in `build`, and its script is the one of the generator

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, and `unmapped`, the rules of its `SystemRequirements` with no counterpart. Without `--json`, stdout SHALL not change.

#### Scenario: A GitHub root has the name of its DESCRIPTION
- **WHEN** a run gets `--github owner/Repo@<commit>` and `--json`
- **THEN** `packages` has `r-<package>` of its `DESCRIPTION` with its version and the root `github`

#### Scenario: A root that the lock has
- **WHEN** a run gets `--cran <name>` for a package of `--lock` and `--json`
- **THEN** `packages` has the package with the version of its row, the kind `locked`, and the root `cran`

#### Scenario: The requirements of a recipe
- **WHEN** a run with `--json` writes the recipe of a compiled package with `Imports: dep (>= 1.1)`, `LinkingTo: headers`, and a requirement for `perl`
- **THEN** the package has `r-dep >=1.1` in `host` and `run`, `r-headers` in `host` only, and `perl` in `unmapped`
