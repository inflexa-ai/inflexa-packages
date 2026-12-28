#!/usr/bin/env bash
# Make `pkg-cache/`, `base-env/`, `base-tools/`, and `manifest.json` of the base image for
# `<dir>/base.lock`, with the `inflexa-pkg` of an image. The manifest has only what `materialize` reads.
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

# As in the image, a prefix has hardlinks and no other mount. Thus one mount has the two ends of each link.
docker run --rm --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges --network none \
  -e HOME=/tmp -v "${base}:/opt" "${runtime}" bash -euo pipefail -c '
  # The image has /opt/env/bin first, and a program of the base must not win.
  export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
  inflexa-pkg materialize --lock /opt/base.lock --platform "$1" --env default --prefix /opt/env --pkg-cache /opt/pkg-cache
  inflexa-pkg materialize --lock /opt/base.lock --platform "$1" --env tools --prefix /opt/tools --pkg-cache /opt/pkg-cache
  mv /opt/env /opt/base-env
  mv /opt/tools /opt/base-tools
  maker="$(inflexa-pkg --version)"
  sha256="$(sha256sum /opt/base.lock)"
  printf "{\"inflexa_pkg_version\":\"%s\",\"base_lock\":{\"sha256\":\"%s\"},\"environments\":{%s,%s}}\n" \
    "${maker#inflexa-pkg }" "${sha256%% *}" \
    "\"default\":{\"prefix\":\"/opt/env\"}" "\"tools\":{\"prefix\":\"/opt/tools\"}" >/opt/manifest.json
' bash "${platform}"
