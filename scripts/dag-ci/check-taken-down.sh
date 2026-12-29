#!/usr/bin/env bash
# Print the URL of each file of `takedowns.toml` for the purge, and make sure that the public address gives none of them,
# from one target. It has no credentials.
#   check-taken-down.sh --inflexa-catalog <abs-path> [--prefix <test-prefix>] [--takedowns <path>] [--channel-root <url>]
set -euo pipefail

export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

inflexa_catalog_arg=""
takedowns="${DAG_CI_REPO_ROOT}/takedowns.toml"
prefix=""
channel_root="https://packages.inflexa.dev"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --inflexa-catalog) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --takedowns) takedowns="${2:-}"; shift 2 ;;
    --prefix) prefix="${2:-}"; shift 2 ;;
    --channel-root) channel_root="${2:-}"; shift 2 ;;
    *) echo "error: unknown flag: $1" >&2; exit 2 ;;
  esac
done
inflexa_catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"
tmp_dir="$(mktemp_dir)"
trap 'rm -rf -- "${tmp_dir}"' EXIT
"${inflexa_catalog_bin}" takedown-files --takedowns "${takedowns}" ${prefix:+--prefix "${prefix}"} > "${tmp_dir}/files"

# The cache of Cloudflare is not the same in each of its data centers, and this script asks one of them.
echo "Purge each of these URLs in the cache of Cloudflare, also when this check passes:"
sed "s|^|${channel_root}/|" "${tmp_dir}/files"

# get <url> <out> [<curl option>...]: print the HTTP status. It is 000 when the transfer did not end.
get() {
  local url="$1" out="$2" status
  shift 2
  status="$(curl -q --globoff --silent --show-error --connect-timeout 30 --speed-limit 1000 --speed-time 60 --max-filesize 67108864 \
    --retry 5 --retry-all-errors --output "${out}" --write-out '%{http_code}' "$@" "${url}")" || status="000"
  printf '%s' "${status}"
}

failed=false
indexed=false
absent=()
for subdir in noarch linux-64 linux-aarch64; do
  for index in repodata.json repodata.json.zst; do
    url="${channel_root}/${prefix:+${prefix}/}${subdir}/${index}"
    status="$(get "${url}" "${tmp_dir}/index")"
    if [[ "${status}" == "404" ]]; then
      absent+=("${url}")
      continue
    fi
    if [[ "${status}" != "200" ]]; then
      echo "error: ${url} answers with HTTP ${status}" >&2
      failed=true
      continue
    fi
    indexed=true
    text=(cat --)
    [[ "${index}" != *.zst ]] || text=(zstd -dcq --)
    # `jq` also takes an empty answer and a text that is no index.
    # The limit is the one of `check-repodata`, which refuses one byte more. A small answer can give a very large text.
    if ! "${text[@]}" "${tmp_dir}/index" | head -c 67108865 > "${tmp_dir}/repodata.json" ||
      ! "${inflexa_catalog_bin}" check-repodata --subdir "${subdir}" --path "${tmp_dir}/repodata.json"; then
      echo "error: ${url} is not an index" >&2
      failed=true
      continue
    fi
    jq -r --arg root "${prefix:+${prefix}/}${subdir}/" '(.packages + .["packages.conda"]) | keys[] | $root + .' \
      "${tmp_dir}/repodata.json" > "${tmp_dir}/named"
    if grep -Fx -f "${tmp_dir}/files" "${tmp_dir}/named" >&2; then
      echo "error: ${url} still names these files" >&2
      failed=true
    fi
  done
done
# An index run writes each of these files, thus a target has all of them or none, and production has all of them. The cache
# can keep a 404.
if [[ ("${indexed}" == true || -z "${prefix}") && ${#absent[@]} -gt 0 ]]; then
  printf 'error: %s answers with HTTP 404, but the target has an index\n' "${absent[@]}" >&2
  failed=true
fi

while IFS= read -r key; do
  # One byte is sufficient: the cache answers a range from the complete file.
  status="$(get "${channel_root}/${key}" "${tmp_dir}/byte" --range 0-0)"
  case "${status}" in
    404) ;;
    200 | 206)
      echo "error: ${channel_root}/${key} is still public" >&2
      failed=true
      ;;
    *)
      echo "error: ${channel_root}/${key} answers with HTTP ${status}" >&2
      failed=true
      ;;
  esac
done < "${tmp_dir}/files"
if [[ "${failed}" == true ]]; then
  echo "error: after the purge, start \"Re-run failed jobs\"" >&2
  exit 1
fi
echo "check-taken-down.sh: ${channel_root}${prefix:+/${prefix}} gives none of the $(wc -l < "${tmp_dir}/files" | tr -d ' ') files, and no index names one"
