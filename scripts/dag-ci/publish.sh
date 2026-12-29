#!/usr/bin/env bash
# Two-phase digest-verified R2/S3 publisher for `.conda` archives and repodata
# (Rule D8; Codex C1, C2, W2, CF12; KF16, KF20, KF27; C294 Rule 5; C295).
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"
# shellcheck source=scripts/dag-ci/store.sh
source "${SCRIPT_DIR}/store.sh"

readonly CHANNEL_README="${SCRIPT_DIR}/channel-readme.txt"
readonly UPLOADS=8

# put_object <file> <sha256> <key> [<curl option>...]: write one object, and print the HTTP status, or 000 without an answer.
# The signature holds the sha256, thus the store refuses other bytes.
put_object() {
  local file="$1" sha256="$2" key="$3" answer status code
  shift 3
  # curl 8.5.0 truncates the output before a retry, and stops when it is /dev/null.
  answer="$(mktemp "${PUBLISH_TMP_DIR}/answer.XXXXXXXXXX")"
  status="$(curl -q --config "${STORE_CURL_CONFIG}" --output "${answer}" --write-out '%{http_code}' \
    --header "x-amz-content-sha256: ${sha256}" "$@" \
    --upload-file "${file}" "${STORE_URL}/${key}")" || status="000"
  if [[ "${status}" != "200" && "${status}" != "412" ]]; then
    # The complete answer can hold the access key ID and the name of the bucket.
    code="$(sed -n 's:.*<Code>\([A-Za-z0-9]*\)</Code>.*:\1:p' "${answer}")"
    if [[ -n "${code}" ]]; then
      echo "publish.sh: the store refused ${key}: ${code}" >&2
    fi
  fi
  rm -f -- "${answer}"
  printf '%s' "${status}"
}

# Internal worker that `xargs -P` starts for one write-once object, `<sha256>\t<path>\t<key>`.
# After an object with other bytes, the file `other-bytes` exists, and no worker starts an upload.
if [[ "${1:-}" == "_upload" ]]; then
  [[ ! -e "${PUBLISH_TMP_DIR}/other-bytes" ]] || exit 1
  IFS=$'\t' read -r sha256 path key <<<"$2"
  status="$(put_object "${path}" "${sha256}" "${key}" --header "If-None-Match: *")"
  if [[ "${status}" == "200" ]]; then
    exit 0
  elif [[ "${status}" != "412" ]]; then
    echo "error: the upload of ${key} failed (HTTP ${status})" >&2
    exit 1
  fi
  stored="$(mktemp "${PUBLISH_TMP_DIR}/stored.XXXXXXXXXX")"
  status="$(curl -q --config "${STORE_CURL_CONFIG}" --output "${stored}" --write-out '%{http_code}' \
    "${STORE_URL}/${key}")" || status="000"
  if [[ "${status}" != "200" ]]; then
    rm -f -- "${stored}"
    echo "error: ${key} is in the channel already, and the download for the comparison failed (HTTP ${status})" >&2
    exit 1
  fi
  stored_sha256="$(sha256_of "${stored}")"
  rm -f -- "${stored}"
  if [[ "${stored_sha256}" != "${sha256}" ]]; then
    : > "${PUBLISH_TMP_DIR}/other-bytes"
    echo "error: ${key} is in the channel already with other bytes (stored ${stored_sha256}, this run ${sha256}); see 'The channel has other bytes' in README.md" >&2
    exit 1
  fi
  echo "publish.sh: ${key} is in the channel already"
  exit 0
fi

