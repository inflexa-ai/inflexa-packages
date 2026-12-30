## ADDED Requirements

### Requirement: The generator writes a script that makes no tarball of R
Each script that the generator writes SHALL install the package with `R CMD INSTALL .`, for a run for a user and for the catalog. It SHALL not have `--build`, because `rattler-build` makes the archive from the installed files and no step reads the tarball of R. A script that the recipe takes from a published recipe SHALL stay as it is, also with `--build`.

#### Scenario: A package in a subfolder
- **WHEN** a run gets `--github owner/repo/pkg`
- **THEN** the script of the recipe is `cd pkg && R CMD INSTALL .`

#### Scenario: A package with a published script
- **WHEN** a compiled package takes the `build.sh` of its published recipe, and this file has `R CMD INSTALL --build .`
- **THEN** the recipe has `script: {file: build.sh}`, and the text of `build.sh` does not change

## MODIFIED Requirements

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
