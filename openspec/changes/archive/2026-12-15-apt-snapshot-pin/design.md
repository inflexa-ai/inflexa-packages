# Design

## Context

- The base image `debian:trixie-slim` has a deb822 file `/etc/apt/sources.list.d/debian.sources` with `deb.debian.org` and `deb.debian.org/debian-security`. It has no CA bundle before `ca-certificates` is installed.
- `snapshot.debian.org` answers each timestamp with the archive state of the nearest earlier snapshot. The base image comment shows the timestamp of its own build: `20261123T000000Z`.

## Decisions

### 1. Replace the source file, with one `ARG`

The `RUN` of the `runtime-common` stage writes `debian.sources` again with the `snapshot.debian.org` URIs for `debian` (`trixie`, `trixie-updates`) and `debian-security` (`trixie-security`), `Check-Valid-Until: no`, and the keyring of the base image. `ARG APT_SNAPSHOT=20261123T000000Z` is the only place of the timestamp. The timestamp is the one of the base image, thus the package set starts from the state that the base digest has.

The transport is `http`: the base image has no CA bundle at this step, and apt checks the signature of each `Release` file with the keyring. `Check-Valid-Until: no` is necessary because the `Valid-Until` date of an old `Release` file is in the past.

Alternative: `sed` on the existing file. It does nothing without an error if the base image changes its file, and the Dockerfile would then name the live mirror.

### 2. The check reads the Dockerfile text

`check-pins.sh` adds two rules, in the style of the existing rules (a simple check of our own reviewed file, not a parser):

- An instruction that names a host of `debian.org` other than `snapshot.debian.org` fails.
- A `RUN` that calls `apt` or `apt-get` and does not name `snapshot.debian.org` fails. This also catches a Dockerfile that omits the source override, because the default sources are the live mirror.

### 3. The image check reads the source file

`check-runtime.sh` reads each apt source file of the built image. Each `URIs:` line is a `snapshot.debian.org` URI with one timestamp, and each source has `Check-Valid-Until: no` and the `Signed-By` keyring of the base image. No `deb` line and no `Trusted:` line is permitted, because `http` is safe only when apt checks the signature of each `Release` file. This covers what the text check cannot see. A comparison of two builds in CI doubles the build time and adds nothing, because the snapshot URI fixes the package set.

## Risks

- A downstream image built `FROM runtime` (for example `sandbox`) inherits the snapshot source with `Check-Valid-Until: no`. Its apt installs get the package state of the timestamp, without Debian security updates after it, until this repository moves `APT_SNAPSHOT`. The downstream image must write its own source if it needs newer packages. The source file stays in the image because the issue asks for the pin, `check-provisioner.sh` installs a package with it, and a restore of the live mirror would name the live mirror.
- The `Release` file of an older snapshot is also valid for apt, thus the pin holds on an honest network path. A second pin of the `ca-certificates` version would add a second place to move, and the issue asks for one.
- A snapshot timestamp can be missing from `snapshot.debian.org` for a short time, or the service can be down. The build fails in that case, and does not install another version.
