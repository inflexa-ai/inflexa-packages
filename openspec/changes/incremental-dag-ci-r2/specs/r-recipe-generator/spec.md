## MODIFIED Requirements

### Requirement: The generator emits noarch and architecture recipes with serde types
The generator SHALL write `recipe.yaml` through serde types and a YAML serializer. A package without compiled code (`NeedsCompilation` not `yes`, no `LinkingTo`, and no `src` entry in the package directory) SHALL get `build.noarch: generic` and no build requirement. A package with compiled code (`NeedsCompilation: yes`, a `LinkingTo` entry, or a `src` entry of any type) SHALL get one fixed build set, `${{ compiler('c') }}`, `${{ compiler('cxx') }}`, `${{ compiler('fortran') }}`, `make`, `pkg-config`, and `patch`, and, when it has no published recipe, one fixed host set, `zlib`, and `dynamic_linking.rpaths` of `lib/R/lib/` and `lib/`. The fixed build set SHALL hold each tool that the conda-forge build environment brings and the `provisioner` image does not, because a published recipe does not name such a tool. The generator SHALL not predict the languages, the BLAS link, or the libraries of a package, and SHALL add no `libblas` and no `liblapack` of its own: `r-base` brings both into `host` and `run`. `r-base` brings only the runtime `libzlib`, thus the fixed host set adds the `zlib` headers and link library. Every recipe SHALL pin `r-base ==4.6.2` in `host` and `run`, map each dependency of `Depends` and `Imports` to `r-<name>` in lowercase with its version constraint in `host` and in `run`, map a dependency that only `LinkingTo` names to `host` alone, change `-` to `_` in each version, and pin an archive source by `sha256` and a git source by `rev`. `about.license` SHALL never be empty. The generator SHALL split `License` into alternatives at `|`, split each alternative into parts at `+`, and join the terms of the alternatives with `OR`. A `file X` part SHALL name a plain file name, and the recipe SHALL ship `X`. An empty part SHALL give no term. Each other part SHALL map to an SPDX expression and to the license texts that `r-base` ships, through one table of R license forms, compared without regard to white space. The SPDX id SHALL be the one of R `share/licenses/license.db` where `rattler-build` accepts it, and `LicenseRef-<name>` only where SPDX has no id. A versionless `GPL` (also `GNU General Public License`) SHALL map to `GPL-1.0-or-later` with the `GPL-2` and `GPL-3` texts, and a versionless `LGPL` SHALL map to `LGPL-2.0-or-later` with the `LGPL-2`, `LGPL-2.1`, and `LGPL-3` texts. An alternative with a license and a file SHALL give the license alone when the license is a template (`MIT`, `BSD-2-Clause`, `BSD-3-Clause`), and `<license> AND LicenseRef-<Package>` otherwise. An alternative with a file alone SHALL add no term, and a field with no term SHALL give `LicenseRef-<Package>`. A part that the table does not know, or an alternative with two licenses, SHALL fail the run with exit code `2`, name the package and that text, and write no recipe.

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
For a noarch package, and for a compiled package with no published recipe, the generator SHALL match the `patterns` of the vendored rules of `rstudio/r-system-requirements` case-insensitively against `SystemRequirements`, add the mapped `conda-forge` packages of each matched rule to `requirements.host` (and to `build` for the build tools), and list each matched rule that has no counterpart in its report. A library counterpart SHALL be the `conda-forge` package that holds its headers and its configuration program, such as `libxml2-devel` for `libxml2`. A library that `conda-forge` publishes in some builds without `run_exports` SHALL be listed in `run` too, such as `imagemagick`, `libglu`, and `udunits2`. A header library, such as `eigen`, SHALL be in `host` alone, and the rule `boost` SHALL map to `libboost-devel`. A test SHALL read a recorded copy of the `conda-forge` `run_exports.json` index (CEP 12) for `linux-64` and `linux-aarch64`, and SHALL fail when a library that a rule or the fixed host set lists in `host` alone is absent from the record or has a build of its latest version without `run_exports`. A live test with `#[ignore]` SHALL write the record from the index and fail when the record changed.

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

