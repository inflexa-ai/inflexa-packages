## MODIFIED Requirements

### Requirement: A layer on the ready environment of the base
With `--base <dir>`, `inflexa-pkg materialize` SHALL write a layer into `--prefix` when the complete environment is the ready environment of the base plus new files, and SHALL else write the complete environment. The ready environment SHALL be `<dir>/base-env` for `default` and `<dir>/base-tools` for `tools`, and `<dir>/base.lock` SHALL be its lockfile. A named environment SHALL have none. The layer SHALL hold exactly the paths of the complete environment that the ready one does not have, the folders above them, and `CACHEDIR.TAG` and `conda-meta/history`, which are the same in each prefix. The two together SHALL have the paths, the bytes, the modes, and the link targets of the complete environment, except for a package that comes from `pkg-cache/`: the layer SHALL have a copy or a hardlink in place of a link into `pkg-cache/`, so that the layer needs no other mount, and the record in `conda-meta/` of such a package SHALL name this way of the link. The record of a package of the base SHALL be the one of the ready environment, thus the metadata of its channel, such as its URL, can differ. No step reads this metadata from the prefix.

`materialize` SHALL decide before it writes the first file. It SHALL write a layer only when each of these is true:

- The ready environment and `base.lock` exist, `materialize` can read them, and `base.lock` has the environment for the platform.
- Each package of the base environment is in the lockfile of the project with the same SHA-256. A package without a SHA-256 SHALL not count as the same.
- The project has no two conda packages and no two wheels of one name.
- The records of `conda-meta/` in the ready environment are exactly the conda packages of `base.lock`, by SHA-256, each one time. The `.dist-info` folders that no conda package has are exactly its PyPI packages, by name and version.
- `<dir>/manifest.json` names `--prefix` as the prefix of the ready environment (`environments.<name>.prefix`), the SHA-256 of `<dir>/base.lock` (`base_lock.sha256`), and a release of `inflexa-pkg` that writes the same files as this one (`inflexa_pkg_version`, a string such as `0.5.0`). It is the only proof of these three. The release writes the same files when it is this version, or when it is not older than the first release with the files of this one and not newer than this one.
- Packages of the base that have one path, or a file above a path of another one, have the same order without and with the new packages, because this order decides which file stays.
- The wheels of the base have the same order in the two lockfiles, because the last wheel wins a path that two wheels have.
- `--custom-pkgs` has no archive for a package that is not a new package of the lockfile.
- No new package is a wheel of `pkg-cache/`.
- `lib/R/share` of the ready environment is a folder or is absent, because `materialize` writes the link of PROJ there.
- No new path is a path of the ready environment, no folder above a new path is a file or a link there, and no two new packages have one path. No new path is in the `.dist-info` or the `.data` folder of a wheel of the base, because the complete environment refuses such a path. The folder of an entry in `paths.json` SHALL count as such a path, and a folder above a file SHALL not.

The result SHALL say if the prefix is a layer. When `--base` is present and the prefix is complete, `materialize` SHALL write the reason to stderr as one line, without a control character of a path, and the JSON result SHALL have the same reason in `complete_because`. For a layer, and without `--base`, `complete_because` SHALL be null. The checks of the packages before the first write SHALL be the same for a new package of a layer as for a package of a complete environment.

#### Scenario: An install that only adds packages
- **WHEN** the lockfile has each package of the base, a conda package, a `noarch: python` package with an entry point, and a wheel with a script
- **THEN** the prefix has only their files, and the ready environment with the layer on top has the paths, the bytes, the modes, and the link targets of the complete environment

#### Scenario: A package of the base moves or leaves
- **WHEN** the lockfile has another version, or another build with the same version, of a package of the base, or does not have the package
- **THEN** the prefix has the complete environment, and stderr names the package

#### Scenario: A package of the base has no digest
- **WHEN** a package of `base.lock` has no SHA-256
- **THEN** the prefix has the complete environment

