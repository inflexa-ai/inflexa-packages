# catalog-licenses Specification

## Purpose
Defines `inflexa-catalog check-licenses`, which refuses a package of the base image or of our channel that states no open license and has no review in `base-licenses.toml`.

## Requirements

### Requirement: Each package that we publish has an open license or a review
`inflexa-catalog check-licenses` SHALL read each conda package and each wheel of each environment and platform of `pixi.lock`, and each recipe of `--recipes-dir`. It SHALL exit non-zero when one of them is not clear, and one run SHALL name each of them with its version and its stated license. A package is clear when one of these is true:

- Each license that it states is open. An SPDX expression is open when it is true with only the ids of the open licenses of `inflexa_pkg::licenses`, with or without an exception of SPDX that a person read: `GCC-exception-2.0`, `GCC-exception-3.1`, or `LLVM-exception`. A `LicenseRef`, and each text that is not an SPDX expression, is open only when `open_names` of `base-licenses.toml` has it.
- `base-licenses.toml` has a row with its ecosystem, its name, its version, its stated license, and the SHA-256 that `pixi.lock` has for its archive. A recipe has no archive yet, thus its row needs no SHA-256.

A wheel states its `License-Expression`, its `License` field, and each of its license classifiers. Of a `License` field that is a complete text, the first line counts. An index without the metadata of a wheel SHALL be an error, and not a wheel without a license. The metadata of the release SHALL NOT count, because another file of the release can state another license. A recipe whose license is not a plain text SHALL be an error.

`ci.yml` SHALL run the command on the files of the repository.

#### Scenario: A package without a clearance
- **WHEN** two packages of different environments state no license and `LicenseRef-x`, and no row names them
- **THEN** the command exits non-zero and names the two packages

#### Scenario: A choice of licenses
- **WHEN** one package states `MIT OR LicenseRef-x`, and another one `MIT AND LicenseRef-x`
- **THEN** only the second one needs a row

#### Scenario: A limit beside an open classifier
- **WHEN** the `License` field of a wheel is `Free for non-commercial use`, and its classifier is the MIT license
- **THEN** the wheel needs a row

### Requirement: A review is for the archives whose text a person read
Each row of `base-licenses.toml` SHALL have a reason, and a link to a file on GitHub or GitLab, of a commit or of a tag that is a version. A row SHALL clear no other version, no other stated license, and no archive of `pixi.lock` that it does not name. The command SHALL print the SHA-256 of each archive that is not clear. For a recipe, it SHALL say that no archive exists yet. The command SHALL exit non-zero and name each row, each archive of a row, and each name of `open_names` that no package uses, except a row for a package of `r-lock.json` with the same version, because the channel gets such a package before `pixi.lock` can name it.

#### Scenario: A new version or a changed license
- **WHEN** a package with a row gets a new version, or states another license
- **THEN** the command exits non-zero, and names the package and the row

#### Scenario: A new build with a changed license text
- **WHEN** a package with a row gets a new build with the same version and the same stated license
- **THEN** the command exits non-zero, and names the package, the new archive, and the archive of the row

### Requirement: Our channel gets no package without a clearance
`packages.yml` SHALL run `check-licenses` on the generated recipes and the ones of `python-recipes/`, before `dag-plan`. The command SHALL name each package of `r-lock.json` that no recipe, no lock, and no row has, as not checked.

#### Scenario: A new R package with its own license file
- **WHEN** the recipe of a new R package states `LicenseRef-<package>`, and no row names it
- **THEN** the plan stops, and no package is built or published

#### Scenario: The archive of the new package
- **WHEN** a row without an archive clears a recipe, and `pixi.lock` then gets the package
- **THEN** the command exits non-zero until the row names the archive
