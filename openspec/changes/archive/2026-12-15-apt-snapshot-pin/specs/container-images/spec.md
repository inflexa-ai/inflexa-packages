## ADDED Requirements

### Requirement: Runtime apt source pinned to a snapshot
The `runtime` image SHALL install `ca-certificates` from one timestamp of `snapshot.debian.org`, set once in the Dockerfile (`ARG APT_SNAPSHOT`), with `Check-Valid-Until: no` in each apt source. `images/check-pins.sh` SHALL fail when an instruction of the Dockerfile names a live Debian mirror, or when a `RUN` that calls `apt` or `apt-get` does not name `snapshot.debian.org`. CI SHALL check the apt source file of each built `runtime` image.

#### Scenario: runtime apt source is one snapshot
- **WHEN** CI reads each apt source file (`/etc/apt/sources.list` and `/etc/apt/sources.list.d/*`) in the `runtime` image of each architecture
- **THEN** no one-line `deb` or `deb-src` entry exists, each `URIs:` line is a `http://snapshot.debian.org/archive/` URI with the same timestamp, and each source has `Check-Valid-Until: no`, the `Signed-By` keyring of the base image, and no `Trusted:` line

#### Scenario: a live Debian mirror fails the pin check
- **WHEN** an instruction of the Dockerfile names a host of `debian.org` other than `snapshot.debian.org`
- **THEN** `images/check-pins.sh` exits `1` and names the host

#### Scenario: apt without a snapshot source fails the pin check
- **WHEN** a `RUN` of the Dockerfile calls `apt` or `apt-get` and does not name `snapshot.debian.org`
- **THEN** `images/check-pins.sh` exits `1`