#### Scenario: A new package has a path of the base
- **WHEN** a new package has a file that a package of the base also has
- **THEN** the prefix is the one that `materialize` makes without `--base`

#### Scenario: A new path is in a folder of a wheel of the base
- **WHEN** a new conda package has a file in the `.dist-info` or the `.data` folder of a wheel of the base
- **THEN** `materialize` gives the answer that it gives without `--base`

#### Scenario: Two packages of one name
- **WHEN** the lockfile of the project has a second conda package or a second wheel with the name of a package of the base
- **THEN** `materialize` gives the answer that it gives without `--base`

#### Scenario: A new path is below a link of the base
- **WHEN** the base has the link `lib64` to `lib`, and a new package has `lib64/new.txt`
- **THEN** the prefix is the one that `materialize` makes without `--base`

#### Scenario: Two new packages have one path
- **WHEN** two new packages have the same file
- **THEN** the prefix is the one that `materialize` makes without `--base`

#### Scenario: The ready environment is not the one of base.lock
- **WHEN** the ready environment has one record too many, one too few, or one of another version, from conda or from PyPI, or a conda package with the same version and build and another SHA-256, or two records of one package
- **THEN** the prefix has the complete environment

#### Scenario: A damaged base
- **WHEN** `materialize` cannot read `base.lock`, `manifest.json`, or a record of the ready environment
- **THEN** the prefix has the complete environment, and stderr names the file

#### Scenario: A base without a ready environment
- **WHEN** `<dir>/base-env` does not exist
- **THEN** the prefix has the complete environment

#### Scenario: A new package comes from pkg-cache
- **WHEN** a new package of `tools` is only in `pkg-cache/`, because `default` of the base has it, and `pkg-cache/` is on another file system
- **THEN** the layer has its files as copies, and no link of the layer leads out of the prefix

#### Scenario: The ready environment has no PROJ link for R
- **WHEN** the ready environment has only one of `share/proj` and `lib/R/share`, and a new package brings the other one
- **THEN** the layer has the link `lib/R/share/proj` with the target `../../../share/proj`

#### Scenario: Another prefix
- **WHEN** `manifest.json` names another prefix than `--prefix` for the environment, also when one of the two paths starts or ends with the other one
- **THEN** the prefix has the complete environment, and the reason names the two prefixes

#### Scenario: A new package changes which file of the base stays
- **WHEN** two packages of the base have one path, or one has a file above a path of the other one, and with a new package the complete environment keeps the file of the other one
- **THEN** the prefix has the complete environment

#### Scenario: The wheels of the base have another order
- **WHEN** two wheels of the base have one path, and the lockfile of the project has them in another order than `base.lock`
- **THEN** the prefix has the complete environment

#### Scenario: Another base.lock
- **WHEN** the SHA-256 of `base.lock` is not the one in `manifest.json`
- **THEN** the prefix has the complete environment, and the reason names `base.lock`

#### Scenario: Another release made the ready environment
- **WHEN** `manifest.json` names a release of `inflexa-pkg` that is older than the first one with the files of this one, or that is newer than this one
- **THEN** the prefix has the complete environment, and the reason names this version and the one of `manifest.json`

#### Scenario: A release with the same files made the ready environment
- **WHEN** `manifest.json` names this version, or a release from the first one with the files of this one up to this one
- **THEN** the prefix has a layer

#### Scenario: A manifest without one of the fields
- **WHEN** the base has no `manifest.json`, or `manifest.json` does not have the prefix of the environment, the SHA-256 of `base.lock`, or the version of `inflexa-pkg`, or it has a value of another type there, or a text that is no release
- **THEN** the prefix has the complete environment, and the reason names `manifest.json` and what is absent

#### Scenario: A change of materialize gives other files
- **WHEN** a change of `materialize` gives a package another path, mode, content, or link target, and the first release with these files does not change with it
- **THEN** a test of the repository fails and names the constant to change
