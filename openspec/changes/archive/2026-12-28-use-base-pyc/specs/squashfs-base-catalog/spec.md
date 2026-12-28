## MODIFIED Requirements

### Requirement: Deterministic SquashFS base catalog image
The repository SHALL provide `scripts/base-catalog/build.sh`, which builds one read-only SquashFS image `base-catalog-<version>-<arch>.sqfs` from a manifest and a lockfile in `pixi.lock` format, in one run of the `base-catalog` stage of `images/Dockerfile` at fixed paths and with the PATH of the stage, with zstd, the time 0 for the image and for each entry but the sources of the requirement "Python uses the .pyc files of the image", root as the owner of each file, no extended attribute, and no path or time of the host in the image. Numba writes memory addresses into its cache entries, thus `build.sh --warm-cache-from <image>` SHALL take `warm-cache/` of another image in place of a run of the workloads. Two builds with the same lockfile, version, architecture, and `warm-cache/` SHALL give the same bytes, and the output directory SHALL hold the image and a `sha256sum` file `<image>.sha256` beside it. The builder image SHALL be for the architecture of `--arch`. The lockfile SHALL hold wheels and conda archives only: a pypi record that is not a wheel, a conda record that is not an archive, or a file name that is not one path component SHALL stop `build.sh` before `pixi`, and `build.sh` SHALL name the record. Each wheel SHALL come over HTTPS.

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

### Requirement: Check of an image against the lockfile
The repository SHALL provide `scripts/base-catalog/check.sh --image <sqfs> --builder <image> --runtime <image> --arch <amd64|arm64> --version <version> --lock <pixi.lock>`. The image SHALL have the contract name `base-catalog-<version>-<arch>.sqfs` with its SHA-256 file beside it, else `check.sh` SHALL exit with code `2`. The repository SHALL provide `scripts/base-catalog/sha256-file.sh <image>`, which SHALL pass only when the file `<image>.sha256` holds exactly one line with the sha256 of the image and the file name of the image. `check.sh` SHALL need root, SHALL read the SHA-256 file through `sha256-file.sh` first and stop when it does not match, SHALL stop before the mount with a non-zero code and name the tool when `find`, `bash`, `realpath`, or `python3` is not on its PATH or resolves inside `/opt/env` on its host. Each container that `check.sh` runs SHALL have the PATH of the stage (`/usr/bin:/bin`), thus no program of the image under test runs as the checker. The replay of the warm caches SHALL be the one exception: only the Python of the prefix can load an entry, and it prints the result. `check.sh` SHALL mount the image with `mount -t squashfs -o loop,ro`, and SHALL exit with code `1` and name each failed check when one of these fails: the mount; the layout; the read-only mount; `base.lock` equal to the lockfile; `manifest.json`, `sbom.cdx.json`, the package directories, the packages of the prefixes, and the hardlinks of the prefixes against the lockfile; the links of the prefixes and of `pkg-cache/`; the setuid and setgid bits and the file types; the read of each regular file and each directory as uid 1000; the times of the sources with a `.pyc` file; the replay of the warm caches (spec `warm-caches`); and `inflexa-pkg load-check --prefix /opt/env --prefix /opt/tools` in the `runtime` image as uid 1000 with no network and no Linux capability, with `--exceptions` and the `check-exceptions.toml` of that image. Each container of `check.sh` that only reads the image SHALL have no network, no Linux capability, and `no-new-privileges`, and SHALL run the `inflexa-pkg` of the `runtime` image, not a program of the prefix.

The repository SHALL provide `scripts/base-catalog/host-run.sh <command> [args...]`, which SHALL run a command of the repository as root in the mount namespace of the docker host from a `--privileged --pid=host` container of the builder image, for a runner whose user has docker and no sudo. The shell on the host SHALL have the PATH and the HOME of root on the host, not those of the image, and that environment SHALL start before `nsenter`, because the lookup of the next program after the change of the namespace uses the PATH of the caller.

#### Scenario: A read-only loop mount exposes the prefixes and the package cache
- **WHEN** `check.sh` mounts the image with `mount -t squashfs -o loop,ro`
- **THEN** `base-env/`, `base-tools/`, and `pkg-cache/` are readable at once and a write into the mount fails

#### Scenario: The first program of the host is looked up with the PATH of the host
- **WHEN** `/opt/env/bin/env` of the host is a program that exits with code `1`, and `host-run.sh` runs a command
- **THEN** the program of `/opt/env/bin` does not run, the command runs with the PATH of the host, and `host-run.sh` exits with code `0`

#### Scenario: The image passes each check
- **WHEN** `check.sh` runs on the image of a build of the lockfile
- **THEN** it exits with code `0` and prints `all base catalog checks passed`

