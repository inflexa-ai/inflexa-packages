## MODIFIED Requirements

### Requirement: Layout of the image
The image SHALL hold `pkg-cache/<name>-<version>-<build>/` for each conda package of the `default` and `tools` environments on the platform, `pkg-cache/wheels/<wheel>/` for each PyPI wheel of these environments, unpacked only after its sha256 matched the `sha256` of the lockfile, and nothing else below `pkg-cache/`: each directory has the name that the lockfile gives, and no file sits beside the directories. The image SHALL hold `base-env/` and `base-tools/` with `default` and `tools` materialized at `/opt/env` and `/opt/tools`, `warm-cache/` with the caches and their record (spec `warm-caches`), `base.lock` byte-equal to the lockfile, `manifest.json`, and `sbom.cdx.json`. Each file that a prefix shares with `pkg-cache/` SHALL be a hardlink in the image. `manifest.json` SHALL be JSON with exactly these keys: the schema number, the version, the architecture, the platform, the image name, the version of the `inflexa-pkg` that made the prefixes (`inflexa_pkg_version`), the counts of the conda packages and of the wheels of `pkg-cache/`, the directory, the contract path, and the count of the conda packages of each prefix, the directory of the warm caches, the path and the sha256 of their record, and the sha256 of `base.lock` and of `sbom.cdx.json`. `sbom.cdx.json` SHALL be the CycloneDX 1.6 SBOM of the packages of the two environments on the platform, without serial number and without time.

#### Scenario: The image holds the layout of the contract
- **WHEN** the image is mounted read-only
- **THEN** `base-env/`, `base-tools/`, `pkg-cache/`, and `warm-cache/` are directories, `warm-cache/` holds `numba-cache/`, `matplotlib_config/`, and `record.json`, and `base.lock`, `manifest.json`, and `sbom.cdx.json` are files

#### Scenario: The package cache holds each package of the lockfile
- **WHEN** the directories of `pkg-cache/` and of `pkg-cache/wheels/` are compared with the lockfile
- **THEN** `pkg-cache/` holds one directory with the name of each conda archive and `pkg-cache/wheels/` one directory with the name of each PyPI wheel of the `default` and `tools` environments on the platform in the lockfile, no other directory and no file is there, and `manifest.json` names these counts

#### Scenario: A package directory with another name fails the check
- **WHEN** a directory of `pkg-cache/` has a name that the lockfile does not give, or a file sits beside the package directories
- **THEN** `check.sh` exits with code `1` and names the directory or the file

#### Scenario: The prefixes are materialized at their contract paths with hardlinks
- **WHEN** `base-env/` and `base-tools/` are inspected
- **THEN** a file with a prefix placeholder of `base-env/` names `/opt/env`, each symlink of a prefix resolves inside the prefix in the view of a consumer (an absolute target is below the contract path of that prefix), and each file that a record of a prefix lists is in the prefix, with its inode in `pkg-cache/` when the record lists it as a hardlink without a prefix placeholder

#### Scenario: The packages of a prefix are those of its environment in the lockfile
- **WHEN** the records of `conda-meta/` and the `*.dist-info` directories of `site-packages/` of each prefix are compared with the packages of the environment of that prefix in the lockfile
- **THEN** each package of the lockfile has its record, and each record is a package of the lockfile

#### Scenario: A prefix without a package of its environment fails
- **WHEN** the record of a package is removed from `conda-meta/` of a prefix and the count in `manifest.json` is adjusted
- **THEN** `check.sh` exits with code `1` and names the package

#### Scenario: A prefix without a file that a record lists fails
- **WHEN** a file that the record of a package lists is absent from the prefix
- **THEN** `check.sh` exits with code `1` and names the file

#### Scenario: An absolute symlink through an absolute symlink of the prefix passes
- **WHEN** a symlink of a prefix has an absolute target below the contract path, and a directory of that target is an absolute symlink of the prefix
- **THEN** the check of the links reports nothing

#### Scenario: A prefix without a library fails load-check
- **WHEN** `libX11.so.6` is removed from `base-env/lib/` of the image
- **THEN** `inflexa-pkg load-check --prefix /opt/env` exits `1` and names the library

#### Scenario: A symlink of a prefix to a path outside its prefix fails
- **WHEN** a symlink of `base-env/` points with an absolute target to a path outside `/opt/env`, or with a target that resolves outside the prefix (`..` in an absolute target, or a relative target), or its target does not resolve
- **THEN** the check of the links reports the symlink and its target

#### Scenario: A prefix with a package as copies fails
- **WHEN** the files that the record of a package lists as hardlinks are copies with one link in a prefix, or each file of the prefix is a copy
- **THEN** the check of the packages and the hardlinks reports the files that are not a hardlink into `pkg-cache/`

#### Scenario: A setuid file of the image fails
- **WHEN** a file of the image has the setuid or the setgid bit, or an entry is a device, a FIFO, or a socket
- **THEN** `check.sh` exits with code `1` and names the entry

#### Scenario: A FIFO of the image fails
- **WHEN** an entry of the image is a FIFO
- **THEN** `check.sh` exits with code `1` and names the entry

#### Scenario: The manifest names the inflexa-pkg that made the prefixes
- **WHEN** `manifest.json` names another version of `inflexa-pkg` than the one of the builder image
- **THEN** `check.sh` exits with code `1` and names the two versions
