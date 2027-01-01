## MODIFIED Requirements

### Requirement: Layout of the image
The image SHALL hold `pkg-cache/<name>-<version>-<build>/` for each conda package of the `default` and `tools` environments on the platform, `pkg-cache/wheels/<wheel>/` for each PyPI wheel of these environments, unpacked only after its sha256 matched the `sha256` of the lockfile, and nothing else below `pkg-cache/`: each directory has the name that the lockfile gives, and no file sits beside the directories. The image SHALL hold `base-env/` and `base-tools/` with `default` and `tools` materialized at `/opt/env` and `/opt/tools`, `warm-cache/` with the caches and their record (spec `warm-caches`), `base.lock` byte-equal to the lockfile, `manifest.json`, and `sbom.cdx.json`. Each file that a prefix shares with `pkg-cache/` SHALL be a hardlink in the image. A script of `base-tools/` with the interpreter of its tool (spec `pkg-materialize`) is another file, and its record has `sha256_in_prefix`. `manifest.json` SHALL be JSON with exactly these keys: the schema number, the version, the architecture, the platform, the image name, the version of the `inflexa-pkg` that made the prefixes (`inflexa_pkg_version`), the counts of the conda packages and of the wheels of `pkg-cache/`, the directory, the contract path, and the count of the conda packages of each prefix, the directory of the warm caches, the path and the sha256 of their record, and the sha256 of `base.lock` and of `sbom.cdx.json`. `sbom.cdx.json` SHALL be the CycloneDX 1.6 SBOM of the packages of the two environments on the platform, without serial number and without time.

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
- **THEN** a file with a prefix placeholder of `base-env/` names `/opt/env`, each symlink of a prefix resolves inside the prefix in the view of a consumer (an absolute target is below the contract path of that prefix), and each file that a record of a prefix lists is in the prefix, with its inode in `pkg-cache/` when the record lists it as a hardlink without a prefix placeholder and without `sha256_in_prefix`, and with this sha256 when the record has `sha256_in_prefix` and no placeholder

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

### Requirement: Check of an image against the lockfile
The repository SHALL provide `scripts/base-catalog/check.sh --image <sqfs> --builder <image> --runtime <image> --arch <amd64|arm64> --version <version> --lock <pixi.lock>`. The image SHALL have the contract name `base-catalog-<version>-<arch>.sqfs` with its SHA-256 file beside it, else `check.sh` SHALL exit with code `2`. The repository SHALL provide `scripts/base-catalog/sha256-file.sh <image>`, which SHALL pass only when the file `<image>.sha256` holds exactly one line with the sha256 of the image and the file name of the image. `check.sh` SHALL need root, SHALL read the SHA-256 file through `sha256-file.sh` first and stop when it does not match, SHALL stop before the mount with a non-zero code and name the tool when `find`, `bash`, `realpath`, or `python3` is not on its PATH or resolves inside `/opt/env` on its host. Each container that `check.sh` runs SHALL have the PATH of the stage (`/usr/bin:/bin`), thus no program of the image under test runs as the checker. These checks SHALL be exceptions, and each one SHALL pass only when the program prints its result: the replay of the warm caches, because only the Python of the prefix can load an entry, the check of the `.pyc` files, because only the Python of the prefix knows if a source compiles for it, the check of the Python that R finds, the check of the end of `rpy2`, and the check of the modules of `/opt/tools`. `check.sh` SHALL mount the image with `mount -t squashfs -o loop,ro`, and SHALL exit with code `1` and name each failed check when one of these fails: the mount; the layout; the read-only mount; `base.lock` equal to the lockfile; `manifest.json`, `sbom.cdx.json`, the package directories, the packages of the prefixes, and the hardlinks of the prefixes against the lockfile; the links of the prefixes and of `pkg-cache/`; the setuid and setgid bits and the file types; the read of each regular file and each directory as uid 1000; the times of the sources with a `.pyc` file, and the hash of each `.pyc` file; the `.pyc` files of the sources in `site-packages`; the replay of the warm caches (spec `warm-caches`); when the lockfile has `r-reticulate`, a call of `numpy` from R, with the Python of `/opt/env`, through the environment of the `runtime` image; when the lockfile has `rpy2-rinterface` too, the end of a Python process whose R code asks `reticulate` for `numpy` through `rpy2`, in 120 seconds; when the lockfile has `bcftools`, a plot of `plot-vcfstats` with the `PATH` of a session, and `import distutils.version` in the Python of `/opt/tools`, in 120 seconds; and `inflexa-pkg load-check --prefix /opt/env --prefix /opt/tools` in the `runtime` image as uid 1000 with no network and no Linux capability, with `--exceptions` and the `check-exceptions.toml` of that image. Each container of `check.sh` that only reads the image SHALL have no network, no Linux capability, and `no-new-privileges`, and SHALL run the `inflexa-pkg` of the `runtime` image, not a program of the prefix.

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

#### Scenario: R finds no Python
- **WHEN** the lockfile has `r-reticulate`, and `reticulate` of the image finds no Python with no network
- **THEN** `check.sh` exits with code `1`, and the check of the Python of R names the message of R

#### Scenario: A Python process that runs R does not end
- **WHEN** the lockfile has `r-reticulate` and `rpy2-rinterface`, and a Python process that asks `reticulate` for `numpy` through `rpy2` does not end in 120 seconds
- **THEN** `check.sh` exits with code `1`, and the check of the end of `rpy2` names the exit code `124`

#### Scenario: A plot script of a tool does not find matplotlib
- **WHEN** the lockfile has `bcftools`, and `plot-vcfstats` starts a Python that has no matplotlib
- **THEN** `check.sh` exits with code `1`, and the check of the modules of `/opt/tools` names the message of Python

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