usage() {
  cat >&2 <<'EOF'
usage: publish.sh <r2|s3-local> \
  --publish-mode <dry-run|test-prefix|production> \
  --packages-dir <dir> \
  --manifest <sha256>:<path> [--manifest <sha256>:<path> ...] \
  [--reconciled-manifest <sha256>:<path> ...] \
  --sources-dir <dir> \
  --sources-manifest <sha256>:<path> \
  --rattler-index <abs-path> \
  [--inflexa-catalog <abs-path>] \
  [--channel <url-or-file://dir>] \
  [--reproducibility-out <path>] \
  [--effective-manifest-out <path>] \
  [--plan <plan.json>] \
  [--takedowns <takedowns.toml>] \
  [--prefix <test-prefix>]

`dry-run` does each check and prints each object that a publication writes. It needs no credentials
and no --rattler-index.
EOF
  exit 2
}

[[ $# -ge 1 ]] || usage
backend_mode="$1"
shift

if [[ "${backend_mode}" != "r2" && "${backend_mode}" != "s3-local" ]]; then
  usage
fi

publish_mode=""
packages_dir=""
manifests=()
reconciled_manifests=()
sources_dir=""
sources_manifest=""
rattler_index_bin=""
inflexa_catalog_arg=""
channel_url=""
repro_out=""
effective_manifest_out=""
plan_json=""
takedowns="${DAG_CI_REPO_ROOT}/takedowns.toml"
prefix=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --publish-mode) publish_mode="${2:-}"; shift 2 ;;
    --packages-dir) packages_dir="${2:-}"; shift 2 ;;
    --manifest) manifests+=("${2:-}"); shift 2 ;;
    --reconciled-manifest) reconciled_manifests+=("${2:-}"); shift 2 ;;
    --sources-dir) sources_dir="${2:-}"; shift 2 ;;
    --sources-manifest) sources_manifest="${2:-}"; shift 2 ;;
    --rattler-index) rattler_index_bin="${2:-}"; shift 2 ;;
    --inflexa-catalog) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --channel) channel_url="${2:-}"; shift 2 ;;
    --reproducibility-out) repro_out="${2:-}"; shift 2 ;;
    --effective-manifest-out) effective_manifest_out="${2:-}"; shift 2 ;;
    --plan) plan_json="${2:-}"; shift 2 ;;
    --takedowns) takedowns="${2:-}"; shift 2 ;;
    --prefix) prefix="${2:-}"; shift 2 ;;
    -h|--help) usage ;;
    *) echo "error: unknown flag: $1" >&2; usage ;;
  esac
done

# ---------------------------------------------------------------------------
# Phase 1: Validate all parameters and verify manifests/archives (ZERO writes)
# ---------------------------------------------------------------------------

inflexa_catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"

case "${publish_mode}" in
  dry-run | test-prefix | production) ;;
  *)
    echo "error: --publish-mode must be 'dry-run', 'test-prefix', or 'production'" >&2
    exit 1
    ;;
esac

if [[ "${publish_mode}" == "test-prefix" && -z "${prefix}" ]]; then
  echo "error: --prefix is required and must be non-empty when --publish-mode is test-prefix" >&2
  exit 1
fi
if [[ "${publish_mode}" == "production" && -n "${prefix}" ]]; then
  echo "error: --prefix must be empty when --publish-mode is production" >&2
  exit 1
fi
if [[ -n "${prefix}" ]]; then
  # Single-owner prefix validator in Rust (C294 Rule 5, KF27).
  "${inflexa_catalog_bin}" validate-prefix "${prefix}" >/dev/null
fi

if [[ -z "${packages_dir}" || ! -d "${packages_dir}" ]]; then
  echo "error: --packages-dir must be an existing directory" >&2
  exit 1
fi

if [[ "${#manifests[@]}" -eq 0 ]]; then
  echo "error: at least one --manifest <sha256>:<path> is required" >&2
  exit 1
fi

if [[ -z "${sources_dir}" || ! -d "${sources_dir}" ]]; then
  echo "error: --sources-dir must be an existing directory" >&2
  exit 1
fi

if [[ -z "${sources_manifest}" ]]; then
  echo "error: --sources-manifest <sha256>:<path> is required" >&2
  exit 1
fi

if [[ "${publish_mode}" != "dry-run" ]]; then
  require_store "${backend_mode}" "${rattler_index_bin}"
fi

packages_abs="$(real_dir "${packages_dir}")"

tmp_dir="$(mktemp_dir)"
chmod 0700 "${tmp_dir}"
advice=""
cleanup() {
  rm -rf "${tmp_dir}"
  if [[ -n "${advice}" ]]; then
    echo "${advice}" >&2
  fi
}
trap cleanup EXIT

manifest_flags=()
for m in "${manifests[@]}"; do
  manifest_flags+=(--manifest "${m}")
