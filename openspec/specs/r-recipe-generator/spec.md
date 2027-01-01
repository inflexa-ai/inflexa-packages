# r-recipe-generator Specification

## Purpose
Defines `inflexa-r-recipes`, the library and command that turn CRAN, Bioconductor `3.24`, GitHub, and git R packages into `rattler-build` `recipe.yaml` files for `conda-forge` `r-base 4.6.2`.

## Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION`, the `NAMESPACE` of a GitHub package and the license files of a package in a run for a user, the files that a published patch or the patch of an override names, and, in a source archive, its `NAMESPACE` and the C and C++ files below `src`, of which it reads the names in `#include` in the first 4 MiB of each file. Of the rest of the tree it asks only for the paths, and whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 8 GiB unpacked, the limit of an unpacked package. A source archive that a patch changes SHALL unpack to at most 1 GiB, because an install has this tree in memory. A source archive over 1 GiB before the unpack SHALL stop at that limit. The error SHALL name the limit that stopped the run. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` and the fetched commit of a GitHub or git source stay until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 15 seconds, which is a lost connection. A `git` command that does not end in 60 seconds SHALL end the run with exit code `4`. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. `rattler-build` renders each string of the recipe as a template on the build host. Thus a `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, except `Title` and `Description`: in these two fields, which are text for a person, the generator SHALL put a space between the two characters of each delimiter, so that no delimiter stays. The generator SHALL read a GitHub and a git source with the `git` command only, and SHALL send no request to the API of a host. A `git` command SHALL ask for no password, and SHALL use no configuration, key, or password of the user, and no `GIT_` variable. A run SHALL fetch each commit of a repository one time, without its history. Only for a short commit it SHALL fetch the commits of the branches and the tags before, without their files.

#### Scenario: The indexes and the pinned sources load
- **WHEN** `inflexa-r-recipes lock` runs with no `r-lock.json`
- **THEN** it reads the CRAN and the three Bioconductor `PACKAGES` files, reads the `DESCRIPTION` of each `[[github]]` entry and each `[[git]]` entry at `commit` with a shallow git fetch, and the `Package` field of each `[[git]]` `DESCRIPTION` equals the `name` of the entry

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

### Requirement: The generator resolves the closure and refuses a name that two sources give
The generator SHALL resolve the closure of the roots over `Depends`, `Imports`, and `LinkingTo`, skip `R` and the base packages of `r-base`, give an explicit source (`[[github]]`, `[[git]]`) precedence over an index for a dependency of the same name, resolve a root of an index in that index alone, refuse a name that two sources give before it reads more of the second source than its `DESCRIPTION`, try at most 1000 `Remotes:` entries, and fail when a dependency is in no index and no source. A `Remotes:` entry SHALL have the form `owner/repo[/subdir][@ref]`, with the rules of a `--github` root. `<package>=` with the name of an R package, `github::`, or the two in each order can be in front of it, each one time. Each other form gives no source. An entry SHALL give no source when GitHub has no such repository or no such ref, or when the repository is empty. Such an entry SHALL not hide another entry of the same repository and subfolder. A run SHALL read each entry one time, and a later round SHALL take what an earlier round read. The `DESCRIPTION` files that a run reads through `Remotes:` SHALL have at most 16 MiB together. GitHub compares the name of a repository without regard to case, and thus the generator does so too.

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

#### Scenario: A `Remotes:` entry with a subfolder gives a missing dependency
- **WHEN** a dependency is in no index, and the `Remotes:` field of a GitHub package has `github::owner/repo/r`, or `<package>=github::owner/repo/r@ref`
- **THEN** the generator reads `r/DESCRIPTION` at the resolved commit, the recipe has `git: https://github.com/owner/repo` and enters `r`, and the report names `owner/repo/r` and the commit

#### Scenario: Two packages of one repository
- **WHEN** two dependencies are in no index, and two `Remotes:` entries name two subfolders of one repository
- **THEN** each one gives its package, at the commit of its own ref

#### Scenario: A `Remotes:` entry of another type gives no source
- **WHEN** a `Remotes:` entry has `gitlab::`, `bioc::`, `url::`, `git::`, `#<number>`, or `@*release`, also with `=owner/repo` at its end
- **THEN** the generator reads no repository for that entry

#### Scenario: A `Remotes:` entry names a ref that is gone
- **WHEN** the repository of one entry does not have the ref, or has no commit, and another entry, also one of the same repository and subfolder, gives the absent package
- **THEN** the generator writes the recipes

#### Scenario: A later round needs a package that an earlier round read
- **WHEN** `Remotes:` names `two` and then `one`, the root needs only `one`, and `one` needs `two`
- **THEN** the generator writes a recipe for each of the two

