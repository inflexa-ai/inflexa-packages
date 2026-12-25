#!/usr/bin/env bash
# The images of `scripts/project-install.sh`. They are not the pins of `scripts/dag-ci/common.sh`:
# those are an input of each package build, and a change of them builds all packages again.
# The provisioner has its own `r-lock.json`, and an install stops when a version in it is not the one of
# the base. Thus the two pins move together after each change of `r-lock.json`, and when an install needs
# a newer `inflexa-pkg`.

readonly PROJECT_PROVISIONER_IMAGE="ghcr.io/inflexa-ai/provisioner:latest@sha256:74980e29e708df943effacfaf1702d42ce7d41983a3d97fbcdb5fd69ed39b095"
readonly PROJECT_RUNTIME_IMAGE="ghcr.io/inflexa-ai/runtime:latest@sha256:4eedb6cc2359acd3f12a2014dc2c6325d1e0df08a4366363981f1d69e1a2c284"
