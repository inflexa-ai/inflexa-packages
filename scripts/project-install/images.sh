#!/usr/bin/env bash
# The images of `scripts/project-install.sh`. They are not the pins of `scripts/dag-ci/common.sh`:
# those are an input of each package build, and a change of them builds all packages again.
# The provisioner has its own `r-lock.json`, and an install stops when a version in it is not the one of
# the base. Thus the two pins move together after each change of `r-lock.json`, and when an install needs
# a newer `inflexa-pkg`.

readonly PROJECT_PROVISIONER_IMAGE="ghcr.io/inflexa-ai/provisioner:ffb763dd67d9820fd2fda268ad84c71b493b3a8c@sha256:20cbbb3bcea7204fc11137c504a98442048160887ec52fe9cdc6eeb989c42f90"
readonly PROJECT_RUNTIME_IMAGE="ghcr.io/inflexa-ai/runtime:ffb763dd67d9820fd2fda268ad84c71b493b3a8c@sha256:b509cca60d0f013879e59ad1c86c5e227dc5321a3cb41ae881ea981a7c38e476"
