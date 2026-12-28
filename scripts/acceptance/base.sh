#!/usr/bin/env bash
# Make a directory with the layout of the base catalog image (`base.lock`, `pkg-cache/`, `base-env/`,
# `base-tools/`) from the packages of a channel. It has the conda packages of `pixi.toml` and each R
# package of `r-lock.json` at its version, but no PyPI package and no Python package of ours: the
# suite installs these from the channel. Thus it tests a channel before `pixi.lock` can name it.
#   scripts/acceptance/base.sh --channel <url> --out <dir> [--r-lock <r-lock.json>] [--lock-only]
# `--lock-only` stops after `base.lock`: the channel has each R package, and all of them go together.
set -euo pipefail
export LC_ALL=C

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
readonly root
# shellcheck source=scripts/dag-ci/common.sh
source "${root}/scripts/dag-ci/common.sh"
# shellcheck source=scripts/project-install/images.sh
source "${root}/scripts/project-install/images.sh"

usage() {
  echo "usage: base.sh --channel <url> --out <dir> [--r-lock <r-lock.json>] [--lock-only]" >&2
  exit 2
}
channel=""
out=""
r_lock="${root}/r-lock.json"
lock_only=false
while [[ $# -gt 0 ]]; do
  if [[ "$1" == --lock-only ]]; then
    lock_only=true
    shift
    continue
  fi
  [[ $# -ge 2 ]] || usage
  case "$1" in
    --channel) channel="$2" ;;
    --out) out="$2" ;;
    --r-lock) r_lock="$2" ;;
    *) usage ;;
  esac
  shift 2
done
[[ -n "${channel}" && -n "${out}" ]] || usage

case "$(docker version --format '{{.Server.Arch}}')" in
  amd64) platform="linux-64" ;;
  arm64) platform="linux-aarch64" ;;
  *) echo "base.sh: unknown architecture of the docker server" >&2; exit 1 ;;
esac

mkdir -p -- "${out}"
out="$(real_dir "${out}")"
mkdir -- "${out}/work"

# pixi writes the PyPI name of each conda package (`purls`) only for an environment with a PyPI
# dependency. Without it, an install does not see that `matplotlib-base` is `matplotlib`. `numpy` adds
# no PyPI package, because the base has it from conda.
# The rows of `inflexa-catalog channel-packages` go away, because they are for the public channel.
awk -v platform="${platform}" '
  /^# The packages of our channel\. / { exit }
  /^\[/ { skip = /pypi-dependencies/ }
  /^\[pypi-dependencies\]$/ { print; print "numpy = \"*\"" }
  skip { next }
  /^platforms = / { print "platforms = [\"" platform "\"]"; next }
  { print }' "${root}/pixi.toml" >"${out}/work/pixi.toml"
# `channel` in a row: `conda-forge` has some of these packages too, and it must not hide an absent one.
jq -r --arg channel "${channel}" '"[feature.inflexa]",
  "channels = [\"\($channel)\", \"conda-forge\"]",
  "[feature.inflexa.dependencies]",
  (.packages[]
    | "\"r-\(.name | ascii_downcase)\" = { version = \"==\(.version | gsub("-"; "_"))\", channel = \"\($channel)\" }")' \
  "${r_lock}" >>"${out}/work/pixi.toml"
# pixi keeps an archive of the lock while its version is correct. Thus the lock must not name an archive of
# the channel: the suite then tests an old build in place of its correction. For the same reason, do not
# write a channel into the list of channels of this lock.
awk -v row="      - conda: ${channel%/}/" 'index($0, row) != 1' "${root}/pixi.lock" >"${out}/work/pixi.lock"

readonly locked=(docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL
  --security-opt no-new-privileges -e HOME=/tmp)
"${locked[@]}" -v "${out}/work:/work" "${DEFAULT_PIXI_IMAGE}" \
  pixi lock --quiet --no-config --no-progress --manifest-path /work/pixi.toml
mv -- "${out}/work/pixi.lock" "${out}/base.lock"
rm -r -- "${out}/work"
[[ "${lock_only}" == false ]] || exit 0

"${root}/scripts/project-install/unpack-base.sh" "${PROJECT_RUNTIME_IMAGE}" "${platform}" "${out}"
