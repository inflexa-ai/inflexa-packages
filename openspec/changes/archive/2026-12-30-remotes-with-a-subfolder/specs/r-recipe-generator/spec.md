## MODIFIED Requirements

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
- **WHEN** GitHub answers HTTP 422 or HTTP 409 for the ref of one entry, and another entry, also one of the same repository and subfolder, gives the absent package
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
