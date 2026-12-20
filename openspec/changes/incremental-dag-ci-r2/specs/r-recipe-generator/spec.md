## MODIFIED Requirements

### Requirement: The generator emits noarch and architecture recipes with serde types
The generator SHALL write `recipe.yaml` through serde types and a YAML serializer. A package without compiled code (`NeedsCompilation` not `yes`, no `LinkingTo`, and no `src` entry in the package directory) SHALL get `build.noarch: generic` and no build requirement. A package with compiled code (`NeedsCompilation: yes`, a `LinkingTo` entry, or a `src` entry of any type) SHALL get one fixed build set, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, and `pkg-config`, one fixed host set, `zlib`, and `dynamic_linking.rpaths` of `lib/R/lib/` and `lib/`. The generator SHALL not predict the languages, the BLAS link, or the libraries of a package, and SHALL add no `libblas` and no `liblapack`: `r-base` brings both into `host` and `run`. `r-base` brings only the runtime `libzlib`, thus the fixed host set adds the `zlib` headers and link library. Every recipe SHALL pin `r-base ==4.6.2` in `host` and `run`, map each dependency of `Depends` and `Imports` to `r-<name>` in lowercase with its version constraint in `host` and in `run`, map a dependency that only `LinkingTo` names to `host` alone, change `-` to `_` in each version, and pin an archive source by `sha256` and a git source by `rev`. `about.license` SHALL never be empty. The generator SHALL split `License` into alternatives at `|`, split each alternative into parts at `+`, and join the terms of the alternatives with `OR`. A `file X` part SHALL name a plain file name, and the recipe SHALL ship `X`. An empty part SHALL give no term. Each other part SHALL map to an SPDX expression and to the license texts that `r-base` ships, through one table of R license forms, compared without regard to white space. The SPDX id SHALL be the one of R `share/licenses/license.db` where `rattler-build` accepts it, and `LicenseRef-<name>` only where SPDX has no id. A versionless `GPL` (also `GNU General Public License`) SHALL map to `GPL-1.0-or-later` with the `GPL-2` and `GPL-3` texts, and a versionless `LGPL` SHALL map to `LGPL-2.0-or-later` with the `LGPL-2`, `LGPL-2.1`, and `LGPL-3` texts. An alternative with a license and a file SHALL give the license alone when the license is a template (`MIT`, `BSD-2-Clause`, `BSD-3-Clause`), and `<license> AND LicenseRef-<Package>` otherwise. An alternative with a file alone SHALL add no term, and a field with no term SHALL give `LicenseRef-<Package>`. A part that the table does not know, or an alternative with two licenses, SHALL fail the run with exit code `2`, name the package and that text, and write no recipe.

#### Scenario: A package without compiled code gets a noarch recipe
- **WHEN** a package has `NeedsCompilation: no` and no `LinkingTo`
- **THEN** its recipe has `noarch: generic`, no `build` requirements, `r-base ==4.6.2` and the mapped dependencies in `host` and `run`, the `sha256` of the source, and a `script` test that loads the package

#### Scenario: A package with compiled code gets an architecture recipe
- **WHEN** a package has `NeedsCompilation: yes`
- **THEN** its recipe has no `noarch`, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, and `pkg-config` in `build`, the `rpaths`, the same host and run dependencies, and `zlib` in `host`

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
- **WHEN** a `DESCRIPTION` has an empty `License` field, or one with a dangling `+` or `|`
- **THEN** `about.license` is `LicenseRef-<Package>` or the named parts, never an empty string

#### Scenario: A license form of R maps to its SPDX id
- **WHEN** a `DESCRIPTION` has `License: GPL (>=2)`, `License: BSL`, `License: FreeBSD | GPL-2 | file LICENSE`, or `License: MIT + file LICENSE | Unlimited`
- **THEN** `about.license` is `GPL-2.0-or-later`, `BSL-1.0`, `BSD-2-Clause-Views OR GPL-2.0-only`, or `MIT OR LicenseRef-Unlimited`

#### Scenario: A versionless GNU license maps to each version
- **WHEN** a `DESCRIPTION` has `License: GPL` or `License: LGPL`
- **THEN** `about.license` is `GPL-1.0-or-later` with the `GPL-2` and `GPL-3` texts of `r-base`, or `LGPL-2.0-or-later` with the `LGPL-2`, `LGPL-2.1`, and `LGPL-3` texts

#### Scenario: A license file restricts a license that is not a template
- **WHEN** a `DESCRIPTION` of the package `ergm` has `License: GPL-3 + file LICENSE`, `License: MIT + file LICENSE`, or `License: GPL-3 | file LICENSE`
- **THEN** `about.license` is `GPL-3.0-only AND LicenseRef-ergm`, `MIT`, or `GPL-3.0-only`, and the recipe ships `LICENSE` in each case

#### Scenario: A license form without an SPDX mapping fails the run
- **WHEN** a `DESCRIPTION` has a `License` part that the table does not know, such as `License: Free for academic use`, or an alternative with two licenses, such as `License: GPL-2 + GPL-3`
- **THEN** the generator fails with exit code `2`, names the package and that text, and writes no recipe

### Requirement: SystemRequirements map to conda-forge host libraries through the rules
The generator SHALL match the `patterns` of the vendored rules of `rstudio/r-system-requirements` case-insensitively against `SystemRequirements`, add the mapped `conda-forge` packages of each matched rule to `requirements.host` (and to `build` for the build tools), and list each matched rule that has no counterpart in its report. A library counterpart SHALL be the `conda-forge` package that holds its headers and its configuration program, such as `libxml2-devel` for `libxml2`. A library that `conda-forge` publishes in some builds without `run_exports` SHALL be listed in `run` too, such as `imagemagick`, `libglu`, and `udunits2`. A header library, such as `eigen`, SHALL be in `host` alone, and the rule `boost` SHALL map to `libboost-devel`. A test SHALL read a recorded copy of the `conda-forge` `run_exports.json` index (CEP 12) for `linux-64` and `linux-aarch64`, and SHALL fail when a library that a rule or the fixed host set lists in `host` alone is absent from the record or has a build of its latest version without `run_exports`. A live test with `#[ignore]` SHALL write the record from the index and fail when the record changed.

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

## ADDED Requirements

### Requirement: r-hdf5r gets patch in build
For the R package `hdf5r`, the generator SHALL add `patch` to `requirements.build`. For HDF5 2.x, the `configure` script of `hdf5r` names a patch file, and `src/Makevars` applies it with `patch`. The `provisioner` image has no `patch`. No other package of the catalog runs `patch` in its build.

#### Scenario: hdf5r gets patch in build
- **WHEN** the closure has `hdf5r` with `SystemRequirements: HDF5 (>= 1.8.13)`
- **THEN** its recipe has the fixed build set and `patch` in `build`, and `hdf5` and `zlib` in `host`
