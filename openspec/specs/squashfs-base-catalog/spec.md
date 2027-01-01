# squashfs-base-catalog Specification

## Purpose
This specification defines the deterministic read-only SquashFS image of the base catalog: its build from the lockfile of the catalog, the check of an image against that lockfile, its publication to the artifact bucket, and the workflow that builds, checks, and publishes it. A node hydrates the image and exposes the two prefixes and the package cache of the catalog read-only.

## Requirements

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

### Requirement: Tests of the build, the check, and the publication on a fixture
The repository SHALL provide `scripts/base-catalog/test.sh`, which SHALL need root and docker, SHALL build the `runtime-base` (`runtime` without its license texts) and `base-catalog` images of `images/Dockerfile`, and SHALL run each scenario of the requirements above on the fixture `scripts/base-catalog/smoke/` (an environment `default` with a Python and PyPI wheels and an environment `tools`) on the architecture of the docker daemon. Each image defect SHALL come from an image that `unsquashfs` and `mksquashfs` make from a good image (unpacking the good image once and mutating per-case `overlayfs` views packed with `mksquashfs -comp zstd`), and the same image without the defect SHALL pass each check. Independent defect cases MAY run in parallel in isolated per-case directories up to a bounded worker count, with deterministic output and full unmount and cleanup on exit. The publication SHALL run in `test.sh` against a fake of the AWS CLI that keeps the bucket in a directory. The assertion of the snapshot source of the `base-catalog` stage SHALL have one case with a variant of `images/Dockerfile` that names a live mirror. The PATH of the stage in the build SHALL have one case with a builder image that has programs named `curl` and `inflexa-pkg` in `/opt/env/bin`. Each script of the directory SHALL print its usage and exit with code `2` without its arguments.

#### Scenario: The fixture tests pass
- **WHEN** `scripts/base-catalog/test.sh` runs
- **THEN** it prints `ok:` for each scenario and each defect and exits with code `0`

#### Scenario: Defect cases share one unpacked base tree and stay isolated
- **WHEN** `scripts/base-catalog/test.sh` runs defect cases in parallel over a shared read-only unpacked base tree via per-case `overlayfs` mounts
- **THEN** an unmutated repacked image passes every check of `check.sh` (including hardlink preservation), each case retains its expected exit status and output assertion, no mutation alters the shared base tree, and all overlay and loop mounts and temporary files are removed on exit

### Requirement: Symlink containment of pkg-cache
The repository SHALL provide `scripts/base-catalog/check-links.py`, which SHALL collect symlinks under each `--scan` directory using `os.scandir` and `is_symlink()` without descending into symlinks, SHALL reject raw absolute targets outside the allowed roots via `os.path.commonpath` before calling `os.stat(link)`, SHALL call `os.stat(link)` and map `ELOOP`, `ENOTDIR`, `ENOENT`, `EACCES`, and `ENAMETOOLONG` to named findings (letting the kernel enforce symlink loop limits), and SHALL verify that both the final `os.path.realpath` and every intermediate target component stay inside the allowed roots via `os.path.commonpath` (preventing mid-path escapes through external or builder-only directories). With `--allow-dangling`, an `ENOENT` symlink SHALL be permitted when `os.path.realpath(link, strict=False)` and every intermediate target component stay inside the allowed roots (mapping `RecursionError` to `too many levels of symbolic links`). Findings SHALL be printed immediately, and any directory traversal or `readlink` error SHALL fail closed with a non-zero exit code.

`scripts/base-catalog/check.sh` SHALL run `/usr/bin/python3 -I /catalog/check-links.py` in `--builder` (never in `--runtime`) as uid `1000:1000` with the PATH of the stage (`/usr/bin:/bin`), no network, no Linux capability, `no-new-privileges`, and read-only mounts at the contract paths. The prefix container SHALL mount `/opt/env` and `/opt/tools` only (never `/pkg-cache`), and the `pkg-cache/` container SHALL mount `/opt/env`, `/opt/tools`, and `/pkg-cache` with `--allow-dangling`.

#### Scenario: check-links.py unit tests pass on a plain temp tree
- **WHEN** `check-links.py` runs on a plain temporary directory tree (without Docker) with roots as arguments
- **THEN** it accepts valid links (including dangling links inside `/pkg-cache` with `--allow-dangling`), and fails with exit code `1` on a 41-link chain (`ELOOP`), `link -> file/x` (`ENOTDIR`), a dangling link in a prefix (`ENOENT`), a dangling escape in `pkg-cache`, a `..` chain across a root, an absolute target into another root, and an unreadable directory (`PermissionError`)

