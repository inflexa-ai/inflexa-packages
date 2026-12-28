#!/usr/bin/env bash
# The images of `scripts/project-install.sh`. They are not the pins of `scripts/dag-ci/common.sh`:
# those are an input of each package build, and a change of them builds all packages again.
# The provisioner has its own `r-lock.json`, and an install stops when a version in it is not the one of
# the base. The two images have their own `check-exceptions.toml` for the packages of `pixi.lock`. Thus the
# two pins move together after each change of these files, and when an install needs a newer `inflexa-pkg`.

readonly PROJECT_PROVISIONER_IMAGE="ghcr.io/inflexa-ai/provisioner:865470b001ebdc671a823edf10cb34042f14fe2e@sha256:a69684652a1605f3b486cc9751d1702572da50fc00940152df3cc51d697bf40d"
readonly PROJECT_RUNTIME_IMAGE="ghcr.io/inflexa-ai/runtime:865470b001ebdc671a823edf10cb34042f14fe2e@sha256:e104fab1111c35791db2c1b6a1c409f473d2166a5e64171a44a8ed11649949fc"
