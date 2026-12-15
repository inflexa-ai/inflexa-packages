# Tasks

## 1. The apt snapshot pin

- [x] 1.1 Add `ARG APT_SNAPSHOT` and the `snapshot.debian.org` source file to the `runtime-common` stage of `images/Dockerfile`. Verify that two uncached builds of the runtime image hold the same `ca-certificates` version (a local probe, not a CI step), and that `images/check-runtime.sh` passes.
- [x] 1.2 Add the two rules to `images/check-pins.sh`, with a case for each in `images/test-check-tools.sh`. Verify that the new cases fail before the rules, and that `images/check-pins.sh` fails on the Dockerfile of `main`.
- [x] 1.3 Add the check `runtime apt source is one snapshot` to `images/check-runtime.sh`. Verify that it passes on the built image and fails on the base image.
- [x] 1.4 Update `README.md` and `ARCHITECTURE.md`.
