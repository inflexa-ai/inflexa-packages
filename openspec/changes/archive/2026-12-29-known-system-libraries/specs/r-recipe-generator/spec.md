# r-recipe-generator Delta

## MODIFIED Requirements

### Requirement: The generator reads the upstream indexes and the pinned descriptions
`inflexa-r-recipes lock`, and `generate` with ad hoc roots, SHALL read CRAN `PACKAGES` and the Bioconductor `PACKAGES` files of `bioc`, `data/annotation`, and `data/experiment` for the version that `bioconductor` in `r-sources.toml` names (for ad hoc roots, the version of the lock, or `3.24` without a lock), parse each record in Debian control format with a format library, and read the `DESCRIPTION` of each `[[github]]` and `[[git]]` source at its pinned `commit` (of `subdir` when the entry sets it). Each read SHALL be bounded in size, also the output of a git command, and a `DESCRIPTION` over 4 MiB SHALL fail the run at the limit with exit code `2` on each path. The generator SHALL read no file of a source tree other than `DESCRIPTION`, the files that a published patch or the patch of an override names, and, in a source archive, the C and C++ files below `src`, of which it reads the names in `#include` in the first 4 MiB of each file. Of the rest of the tree it asks only for the paths, and whether the package directory has a `src` entry. The scan of a source archive SHALL read each gzip member, SHALL find `DESCRIPTION` (a regular file only) and `src` by the components of each path, SHALL refuse a PAX or GNU long-name record over 4 MiB and each sparse entry before `tar` reads them into memory, and SHALL stop at 1 GiB expanded. The generator SHALL remove the archive, the published archive, and the unpacked source of a patch check when the package is done, thus at most 4 packages have files on disk at one time, and an archive of the CRAN `Archive/` stays until the run ends. The first failure of a package SHALL stop the run: no other archive starts to download after it. An `MD5sum` of an index record SHALL be 32 hex digits. The archive of an index package SHALL have the name, the version, the `MD5sum`, and the `Depends`, `Imports`, and `LinkingTo` of its record, because the closure takes the dependencies from the record: a difference SHALL fail the run. A `git` command SHALL stop a transfer that stays under 1000 bytes a second for 60 seconds, and SHALL stop after 60 seconds in all. An error message SHALL show each character of upstream text that is not a letter, a digit, ASCII punctuation, or a space as its escape, so that upstream text cannot start a line of the log. `rattler-build` renders each string of the recipe as a template on the build host. Thus a `DESCRIPTION` field that holds `{{`, `{%`, or `{#` SHALL fail the parse, except `Title` and `Description`: in these two fields, which are text for a person, the generator SHALL put a space between the two characters of each delimiter, so that no delimiter stays. The token of `GITHUB_TOKEN` SHALL go to `https://api.github.com` only.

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

### Requirement: The generator emits noarch and architecture recipes with serde types
The generator SHALL write `recipe.yaml` through serde types and a YAML serializer. A package without compiled code (`NeedsCompilation` not `yes`, no `LinkingTo`, and no `src` entry in the package directory) SHALL get `build.noarch: generic` and no build requirement. A package with compiled code (`NeedsCompilation: yes`, a `LinkingTo` entry, or a `src` entry of any type) SHALL get one fixed build set, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, `pkg-config`, and `patch`, and, when it has no published recipe, one fixed host set, `zlib`, and `dynamic_linking.rpaths` of `lib/R/lib/` and `lib/`. The fixed build set SHALL hold each tool that the conda-forge build environment brings and the `provisioner` image does not, because a published recipe does not name such a tool. The generator SHALL not predict the languages or the BLAS link of a package, and SHALL add no `libblas` and no `liblapack` of its own: `r-base` brings both into `host` and `run`. `r-base` brings only the runtime `libzlib`, thus the fixed host set adds the `zlib` headers and link library. A section SHALL keep each constraint of a package, and SHALL drop only a second copy and a bare name next to a constraint. The generator SHALL write each recipe directory anew, so that no file of an earlier run stays. Every recipe SHALL pin `r-base ==4.6.2` in `host` and `run`, map each dependency of `Depends` and `Imports` to `r-<name>` in lowercase with its version constraint in `host` and in `run`, map a dependency that only `LinkingTo` names to `host` alone, change `-` to `_` in each version, and pin an archive source by `sha256` and a git source by `rev`. `about.license` SHALL never be empty. The generator SHALL split `License` into alternatives at `|`, split each alternative into parts at `+`, and join the terms of the alternatives with `OR`. A `file X` part SHALL be the word `file` and one plain file name, and the recipe SHALL ship `X`. An empty alternative SHALL give no term. An empty part of another alternative, as in `GPL-3+`, SHALL fail the run, because an author can mean version 3 or later. Each other part SHALL map to an SPDX expression and to the license texts that `r-base` ships, through the tables of R license forms, compared without regard to white space. The SPDX id SHALL be the one of R `share/licenses/license.db` where this file has the license and `rattler-build` accepts the id, and `LicenseRef-<name>` only where SPDX has no id. Each form that ships the `LGPL-3` text SHALL also ship the `GPL-3` text, because the LGPLv3 adds permissions to the terms of the GPLv3. An alternative with a license and a file SHALL give the license alone when the license is a template (`MIT`, `BSD-2-Clause`, `BSD-3-Clause`), and `<license> AND LicenseRef-<Package>` otherwise, with parentheses around a license that has more than one SPDX term. An alternative with a file alone SHALL add no term, and a field with no term SHALL give `LicenseRef-<Package>`. A part that the table does not know, or an alternative with two licenses, SHALL fail the run with exit code `2`, name the package and that text, and write no recipe.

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
- **WHEN** a `DESCRIPTION` has `License: MIT + file ../../.git/config`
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
- **WHEN** a `DESCRIPTION` has a `License` part that the table does not know, such as `License: Free for academic use`, or an alternative with two licenses, such as `License: GPL-2 + GPL-3`
- **THEN** the generator fails with exit code `2`, names the package and that text, and writes no recipe

#### Scenario: An LGPLv3 package has the text of the GPLv3
- **WHEN** a `DESCRIPTION` has `License: LGPL-3`, `License: LGPL (>= 3)`, or `License: LGPL`
- **THEN** the recipe ships the `LGPL-3` text and the `GPL-3` text of `r-base`

#### Scenario: A license file restricts each version
- **WHEN** a `DESCRIPTION` of the package `pkg` has `License: LGPL (>= 2.0, < 3) + file LICENSE`
- **THEN** `about.license` is `(LGPL-2.0-only OR LGPL-2.1-only) AND LicenseRef-pkg`

#### Scenario: A plus with nothing after it fails the run
- **WHEN** a `DESCRIPTION` has `License: GPL-3+` or `License: GPL-2+ | file LICENSE`
- **THEN** the generator fails with exit code `2` and names the package and that alternative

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

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. It SHALL have `request`: the text of the argument of that flag, unchanged, or null when `root` is null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, and `unmapped`, the rules of its `SystemRequirements` with no counterpart. Without `--json`, stdout SHALL not change.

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

## ADDED Requirements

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