### Requirement: The generator emits noarch and architecture recipes with serde types
The generator SHALL write `recipe.yaml` through serde types and a YAML serializer. A package without compiled code (`NeedsCompilation` not `yes`, no `LinkingTo`, and no `src` entry in the package directory) SHALL get `build.noarch: generic` and no build requirement. A package with compiled code (`NeedsCompilation: yes`, a `LinkingTo` entry, or a `src` entry of any type) SHALL get one fixed build set, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, `pkg-config`, and `patch`, and, when it has no published recipe, one fixed host set, `zlib`, and `dynamic_linking.rpaths` of `lib/R/lib/` and `lib/`. The fixed build set SHALL hold each tool that the conda-forge build environment brings and the `provisioner` image does not, because a published recipe does not name such a tool. The generator SHALL not predict the languages or the BLAS link of a package, and SHALL add no `libblas` and no `liblapack` of its own: `r-base` brings both into `host` and `run`. `r-base` brings only the runtime `libzlib`, thus the fixed host set adds the `zlib` headers and link library. A section SHALL keep each constraint of a package, and SHALL drop only a second copy and a bare name next to a constraint. The generator SHALL write each recipe directory anew, so that no file of an earlier run stays. Every recipe SHALL pin `r-base ==4.6.2` in `host` and `run`, map each dependency of `Depends` and `Imports` to `r-<name>` in lowercase with its version constraint in `host` and in `run`, map a dependency that only `LinkingTo` names to `host` alone, change `-` to `_` in each version, and pin an archive source by `sha256` and a git source by `rev`. `about.license` SHALL never be empty. The generator SHALL split `License` into alternatives at `|`, split each alternative into parts at `+`, and join the terms of the alternatives with `OR`. A `file X` part SHALL be the word `file` and one plain file name, and the recipe SHALL ship `X`. A GitHub package in a subfolder SHALL ship the text of `X` in the subfolder, or the text of `X` at the root of the repository when the subfolder has no `X`, unless the field has an error that this requirement names. The recipe directory SHALL hold this text under a name that `rattler-build` does not read as a recipe, and the report SHALL show the same text when it shows the license files. An empty alternative SHALL give no term. An empty part of another alternative, as in `GPL-3+`, SHALL fail a run for the catalog, because an author can mean version 3 or later. Each other part SHALL map to an SPDX expression and to the license texts that `r-base` ships, through the tables of R license forms, compared without regard to white space. The SPDX id SHALL be the one of R `share/licenses/license.db` where this file has the license and `rattler-build` accepts the id, and `LicenseRef-<name>` only where SPDX has no id. Each form that ships the `LGPL-3` text SHALL also ship the `GPL-3` text, because the LGPLv3 adds permissions to the terms of the GPLv3. An alternative with a license and a file SHALL give the license alone when the license is a template (`MIT`, `BSD-2-Clause`, `BSD-3-Clause`), and `<license> AND LicenseRef-<Package>` otherwise, with parentheses around a license that has more than one SPDX term. An alternative with a file alone SHALL add no term, and a field with no term SHALL give `LicenseRef-<Package>`. A part that the table does not know, or an alternative with two licenses, SHALL fail a run for the catalog with exit code `2`, name the package and that text, and write no recipe. In a run for a user, a field with one of these errors SHALL give `LicenseRef-<Package>` as `about.license`, and the recipe SHALL ship no license file.

#### Scenario: A package without compiled code gets a noarch recipe
- **WHEN** a package has `NeedsCompilation: no` and no `LinkingTo`
- **THEN** its recipe has `noarch: generic`, no `build` requirements, `r-base ==4.6.2` and the mapped dependencies in `host` and `run`, the `sha256` of the source, and a `script` test that loads the package

#### Scenario: A package with compiled code gets an architecture recipe
- **WHEN** a package has `NeedsCompilation: yes` and no published recipe
- **THEN** its recipe has no `noarch`, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, `pkg-config`, and `patch` in `build`, the `rpaths`, the same host and run dependencies, and `zlib` in `host`

#### Scenario: A `src` entry makes a package compiled
- **WHEN** a GitHub source, a `[[git]]` source, or a source archive has a `src` entry in its package directory (a directory or a symbolic link) and no `NeedsCompilation` field or `NeedsCompilation: no`
- **THEN** its recipe has the fixed build set, and a source without `src` gets `noarch: generic`

#### Scenario: A package that links BLAS gets no BLAS requirement
- **WHEN** a source archive has `src/Makevars.in` that links `$(LAPACK_LIBS) $(BLAS_LIBS)`
- **THEN** its recipe has the fixed build set, only `r-base ==4.6.2` and `zlib` in `host`, and only `r-base ==4.6.2` in `run`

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
- **WHEN** a run gets `--sources`, and a `DESCRIPTION` has `License: MIT + file ../../.git/config`
- **THEN** the generator fails with exit code `2`, names the package and the file name, and writes no recipe

#### Scenario: An empty license field gives a named license
- **WHEN** a `DESCRIPTION` has an empty `License` field, or one with a dangling `|`
- **THEN** `about.license` is `LicenseRef-<Package>` or the named parts, never an empty string

#### Scenario: Each published constraint stays
- **WHEN** the published recipe has `make >=4.4` in `build`, and `zlib`, `zlib >=1.2`, and `zlib <2` in `host`
- **THEN** the recipe has `make >=4.4` and no bare `make` in `build`, and `zlib >=1.2` and `zlib <2` in `host`

#### Scenario: A second run leaves no file of the first run
- **WHEN** a run writes `r-any/patches/Makevars`, and the next run into the same directory has no such file
- **THEN** the recipe directory has no `patches/Makevars`

#### Scenario: A license form of R maps to its SPDX id
- **WHEN** a `DESCRIPTION` has `License: GPL (>=2)`, `License: BSL`, `License: FreeBSD | GPL-2 | file LICENSE`, or `License: MIT + file LICENSE | Unlimited`
- **THEN** `about.license` is `GPL-2.0-or-later`, `BSL-1.0`, `BSD-2-Clause-Views OR GPL-2.0-only`, or `MIT OR LicenseRef-Unlimited`

#### Scenario: A versionless GNU license maps to each version
- **WHEN** a `DESCRIPTION` has `License: GPL` or `License: LGPL`
- **THEN** `about.license` is `GPL-1.0-or-later` with the `GPL-2` and `GPL-3` texts of `r-base`, or `LGPL-2.0-or-later` with the `LGPL-2`, `LGPL-2.1`, `LGPL-3`, and `GPL-3` texts

#### Scenario: A versionless Apache License maps to version 2.0
- **WHEN** a `DESCRIPTION` has `License: Apache License`
- **THEN** `about.license` is `Apache-2.0` with the `Apache-2.0` text of `r-base`

#### Scenario: A license file restricts a license that is not a template
- **WHEN** a `DESCRIPTION` of the package `ergm` has `License: GPL-3 + file LICENSE`, `License: MIT + file LICENSE`, or `License: GPL-3 | file LICENSE`
- **THEN** `about.license` is `GPL-3.0-only AND LicenseRef-ergm`, `MIT`, or `GPL-3.0-only`, and the recipe ships `LICENSE` in each case

#### Scenario: A license form without an SPDX mapping fails the run
- **WHEN** a run gets `--sources`, and a `DESCRIPTION` has a `License` part that the table does not know, such as `License: Free for academic use`, or an alternative with two licenses, such as `License: GPL-2 + GPL-3`
- **THEN** the generator fails with exit code `2`, names the package and that text, and writes no recipe