#### Scenario: A pkg-cache symlink to /etc fails
- **WHEN** a symlink inside `pkg-cache/` points to `/etc`
- **THEN** `check.sh` exits with code `1` and the check of the links names the symlink and `/etc`

#### Scenario: An absolute pkg-cache symlink outside the three roots fails
- **WHEN** a symlink inside `pkg-cache/` has an absolute target outside `/opt/env`, `/opt/tools`, and `/pkg-cache` (such as `/opt/env-other/file`)
- **THEN** `check.sh` exits with code `1` and the check of the links names the symlink and its target

#### Scenario: A relative pkg-cache symlink with .. that resolves outside fails
- **WHEN** a symlink inside `pkg-cache/` has a relative target with `..` that resolves outside `/opt/env`, `/opt/tools`, and `/pkg-cache`
- **THEN** `check.sh` exits with code `1` and the check of the links names the symlink and its target

#### Scenario: A pkg-cache symlink inside a mode 0005 directory fails
- **WHEN** a root-owned directory with mode `0005` inside `pkg-cache/` holds a symlink to `/etc`
- **THEN** `check.sh` runs `check-links.py` as uid `1000`, inspects the directory, exits with code `1`, and names the symlink and `/etc`

#### Scenario: A prefix symlink that bounces through pkg-cache fails
- **WHEN** `pkg-cache/` holds a legal symlink to `/opt/env/bin/python` and `base-env/lib/` holds a relative symlink (`../../../pkg-cache/...`) pointing through `pkg-cache/` to that symlink
- **THEN** `check.sh` exits with code `1` and the check of the links names the `base-env/lib/` symlink

#### Scenario: pkg-cache symlinks inside /opt/env, /opt/tools, and /pkg-cache pass
- **WHEN** a package directory inside `pkg-cache/` holds symlinks resolving inside `/opt/env`, `/opt/tools`, and `/pkg-cache` (including a dangling relative symlink resolving inside `/pkg-cache`)
- **THEN** `check.sh` exits with code `0` and prints `all base catalog checks passed`

#### Scenario: A pkg-cache that is a symlink fails before mounts
- **WHEN** `pkg-cache` of the image is a symlink
- **THEN** `check.sh` exits with code `1`, names `pkg-cache`, and runs no container

### Requirement: Offline SBOM of the image
`scripts/base-catalog/build.sh` SHALL make `sbom.cdx.json` with `inflexa-pkg sbom --pkg-cache`, which reads the license of each PyPI wheel from its unpacked wheel in `pkg-cache/wheels/` and makes no network request. `sbom.cdx.json` SHALL be equal to the SBOM that `inflexa-pkg sbom --pkg-cache` makes with no network from the `base.lock` and the `pkg-cache/` of the image. The scenario of this requirement proves that the image alone gives its SBOM again. The online and offline license metadata of a wheel can be the same bytes, thus this scenario cannot show a network request. The tests of `inflexa-pkg sbom` prove that `--pkg-cache` makes no network request.

#### Scenario: The SBOM of the image is the offline SBOM of its pkg-cache
- **WHEN** `inflexa-pkg sbom --pkg-cache` runs with no network on the `base.lock` and the `pkg-cache/` of a built image, for the platform of the image and the `default` and `tools` environments
- **THEN** its output has the same bytes as `sbom.cdx.json` of the image

### Requirement: One-time publication with multipart images
The repository SHALL provide `scripts/base-catalog/publish.sh --role <arn> --bucket <name> --directory <dir> --version <version> --sha256 <arch>=<sha256>... <arch>...`, which SHALL need the AWS CLI and a GitHub job with `id-token: write`. Before the first request to the bucket, it SHALL assume the role with the OIDC token of the job, and it SHALL keep the credentials in its own process, and SHALL delete its work directory, which holds the token, at its end. It SHALL exit with code `2` when an architecture has no `--sha256`. For each architecture it SHALL take the two named files `base-catalog-<version>-<arch>.sqfs` and its `.sha256`, never another file of the directory. Before the first write, it SHALL make sure of each pair: the image is there, it is not empty, it has at most 10000 parts of 134217728 bytes, `sha256-file.sh` passes for it, and `--sha256` gives 64 hexadecimal digits for that architecture. In the first phase, one read of each image SHALL give its sha256, the SHA-256 of each part, and its composite value, and that sha256 SHALL be the value that `--sha256` gives (the value that `build` exported).

