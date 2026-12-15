# Proposal

## Why

The `runtime` image installs `ca-certificates` from the live Debian mirror. The base image has a digest, but this package does not. Thus a rebuild of the same commit can install another version and give another image digest (#32, review note 1 of PR #31).

## What Changes

- `images/Dockerfile` points apt at one timestamp of `snapshot.debian.org` (`ARG APT_SNAPSHOT`), with `Check-Valid-Until: no`, before the `RUN` that installs `ca-certificates`. A pull request moves the timestamp on purpose.
- `images/check-pins.sh` refuses a live Debian mirror in the Dockerfile, and refuses a `RUN` that calls `apt` or `apt-get` and does not name `snapshot.debian.org`. `images/test-check-tools.sh` has a case for each rule.
- `README.md` and `ARCHITECTURE.md` say that `ca-certificates` comes from the snapshot.

## Capabilities

### Modified Capabilities

- `container-images`: a new requirement for the apt source of the `runtime` image, and its CI check.

## Impact

- `images/Dockerfile`, `images/check-pins.sh`, `images/test-check-tools.sh`, `README.md`, `ARCHITECTURE.md`.
- No change to the size, to the environment contract, or to the other checks of #5.
- Out of scope: other packages, other images, and the provisioner toolchain (it comes from `pixi.lock`).