#### Scenario: An LGPLv3 package has the text of the GPLv3
- **WHEN** a `DESCRIPTION` has `License: LGPL-3`, `License: LGPL (>= 3)`, or `License: LGPL`
- **THEN** the recipe ships the `LGPL-3` text and the `GPL-3` text of `r-base`

#### Scenario: A license file restricts each version
- **WHEN** a `DESCRIPTION` of the package `pkg` has `License: LGPL (>= 2.0, < 3) + file LICENSE`
- **THEN** `about.license` is `(LGPL-2.0-only OR LGPL-2.1-only) AND LicenseRef-pkg`

#### Scenario: A plus with nothing after it fails the run
- **WHEN** a run gets `--sources`, and a `DESCRIPTION` has `License: GPL-3+` or `License: GPL-2+ | file LICENSE`
- **THEN** the generator fails with exit code `2` and names the package and that alternative

#### Scenario: A license file that is not a plain file name in the install of a user
- **WHEN** a run gets a `--github` root and no `--sources`, and its `DESCRIPTION` has `License: GPL-3 + file ../../.git/config`
- **THEN** no part of the recipe and of the report has the content of this path, and `about.license` is `LicenseRef-<Package>`

#### Scenario: A package in a subfolder has a license file
- **WHEN** a run gets `--github owner/repo/pkg`, `pkg/DESCRIPTION` has `License: MIT + file LICENSE`, and `pkg/LICENSE` is in the repository
- **THEN** the recipe directory has this text in `license/LICENSE.txt`, and `license_file` of the recipe names it

#### Scenario: Only the root of the repository has the license file
- **WHEN** a run gets `--github owner/repo/pkg`, `pkg/DESCRIPTION` has `License: file LICENSE`, and only the root of the repository has `LICENSE`
- **THEN** the recipe ships this text, and the report shows it

### Requirement: SystemRequirements map to conda-forge host libraries through the rules
For a noarch package, and for a compiled package that takes no published recipe, the generator SHALL match the `patterns` of the vendored rules of `rstudio/r-system-requirements` case-insensitively against `SystemRequirements`, add the mapped `conda-forge` packages of each matched rule to `requirements.host` (and to `build` for the build tools of a compiled package), and list each matched rule that has no counterpart in its report, with the reason. Each vendored rule SHALL have a counterpart or a written reason, and a test SHALL fail for a rule with neither. When no rule matches the text, the report SHALL have the text. A library counterpart SHALL be the `conda-forge` package that holds its headers and its configuration program, such as `libxml2-devel` for `libxml2`. When a `.pc` file of that package names the `.pc` file of a package that no dependency brings, `host` of a compiled package SHALL have that package too, because `pkg-config` stops without it. A library that `conda-forge` publishes in some builds without `run_exports` SHALL be listed in `run` too, such as `imagemagick`, `libglu`, and `udunits2`. A header library, such as `eigen`, SHALL be in `host` alone, and the rule `boost` SHALL map to `libboost-devel`. The rule `rust` SHALL map to the Rust compiler of `conda-forge` in `build`, the rule `xz` to `xz` in `build`, and the rule `odbc` to `unixodbc` in `host`. The rule `rust` SHALL also give `xz` in `build`, because the packages keep their crates in a `.tar.xz` file. A noarch package SHALL get no package in `build`, and a rule that gives only packages of `build` SHALL be in its report as a rule with no counterpart, because the package can call the tool at run time. The commands that the generator writes for such a recipe SHALL unset `CARGO_BUILD_TARGET` first: the compiler package sets it, and Cargo then writes the library to a folder where the package does not look. They SHALL then set `LIBRARY_PATH` to `$PREFIX/lib`, because Cargo does not read `LDFLAGS` and does not find a library of `host` when no build script gives its path. A test SHALL read a recorded copy of the `conda-forge` `run_exports.json` index (CEP 12) for `linux-64` and `linux-aarch64`, and SHALL fail when a library that a rule or the fixed host set lists in `host` alone is absent from the record, except a library that the test lists as absent for one platform, or has a build of its latest version without `run_exports`. A live test with `#[ignore]` SHALL write the record from the index and fail when the record changed.

#### Scenario: A matched rule adds its libraries to host
- **WHEN** a package has `SystemRequirements: libxml2 (>= 2.6.3), GNU make`
- **THEN** its recipe has `libxml2-devel` in `host` and `make` in `build`

#### Scenario: A library whose .pc file names another package
- **WHEN** a package has `SystemRequirements: Poppler Glib interface headers and libraries`
- **THEN** `requirements.host` has `poppler`, and `expat`, `freetype`, `harfbuzz`, and `xorg-xorgproto`, whose `.pc` files `poppler-glib.pc` needs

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
- **WHEN** a package has `SystemRequirements` that matches only rules with no `conda-forge` counterpart, such as `cuda`
- **THEN** the recipe is written without a package for that rule, and the report names the package, the rule, and the reason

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

### Requirement: r-v8 builds with the pinned static libv8 archive
For the R package `V8`, the generator SHALL add the static `libv8` archive of `jeroen/build-v8-static` release `12.4.254.21` as a second source into `.deps`, `v8-debian-11-amd64.tar.gz` with its sha256 for `linux-64` and `v8-debian-11-arm64.tar.gz` with its sha256 for `linux-aarch64`, set `V8_PKG_CFLAGS` and `V8_PKG_LIBS` to that directory as `export` lines with a quoted value at the start of `build.script`, and add no `libv8` and no `icu` requirement.

#### Scenario: V8 resolves to the static archive in the closure of an uncatalogued package
- **WHEN** the generator runs with the GitHub source `tacazares/SeedMatchR` at commit `2fc0c4fba31e7306377488ac8b4c81d6445df5e2` as a root, and the closure reaches `V8` through `gt` and `juicyjuice`
- **THEN** the recipe of `r-v8` has the V8 source with its `sha256`, the two conditional static archive sources with their sha256 values and `target_directory: .deps`, `export V8_PKG_LIBS="-L$PWD/.deps/lib -lv8_monolith"` in `build.script`, `DOWNLOAD_STATIC_LIBV8` absent, and no `libv8` and no `icu` in `host` or `run`

