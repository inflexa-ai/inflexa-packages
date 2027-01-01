#!/usr/bin/env bash
# The images of `scripts/project-install.sh`. They are not the pins of `scripts/dag-ci/common.sh`:
# those are an input of each package build, and a change of them builds all packages again.
# The provisioner has its own `r-lock.json`, and an install stops when a version in it is not the one of
# the base. The two images have their own `check-exceptions.toml` for the packages of `pixi.lock`. Thus the
# two pins move together after each change of these files, and when an install needs a newer `inflexa-pkg`.

readonly PROJECT_PROVISIONER_IMAGE="ghcr.io/inflexa-ai/provisioner:d44f56e38f857522df6fa4d977f82b2404ebd993@sha256:31112847f926d7df566dbf90586ec00938884af16d6a2aa831425f92aa97302f"
readonly PROJECT_RUNTIME_IMAGE="ghcr.io/inflexa-ai/runtime:d44f56e38f857522df6fa4d977f82b2404ebd993@sha256:e3037ddde946012a3b38106d2043c09385265650514f90d4171f8584339e5340"
