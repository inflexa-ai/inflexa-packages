#!/usr/bin/env bash
# Solve the environments of each planned recipe on both arches with no compiler, inside the
# `provisioner` image that builds them (`inflexa-catalog precheck`). No package code runs.
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

usage() {
  cat >&2 <<'USAGE'
usage: precheck.sh \
  --plan-dir <dag-plan-out-dir> \
  --lock <pixi.lock> \
  --channel <r2-channel-url-or-file://dir> \
  --inflexa-catalog-bin <abs-path-to-linux-binary> \
  --failures-out <path> \
  [--provisioner-image <image>]
USAGE
  exit 2
}

plan_dir=""
lock=""
channel=""
catalog_bin=""
failures_out=""
provisioner_image="${DEFAULT_PROVISIONER_IMAGE}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --plan-dir) plan_dir="${2:-}"; shift 2 ;;
    --lock) lock="${2:-}"; shift 2 ;;
    --channel) channel="${2:-}"; shift 2 ;;
    --inflexa-catalog-bin) catalog_bin="${2:-}"; shift 2 ;;
    --failures-out) failures_out="${2:-}"; shift 2 ;;
    --provisioner-image) provisioner_image="${2:-}"; shift 2 ;;
    -h|--help) usage ;;
    *) echo "error: unknown flag: $1" >&2; usage ;;
  esac
done
if [[ -z "${plan_dir}" || -z "${lock}" || -z "${channel}" || -z "${catalog_bin}" || -z "${failures_out}" ]]; then
  usage
fi

out_dir="$(mktemp_dir)"
cleanup() { rm -rf -- "${out_dir}"; }
trap cleanup EXIT

ensure_docker_image "${provisioner_image}"
set_docker_loopback_args
docker_args=(
  --rm
  --user "$(caller_uid_gid)"
  --cap-drop ALL
  --security-opt no-new-privileges
  "${DOCKER_LOOPBACK_ARGS[@]}"
  -e HOME=/tmp/home
  -e RATTLER_CACHE_DIR=/tmp/rattler-cache
  -e LC_ALL=C
  -v "$(real_dir "${plan_dir}"):/plan:ro"
  -v "$(real_dir "$(dirname "${lock}")")/$(basename "${lock}"):/pixi.lock:ro"
  -v "${catalog_bin}:/usr/local/bin/inflexa-catalog:ro"
  -v "${out_dir}:/out:rw"
)
if [[ "${channel}" == file://* ]]; then
  docker_args+=(-v "$(real_dir "${channel#file://}"):/target-channel:ro")
  channel="file:///target-channel"
fi

rc=0
docker run "${docker_args[@]}" "${provisioner_image}" \
  /usr/local/bin/inflexa-catalog precheck \
  --plan-dir /plan \
  --lock /pixi.lock \
  --channel "${channel}" \
  --rattler-build /opt/build/bin/rattler-build \
  --work-dir /tmp/precheck \
  --failures-out /out/precheck-failures.json || rc=$?
if [[ -f "${out_dir}/precheck-failures.json" ]]; then
  cp -- "${out_dir}/precheck-failures.json" "${failures_out}"
fi
exit "${rc}"