### Requirement: The generator skips the packages that the channel already has
When a channel is configured, the generator SHALL query its `noarch`, `linux-64`, and `linux-aarch64` repodata and skip a package whose name and version the channel has in `noarch`, or in each of `linux-64` and `linux-aarch64`. The generator SHALL compare the versions as conda versions, not as text. With `--corrections <corrections.toml>`, the recipe of a package SHALL have the build number of its row, or 0 without a row for this version. Then the generator SHALL skip the package only when each of these places has this build number, and SHALL fail and name the package and the two numbers when a subdir has a higher one. Without `--corrections`, a recipe SHALL have the build number 0, and each build number of the channel SHALL be sufficient for a skip. HTTP 404 of a subdir is an empty subdir. An error of the channel SHALL name the channel by its origin, or as `file channel`, and SHALL not show its path or its query.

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

#### Scenario: Only the corrected package builds again
- **WHEN** the channel has each package of the lock with the build number 0, and `corrections.toml` has a row with the build number 1 for one of them
- **THEN** only this package gets a recipe, with the build number 1

#### Scenario: A row that is gone
- **WHEN** the channel has the build number 1 of a package on one platform or more, and `corrections.toml` has no row for it
- **THEN** the generator fails and names the package, its version, and the two numbers

#### Scenario: A run without the corrections
- **WHEN** the channel has the build numbers 0 and 1 of a version, and the generator runs without `--corrections`
- **THEN** no recipe is written for the package

### Requirement: The command accepts roots next to the catalog
`inflexa-r-recipes generate` SHALL accept `--sources` together with `--lock` for the catalog, or ad hoc roots with an optional `--lock`: repeatable `--cran`, `--bioc`, and `--github owner/repo[/subdir][@ref]` roots, an optional `--channel` (an `https`, `http`, or `file` URL with no user name and no password), and `--out` (the default `recipes`). A `--cran` or `--bioc` root SHALL be a valid R package name. A `--github` repository SHALL obey the rule of the catalog for a GitHub repository, and a `--github` ref SHALL have segments of letters, digits, `-`, `_`, and `.`, with no segment that is empty, `.`, or `..`. The same rule SHALL hold for the ref of a `Remotes:` entry. A `--cran` root that the CRAN index lacks and that has no locked version in the run falls back to the newest archive of `https://cran.r-project.org/src/contrib/Archive/<name>/`. `git ls-remote` SHALL give the commit of a `--github` ref that is not a complete commit, and of the default branch for a root without a ref, and the recipe pins that commit. The ref SHALL be the complete name of a reference, with or without `refs/`, `refs/tags/`, or `refs/heads/` in front, in the order of `git rev-parse`. A ref that starts with `refs/` SHALL be this name only. An annotated tag SHALL give the commit that it names. A ref of 7 to 39 hex digits that names no reference SHALL be the start of one commit of a branch or a tag, and 40 hex digits SHALL be a commit, also in upper case. The start of the object of an annotated tag SHALL name no commit. A repository without `DESCRIPTION` in the folder SHALL fail the run with exit code `2`. For a start that no commit of a branch or a tag has, the error SHALL ask for the 40 digits, because a commit of a pull request needs them. A repository, a ref, or a commit that is not there SHALL fail the run with exit code `2`, and a start that more than one commit has SHALL do so too. When `tag` is set on a new or changed `[[github]]` entry, `lock` SHALL make sure that `refs/tags/<tag>` resolves to `commit`. The usage errors of `--channel` SHALL not echo the URL. One function SHALL validate each argument, compare the names of the index roots with each other, and then make the `--out` directory, before the run reads the network: a run with no root or with an invalid argument SHALL fail with exit code `2` before it reads an index, and a `--out` that cannot be made SHALL fail with exit code `1` before it reads an index.

#### Scenario: A GitHub root by branch pins the commit
- **WHEN** `--github owner/repo@main` runs and `main` resolves to commit `abc…`
- **THEN** the recipe has `git: https://github.com/owner/repo` and `rev: abc…`, and the report names the resolved commit

#### Scenario: A GitHub root with a subdir enters it
- **WHEN** `--github owner/repo/pkg@main` runs
- **THEN** the generator reads `pkg/DESCRIPTION` at the resolved commit, the recipe has `git: https://github.com/owner/repo` and `rev: <commit>`, and its build script enters `pkg` before `R CMD INSTALL`

#### Scenario: A moved tag is refused
- **WHEN** `lock` runs, a new `[[github]]` entry sets `tag`, and `refs/tags/<tag>` resolves to another commit than `commit`
- **THEN** `lock` fails with exit code `2` and names the entry, the tag, and the two commits

#### Scenario: A ref is a part of the name of another reference
- **WHEN** `--github owner/repo@v1` runs, and the repository has the tag `v1` and the branch `x/v1` at two commits
- **THEN** the recipe has the commit of the tag

#### Scenario: A ref that is not there
- **WHEN** `--github owner/repo@gone` runs, and the repository has no such branch, tag, or commit
- **THEN** the generator fails with exit code `2`, names the repository and the ref, and writes no recipe

#### Scenario: A short commit
- **WHEN** `--github owner/repo@<the first 7 digits>` runs, and one commit of a branch starts with them
- **THEN** the recipe has the complete commit

#### Scenario: The files of one package come from one fetch
- **WHEN** the generator reads some files of a GitHub source and asks for its `src`
- **THEN** it fetches the commit one time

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
- **THEN** the recipe has `libarrow 26.0.1.*` in `host`, and its script is `export LIBARROW_BUILD="false"`, `export LIBARROW_BINARY="false"`, and then `R CMD INSTALL .`