The value of a SHA-256 file SHALL be its SHA-256 in base64. The value of an image SHALL be the composite SHA-256 of S3 for parts of 134217728 bytes: the base64 of the SHA-256 of the concatenated binary SHA-256 of each part, then `-` and the count of parts. For each file it SHALL read the SHA-256 that the bucket stores for `base-catalog/<file name>`, with the checksum mode of S3 enabled (`--checksum-mode ENABLED`): without it S3 gives no checksum. Each error of the bucket but a missing key SHALL stop the script. An object that is there SHALL have the value of its file ("already published"): an object with another value or without a stored SHA-256 SHALL fail the script before the first write.

An absent image SHALL be written one time with a multipart upload: `create-multipart-upload` with `--checksum-algorithm SHA256 --checksum-type COMPOSITE`, one `upload-part` for each part with the SHA-256 of that part from the first phase (`--checksum-sha256`), and `complete-multipart-upload` with each part, the byte count of the image from the first phase (`--mpu-object-size`), and `--if-none-match '*'`. The script SHALL take each value of the AWS CLI from its standard output only. Each failure after the start of an upload, a refused `upload-part` or `complete-multipart-upload` included, SHALL abort the upload with `abort-multipart-upload` and stop the script. A failed abort SHALL name the open upload. An absent SHA-256 file SHALL be written one time with `put-object`, `--checksum-sha256`, and `--if-none-match '*'`, with the bytes that follow from the sha256 of the first phase and the image name (the bytes that `sha256-file.sh` passed on), not with a later read of the file. A refused write SHALL stop the script. After each write, the stored value SHALL be the value of the file. The script SHALL print one table row for each object with its size and its state.

#### Scenario: The first publication writes each object
- **WHEN** `publish.sh` runs and the bucket holds no object of the version
- **THEN** it writes the image and its SHA-256 file of each architecture and prints `published` for each

#### Scenario: The second publication writes nothing
- **WHEN** `publish.sh` runs again and each object has the SHA-256 of its file
- **THEN** it writes nothing and prints `already published` for each

#### Scenario: An object of a version with other bytes fails the publication
- **WHEN** the bucket holds `base-catalog/<file name>` with a stored SHA-256 that differs from the value of the file of the run
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes nothing

#### Scenario: An error of the bucket fails the publication before a write
- **WHEN** the bucket refuses the read of an object
- **THEN** `publish.sh` exits with a non-zero code, names the object and the error, and writes nothing
- **WHEN** the role has no `s3:ListBucket`, thus the bucket gives `403` for an absent object
- **THEN** `publish.sh` also names this right in the error

#### Scenario: An object without a stored SHA-256 fails the publication
- **WHEN** the bucket holds an object of the version without a stored checksum
- **THEN** `publish.sh` exits with a non-zero code and names the object

#### Scenario: An absent file fails the publication
- **WHEN** the directory holds not the two files of an architecture
- **THEN** `publish.sh` exits with a non-zero code and names the file

#### Scenario: A pair that disagrees fails the publication before the first write
- **WHEN** the SHA-256 file of an architecture names another file or is absent, and the pair of another architecture is correct
- **THEN** `publish.sh` exits with a non-zero code, names the SHA-256 file, and writes nothing

#### Scenario: A refused write stops the publication
- **WHEN** the bucket refuses the write of an object
- **THEN** `publish.sh` exits with a non-zero code, names the object and the error, and writes no other object

#### Scenario: An image with other bytes than the sha256 that build exported fails the publication before the first write
- **WHEN** `publish.sh` takes `--sha256 <arch>=<sha256>`, and the sha256 of the image of that architecture differs from it
- **THEN** `publish.sh` exits with a non-zero code, names the image and the two sha256 values, and writes nothing

#### Scenario: A publication without the sha256 of an architecture fails before the first write
- **WHEN** `publish.sh` runs without `--sha256` for an architecture that it must publish
- **THEN** `publish.sh` exits with code `2`, names the architecture, and writes nothing

#### Scenario: The publication after a refused write completes the pair
- **WHEN** the bucket holds the image of a version with its stored SHA-256 and not its SHA-256 file
- **THEN** `publish.sh` writes the SHA-256 file only and prints `already published` for the image

