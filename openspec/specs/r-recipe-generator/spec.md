# r-recipe-generator Specification

## Purpose
Defines `inflexa-r-recipes`, the library and command that turn CRAN, Bioconductor `3.24`, GitHub, and git R packages into `rattler-build` `recipe.yaml` files for `conda-forge` `r-base 4.6.2`.

## Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes` SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names, parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION`: of the tree it asks only whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, SHALL stop at 1 GiB expanded, and SHALL remove the archive after the scan. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. A `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, because `rattler-build` renders each string of the recipe as a template on the build host. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

#### Scenario: The indexes and the pinned sources load
- **WHEN** `inflexa-r-recipes generate --sources r-sources.toml` runs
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

#### Scenario: Each archive is removed after its scan
- **WHEN** the closure has 6 index packages
- **THEN** at most the 4 archives in flight are on disk at one time

#### Scenario: An `MD5sum` that is not 32 hex digits is refused
- **WHEN** a `PACKAGES` record has an `MD5sum` that is not 32 hex digits, also with a continuation line
- **THEN** the generator fails with exit code `2` and names the file and the record

#### Scenario: Upstream text cannot start a line of the log
- **WHEN** an error message holds upstream text with a line break, a tab, a format character such as U+202E, or a symbol such as `€`
- **THEN** the message shows each of them as its escape (`\n`, `\t`, `\u{202e}`, `\u{20ac}`), and the text of the operator (a usage error, a TOML error of `--sources`) keeps its lines

### Requirement: The generator resolves the closure and refuses a name that two sources give
The generator SHALL resolve the closure of the roots over `Depends`, `Imports`, and `LinkingTo`, skip `R` and the base packages of `r-base`, give an explicit source (`[[github]]`, `[[git]]`) precedence over an index for a dependency of the same name, resolve a root of an index in that index alone, refuse a name that two sources give before it reads more of the second source than its `DESCRIPTION`, try at most 1000 `Remotes:` entries, and fail when a dependency is in no index and no source.

#### Scenario: The closure follows the three dependency fields
- **WHEN** the roots name packages whose `Depends`, `Imports`, and `LinkingTo` name more packages
- **THEN** the generator writes one recipe for each package of the closure, and no recipe for a package that only `Suggests` or `Enhances` names

#### Scenario: A name that two sources give is refused
- **WHEN** the `Package` field of a `[[github]]` `DESCRIPTION` or of a `Remotes:` source equals a name of `cran`, of `bioc`, of a `[[git]]` entry, of another `[[github]]` entry, or of an ad hoc root, without regard to case
- **THEN** the generator fails with exit code `2`, names the package and the two sources, reads nothing of the second source after its `DESCRIPTION`, and writes no recipe

#### Scenario: An explicit source wins over an index
- **WHEN** a package of the closure depends on a name that an index gives and that a `[[github]]` entry also gives
- **THEN** the dependency resolves to the `[[github]]` entry at its `commit`

#### Scenario: A dependency that no source gives fails the run
- **WHEN** a package of the closure depends on a name that is in no index and that no source gives
- **THEN** the generator fails with exit code `2` and names the dependency and the packages that need it

### Requirement: The generator emits noarch and architecture recipes with serde types
The generator SHALL write `recipe.yaml` through serde types and a YAML serializer. A package without compiled code (`NeedsCompilation` not `yes`, no `LinkingTo`, and no `src` entry in the package directory) SHALL get `build.noarch: generic` and no build requirement. A package with compiled code (`NeedsCompilation: yes`, a `LinkingTo` entry, or a `src` entry of any type) SHALL get one fixed build set, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, and `make`, and `dynamic_linking.rpaths` of `lib/R/lib/` and `lib/`. The generator SHALL not predict the languages or the BLAS link of a package, and SHALL add no `libblas` and no `liblapack`: `r-base` brings both into `host` and `run`. Every recipe SHALL pin `r-base ==4.6.2` in `host` and `run`, map each dependency of `Depends` and `Imports` to `r-<name>` in lowercase with its version constraint in `host` and in `run`, map a dependency that only `LinkingTo` names to `host` alone, change `-` to `_` in each version, and pin an archive source by `sha256` and a git source by `rev`. `about.license` SHALL never be empty: an R `License` field that names a file alone gives `LicenseRef-<Package>` and that file. A `+ file X` part of `License` SHALL be a plain file name, and an empty part SHALL give no license part.

#### Scenario: A package without compiled code gets a noarch recipe
- **WHEN** a package has `NeedsCompilation: no` and no `LinkingTo`
- **THEN** its recipe has `noarch: generic`, no `build` requirements, `r-base ==4.6.2` and the mapped dependencies in `host` and `run`, the `sha256` of the source, and a `script` test that loads the package

#### Scenario: A package with compiled code gets an architecture recipe
- **WHEN** a package has `NeedsCompilation: yes`
- **THEN** its recipe has no `noarch`, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, and `make` in `build`, the `rpaths`, and the same host and run dependencies