#### Scenario: The variables of an override reach a published script
- **WHEN** the published source of `arrow` is its R source archive, thus its `build.sh` applies
- **THEN** the recipe has `script: {file: build.sh, env: {LIBARROW_BUILD: "false", LIBARROW_BINARY: "false"}}`

#### Scenario: A noarch package takes no published recipe
- **WHEN** the row of a package without compiled code has a `published` archive
- **THEN** the generator does not read the published archive, and the recipe has `R CMD INSTALL .` as its script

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

### Requirement: The published recipe renders with a closed format
The generator SHALL evaluate the line selectors and the Jinja template of `meta.yaml.template` with a closed set of functions, filters, and variables, and the string values of the `conda_build_config.yaml` of the same archive. An unknown name, an unknown key of `build`, `source`, or `requirements`, and a requirement that is not an R package and not a name with a version and a build SHALL fail the run and name the package. The version of an R package SHALL have no check, because it can be an R version (`r-matrix >=1.5-0`) and `DESCRIPTION` decides that requirement. `r_base` SHALL be the series of the `r-base` version that the recipes pin, because the archive can be a build for another R. The generator SHALL render for `linux-64` and `linux-aarch64`, and different facts for the two SHALL fail the run. `build.script_env` is the one exception: the generator SHALL leave it out and name it in the report. `rattler-build` renders each string of a recipe, thus a published requirement SHALL hold no expression other than one call of `compiler` or `pin_compatible` with literal arguments, and an rpath and a patch SHALL be a relative path inside of its root with no expression. A bare version SHALL become a prefix (`26.0.1` becomes `26.0.1.*`), as `conda-build` reads it, and `pin_compatible` SHALL become the pin of `rattler-build`. The render SHALL have a limit on its steps.

#### Scenario: An unknown name in a selector fails the run
- **WHEN** a line of the template has the selector `# [unknown == "x"]`
- **THEN** the generator fails with exit code `2` and names the package and `unknown`

#### Scenario: A fact for one platform only fails the run
- **WHEN** a requirement has the selector `# [aarch64]`
- **THEN** the generator fails with exit code `2`, names the package, and says that the platforms differ

#### Scenario: A selector sees the R version of our build
- **WHEN** a requirement has the selector `# [r_base == "4.6"]`, and the `conda_build_config.yaml` of the archive has `r_base: '4.5'`
- **THEN** the recipe has the requirement

#### Scenario: Published text does not become an expression
- **WHEN** a requirement, an rpath, or the name of a patch renders to a text with `${{ env.get('TOKEN') }}`, or an rpath is `/tmp/x` or `../../tmp`
- **THEN** the generator fails with exit code `2`, names the package and the text, and writes no recipe

#### Scenario: The report names build.script_env
- **WHEN** the published recipe sets `build.script_env` for `linux-aarch64`
- **THEN** the recipe does not have it, and the report names the package, `build.script_env`, and the platform

#### Scenario: A pin of conda-build becomes a pin of rattler-build
- **WHEN** `run` has `{{ pin_compatible('imagemagick', exact=True) }}` and `{{ pin_compatible('nng', max_pin='x.x.x') }}`
- **THEN** the recipe has `${{ pin_compatible('imagemagick', exact=true) }}` and `${{ pin_compatible('nng', upper_bound='x.x.x') }}` in `run`

### Requirement: The script and the patches apply to an R source archive only
The script, its files, and the patches name paths from the root of the package directory. They SHALL apply only when the published source and our source are both the R source archive of the package (`src/contrib/<Package>_<version>.tar.gz`, where the version is an R version), and the published recipe has no `build.script`, which `conda-build` runs in place of `build.sh`. Else, only the requirements and the rpaths SHALL apply, and the report SHALL name the package. A published recipe of another version SHALL apply whole. The generator SHALL apply each patch to our source with the patcher and the settings of the `rattler-build` that `pixi.lock` pins, and SHALL treat a link of the source archive that leads outside of the source as an absent file. A patch that does not apply SHALL fail the run when the published version is our version. For another version, the generator SHALL leave the patch out and name it in the report.

#### Scenario: Another source tree gives only the requirements
- **WHEN** the published source of `arrow` is `https://www.apache.org/dyn/closer.lua/arrow/apache-arrow-26.0.1.tar.gz`, the archive of another R package, or `src/contrib/any_native.tar.gz` for the package `any`, the published recipe has a `build.script`, or our source is a git commit
- **THEN** the recipe has the published requirements, `R CMD INSTALL .` as its script, no patch, and no copied file, and the report names the package

#### Scenario: A patch that does not apply to the same version fails the run
- **WHEN** the published version is our version and a patch does not apply
- **THEN** the generator fails with exit code `2` and names the package and the patch

#### Scenario: A patch that does not apply to another version is left out
- **WHEN** the published version is not our version, one patch applies, and one patch does not apply
- **THEN** the recipe lists the patch that applies, the other patch is not in the recipe directory, and the report names it

### Requirement: The copied files are data for the generator and keep their license
The generator SHALL copy only regular files of `info/recipe/`, SHALL refuse a link or a path outside of that directory, SHALL never copy a link script of conda (`*-link.sh`, `*-unlink.sh`), and SHALL never copy a YAML file, because `rattler-build` reads a nested `recipe.yaml` and `variants.yaml` with no request of the recipe. A patch with the name of such a file SHALL fail the run. It SHALL run no copied file. The archive, its `info` part, and the recipe directory SHALL have a limit on their size. A recipe directory with a copied file SHALL hold the license text of the file: `recipe-scripts-license.txt` of the conda-forge archive, or the MIT text of `bioconda-recipes` under the same name. A conda-forge archive without that file SHALL fail the run.

#### Scenario: A link script does not reach the recipe
- **WHEN** the published recipe of a compiled package has `post-link.sh` and `build.sh`
- **THEN** the recipe directory has `build.sh` and no `post-link.sh`

#### Scenario: A link in the published recipe fails the run
- **WHEN** `info/recipe/build.sh` is a symbolic link
- **THEN** the generator fails with exit code `2` and names the package and the path