#### Scenario: An image of the part size goes up in one part
- **WHEN** an image of 134217728 bytes is absent from the bucket
- **THEN** `publish.sh` writes it with a multipart upload of one part, and the stored value is the composite value of one part, with `-1`

#### Scenario: An image one byte over the part size goes up in two parts
- **WHEN** an image of 134217729 bytes is absent from the bucket
- **THEN** `publish.sh` writes it with a multipart upload of two parts, and the stored value is the composite value of two parts, with `-2`

#### Scenario: An image that put-object stored fails the publication
- **WHEN** the bucket holds the image of the version with its plain SHA-256 as the stored checksum
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes nothing

#### Scenario: An empty image fails the publication before the first write
- **WHEN** an image of the directory has 0 bytes
- **THEN** `publish.sh` exits with a non-zero code, names the image, and writes nothing

#### Scenario: An image of more than 10000 parts fails the publication before the first write
- **WHEN** an image of the directory is larger than 1342177280000 bytes
- **THEN** `publish.sh` exits with a non-zero code, names the limit, and writes nothing

#### Scenario: A key that appears between the two phases refuses the completion
- **WHEN** another writer makes the key of an image after the first phase
- **THEN** `complete-multipart-upload` fails, `publish.sh` aborts the upload, exits with a non-zero code, and no upload stays open
- **WHEN** another writer makes the key of a SHA-256 file after the first phase
- **THEN** `put-object` fails, and `publish.sh` exits with a non-zero code and names the key

#### Scenario: A refused part aborts the upload
- **WHEN** the bucket refuses an `upload-part` of an image
- **THEN** `publish.sh` aborts the upload, exits with a non-zero code, names the object and the error, writes no other object, and no upload stays open

#### Scenario: A failed abort names the open upload
- **WHEN** the bucket refuses a part of an image and then the abort of its upload
- **THEN** `publish.sh` exits with a non-zero code and names the error of the part and the id of the open upload

#### Scenario: An image that changes between the two phases fails its part
- **WHEN** a byte of an image changes after the first phase
- **THEN** the bucket refuses the part with `BadDigest`, `publish.sh` aborts the upload, exits with a non-zero code, and writes no object

#### Scenario: A local failure after the start of an upload aborts it
- **WHEN** the image is not there when the second phase copies a part
- **THEN** `publish.sh` exits with a non-zero code, aborts the upload, and writes no object

#### Scenario: A stored checksum that differs after the write fails the publication
- **WHEN** the bucket stores another checksum than the value of the file after a write of an image or of a SHA-256 file
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes no other object

#### Scenario: A SHA-256 file that changes between the two phases does not reach the bucket
- **WHEN** the SHA-256 file of an image changes after the first phase
- **THEN** `publish.sh` writes the SHA-256 file of the checked image, with the sha256 that `build` exported and the image name

#### Scenario: A role that does not trust the job fails the publication
- **WHEN** the token service refuses the role, the job has no right to an OIDC token, or GitHub gives no token
- **THEN** `publish.sh` exits with a non-zero code, names the cause in one line, and writes nothing

### Requirement: The rules of the check and the publication
`scripts/base-catalog/check.sh` and `scripts/base-catalog/publish.sh` SHALL obey four rules, word for word:
1. The host touches no path of the image: no read, no write, no docker -v mount, no blocking open. All host-image interaction goes through a container that mounts the image read-only, or through lstat on the host. lstat before each -v (refuse a link or a non-directory), the write probe runs inside the container (or touch -h), never cmp, cat, or realpath of an image path on the host.
2. The special-file check runs first and is fatal: it is the first check of check.sh, and the spec states the order.
3. manifest.json is compared to one literal at every level. The test iterates the cases: any one key missing or renamed, at any depth, fails.
4. publish has two strict phases: read and verify every checksum (a failure writes nothing), then write all. Collect, then act; not a reordering of one loop.

This is the order of `check.sh`. Before the mount: the SHA-256 file. After the mount: the bind sources (`lstat`: the mountpoint, `base-env`, `base-tools`, `pkg-cache`, and `warm-cache` are directories and not links), then the special files and the links below `warm-cache/` (a failure stops the check), the layout, the read-only mount, `base.lock`, the manifest and the SBOM, the symlinks of the prefixes and `pkg-cache/`, the permissions for uid 1000, the times of the sources with a `.pyc` file and the hash of each `.pyc` file, the `.pyc` files of the sources in `site-packages`, `load-check`, and the replay of the warm caches.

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

