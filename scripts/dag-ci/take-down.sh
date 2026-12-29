#!/usr/bin/env bash
# Delete the files of `takedowns.toml` from one target of the channel, and write its index again (openspec spec
# `dag-ci-r2-publish`). README.md, "Take a package down", tells how to use it.
set -euo pipefail

export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly SCRIPT_DIR
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"
# shellcheck source=scripts/dag-ci/store.sh
source "${SCRIPT_DIR}/store.sh"

readonly SUBDIRS=(noarch linux-64 linux-aarch64)

usage() {
  cat >&2 <<'EOF'
usage: take-down.sh <r2|s3-local> \
  --inflexa-catalog <abs-path> \
  --rattler-index <abs-path> \
  [--takedowns <takedowns.toml>] \
  [--prefix <test-prefix>] \
  [--files-sha256 <sha256>]

Without --files-sha256, it reads the bucket only. It prints each file of `takedowns.toml` that the bucket has below any
prefix, and the value of --files-sha256 for each target. Without --prefix, the target of a deletion is production.
EOF
  exit 2
}

[[ $# -ge 1 ]] || usage
backend_mode="$1"
shift
[[ "${backend_mode}" == "r2" || "${backend_mode}" == "s3-local" ]] || usage

inflexa_catalog_arg=""
rattler_index_bin=""
takedowns="${DAG_CI_REPO_ROOT}/takedowns.toml"
prefix=""
files_sha256=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --inflexa-catalog) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --rattler-index) rattler_index_bin="${2:-}"; shift 2 ;;
    --takedowns) takedowns="${2:-}"; shift 2 ;;
    --prefix) prefix="${2:-}"; shift 2 ;;
    --files-sha256) files_sha256="${2:-}"; shift 2 ;;
    *) echo "error: unknown flag: $1" >&2; usage ;;
  esac
done

inflexa_catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"
[[ -z "${prefix}" ]] || "${inflexa_catalog_bin}" validate-prefix "${prefix}" >/dev/null
require_store "${backend_mode}" "${rattler_index_bin}"
tmp_dir="$(mktemp_dir)"
chmod 0700 "${tmp_dir}"
advice=""
cleanup() {
  rm -rf -- "${tmp_dir}"
  [[ -z "${advice}" ]] || echo "${advice}" >&2
}
trap cleanup EXIT
open_store "${tmp_dir}" "${prefix}"
answer="${tmp_dir}/answer"

# request <url> [<curl option>...]: write the answer of the store into `answer`, and print the HTTP status. The status is
# 000 when the transfer did not end, also after a status line of the store.
request() {
  local url="$1" status
  shift
  status="$(curl -q --config "${STORE_CURL_CONFIG}" --output "${answer}" --write-out '%{http_code}' "$@" "${url}")" || status="000"
  printf '%s' "${status}"
}

# list_bucket <out>: write each key of the bucket, in pages of 1000. The keys of the channel have no character that XML
# or a query changes, but `/` and `+`.
list_bucket() {
  local out="$1" after="" query status next
  : > "${out}"
  while true; do
    query="list-type=2${after:+&start-after=${after}}"
    status="$(request "${STORE_URL}?${query}")"
    if [[ "${status}" != "200" ]]; then
      echo "error: the store did not list the bucket (HTTP ${status})" >&2
      exit 1
    fi
    if ! grep -q '</ListBucketResult>' "${answer}"; then
      echo "error: the store gave another answer than a complete list of the bucket" >&2
      exit 1
    fi
    { grep -o '<Key>[^<]*</Key>' "${answer}" || true; } | sed 's:^<Key>::; s:</Key>$::' >> "${out}"
    ! grep -q '<IsTruncated>false</IsTruncated>' "${answer}" || return 0
    if ! grep -q '<IsTruncated>true</IsTruncated>' "${answer}"; then
      echo "error: the store did not tell if the list of the bucket is complete" >&2
      exit 1
    fi
    next="$(tail -n 1 "${out}")"
    next="${next//%/%25}"
    next="${next//+/%2B}"
    next="${next//\//%2F}"
    if [[ "${next}" == "${after}" || ! "${next}" =~ ^[A-Za-z0-9._~%-]+$ ]]; then
      echo "error: the store gives no next page after the key ${next}" >&2
      exit 1
    fi
    after="${next}"
  done
}