#### Scenario: A bioconda script gets the license of bioconda-recipes
- **WHEN** the published recipe comes from bioconda
- **THEN** the recipe directory has `recipe-scripts-license.txt` with the MIT text of `bioconda-recipes`

### Requirement: A file that a published script leaves in the prefix stays out of the package
rattler-build packs each new file of the host environment. When the text of a copied `build.sh` shows that the script leaves files that are not files of the package, the generator SHALL write their globs into `build.files.exclude` of the recipe. One table SHALL hold each such text with its globs, without the name of a package:

- `sed -i.bak`: `**/*.bak`.
- `TBB_LIB=`: `**/library/*/lib/libtbbbind*` and `**/library/*/lib/libtbbmalloc_proxy*`. `RcppParallel` links each TBB library of `TBB_LIB` into its own folder, and the loader does not find the libraries that these two need from there. The links to `libtbb` and `libtbbmalloc` SHALL stay, because they load, and `StanHeaders` gives their folder to the compiler.

For each other recipe, the generator SHALL write no `files` rule. The rule that refuses a file outside of the library of the package SHALL stay as it is.

#### Scenario: A backup file of a published script stays out of the package
- **WHEN** the published `build.sh` of a package runs `sed -i.bak` on a header in `$PREFIX/include`, as the script of `r-symengine` does
- **THEN** the recipe has `files: {exclude: ["**/*.bak"]}` in `build`, and the package has no `.bak` file

#### Scenario: A link to TBB that cannot load stays out of the package
- **WHEN** the published `build.sh` of a package sets `TBB_LIB=`, as the script of `r-rcppparallel` does
- **THEN** the recipe excludes the links to `libtbbbind` and `libtbbmalloc_proxy`, and `elf-audit` passes for the package

#### Scenario: A script without one of the texts keeps each file
- **WHEN** the published `build.sh` of a package has none of the texts of the table
- **THEN** the recipe has no `files` rule

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. It SHALL have `request`: the text of the argument of that flag, unchanged, or null when `root` is null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, `unmapped`, the rules of its `SystemRequirements` with no counterpart, `repairs`, the values of `--repair` that it took and each package that its `NAMESPACE` adds, in the same form, and `from_published`, the files of the recipe directory that the published script names and the patches. The document SHALL have `libraries`: for each rule of the table with a library, the headers, the names of `-l`, and the modules of `pkg-config` that its packages have. A header that only another package has SHALL not be there, also when an include of it shows that a source needs the library. The document SHALL have `known`, the conda name of each R package of the indexes that the run read and of `--lock`, and `reasons`, why each rule of an `unmapped` has no package. It SHALL have `lost_names`: for each package and each of its dependencies whose newest version lost a name, the `package`, the `dependency`, `newest`, `older`, the version that the run takes in its place or null, and `names`. `plan` makes the text from it, thus `report` SHALL not have this text. A package with a recipe SHALL also have `libraries`, the rules whose packages its recipe has in `host`. It SHALL have `unpacked`, the bytes of its unpacked source archive, or null when the source is a git tree, and `source`, the address of its source, for a git tree with `@` and the commit. Without `--json`, stdout SHALL not change.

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

### Requirement: The generator knows each license text with one clear meaning
Only the tables of R license forms SHALL decide which text names which license. They SHALL have frequent spellings of authors with one clear meaning, for example `CC BY 4.0`, `GNU GPLv3`, `GPL3`, `GPL >= 2.0`, `LGPL (>= 2.0, < 3)`, and `Apache-2.0 or MIT`. An SPDX expression that a table gives SHALL be a known text too. A range that starts between two versions SHALL start at the next version that exists. A text that differs from a known text in more than white space, and a license that forbids commercial use, SHALL fail a run for the catalog. In a run for a user (`--lock` and no `--sources`), a field with such a text SHALL give `LicenseRef-<Package>` as `about.license`, because `inflexa-pkg` asks a person before it builds the recipe.

#### Scenario: A clear license text maps to SPDX
- **WHEN** a `DESCRIPTION` has `License: CC BY 4.0`, `License: GNU GPLv3`, `License: GPL3`, or `License: Apache-2.0 or MIT`
- **THEN** `about.license` is `CC-BY-4.0`, `GPL-3.0-only`, `GPL-3.0-only`, or `Apache-2.0 OR MIT`

#### Scenario: An SPDX expression is a known text
- **WHEN** a `DESCRIPTION` has `License: Apache-2.0`
- **THEN** `about.license` is `Apache-2.0` with the `Apache-2.0` text of `r-base`

#### Scenario: A text that is almost a known license fails the run
- **WHEN** a run gets `--sources`, and a `DESCRIPTION` has `License: GNU GPLv4`, `License: Apache-2.0 and MIT`, or `License: CC BY-NC 4.0`
- **THEN** the generator fails with exit code `2`, names the package and that text, and writes no recipe

#### Scenario: An unknown text in the install of a user
- **WHEN** a run gets `--cran <name>` with `--lock` and no `--sources`, and the `DESCRIPTION` has `License: Free for academic use`
- **THEN** the run writes a recipe with `LicenseRef-<Package>`, and the report has the text `Free for academic use`

### Requirement: A license name without a version means the versions that R names
A license name without a version SHALL map to each version that `share/licenses/license.db` of the R of the base names, joined with `OR`. `Apache License` SHALL be only `Apache-2.0`. A GNU name SHALL map to its first version `or-later`, with each text of it that `r-base` ships: `GPL-1.0-or-later`, `LGPL-2.0-or-later` for `LGPL` and `GNU Library General Public License`, `LGPL-2.1-or-later` for `GNU Lesser General Public License`, and `AGPL-3.0-or-later`. One table in the code SHALL have these names. A test SHALL fail when the version of `r-base` changes, so that a person compares the table with the new file. A Creative Commons name without a version SHALL fail the run.

#### Scenario: A name without a version
- **WHEN** a `DESCRIPTION` has `License: EPL`, `License: CeCILL`, `License: EUPL`, `License: Artistic License`, or `License: AGPL`
- **THEN** `about.license` is `EPL-1.0`, `CECILL-2.0 OR CECILL-2.1`, `EUPL-1.1 OR EUPL-1.2`, `Artistic-1.0 OR Artistic-2.0`, or `AGPL-3.0-or-later`