### Requirement: Each user can read the wheels of the image
A wheel can have files that only their owner can read, for example `palantir` with the mode `0660`, and the files of the image belong to root. `scripts/base-catalog/build.sh` SHALL give each user the right to read each file of `pkg-cache/wheels/` and to enter each directory of it, before `materialize` links the files into the prefixes.

#### Scenario: A wheel whose files have the mode 0640
- **WHEN** the lockfile has the wheel `patool-5.0.0-py2.py3-none-any.whl`, whose files have the mode `0640`
- **THEN** uid 1000 can read each file of the wheel in `pkg-cache/wheels/` and in `base-env/`

### Requirement: The workflow builds, publishes, and accepts the image
`.github/workflows/base-catalog.yml` SHALL define four jobs. `test` SHALL run on each pull request and on each push to `main` that changes the workflow, `scripts/base-catalog/`, or `images/Dockerfile`, on GitHub-hosted `linux/amd64` and `linux/arm64` runners, with `contents: read` and no secret, and never on a self-hosted runner: for each architecture, it SHALL run the two parts of `test.sh` (`pool` and `rest`) through `host-run.sh` on a runner each, and the runner of `rest` SHALL also build the fixture image and run `check.sh` on it through `host-run.sh`. `build` SHALL run on a weekly `schedule` and on `workflow_dispatch` only, on the self-hosted builders, SHALL have `continue-on-error` on the schedule, SHALL stop before the build when the R packages of the generated block of `pixi.toml` and their versions are not the ones of `r-lock.json`, or when the docker root or the workspace lacks the headroom, SHALL build the image of the commit two times with the commit SHA as the version, the second time with the warm caches of the first image, SHALL write the time of each warm workload into the run summary, SHALL write the size and the SHA-256 of each build into the run summary before it compares the bytes, SHALL fail when the bytes differ, SHALL run `check.sh` through `host-run.sh` on one image, SHALL export the sha256 and the byte count of that image as the job outputs `sha256_<arch>` and `bytes_<arch>`, SHALL write the image size and the output of `check.sh` into the run summary, and SHALL upload the image and its SHA-256 file by name. `publish` SHALL need `build`, SHALL run only from a dispatch on `main` in the environment `base-catalog-publish` with `id-token: write` and `contents: read`, SHALL take `BASE_CATALOG_ROLE_ARN`, `BASE_CATALOG_BUCKET`, and `BASE_CATALOG_REGION` from the secrets of that environment, SHALL fail with a message that names the secret before the download of the images when one of these names has no value from a secret, SHALL stop before the download of the images when the workspace has less free bytes than the sum of the byte counts that `build` exported (`bytes_<arch>`), one part of 134217728 bytes, and 1073741824 bytes, and SHALL run `publish.sh` with `--sha256 <arch>=<sha256>` for each architecture, with the sha256 that `build` exported. `acceptance` SHALL need `build` and `publish`, and SHALL call `acceptance.yml` with the sha256 of each image that `build` exported, thus it runs only after a publication.

#### Scenario: A pull request tests the fixture and publishes nothing
- **WHEN** a pull request that changes the workflow, the scripts, or the Dockerfile targets `main`
- **THEN** `test` runs each part of `test.sh` on a GitHub-hosted runner of each architecture, and no job has a secret or a self-hosted runner

#### Scenario: The weekly run reports the real catalog
- **WHEN** the schedule starts the workflow
- **THEN** `build` runs on the self-hosted builders with `continue-on-error`, and the run summary holds the size and the SHA-256 of each image and the output of `check.sh`; `publish` does not run

#### Scenario: A dispatch builds, proves, and checks the catalog
- **WHEN** a maintainer dispatches the workflow
- **THEN** `build` of each architecture fails when the second build has other bytes, and uploads the image and its SHA-256 file by name

#### Scenario: A dispatch from main publishes
- **WHEN** a maintainer dispatches the workflow on `main`
- **THEN** `publish` runs `publish.sh` for the two architectures, and then `acceptance` runs the acceptance suite on the image of each architecture

#### Scenario: A dispatch from another branch publishes nothing
- **WHEN** a maintainer dispatches the workflow on a branch other than `main`
- **THEN** `publish` does not run

#### Scenario: A missing secret fails the publication before the download
- **WHEN** one of the three names has no value from a secret
- **THEN** `publish` fails with an error that names the secret, before the download of the images