#### Scenario: A tool of the check that resolves inside /opt/env stops the check
- **WHEN** `check.sh` starts on a host where its PATH resolves `find`, `bash`, `realpath`, or `python3` inside `/opt/env`
- **THEN** `check.sh` exits with a non-zero code, names the tool, and mounts nothing

#### Scenario: A link of the image that names a file of the host fails the layout check
- **WHEN** the file of a prefix placeholder in the image is a symlink to a file that is not in the image
- **THEN** `check.sh` exits with code `1`, the check of the layout names the file, and no file of the host is read

#### Scenario: A manifest with an extra or a missing nested key fails the check
- **WHEN** `manifest.json` holds a nested key that the build does not write, or lacks a nested key that the build writes
- **THEN** `check.sh` exits with code `1` and names the key

#### Scenario: A tool of the check that is not on the PATH stops the check
- **WHEN** `check.sh` starts on a host where its PATH does not hold `find`, `bash`, `realpath`, or `python3`
- **THEN** `check.sh` exits with a non-zero code, names the tool, and mounts nothing

#### Scenario: A program of the prefix with the name of a tool of the check does not hide a link that leaves the prefix
- **WHEN** `base-env/bin/` of the image holds `bash`, `grep`, `ls`, `python3`, `readlink`, `realpath`, and `find` that print nothing, and the prefix holds a layout defect or a symlink that resolves outside the prefix
- **THEN** `check.sh` exits with code `1` and reports the defect

#### Scenario: A container of the check that does not start gives a named failure
- **WHEN** a container of `check.sh` cannot start
- **THEN** `check.sh` exits with code `1` and prints a `FAIL:` line with the text of the error

#### Scenario: A SHA-256 file that names another file fails before the mount
- **WHEN** the SHA-256 file beside the image holds the sha256 and the name of another file that is there
- **THEN** `check.sh` exits with code `1`, names the SHA-256 check, and mounts nothing

#### Scenario: A SHA-256 file with a NUL byte fails before the mount
- **WHEN** the SHA-256 file beside the image differs from its one expected line by a NUL byte
- **THEN** `check.sh` exits with code `1`, names the SHA-256 check, and mounts nothing

#### Scenario: A SHA-256 file with a second line fails before the mount
- **WHEN** the SHA-256 file beside the image has a second line
- **THEN** `check.sh` exits with code `1`, names the SHA-256 check, and mounts nothing

#### Scenario: The load check reads the exceptions of the runtime image
- **WHEN** `check-exceptions.toml` of the `runtime` image has a row of `load-check` for a package of the image under test, and the package does not have that failure
- **THEN** `check.sh` exits with code `1` and names the package of the row

#### Scenario: An image without its SHA-256 file fails before the mount
- **WHEN** the file `<image>.sha256` is absent
- **THEN** `check.sh` exits with code `2`

#### Scenario: The shell on the host has the PATH of the host
- **WHEN** `host-run.sh` runs a command that prints its `PATH`
- **THEN** the PATH is that of root on the host, without `/opt/env/bin`

#### Scenario: A changed byte of the image fails the checksum check
- **WHEN** one byte of a copy of the image differs from the image that the SHA-256 file names, and the copy without the change passed each check
- **THEN** `check.sh` exits with code `1`, names the SHA-256 check, and mounts nothing

#### Scenario: A file that is not a SquashFS image fails the loop mount
- **WHEN** the image argument is a file that `mount -t squashfs` refuses
- **THEN** `check.sh` exits with code `1` and names the loop mount

#### Scenario: An image without its contract name fails before the mount
- **WHEN** the image argument has another name than `base-catalog-<version>-<arch>.sqfs`
- **THEN** `check.sh` exits with code `2` and names the contract name

#### Scenario: A pkg-cache directory that the lockfile names fails the check
- **WHEN** a package directory is removed from `pkg-cache/` and the image is packed again
- **THEN** `check.sh` exits with code `1` and names the directory

#### Scenario: A manifest.json with another version fails the manifest check
- **WHEN** `manifest.json` of the image names another version than the argument `--version`, has a key that the build does not write, has no key that the build writes, or names a count that the image does not hold
- **THEN** `check.sh` exits with code `1` and names the two versions, the key, or the count

#### Scenario: An sbom.cdx.json without the packages of the lockfile fails
- **WHEN** the components of `sbom.cdx.json` are not the conda packages and the PyPI wheels of the lockfile
- **THEN** `check.sh` exits with code `1` and names a package that is absent or a component that the lockfile does not name

#### Scenario: An sbom.cdx.json with a serial number fails
- **WHEN** `sbom.cdx.json` has a serial number or a time
- **THEN** `check.sh` exits with code `1` and names the file

#### Scenario: A file that uid 1000 cannot read fails
- **WHEN** a regular file of `base-env/` has the mode `0600`
- **THEN** `check.sh` exits with code `1` and names the file