### Requirement: The published recipe gives the build facts of a compiled package
conda-forge and bioconda keep the recipe of each package in `info/recipe/` of the archive. With `--published <file>`, the generator SHALL take the system packages of `build`, `host`, and `run`, the script with its files, the patches, and the rpaths of a compiled package from its published recipe, and SHALL add only the fixed build set. It SHALL take no R package (`r-*`, `bioconductor-*`) from the published recipe: `DESCRIPTION` SHALL be the only source of the R dependencies. The recipe SHALL run a copied script as `script: {file: build.sh}`. The generator SHALL read the `SystemRequirements` rules for a compiled package only when the package has no published recipe, and a package with an override SHALL take no published recipe. A noarch package SHALL never take a published recipe. Without `--published`, the generator SHALL use the rules for each package.

#### Scenario: A published script brings its files and its rpaths
- **WHEN** the published recipe of `rjags` has `build.sh`, `patches/Makevars`, the rpath `lib/JAGS/modules-5/`, and `jags >=5.0.0,<6` in `host` and `run`
- **THEN** the recipe directory has `build.sh` and `patches/Makevars`, and the recipe has `script: {file: build.sh}`, the three rpaths, and `jags >=5.0.0,<6` in `host` and `run`

#### Scenario: The R dependencies come from DESCRIPTION
- **WHEN** the published recipe lists `r-coda >=0.10-1` and `bioconductor-old`, and `DESCRIPTION` has `Depends: coda (>= 0.13)`
- **THEN** the recipe has `r-coda >=0.13` and no `bioconductor-old`

#### Scenario: A noarch package takes no published recipe
- **WHEN** `r-published.json` has a row for a package without compiled code
- **THEN** the generator does not read the published archive, and the recipe has `R CMD INSTALL --build .` as its script

#### Scenario: A package without a published recipe uses the rules
- **WHEN** the row of a compiled package is `null`
- **THEN** its recipe has the libraries of the `SystemRequirements` rules and `zlib` in `host`

### Requirement: A committed file pins each published recipe
`r-published.json` SHALL hold one row for each compiled package of the closure without an override: the `url` and the `sha256` of the published archive, or `null` when no usable recipe is published. The rows SHALL be in name order, one row for each line. The generator SHALL accept only a `.conda` archive of the subdirs `linux-64` and `noarch` of `https://conda.anaconda.org/conda-forge` and `https://conda.anaconda.org/bioconda`, and SHALL read an archive only after its `sha256` agrees. A compiled package with no row SHALL fail the run and name the package. `generate --update-published` SHALL be the only writer: it SHALL pin the newest published version (`r-<name>` on conda-forge, `bioconductor-<name>` or `r-<name>` on bioconda, and conda-forge for the same version), and SHALL write `null` with a line in the report when that archive has no usable recipe. It SHALL need `--published` and `--sources`, and SHALL refuse `--channel` and each ad hoc root, because each of them changes the set of rows. `packages.yml` SHALL pass `--published r-published.json`.

#### Scenario: A sha256 that disagrees fails the run
- **WHEN** the published archive has another `sha256` than its row
- **THEN** the generator fails with exit code `2`, names the package, and writes no recipe

#### Scenario: A compiled package without a row fails the run
- **WHEN** `r-published.json` has no row for a compiled package
- **THEN** the generator fails with exit code `2`, names the package and `--update-published`, and writes no recipe

#### Scenario: A row that names another host is refused
- **WHEN** a row has a `url` outside of the two channels, or a `sha256` that is not 64 hexadecimal digits
- **THEN** the generator fails with exit code `2` before it reads the network

#### Scenario: An update writes the rows of the closure
- **WHEN** `generate --update-published` runs, the file has a row of a package that left the closure, and the closure has a new compiled package
- **THEN** the file has a row for the new package, no row for the old package, and no row for a noarch package or for `V8`

#### Scenario: The newest version wins
- **WHEN** bioconda has version `2.0` and conda-forge has version `1.0` of a package
- **THEN** the row pins the archive of bioconda, and for the same version on both channels the row pins the archive of conda-forge

#### Scenario: An archive without a usable recipe gives an empty row
- **WHEN** the newest archive has no `meta.yaml.template`, or its recipe has `outputs`
- **THEN** the update writes `null` for the package, and the report names the package and the reason

