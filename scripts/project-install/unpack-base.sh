#!/usr/bin/env bash
# Make `<dir>/pkg-cache/` of the base image for `<dir>/base.lock`, with the `inflexa-pkg` of an image.
#   scripts/project-install/unpack-base.sh <runtime image> <linux-64|linux-aarch64> <dir>
set -euo pipefail
export LC_ALL=C

# shellcheck source=scripts/dag-ci/common.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/../dag-ci/common.sh"

[[ $# -eq 3 ]] || { echo "usage: unpack-base.sh <runtime image> <platform> <dir>" >&2; exit 2; }
runtime="$1"
platform="$2"
base="$(real_dir "$3")"

docker run --rm --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges -e HOME=/tmp \
  -v "${base}:/base" "${runtime}" bash -euo pipefail -c '
  # No environment has a package, thus `fetch` takes each archive of the lock.
  printf "version: 7\nplatforms:\n- name: %s\nenvironments:\n  default:\n    channels: []\n    packages: {}\npackages: []\n" "$1" > /tmp/empty.lock
  mkdir -p /tmp/archives/conda
  for env in default tools; do
    inflexa-pkg fetch --lock /base/base.lock --base-lock /tmp/empty.lock --env "${env}" --platform "$1" --out "/tmp/${env}"
    # `extract` finds an archive by its digest.
    for archive in "/tmp/${env}"/*; do
      format=conda
      [[ "${archive}" != *.tar.bz2 ]] || format=tar.bz2
      mv -- "${archive}" "/tmp/archives/conda/$(sha256sum "${archive}" | cut -d " " -f 1).${format}"
    done
  done
  inflexa-pkg extract --lock /base/base.lock --platform "$1" --env default --env tools --archives-dir /tmp/archives --out /base/pkg-cache
' bash "${platform}"
