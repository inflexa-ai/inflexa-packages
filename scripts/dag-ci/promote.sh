#!/usr/bin/env bash
# Get the packages of a test prefix and their sources from the public channel, and stop unless they are the tested ones
# and the target can take each of them. It has no credentials and writes nothing into the channel: `publish.sh` publishes
# the files of `--out`.
set -euo pipefail

export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

usage() {
  cat >&2 <<'EOF'
usage: promote.sh \
  --from-prefix <test-prefix> \
  --manifest-sha256 <sha256> \
  --sources-manifest-sha256 <sha256> \
  --out <new-dir> \
  --inflexa-catalog <abs-path> \
  [--prefix <test-prefix>] \
  [--channel-root <url>]

Without --prefix, the target is the production channel. --out gets `packages/`, `sources/`, `manifest.sha256`, and
`manifest-sources.sha256`.
EOF
  exit 2
}

from_prefix=""
prefix=""
manifest_sha256=""
sources_manifest_sha256=""
out=""
inflexa_catalog_arg=""
channel_root="https://packages.inflexa.dev"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --from-prefix) from_prefix="${2:-}"; shift 2 ;;
    --prefix) prefix="${2:-}"; shift 2 ;;
    --manifest-sha256) manifest_sha256="${2:-}"; shift 2 ;;
    --sources-manifest-sha256) sources_manifest_sha256="${2:-}"; shift 2 ;;
    --out) out="${2:-}"; shift 2 ;;
    --inflexa-catalog) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --channel-root) channel_root="${2:-}"; shift 2 ;;
    *) echo "error: unknown flag: $1" >&2; usage ;;
  esac
done
[[ -n "${out}" ]] || usage

inflexa_catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"
"${inflexa_catalog_bin}" validate-prefix "${from_prefix}" >/dev/null
[[ -z "${prefix}" ]] || "${inflexa_catalog_bin}" validate-prefix "${prefix}" >/dev/null
from="${channel_root}/${from_prefix}"
target="${channel_root}${prefix:+/${prefix}}"

# require_digest <what> <manifest> <sha256>
require_digest() {
  local found
  found="$(sha256_of "$2")"
  if [[ "${found}" != "$3" ]]; then
    echo "error: the $1 of ${from} are not the expected ones: their manifest has the sha256 ${found}, not $3" >&2
    exit 1
  fi
}

mkdir -- "${out}"
out="$(real_dir "${out}")"
mkdir -- "${out}/packages" "${out}/copies" "${out}/sources"
manifest="${out}/manifest.sha256"
sources_manifest="${out}/manifest-sources.sha256"

bash "${SCRIPT_DIR}/channel-manifest.sh" "${from}" >"${manifest}"
require_digest packages "${manifest}" "${manifest_sha256}"

for subdir in noarch linux-64 linux-aarch64; do
  mkdir -- "${out}/packages/${subdir}" "${out}/copies/${subdir}"
done
echo "promote.sh: getting $(wc -l <"${manifest}" | tr -d ' ') packages of ${from} and the source of each one"
# The channel permits 1000 requests in 10 seconds for one address, and the wait before the last retry is longer.
# 1 GiB is the limit of `fetch-sources` for an archive.
awk -v from="${from}" -v out="${out}" '{
  printf "url = \"%s/%s\"\noutput = \"%s/packages/%s\"\n", from, $2, out, $2
  sub(/[.]conda$/, ".source.tar.gz", $2)
  printf "url = \"%s/%s\"\noutput = \"%s/copies/%s\"\n", from, $2, out, $2
}' "${manifest}" |
  curl -q --config - --globoff --fail --silent --parallel --parallel-max 8 --fail-early \
    --write-out '%{onerror}%{stderr}error: the download of %{url_effective} failed: %{errormsg}\n' \
    --connect-timeout 30 --speed-limit 1000 --speed-time 60 --max-filesize 1073741824 --retry 5 --retry-all-errors

# `publish.sh` takes one source for one name and version.
for copy in "${out}"/copies/*/*; do
  stem="${copy##*/}"
  source="${out}/sources/${stem%-*}.source.tar.gz"
  if [[ ! -e "${source}" ]]; then
    mv -- "${copy}" "${source}"
  elif ! cmp -s -- "${copy}" "${source}"; then
    echo "error: ${from} has two different sources for one name and version: ${copy#"${out}/copies/"}" >&2
    exit 1
  fi
done
for file in "${out}"/sources/*; do
  printf '%s  %s\n' "$(sha256_of "${file}")" "${file##*/}"
done >"${sources_manifest}"
require_digest sources "${sources_manifest}" "${sources_manifest_sha256}"

bash "${SCRIPT_DIR}/publish.sh" r2 \
  --publish-mode dry-run \
  ${prefix:+--prefix "${prefix}"} \
  --channel "${target}" \
  --effective-manifest-out "${out}/manifest-effective.sha256" \
  --packages-dir "${out}/packages" \
  --manifest "${manifest_sha256}:${manifest}" \
  --sources-dir "${out}/sources" \
  --sources-manifest "${sources_manifest_sha256}:${sources_manifest}" \
  --inflexa-catalog "${inflexa_catalog_bin}"
# `publish.sh` keeps a published package with other bytes, and only reports it.
if ! cmp -s -- "${manifest}" "${out}/manifest-effective.sha256"; then
  echo "error: ${target} has these packages with other bytes:" >&2
  diff -- "${manifest}" "${out}/manifest-effective.sha256" | sed -n 's/^> //p' >&2
  exit 1
fi
echo "promote.sh: ${target} can take each package of ${from}"