#### Scenario: R gets a new version
- **WHEN** the `r-base` pin of the generator changes
- **THEN** a test fails until a person compares the table with the `license.db` of the new R

#### Scenario: A Creative Commons name without a version
- **WHEN** a `DESCRIPTION` has `License: CC BY`
- **THEN** the generator fails with exit code `2` and names that text

### Requirement: A line of white space ends a record
The generator SHALL read a line of a `DESCRIPTION` or of a `PACKAGES` file that has only spaces and tabs as an empty line, as `read.dcf` of R does. A `DESCRIPTION` with fields after an empty line SHALL fail the run, as in R, because these fields can be dependencies.

#### Scenario: A `DESCRIPTION` ends with lines of spaces
- **WHEN** a `DESCRIPTION` has `Imports:` as its last field, and lines of spaces after it
- **THEN** the generator reads the same record as without these lines

#### Scenario: A line of spaces between the fields
- **WHEN** a `DESCRIPTION` has a line of spaces, and `Imports:` after it
- **THEN** the generator fails with exit code `2`, names the package, and says `contains a blank line`

### Requirement: The threads of preprocessCore start and give the correct result
The generator SHALL patch the source of `preprocessCore`, so that no function asks for a thread stack of a fixed size, and so that the threads of `subColSummarizeMedianpolish` compute the median polish. The patch SHALL be in the table of overrides, and the generator SHALL write it into the recipe directory as `threads.patch`. The rules for a patch that does not apply SHALL be the same as for `compute-at-first-use.patch`, and the report of an ad hoc package SHALL name the effects of this patch.

#### Scenario: The patch of preprocessCore
- **WHEN** the catalog has `preprocessCore`
- **THEN** the recipe lists `threads.patch`, and the recipe directory has the file

#### Scenario: The patch of preprocessCore does not apply
- **WHEN** the source of `preprocessCore` has other text where the patch changes it
- **THEN** a run of the catalog fails and names `preprocessCore` and `threads.patch`, and an ad hoc run leaves the patch out and names its effects

### Requirement: The includes of the source give the libraries that a package does not declare
For a compiled package of an ad hoc run with a source archive, no row in the lock, and no published recipe, the generator SHALL add the counterpart of each library whose header a C or C++ file below `src` includes, as if `SystemRequirements` named the library. One table of the repository SHALL give the headers of each library, with its origin and its date, and each library of the table SHALL have a counterpart that `conda-forge` has on each platform. The table SHALL have no header that an R package gives through `LinkingTo` with its own copy of the library. A header that the archive has at any path SHALL not count, and a file that is not C or C++ SHALL not hide a header. For a library whose headers have their own folder or prefix, one file of that folder or prefix in the archive SHALL be sufficient, because a build can make the other ones. The generator SHALL keep only names of the table, thus the source does not decide the size of what it keeps. The report SHALL name the package and each library that the includes added. A package with a row SHALL get nothing from its includes: the catalog builds and loads it before it publishes it, and a recipe that is published does not change. The generator does not read the tree of a git source, thus such a package gets only the libraries of its published recipe or of its `SystemRequirements`.

#### Scenario: A library that only an include names is in host
- **WHEN** a compiled package without a published recipe has `SystemRequirements: libcurl`, and its files below `src` include `curl/curl.h`, `fftw3.h`, `RcppGSL.h`, and `lzma.h`
- **THEN** its recipe has `libcurl`, `fftw`, `gsl`, and `xz` in `host`, and the report names `fftw3`, `gsl`, and `liblzma`

#### Scenario: A header that the archive has gives no library
- **WHEN** a file of `src` includes `lzma.h` and `openssl/ssl.h`, and the archive has `src/xz/api/lzma.h` and `src/include/openssl/evp.h`
- **THEN** its recipe has no `xz` and no `openssl` in `host`

#### Scenario: Only an include of a C or C++ file of src counts
- **WHEN** `src/configure`, a file of `tests`, and a `//` comment of `src/a.c` have the text `#include <png.h>`
- **THEN** its recipe has no `libpng` in `host`

#### Scenario: An include changes no recipe of the catalog
- **WHEN** a compiled package with a row and no published recipe has a file below `src` that includes `lzma.h`
- **THEN** its recipe has no `xz` in `host`

### Requirement: A repair changes a recipe
`generate --repair <package>=<repair>` (repeatable) SHALL change the recipe that the run writes for the conda package `<package>`. `library:<rule>` SHALL add the conda-forge packages of the rule, as a rule of `SystemRequirements` does, also when the recipe has a published one. `package:<name>` SHALL add the R package to `Imports` of the package before the run resolves the closure, thus the package gets it in `host` and `run`, and the run writes a recipe for it as for each other dependency. `script` SHALL take only the requirements of the published recipe, as for a source with no R source archive. `data:<code>` SHALL change it as "The code of a repair runs at the end of the build" says. Another form of the value SHALL exit `2`. A repair SHALL have no effect, and SHALL be no error, when the run writes no recipe for the package, or, for `library` and `script`, the package is not compiled. `package:<name>` SHALL have no effect when neither the lock, an explicit source, nor an index has the package, or when `Depends` or `Imports` has it. `library:<rule>` SHALL have no effect when the table has no such library, or when the recipe without the repair has its packages in `host`, in any version. `script` SHALL have no effect when the published recipe brought neither a patch nor a script that names a file of its recipe directory. The report SHALL name each repair with no effect. With `--json`, only `repairs` of each package SHALL say it. `--repair` SHALL not go with `--sources`.

#### Scenario: A library for a package with a published recipe
- **WHEN** a run gets `--repair r-demo=library:liblzma`, and `r-demo` has a published recipe without this library
- **THEN** the recipe has the package of this rule in `host`, and the script of the published recipe

