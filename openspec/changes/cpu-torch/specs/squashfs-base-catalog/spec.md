## MODIFIED Requirements

### Requirement: Deterministic SquashFS base catalog image
The repository SHALL provide `scripts/base-catalog/build.sh`, which builds one read-only SquashFS image `base-catalog-<version>-<arch>.sqfs` from a manifest and a lockfile in `pixi.lock` format, in one run of the `base-catalog` stage of `images/Dockerfile` at fixed paths and with the PATH of the stage, with zstd, the time 0 for each file and for the image, root as the owner of each file, no extended attribute, and no path or time of the host in the image. Numba writes memory addresses into its cache entries, thus `build.sh --warm-cache-from <image>` SHALL take `warm-cache/` of another image in place of a run of the workloads. Two builds with the same lockfile, version, architecture, and `warm-cache/` SHALL give the same bytes, and the output directory SHALL hold the image and a `sha256sum` file `<image>.sha256` beside it. The builder image SHALL be for the architecture of `--arch`. The lockfile SHALL hold wheels and conda archives only: a pypi record that is not a wheel, a conda record that is not an archive, or a file name that is not one path component SHALL stop `build.sh` before `pixi`, and `build.sh` SHALL name the record. Each wheel SHALL come over HTTPS.

#### Scenario: Two builds of one lockfile give the same bytes
- **WHEN** `scripts/base-catalog/build.sh` runs two times with the same manifest, lockfile, version, and architecture, and the second run has `--warm-cache-from` with the image of the first run
- **THEN** the two images have the same SHA-256 and the two SHA-256 files have the same content

#### Scenario: Another version gives other bytes
- **WHEN** `scripts/base-catalog/build.sh` runs with another version and the same manifest and lockfile
- **THEN** the image has another name, `manifest.json` names the other version, and the bytes differ

#### Scenario: A program of the catalog with the name of a tool does not run in the build
- **WHEN** the builder image has a program with the name of a tool of the stage in `/opt/env/bin`, the first directory of the PATH of the runtime image
- **THEN** `build.sh` runs the tool of the stage and exits with code `0`

#### Scenario: A record of the lockfile without a hex sha256 stops the build
- **WHEN** the `sha256` of a record of the lockfile is not 64 hexadecimal digits
- **THEN** `build.sh` exits with a non-zero code, names the record, and does not start `pixi`

#### Scenario: A pypi record that is not a wheel fails the build before pixi
- **WHEN** the file of a pypi record of the lockfile does not end in `.whl`
- **THEN** `build.sh` exits with a non-zero code, names the record, and does not start `pixi`

#### Scenario: A file name that is not one path component fails the build before pixi
- **WHEN** the file name of a record of the lockfile is not one path component: it holds a percent escape other than `%2B`, or it starts with a dot
- **THEN** `build.sh` exits with a non-zero code, names the record, and does not start `pixi`

#### Scenario: A conda record that is not an archive fails the build before pixi
- **WHEN** the file of a conda record of the lockfile ends in neither `.conda` nor `.tar.bz2`
- **THEN** `build.sh` exits with a non-zero code, names the record, and does not start `pixi`

#### Scenario: A lockfile with refused records names each one
- **WHEN** the lockfile holds a pypi record that is not a wheel, a conda record that is not an archive, and a record without a hex sha256
- **THEN** `build.sh` exits with a non-zero code, names the three records in one run, and does not start `pixi`

#### Scenario: A conda archive that is not name-version-build stops the build
- **WHEN** the file of a conda record of the lockfile is not `<name>-<version>-<build>` followed by `.conda` or `.tar.bz2`
- **THEN** `build.sh` exits with a non-zero code with one error that names the record, and prints no record list

#### Scenario: A record whose URL names no file stops the build
- **WHEN** the URL of a record of the lockfile has no path with a file name, or does not parse
- **THEN** `build.sh` exits with a non-zero code with one error that names the record, and prints no record list

#### Scenario: A wheel whose URL is not HTTPS fails the build
- **WHEN** the URL of a wheel of the lockfile has another scheme than HTTPS
- **THEN** `build.sh` exits with a non-zero code, names the wheel, and unpacks nothing of it

#### Scenario: A wheel whose sha256 is not the one of the lockfile fails the build
- **WHEN** the lockfile names another `sha256` for a wheel than the wheel that its URL gives
- **THEN** `build.sh` exits with a non-zero code, names the wheel, and unpacks nothing of it

#### Scenario: The build refuses what it cannot build
- **WHEN** `scripts/base-catalog/build.sh` runs with an unknown architecture, a version with another character than letters, digits, dot, underscore, or hyphen, a builder image that docker does not have or that is for another architecture, a manifest and a lockfile in two directories, or a lockfile that is not fresh for the manifest
- **THEN** `build.sh` exits with a non-zero code and names the cause before it starts the builder container

#### Scenario: A wheel with a local version keeps the file name of its URL
- **WHEN** the URL of a pypi record ends with `torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64.whl`
- **THEN** its directory in `pkg-cache/wheels/` is `torch-2.15.0%2Bcpu-cp312-cp312-manylinux_2_28_x86_64`, the name that `inflexa-pkg` gives it