#### Scenario: A `src` entry makes a package compiled
- **WHEN** a GitHub source, a `[[git]]` source, or a source archive has a `src` entry in its package directory (a directory or a symbolic link) and no `NeedsCompilation` field or `NeedsCompilation: no`
- **THEN** its recipe has the fixed build set, and a source without `src` gets `noarch: generic`

#### Scenario: A package that links BLAS gets no BLAS requirement
- **WHEN** a source archive has `src/Makevars.in` that links `$(LAPACK_LIBS) $(BLAS_LIBS)`
- **THEN** its recipe has the fixed build set and only `r-base ==4.6.2` in `host` and `run`

#### Scenario: A package that only LinkingTo names stays in host
- **WHEN** a package has `LinkingTo: RcppEigen` and no `Imports` entry for `RcppEigen`
- **THEN** its recipe has `r-rcppeigen` in `host` and not in `run`

#### Scenario: A git source pins the commit
- **WHEN** a package comes from a `[[git]]` entry
- **THEN** its recipe has `git: <url>` and `rev: <commit>` in `source` and no `sha256`

#### Scenario: R versions map to conda versions
- **WHEN** a package has version `5-6` and depends on `coda (>= 0.13)`
- **THEN** the recipe has `version: 5_6` and `r-coda >=0.13` in `host` and `run`

#### Scenario: A license file that is not a plain file name is refused
- **WHEN** a `DESCRIPTION` has `License: MIT + file ../../.git/config`
- **THEN** the generator fails with exit code `2`, names the package and the file name, and writes no recipe

#### Scenario: An empty license field gives a named license
- **WHEN** a `DESCRIPTION` has an empty `License` field, or one with a dangling `+` or `|`
- **THEN** `about.license` is `LicenseRef-<Package>` or the named parts, never an empty string

### Requirement: SystemRequirements map to conda-forge host libraries through the rules
The generator SHALL match the `patterns` of the vendored rules of `rstudio/r-system-requirements` case-insensitively against `SystemRequirements`, add the mapped `conda-forge` packages of each matched rule to `requirements.host` (and to `build` for the build tools), and list each matched rule that has no counterpart in its report.

#### Scenario: A matched rule adds its libraries to host
- **WHEN** a package has `SystemRequirements: libxml2 (>= 2.6.3), GNU make`
- **THEN** its recipe has `libxml2` in `host` and `make` in `build`

#### Scenario: The patterns match without regard to case
- **WHEN** a package has `SystemRequirements: JAGS (>= 5.0.0)` or `CMake (>= 3.5)`
- **THEN** the rules `jags` and `cmake` match, and the recipe has `jags` in `host` and `run`, or `cmake` in `build`

#### Scenario: A rule without a conda-forge counterpart is reported
- **WHEN** a package has `SystemRequirements` that matches only rules with no `conda-forge` counterpart, such as `perl`
- **THEN** the recipe is written without a package for that rule, and the report names the package and the rule

### Requirement: r-v8 builds with the pinned static libv8 archive
For the R package `V8`, the generator SHALL add the static `libv8` archive of `jeroen/build-v8-static` release `12.4.254.21` as a second source into `.deps`, `v8-debian-11-amd64.tar.gz` with its sha256 for `linux-64` and `v8-debian-11-arm64.tar.gz` with its sha256 for `linux-aarch64`, set `V8_PKG_CFLAGS` and `V8_PKG_LIBS` to that directory as `export` lines with a quoted value at the start of `build.script`, and add no `libv8` and no `icu` requirement.

#### Scenario: V8 resolves to the static archive in the closure of an uncatalogued package
- **WHEN** the generator runs with the GitHub source `tacazares/SeedMatchR` at commit `2fc0c4fba31e7306377488ac8b4c81d6445df5e2` as a root, and the closure reaches `V8` through `gt` and `juicyjuice`
- **THEN** the recipe of `r-v8` has the V8 source with its `sha256`, the two conditional static archive sources with their sha256 values and `target_directory: .deps`, `export V8_PKG_LIBS="-L$PWD/.deps/lib -lv8_monolith"` in `build.script`, `DOWNLOAD_STATIC_LIBV8` absent, and no `libv8` and no `icu` in `host` or `run`

### Requirement: The generator skips the packages that the channel already has
When a channel is configured, the generator SHALL query its `noarch`, `linux-64`, and `linux-aarch64` repodata and skip a package whose name and version the channel has in `noarch`, or in each of `linux-64` and `linux-aarch64`. The generator SHALL compare the versions as conda versions, not as text. HTTP 404 of a subdir is an empty subdir. An error of the channel SHALL name the channel by its origin, or as `file channel`, and SHALL not show its path or its query.

#### Scenario: The channel versions compare as values
- **WHEN** the channel has `r-alpha 5.6` in `noarch` and the closure needs `alpha 5-6`
- **THEN** no `r-alpha` recipe is written, and the report names the skipped package

