## ADDED Requirements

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

## MODIFIED Requirements

### Requirement: Check of an image against the lockfile
The repository SHALL provide `scripts/base-catalog/check.sh --image <sqfs> --builder <image> --runtime <image> --arch <amd64|arm64> --version <version> --lock <pixi.lock>`. The image SHALL have the contract name `base-catalog-<version>-<arch>.sqfs` with its SHA-256 file beside it, else `check.sh` SHALL exit with code `2`. The repository SHALL provide `scripts/base-catalog/sha256-file.sh <image>`, which SHALL pass only when the file `<image>.sha256` holds exactly one line with the sha256 of the image and the file name of the image. `check.sh` SHALL need root, SHALL read the SHA-256 file through `sha256-file.sh` first and stop when it does not match, SHALL stop before the mount with a non-zero code and name the tool when `find`, `bash`, `realpath`, or `python3` is not on its PATH or resolves inside `/opt/env` on its host. Each container that `check.sh` runs SHALL have the PATH of the stage (`/usr/bin:/bin`), thus no program of the image under test runs as the checker. `check.sh` SHALL mount the image with `mount -t squashfs -o loop,ro`, and SHALL exit with code `1` and name each failed check when one of these fails: the mount; the layout; the read-only mount; `base.lock` equal to the lockfile; `manifest.json`, `sbom.cdx.json`, the package directories, the packages of the prefixes, and the hardlinks of the prefixes against the lockfile; the links of the prefixes and of `pkg-cache/`; the setuid and setgid bits and the file types; the read of each regular file and each directory as uid 1000; and `inflexa-pkg load-check --prefix /opt/env --prefix /opt/tools` in the `runtime` image as uid 1000 with no network and no Linux capability. Each container of `check.sh` that only reads the image SHALL have no network, no Linux capability, and `no-new-privileges`, and SHALL run the `inflexa-pkg` of the `runtime` image, not a program of the prefix.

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

### Requirement: Four rules of the check and the publication
`scripts/base-catalog/check.sh` and `scripts/base-catalog/publish.sh` SHALL obey four rules, word for word:
1. The host touches no path of the image: no read, no write, no docker -v mount, no blocking open. All host-image interaction goes through a container that mounts the image read-only, or through lstat on the host. lstat before each -v (refuse a link or a non-directory), the write probe runs inside the container (or touch -h), never cmp, cat, or realpath of an image path on the host.
2. The special-file check runs first and is fatal: it is the first check of check.sh, and the spec states the order.
3. manifest.json is compared to one literal at every level. The test iterates the cases: any one key missing or renamed, at any depth, fails.
4. publish has two strict phases: read and verify every checksum (a failure writes nothing), then write all. Collect, then act; not a reordering of one loop.

This is the order of `check.sh`. Before the mount: the SHA-256 file. After the mount: the bind sources (`lstat`: the mountpoint, `base-env`, `base-tools`, and `pkg-cache` are directories and not links), then the special files (a failure stops the check), the layout, the read-only mount, `base.lock`, the manifest and the SBOM, the symlinks of the prefixes and `pkg-cache/`, the permissions for uid 1000, and `load-check`.

#### Scenario: An entry at the path of the write probe fails the check and writes nothing on the host
- **WHEN** the image holds a symlink, a file, or a directory at the path of the write probe
- **THEN** `check.sh` exits with code `1`, names the entry, and the host holds no file at the target of the symlink

#### Scenario: A probe that does not refuse fails the read-only check
- **WHEN** the probe of the read-only mount exits with code `0`, fails with another message than `Read-only file system`, or its container does not start
- **THEN** `check.sh` exits with code `1` and names the exit status and the message of the probe

#### Scenario: A prefix that is a link fails the check before its mounts
- **WHEN** `base-env` or `base-tools` of the image is a symlink
- **THEN** `check.sh` exits with code `1`, names the directory, and runs no container

#### Scenario: A special file fails the check first and stops the check
- **WHEN** the image holds a FIFO in place of `base.lock`
- **THEN** `check.sh` exits with code `1` with one failed check, the check of the special files, and no other check opens a file of the image

#### Scenario: Any one key of manifest.json missing or renamed fails the check
- **WHEN** one key of the shape of `manifest.json` is absent or has another name, at any depth
- **THEN** `check.sh` exits with code `1` and names the key

#### Scenario: An object at a leaf of manifest.json fails the check
- **WHEN** a leaf of `manifest.json` is an object or an array, for example the note of `warm-cache/`
- **THEN** `check.sh` exits with code `1` and names the leaf

#### Scenario: Another text at the note of warm-cache fails the check
- **WHEN** `manifest.json` holds another text than the build at the note of `warm-cache/`
- **THEN** `check.sh` exits with code `1` and names the leaf and the two texts

#### Scenario: A Boolean where the build writes the schema number fails the check
- **WHEN** a leaf of `manifest.json` that the build writes as a number is a Boolean or a float
- **THEN** `check.sh` exits with code `1` and names the leaf and the two values

#### Scenario: A version with an absent object and a failing object writes nothing
- **WHEN** the bucket holds no object of one architecture, and an object of another architecture with other bytes or without a stored checksum
- **THEN** `publish.sh` exits with a non-zero code, names the object, and writes nothing