#### Scenario: A runner without the room for the images publishes nothing
- **WHEN** the workspace of `publish` has less free bytes than the images that `build` exported, one part, and 1073741824 bytes
- **THEN** `publish` fails with an error that names the free bytes and the needed bytes, before the download of the images

#### Scenario: The base and the provisioner image have the same R packages
- **WHEN** `r-lock.json` has a package or a version that `pixi.toml` does not have, or `pixi.toml` has one that `r-lock.json` does not have
- **THEN** the job `build` fails before the build of the image and prints each difference, and no pull request runs this check
- **WHEN** a command of this step fails, or `r-lock.json` has no package
- **THEN** the job `build` fails too

### Requirement: The public log names no internal part
The log, the errors, and the run summary of a publication SHALL hold no name of the bucket, the account, or the role, no unique id of the role, no region, and no credential. The output of `publish.sh` SHALL obey this without a mask of GitHub. The values that GitHub prints for the `env` of a step SHALL come from secrets, thus GitHub masks them. For a failure of the AWS CLI, `publish.sh` SHALL print only the operation, the error code or the exit code of the AWS CLI, the key of the object, the number of the part, and the id of an upload that stays open, because the text of the AWS CLI can hold each of these names. The workflow SHALL not use `aws-actions/configure-aws-credentials` for the publication: it prints the unique id of the role, and IAM gives the account and the name of a role for this id.

#### Scenario: A refused request names no internal part
- **WHEN** the service refuses a request with an error that names the bucket, the account, and the role
- **THEN** `publish.sh` prints the key of the object, the operation, and the error code, and none of these names

#### Scenario: A service that gives no answer
- **WHEN** the AWS CLI cannot connect, and its error holds the host name with the bucket and the region
- **THEN** `publish.sh` prints the key of the object, the operation, and the exit code of the AWS CLI, and none of these names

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

### Requirement: Each source of a package has a .pyc file
A PyPI wheel and a `noarch: python` conda package bring no `.pyc` file. `build.sh` SHALL make one for each of their sources in `pkg-cache/`, in `__pycache__/` beside the source, before it makes the prefixes. A `.pyc` file SHALL hold the hash of its source, and Python SHALL check it. The Python of `default` in the lockfile SHALL compile the sources, and SHALL import none of them. `info/paths.json` of a `noarch: python` package SHALL list its new files, and a package without this file SHALL stop the build with its name. A source that does not compile SHALL get no `.pyc` file, and the build SHALL print its name. A source of a `noarch: python` package with a prefix placeholder SHALL get none, because `materialize` changes its content. A `.pyc` file that a package brings SHALL stay as it is. The top folders `.dist-info` and `.data` of a wheel, and a source that is a link, SHALL get no `.pyc` file. If such a source comes into another folder of `site-packages` and compiles, `check.sh` SHALL fail.

`check.sh` SHALL fail and name the source when a source in `site-packages` of a prefix with a Python compiles and has no `.pyc` file of this Python with a whole header, or has one with the hash or the size of another content. A source that is a link SHALL count as a source. The one exception SHALL be a source that a record of `conda-meta/` lists with a prefix placeholder: `materialize` writes the prefix into it, thus no `.pyc` file from before can have its content, and Python compiles it.

`check.sh` SHALL also fail and name the file when a `.pyc` file of the image has a hash that Python does not check: Python would use this file for each content of the source.

#### Scenario: Python compiles no source of a package
- **WHEN** the Python of `base-env/` imports packages of wheels and of a `noarch: python` conda package with `python -v`, with `base-env/` read-only
- **THEN** it reads each module of `site-packages` from a `.pyc` file

#### Scenario: A source without a .pyc file fails the check
- **WHEN** a source of a wheel, or a source of a `noarch: python` package, has no `.pyc` file in a prefix
- **THEN** `check.sh` exits with code `1` and names the source

#### Scenario: A .pyc file of another content fails the check
- **WHEN** the content of a source is not the one of the hash in its `.pyc` file
- **THEN** `check.sh` exits with code `1` and names the source

#### Scenario: A .pyc file with a hash that Python does not check fails the check
- **WHEN** a `.pyc` file of the image has a hash that Python does not check, and `materialize` writes the prefix into its source
- **THEN** `check.sh` exits with code `1` and names the `.pyc` file

#### Scenario: Two builds make the same .pyc files
- **WHEN** `build.sh` runs two times with the same lockfile and the same warm caches
- **THEN** the two images have the same bytes