# find_files <out>: write each key of the bucket that is a file of `takedowns.toml`.
find_files() {
  list_bucket "${tmp_dir}/keys"
  "${inflexa_catalog_bin}" takedown-search --takedowns "${takedowns}" --bucket-keys "${tmp_dir}/keys" > "$1"
}

# target_files <prefix> [<option>...]: print each key that a deletion takes from the target.
target_files() {
  local of="$1"
  shift
  "${inflexa_catalog_bin}" takedown-files --takedowns "${takedowns}" ${of:+--prefix "${of}"} "$@"
}

# stored_index <dir>: get the index of the target from the store, thus from no cache. It is the file that the clients
# take, and after an index run that stopped, `repodata.json` is older. A subdir without an index has no file in <dir>.
stored_index() {
  local subdir status key
  for subdir in "${SUBDIRS[@]}"; do
    key="${prefix:+${prefix}/}${subdir}/repodata.json.zst"
    status="$(request "${STORE_URL}/${key}")"
    if [[ "${status}" == "404" ]]; then
      if grep -Fxq -- "${key%.zst}" "${tmp_dir}/keys"; then
        echo "error: the target has ${key%.zst}, but not ${key}. Complete the publication to this target first" >&2
        exit 1
      fi
      continue
    fi
    if [[ "${status}" != "200" ]]; then
      echo "error: the download of ${key} failed (HTTP ${status})" >&2
      exit 1
    fi
    mkdir -p -- "$1/${subdir}"
    mv -- "${answer}" "$1/${subdir}/repodata.json.zst"
  done
}

find_files "${tmp_dir}/found"
echo "take-down.sh: the bucket has $(wc -l < "${tmp_dir}/keys" | tr -d ' ') objects, and these files of takedowns.toml:"
cat -- "${tmp_dir}/found"
if [[ -z "${files_sha256}" ]]; then
  sed -E 's:(^|/)[^/]+/[^/]+$::' "${tmp_dir}/found" | sort -u | while IFS= read -r of; do
    target_files "${of}" > "${tmp_dir}/files"
    echo "take-down.sh: target ${of:-production}: files_sha256 $(sha256_of "${tmp_dir}/files")"
  done
  echo "take-down.sh: nothing is deleted"
  exit 0
fi

stored_index "${tmp_dir}/index"
target_files "${prefix}" --index-dir "${tmp_dir}/index" --bucket-keys "${tmp_dir}/keys" > "${tmp_dir}/files"
if [[ "$(sha256_of "${tmp_dir}/files")" != "${files_sha256}" ]]; then
  echo "error: the approved files are not the ones of the target ${prefix:-production}: their sha256 is $(sha256_of "${tmp_dir}/files"), not ${files_sha256}" >&2
  exit 1
fi
[[ ! -d "${tmp_dir}/index" ]] || index_channel s3-check

advice="error: the take-down is not complete. Start \"Re-run failed jobs\" of the workflow run: it does the same steps again."
while IFS= read -r key; do
  status="$(request "${STORE_URL}/${key}" --request DELETE)"
  if [[ "${status}" != "204" ]]; then
    echo "error: the store did not delete ${key} (HTTP ${status})" >&2
    exit 1
  fi
  # The store gives 204 for an absent object too.
  echo "take-down.sh: the store does not have ${key} now"
done < "${tmp_dir}/files"

# An index of a prefix without one makes each other package of it visible.
[[ ! -d "${tmp_dir}/index" ]] || index_channel s3-uri

find_files "${tmp_dir}/found"
if grep -Fx -f "${tmp_dir}/files" "${tmp_dir}/found" >&2; then
  echo "error: the bucket still has these files" >&2
  exit 1
fi
if [[ -d "${tmp_dir}/index" ]]; then
  stored_index "${tmp_dir}/index-after"
  advice="error: the files are gone, but the index has another change too. Find the cause now: the next run compares with
the index of this run, thus it does not show this change again."
  "${inflexa_catalog_bin}" takedown-compare --takedowns "${takedowns}" \
    --before "${tmp_dir}/index" --after "${tmp_dir}/index-after"
fi
advice=""
echo "take-down.sh: the target ${prefix:-production} has none of these files"