done
for rm_spec in ${reconciled_manifests[@]+"${reconciled_manifests[@]}"}; do
  manifest_flags+=(--reconciled-manifest "${rm_spec}")
done

extra_verify_flags=()
if [[ -n "${plan_json}" ]]; then
  extra_verify_flags+=(--plan "${plan_json}")
fi
if [[ -n "${channel_url}" ]]; then
  extra_verify_flags+=(--channel "${channel_url}")
fi
if [[ -n "${repro_out}" ]]; then
  extra_verify_flags+=(--reproducibility-out "${repro_out}")
fi
if [[ -n "${effective_manifest_out}" ]]; then
  extra_verify_flags+=(--effective-manifest-out "${effective_manifest_out}")
fi

archives_list="${tmp_dir}/archives.tsv"
sources_list="${tmp_dir}/sources.tsv"
"${inflexa_catalog_bin}" verify-manifest \
  --packages-dir "${packages_abs}" \
  --write-archives "${archives_list}" \
  --takedowns "${takedowns}" \
  --sources-dir "${sources_dir}" \
  --sources-manifest "${sources_manifest}" \
  --write-sources "${sources_list}" \
  ${extra_verify_flags[@]+"${extra_verify_flags[@]}"} \
  "${manifest_flags[@]}"

# Each key is the key in the bucket.
key_root="${prefix:+${prefix}/}"
source_uploads="${tmp_dir}/source-uploads.tsv"
package_uploads="${tmp_dir}/package-uploads.tsv"
awk -F'\t' -v OFS='\t' -v root="${key_root}" '{ $3 = root $3; print }' "${sources_list}" > "${source_uploads}"
awk -F'\t' -v OFS='\t' -v root="${key_root}" '{ $3 = root $3; print }' "${archives_list}" > "${package_uploads}"

if [[ "${publish_mode}" == "dry-run" ]]; then
  echo "publish.sh: dry run, zero writes performed. A publication writes these objects, and then the index:"
  cut -f 3 "${source_uploads}"
  echo "${key_root}README.txt"
  cut -f 3 "${package_uploads}"
  exit 0
fi

# ---------------------------------------------------------------------------
# Phase 2: Write-once upload + ETag-locked repodata indexing
# ---------------------------------------------------------------------------

open_store "${tmp_dir}" "${prefix}"
export PUBLISH_TMP_DIR="${tmp_dir}"

advice="error: the publication is not complete. Run the same publication again: \"Re-run failed jobs\" of the workflow run
takes the same packages, and continues after the objects that are there. A new run of packages.yml builds other bytes. Before it, see
'The channel has other bytes' in README.md."

# upload_all <list>: upload each object of the list, also after a failed upload. Then stop if one failed.
upload_all() {
  if tr '\n' '\0' < "$1" | xargs -r -0 -P "${UPLOADS}" -n 1 bash "${SCRIPT_DIR}/publish.sh" _upload; then
    return
  fi
  if [[ -e "${tmp_dir}/other-bytes" ]]; then
    # The same publication fails again.
    advice=""
  fi
  exit 1
}

index_channel s3-check

# An index run publishes each package of the bucket, also one of a publication that stopped. Thus each
# source is up before the first package.
echo "publish.sh: uploading the source of each archive"
upload_all "${source_uploads}"
readme_status="$(put_object "${CHANNEL_README}" "$(sha256_of "${CHANNEL_README}")" "${key_root}README.txt" \
  --header "Content-Type: text/plain; charset=utf-8")"
if [[ "${readme_status}" != "200" ]]; then
  echo "error: the upload of ${key_root}README.txt failed (HTTP ${readme_status})" >&2
  exit 1
fi

package_count="$(wc -l < "${package_uploads}" | tr -d ' ')"
echo "publish.sh: uploading ${package_count} verified .conda archive(s) (mode=${publish_mode})"
upload_all "${package_uploads}"

# `rattler-index` writes repodata.json.zst before repodata.json, thus a run that stops there leaves an old
# repodata.json. Each publication writes the complete index, also without a new package, to repair it.
# NEVER pass --disable-precondition-checks: each write needs the ETag that the run read.
index_channel s3-uri

advice=""
echo "publish.sh: publication complete (mode=${publish_mode}, archives=${package_count})"
