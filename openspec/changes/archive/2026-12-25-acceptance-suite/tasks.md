# Tasks

## 1. The library tests on the channel

- [x] 1.1 Move the tests, and delete the ones of packages that the catalog does not have. Correct the test of `methylclock` for version 2. Verify: each R test passes on the local channel.
- [x] 1.2 `base.sh`: a directory with the layout of the base image from the channel. Verify: a channel without one package fails and names it.
- [x] 1.3 The runner, with an absent library as a failure. Verify: a test for each kind of result.

## 2. The installs of a user

- [x] 2.1 `project-install.sh`: images with `inflexa-pkg install`. Verify: an install with the default images.
- [x] 2.2 `project-install/test.sh --base`, and the cases for numpy, scanpy, and a dropped package. Verify: each case on the full base.

## 3. The summary and the workflow

- [x] 3.1 `run.sh` and its summary. Verify: a failed part does not hide the later parts.
- [x] 3.2 `acceptance.yml`, and its job in `packages.yml`.
- [x] 3.4 Symlink mode copies the scripts of `ld`. Verify: a link with the real `ld` in a prefix of symlinks.
- [x] 3.3 `README.md` and `ARCHITECTURE.md`.