#### Scenario: A package that the channel has is skipped
- **WHEN** the channel has `r-jsonlite 1.8.8` in `noarch` and the closure needs `jsonlite 1.8.8`
- **THEN** no `r-jsonlite` recipe is written, and the report names the skipped package

#### Scenario: A package with another version is written
- **WHEN** the channel has `r-jsonlite 1.8.8` and the closure needs `jsonlite 2.0.0`
- **THEN** the recipe of `r-jsonlite 2.0.0` is written

#### Scenario: A package built for one architecture only is written
- **WHEN** the channel has `r-rcpp 1.1.2` for `linux-64` and not for `linux-aarch64`, and the closure needs `Rcpp 1.1.2`
- **THEN** the recipe of `r-rcpp 1.1.2` is written

#### Scenario: A channel subdir that answers 404 is empty
- **WHEN** the channel answers HTTP 404 for a subdir
- **THEN** the generator treats that subdir as empty and continues

#### Scenario: Another network error fails the run
- **WHEN** the channel `https://host/t/<token>/ch?key=<secret>` answers HTTP 500 or the connection fails
- **THEN** the generator fails with exit code `4` and names the channel as `https://host`, without the token and the secret

#### Scenario: A network error on a `Remotes:` repository fails the run
- **WHEN** a `Remotes:` repository answers HTTP 500 or the connection fails while the generator looks for a missing dependency
- **THEN** the generator fails with exit code `4` and names the repository, and a repository that does not exist is skipped

#### Scenario: A `Remotes:` entry with a ref that is not a reference gives no entry
- **WHEN** a `Remotes:` entry has a ref with an empty, `.`, or `..` segment
- **THEN** the generator reads no repository for that entry, and the dependency stays unresolved

#### Scenario: An unneeded `Remotes:` repository is read to its `DESCRIPTION` only
- **WHEN** the `DESCRIPTION` of a `Remotes:` repository gives no missing name, or is not UTF-8, or does not parse
- **THEN** the generator reads nothing more of that repository, and the run continues

#### Scenario: Too many `Remotes:` entries fail the run
- **WHEN** the GitHub packages of the closure name more than 1000 `Remotes:` entries
- **THEN** the generator fails with exit code `2`, names the count and the limit, and reads no repository

### Requirement: The command accepts roots next to the catalog
`inflexa-r-recipes generate` SHALL accept `--sources` (with no default: a run without it uses the ad hoc roots only), repeatable `--cran`, `--bioc`, and `--github owner/repo[/subdir][@ref]` roots, an optional `--channel` (an `https`, `http`, or `file` URL with no user name and no password), and `--out` (the default `recipes`). A `--cran` or `--bioc` root SHALL be a valid R package name. A `--github` repository SHALL obey the rule of the catalog for a GitHub repository, and a `--github` ref SHALL have segments of letters, digits, `-`, `_`, and `.`, with no segment that is empty, `.`, or `..`. The same rule SHALL hold for the ref of a `Remotes:` entry and for the `default_branch` of the API. A `--cran` root that the CRAN index lacks falls back to the newest archive of `https://cran.r-project.org/src/contrib/Archive/<name>/`. A `--github` ref that is not a commit SHALL resolve to the commit through the GitHub API, a root without a ref SHALL resolve through the default branch, and the recipe pins that commit. When `tag` is set on a `[[github]]` entry, `refs/tags/<tag>` SHALL resolve to `commit`. The usage errors of `--channel` SHALL not echo the URL. One function SHALL validate each argument, compare the names of the index roots with each other and with the catalog lists, and then make the `--out` directory, before the run reads the network: a run with no root or with an invalid argument SHALL fail with exit code `2` before it reads an index, and a `--out` that cannot be made SHALL fail with exit code `1` before it reads an index.

#### Scenario: A GitHub root by branch pins the commit
- **WHEN** `--github owner/repo@main` runs and `main` resolves to commit `abc…`
- **THEN** the recipe has `git: https://github.com/owner/repo` and `rev: abc…`, and the report names the resolved commit

#### Scenario: A GitHub root with a subdir enters it
- **WHEN** `--github owner/repo/pkg@main` runs
- **THEN** the generator reads `pkg/DESCRIPTION` at the resolved commit, the recipe has `git: https://github.com/owner/repo` and `rev: <commit>`, and its build script enters `pkg` before `R CMD INSTALL`

#### Scenario: A moved tag is refused
- **WHEN** a `[[github]]` entry sets `tag` and `refs/tags/<tag>` resolves to another commit than `commit`
- **THEN** the generator fails with exit code `2` and names the entry, the tag, and the two commits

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

### Requirement: The tests use recorded fixtures
The tests of the generator SHALL read recorded `PACKAGES` and `DESCRIPTION` fixtures through a fake fetch layer, and SHALL not reach CRAN, Bioconductor, or GitHub. A live test SHALL carry `#[ignore]`.

#### Scenario: The tests pass with no network
- **WHEN** `cargo test -p inflexa-r-recipes` runs on a machine without network access
- **THEN** each test passes and the live test is not run