#### Scenario: An R package that DESCRIPTION does not name
- **WHEN** a run gets `--repair r-demo=package:r-extra`, and only the CRAN index has `extra`
- **THEN** `r-demo` has `r-extra` in `host` and `run`, and the run writes a recipe of `r-extra`

#### Scenario: The script of a published recipe goes away
- **WHEN** a run gets `--repair r-demo=script`, and the script of the published recipe copies `Makevars` into `src`
- **THEN** the recipe has the build command of the generator, no `Makevars`, and the requirements of the published recipe

#### Scenario: The recipe has the library with a version
- **WHEN** a run gets `--repair r-demo=library:liblzma`, and the published recipe has `xz >=5` in `host`
- **THEN** the recipe is the one without the repair, and the package has an empty `repairs`

#### Scenario: A repair with no effect
- **WHEN** a run gets a repair with a rule that the table does not have
- **THEN** the recipe is the one without the repair, the package has an empty `repairs`, and the report names the repair

### Requirement: The report names what a published recipe changes
The report SHALL name each written recipe whose published script names a file of its recipe directory, or that has a patch of the published recipe, with these files. A script SHALL name a file only with a path below `RECIPE_DIR` that is the file, a folder above it, or a pattern for it. A path with another variable SHALL name no file. Thus a run over the catalog gives the list of them.

#### Scenario: A script replaces a file of the source
- **WHEN** a run writes a recipe whose published script copies `Makevars` of the recipe directory into `src`
- **THEN** the report names the package and `Makevars`, and the JSON has the two in `from_published` of the package

#### Scenario: A script does not use a file of the recipe
- **WHEN** the published recipe has a file `Makevars`, and its script prints `RECIPE_DIR` and changes `src/Makevars` of the source
- **THEN** `from_published` of the package is empty

### Requirement: The JSON report has the license of each recipe
Each package with a recipe SHALL have `license` in the report of `generate --json`: `stated`, the text of `License` in its `DESCRIPTION`, and `files`, the name and the text of license files of its source. In a run for a user, when the field alone is not an open license, `files` SHALL have each file that the field names with `file X`. When the field names no file, `files` SHALL have each of `LICENSE`, `LICENSE.md`, `LICENSE.txt`, and `COPYING`. A file that the source does not have, and an `X` that is not one plain file name, SHALL not be in `files`. A file with more than 4 MiB SHALL fail the run. A byte that is not UTF-8 SHALL become U+FFFD. In a run for the catalog, `files` SHALL be empty, because such a run refuses a license that it does not know.

#### Scenario: A named license file
- **WHEN** a package of CRAN and a package of GitHub have a `License` with `file X`
- **THEN** the report has the text of the field and the content of `X` for each of them, and no other file

#### Scenario: An unknown text and a file that the field does not name
- **WHEN** a `DESCRIPTION` has `License: Free for academic use`, and the source has a `LICENSE`
- **THEN** `files` has this file

### Requirement: The generator writes a script that makes no tarball of R
Each script that the generator writes SHALL install the package with `R CMD INSTALL .`, for a run for a user and for the catalog. It SHALL not have `--build`, because `rattler-build` makes the archive from the installed files and no step reads the tarball of R. Before this command, the script of a package with a `src` folder from a git repository SHALL delete `src/*.o` and `src/*.so` of the package, because `make` takes a compiled file that is there. A script that the recipe takes from a published recipe SHALL stay as it is, also with `--build`.

#### Scenario: A package in a subfolder
- **WHEN** a run gets `--github owner/repo/pkg`, and `pkg` has no `src` folder
- **THEN** the script of the recipe is `cd pkg && R CMD INSTALL .`

#### Scenario: A repository with compiled files
- **WHEN** a run gets `--github owner/repo/pkg`, and `pkg` has a `src` folder, for example with `RcppExports.o` of another machine
- **THEN** the script of the recipe is `cd pkg && rm -f src/*.o src/*.so && R CMD INSTALL .`

#### Scenario: A package with a published script
- **WHEN** a compiled package takes the `build.sh` of its published recipe, and this file has `R CMD INSTALL --build .`
- **THEN** the recipe has `script: {file: build.sh}`, and the text of `build.sh` does not change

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

### Requirement: A License field names at most 10 files
The generator SHALL fail with exit code `2` when the `License` field of a package names more than 10 files, because it keeps the text of each one in memory. The error SHALL name the package and the limit.

#### Scenario: A License field names many files
- **WHEN** `License` of a `--github` package names 11 files
- **THEN** the run fails with exit code `2`, and a field with 10 files passes this check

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

### Requirement: The code of a repair runs at the end of the build
`generate --repair <package>=data:<code>` SHALL write `<code>`, unchanged, as a file of the recipe directory of the package, and SHALL add one command to the end of its script, also when the script is the one of a published recipe. `<code>` SHALL have 1 to 4096 bytes, with no NUL and not only white space. A package can have more than one code. The codes SHALL run in the order of their texts.

The command SHALL run each code with `Rscript --vanilla`, with `HOME` as `$PREFIX/share/inflexa/home` and with no variable `XDG_*` or `R_USER_*`. It SHALL fail, and its last line SHALL be `inflexa-data: <fault>`, for each of these faults:

- `error`: a code ends with an error
- `time`: the codes of the package need more than 1800 seconds together
- `no file`: the codes write no file into the home folder. A file that was there before SHALL not count
- `size`: the new files have more than 1 GiB together, and each hard link counts as a file

#### Scenario: Code with characters of a shell
- **WHEN** a run gets a code with quotes, `$HOME`, a backquote, and a line end, for a package with the script of a published recipe, and for one with the script of the generator
- **THEN** a file of each recipe directory has the bytes of the code, the last command of each script runs it, and `recipe.yaml` does not have the code

#### Scenario: Each fault of the code
- **WHEN** the code of a build ends with an error, needs too much time, writes no file, or writes more than 1 GiB
- **THEN** the build fails, and its last line names this fault

#### Scenario: A cache folder outside the home folder
- **WHEN** the build has `XDG_CACHE_HOME` and `R_USER_DATA_DIR` of another folder
- **THEN** the code does not have the two variables