### Requirement: The rules of the check and the publication
`scripts/base-catalog/check.sh` and `scripts/base-catalog/publish.sh` SHALL obey four rules, word for word:
1. The host touches no path of the image: no read, no write, no docker -v mount, no blocking open. All host-image interaction goes through a container that mounts the image read-only, or through lstat on the host. lstat before each -v (refuse a link or a non-directory), the write probe runs inside the container (or touch -h), never cmp, cat, or realpath of an image path on the host.
2. The special-file check runs first and is fatal: it is the first check of check.sh, and the spec states the order.
3. manifest.json is compared to one literal at every level. The test iterates the cases: any one key missing or renamed, at any depth, fails.
4. publish has two strict phases: read and verify every checksum (a failure writes nothing), then write all. Collect, then act; not a reordering of one loop.

This is the order of `check.sh`. Before the mount: the SHA-256 file. After the mount: the bind sources (`lstat`: the mountpoint, `base-env`, `base-tools`, `pkg-cache`, and `warm-cache` are directories and not links), then the special files and the links below `warm-cache/` (a failure stops the check), the layout, the read-only mount, `base.lock`, the manifest and the SBOM, the symlinks of the prefixes and `pkg-cache/`, the permissions for uid 1000, the times of the sources with a `.pyc` file, `load-check`, and the replay of the warm caches.

#### Scenario: An entry at the path of the write probe fails the check and writes nothing on the host
- **WHEN** the image holds a symlink, a file, or a directory at the path of the write probe
- **THEN** `check.sh` exits with code `1`, names the entry, and the host holds no file at the target of the symlink

#### Scenario: A probe that does not refuse fails the read-only check
- **WHEN** the probe of the read-only mount exits with code `0`, fails with another message than `Read-only file system`, or its container does not start
- **THEN** `check.sh` exits with code `1` and names the exit status and the message of the probe

#### Scenario: A prefix that is a link fails the check before its mounts
- **WHEN** `base-env`, `base-tools`, or `warm-cache` of the image is a symlink
- **THEN** `check.sh` exits with code `1`, names the directory, and runs no container

#### Scenario: A special file fails the check first and stops the check
- **WHEN** the image holds a FIFO in place of `base.lock`
- **THEN** `check.sh` exits with code `1` with one failed check, the check of the special files, and no other check opens a file of the image

#### Scenario: Any one key of manifest.json missing or renamed fails the check
- **WHEN** one key of the shape of `manifest.json` is absent or has another name, at any depth
- **THEN** `check.sh` exits with code `1` and names the key

#### Scenario: An object at a leaf of manifest.json fails the check
- **WHEN** a leaf of `manifest.json` is an object or an array, for example the path of the record of `warm-cache/`
- **THEN** `check.sh` exits with code `1` and names the leaf

#### Scenario: A Boolean where the build writes the schema number fails the check
- **WHEN** a leaf of `manifest.json` that the build writes as a number is a Boolean or a float
- **THEN** `check.sh` exits with code `1` and names the leaf and the two values

#### Scenario: A version with an absent object and a failing object writes nothing
- **WHEN** the bucket holds no object of one architecture, and an object of another architecture with other bytes or without a stored checksum
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes nothing

## ADDED Requirements

### Requirement: Python uses the .pyc files of the image
CPython uses a `.pyc` file with a time only when its source has this time and the size that the file holds. `build.sh` SHALL give the time 0 to each entry of the image, but not to a source that has a `.pyc` file with a time and its size in `__pycache__/`. When the unpacked source has the time that such a file holds, or a time one second later, the source SHALL have the held time in the image: an archive can have a rounded time, and a `.pyc` file holds the time without its fraction. Each other such source SHALL keep the time of its archive, thus a `.pyc` file that is out of date in its archive stays out of date, and Python compiles the source. `build.sh` SHALL change the content of no file for this. A link SHALL count neither as a source nor as a `.pyc` file. A source that `materialize` writes with the prefix has another size, thus Python compiles it.

`check.sh` SHALL fail and name the source when a source with a `.pyc` file with a time and its size has the time 0, or a time one second after the held one. It SHALL also fail when the image has no such source.

#### Scenario: Python uses the .pyc files of its standard library
- **WHEN** the Python of `base-env/` imports modules of its standard library with `python -v`, with `base-env/` read-only
- **THEN** it reports no `bytecode is stale`

#### Scenario: Each other entry has the time 0
- **WHEN** an entry of the image has another time than 0
- **THEN** it is a source with a `.pyc` file

#### Scenario: A .pyc file that is out of date in its archive stays out of date
- **WHEN** the archive gives a source a time two seconds after the time in its `.pyc` file, or before it
- **THEN** the source keeps the time of the archive

#### Scenario: A source that lost its time fails the check
- **WHEN** a source of a prefix, or a source of `pkg-cache/` that no prefix has, has the time 0, and its `.pyc` file holds another time
- **THEN** `check.sh` exits with code `1` and names the source