### Requirement: The published recipe renders with a closed format
The generator SHALL evaluate the line selectors and the Jinja template of `meta.yaml.template` with a closed set of functions, filters, and variables, and the string values of the `conda_build_config.yaml` of the same archive. An unknown name, an unknown key of `build`, `source`, or `requirements`, and a requirement that is not an R package and not a name with a version and a build SHALL fail the run and name the package. The version of an R package SHALL have no check, because it can be an R version (`r-matrix >=1.5-0`) and `DESCRIPTION` decides that requirement. The generator SHALL render for `linux-64` and `linux-aarch64`, and different facts for the two SHALL fail the run. A bare version SHALL become a prefix (`26.0.1` becomes `26.0.1.*`), as `conda-build` reads it, and `pin_compatible` SHALL become the pin of `rattler-build`. The render SHALL have a limit on its steps.

#### Scenario: An unknown name in a selector fails the run
- **WHEN** a line of the template has the selector `# [unknown == "x"]`
- **THEN** the generator fails with exit code `2` and names the package and `unknown`

#### Scenario: A fact for one platform only fails the run
- **WHEN** a requirement has the selector `# [aarch64]`
- **THEN** the generator fails with exit code `2`, names the package, and says that the platforms differ

#### Scenario: A pin of conda-build becomes a pin of rattler-build
- **WHEN** `run` has `{{ pin_compatible('imagemagick', exact=True) }}` and `{{ pin_compatible('nng', max_pin='x.x.x') }}`
- **THEN** the recipe has `${{ pin_compatible('imagemagick', exact=true) }}` and `${{ pin_compatible('nng', upper_bound='x.x.x') }}` in `run`

### Requirement: The script and the patches apply to an R source archive only
The script, its files, and the patches name paths from the root of the package directory. They SHALL apply only when the published source and our source are both an R source archive (`src/contrib/<Package>_<version>.tar.gz`). For another source, only the requirements and the rpaths SHALL apply, and the report SHALL name the package. A published recipe of another version SHALL apply whole. The generator SHALL apply each patch to our source with the patcher and the settings of `rattler-build`. A patch that does not apply SHALL fail the run when the published version is our version. For another version, the generator SHALL leave the patch out and name it in the report.

#### Scenario: Another source tree gives only the requirements
- **WHEN** the published source of `arrow` is `https://www.apache.org/dyn/closer.lua/arrow/apache-arrow-26.0.1.tar.gz`, or our source is a git commit
- **THEN** the recipe has the published requirements, `R CMD INSTALL --build .` as its script, no patch, and no copied file, and the report names the package

#### Scenario: A patch that does not apply to the same version fails the run
- **WHEN** the published version is our version and a patch does not apply
- **THEN** the generator fails with exit code `2` and names the package and the patch

#### Scenario: A patch that does not apply to another version is left out
- **WHEN** the published version is not our version, one patch applies, and one patch does not apply
- **THEN** the recipe lists the patch that applies, the other patch is not in the recipe directory, and the report names it

### Requirement: The copied files are data for the generator and keep their license
The generator SHALL copy only regular files of `info/recipe/`, SHALL refuse a link or a path outside of that directory, and SHALL never copy a link script of conda (`*-link.sh`, `*-unlink.sh`). It SHALL run no copied file. The archive, its `info` part, and the recipe directory SHALL have a limit on their size. A recipe directory with a copied file SHALL hold the license text of the file: `recipe-scripts-license.txt` of the conda-forge archive, or the MIT text of `bioconda-recipes` under the same name. A conda-forge archive without that file SHALL fail the run.

#### Scenario: A link script does not reach the recipe
- **WHEN** the published recipe of a compiled package has `post-link.sh` and `build.sh`
- **THEN** the recipe directory has `build.sh` and no `post-link.sh`

#### Scenario: A link in the published recipe fails the run
- **WHEN** `info/recipe/build.sh` is a symbolic link
- **THEN** the generator fails with exit code `2` and names the package and the path

#### Scenario: A bioconda script gets the license of bioconda-recipes
- **WHEN** the published recipe comes from bioconda
- **THEN** the recipe directory has `recipe-scripts-license.txt` with the MIT text of `bioconda-recipes`
