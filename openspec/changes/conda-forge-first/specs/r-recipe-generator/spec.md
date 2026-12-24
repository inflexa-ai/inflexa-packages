## MODIFIED Requirements

### Requirement: SystemRequirements map to conda-forge host libraries through the rules
For a noarch package, and for a compiled package with no published recipe, the generator SHALL match the `patterns` of the vendored rules of `rstudio/r-system-requirements` case-insensitively against `SystemRequirements`, add the mapped `conda-forge` packages of each matched rule to `requirements.host` (and to `build` for the build tools), and list each matched rule that has no counterpart in its report. When no rule matches the text, the report SHALL have the text. A library counterpart SHALL be the `conda-forge` package that holds its headers and its configuration program, such as `libxml2-devel` for `libxml2`. A library that `conda-forge` publishes in some builds without `run_exports` SHALL be listed in `run` too, such as `imagemagick`, `libglu`, and `udunits2`. A header library, such as `eigen`, SHALL be in `host` alone, and the rule `boost` SHALL map to `libboost-devel`. A test SHALL read a recorded copy of the `conda-forge` `run_exports.json` index (CEP 12) for `linux-64` and `linux-aarch64`, and SHALL fail when a library that a rule or the fixed host set lists in `host` alone is absent from the record or has a build of its latest version without `run_exports`. A live test with `#[ignore]` SHALL write the record from the index and fail when the record changed.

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

### Requirement: The published recipe gives the build facts of a compiled package
conda-forge and bioconda keep the recipe of each package in `info/recipe/` of the archive. For a package that has a row in the lock with a `published` archive, and for a compiled package of an ad hoc run without a row, the generator SHALL take the system packages of `build`, `host`, and `run`, the script with its files, the patches, and the rpaths of a compiled package from its published recipe, and SHALL add only the fixed build set. It SHALL take no R package (`r-*`, `bioconductor-*`) from the published recipe: `DESCRIPTION` SHALL be the only source of the R dependencies. The recipe SHALL run a copied script as `script: {file: build.sh}`. The generator SHALL read the `SystemRequirements` rules for a compiled package only when the package has no published recipe, and `V8`, whose override replaces the published recipe, SHALL take none. The variables of an override SHALL apply to each form of the script: as `export` lines before the commands, or as `env` next to `file`. The override of `arrow` SHALL only add `LIBARROW_BUILD=false` and `LIBARROW_BINARY=false`: the published script does not apply to our source, and without them `configure` builds or downloads its own Arrow C++ library with no error when `libarrow` does not match. A noarch package SHALL never take a published recipe. The published archive of a package without a row SHALL be the one that `lock` pins for a new row. When that archive has no usable recipe, or its recipe does not render or does not apply, the report SHALL name the package and the reason, and the package SHALL use the rules.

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

### Requirement: The report of generate as JSON
`inflexa-r-recipes generate --json` SHALL print the report as one JSON document on stdout. `packages` SHALL have each package of the closure, with its conda `name`, its `version`, its `kind` (`noarch` or `arch` for a recipe, `locked` for a package that keeps its row of `--lock`, `skipped` for a package of `--channel`), and `root`: the flag of the command line that names it (`cran`, `bioc`, or `github`), or null. A package with a recipe SHALL also have `requirements`, with the `host` and the `run` requirements of the recipe, where a call of `pin_compatible` is the bare name of its package and a call of `compiler` is absent, and `unmapped`, the rules of its `SystemRequirements` with no counterpart. Without `--json`, stdout SHALL not change.

#### Scenario: A GitHub root has the name of its DESCRIPTION
- **WHEN** a run gets `--github owner/Repo@<commit>` and `--json`
- **THEN** `packages` has `r-<package>` of its `DESCRIPTION` with its version and the root `github`

#### Scenario: A root that the lock has
- **WHEN** a run gets `--cran <name>` for a package of `--lock` and `--json`
- **THEN** `packages` has the package with the version of its row, the kind `locked`, and the root `cran`

#### Scenario: The requirements of a recipe
- **WHEN** a run with `--json` writes the recipe of a compiled package with `Imports: dep (>= 1.1)`, `LinkingTo: headers`, and a requirement for `rust`
- **THEN** the package has `r-dep >=1.1` in `host` and `run`, `r-headers` in `host` only, and `rust` in `unmapped`
