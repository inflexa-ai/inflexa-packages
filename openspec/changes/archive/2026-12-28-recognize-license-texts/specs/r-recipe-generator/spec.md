## ADDED Requirements

### Requirement: The generator knows each license text with one clear meaning
Only the tables of R license forms SHALL decide which text names which license. They SHALL have frequent spellings of authors with one clear meaning, for example `CC BY 4.0`, `GNU GPLv3`, `GPL3`, `GPL >= 2.0`, `LGPL (>= 2.0, < 3)`, and `Apache-2.0 or MIT`. An SPDX expression that a table gives SHALL be a known text too. A range that starts between two versions SHALL start at the next version that exists. A text that differs from a known text in more than white space SHALL fail the run, and a license that forbids commercial use SHALL fail the run.

#### Scenario: A clear license text maps to SPDX
- **WHEN** a `DESCRIPTION` has `License: CC BY 4.0`, `License: GNU GPLv3`, `License: GPL3`, or `License: Apache-2.0 or MIT`
- **THEN** `about.license` is `CC-BY-4.0`, `GPL-3.0-only`, `GPL-3.0-only`, or `Apache-2.0 OR MIT`

#### Scenario: An SPDX expression is a known text
- **WHEN** a `DESCRIPTION` has `License: Apache-2.0`
- **THEN** `about.license` is `Apache-2.0` with the `Apache-2.0` text of `r-base`

#### Scenario: A text that is almost a known license fails the run
- **WHEN** a `DESCRIPTION` has `License: GNU GPLv4`, `License: Apache-2.0 and MIT`, or `License: CC BY-NC 4.0`
- **THEN** the generator fails with exit code `2`, names the package and that text, and writes no recipe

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

## MODIFIED Requirements

### Requirement: The generator emits noarch and architecture recipes with serde types
The generator SHALL write `recipe.yaml` through serde types and a YAML serializer. A package without compiled code (`NeedsCompilation` not `yes`, no `LinkingTo`, and no `src` entry in the package directory) SHALL get `build.noarch: generic` and no build requirement. A package with compiled code (`NeedsCompilation: yes`, a `LinkingTo` entry, or a `src` entry of any type) SHALL get one fixed build set, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, `pkg-config`, and `patch`, and, when it has no published recipe, one fixed host set, `zlib`, and `dynamic_linking.rpaths` of `lib/R/lib/` and `lib/`. The fixed build set SHALL hold each tool that the conda-forge build environment brings and the `provisioner` image does not, because a published recipe does not name such a tool. The generator SHALL not predict the languages, the BLAS link, or the libraries of a package, and SHALL add no `libblas` and no `liblapack` of its own: `r-base` brings both into `host` and `run`. `r-base` brings only the runtime `libzlib`, thus the fixed host set adds the `zlib` headers and link library. A section SHALL keep each constraint of a package, and SHALL drop only a second copy and a bare name next to a constraint. The generator SHALL write each recipe directory anew, so that no file of an earlier run stays. Every recipe SHALL pin `r-base ==4.6.2` in `host` and `run`, map each dependency of `Depends` and `Imports` to `r-<name>` in lowercase with its version constraint in `host` and in `run`, map a dependency that only `LinkingTo` names to `host` alone, change `-` to `_` in each version, and pin an archive source by `sha256` and a git source by `rev`. `about.license` SHALL never be empty. The generator SHALL split `License` into alternatives at `|`, split each alternative into parts at `+`, and join the terms of the alternatives with `OR`. A `file X` part SHALL be the word `file` and one plain file name, and the recipe SHALL ship `X`. An empty alternative SHALL give no term. An empty part of another alternative, as in `GPL-3+`, SHALL fail the run, because an author can mean version 3 or later. Each other part SHALL map to an SPDX expression and to the license texts that `r-base` ships, through the tables of R license forms, compared without regard to white space. The SPDX id SHALL be the one of R `share/licenses/license.db` where this file has the license and `rattler-build` accepts the id, and `LicenseRef-<name>` only where SPDX has no id. Each form that ships the `LGPL-3` text SHALL also ship the `GPL-3` text, because the LGPLv3 adds permissions to the terms of the GPLv3. An alternative with a license and a file SHALL give the license alone when the license is a template (`MIT`, `BSD-2-Clause`, `BSD-3-Clause`), and `<license> AND LicenseRef-<Package>` otherwise, with parentheses around a license that has more than one SPDX term. An alternative with a file alone SHALL add no term, and a field with no term SHALL give `LicenseRef-<Package>`. A part that the table does not know, or an alternative with two licenses, SHALL fail the run with exit code `2`, name the package and that text, and write no recipe.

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
