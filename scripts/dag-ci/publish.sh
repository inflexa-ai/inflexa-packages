#!/usr/bin/env bash
# Two-phase digest-verified R2/S3 publisher for `.conda` archives and repodata
# (Rule D8; Codex C1, C2, W2, CF12; KF16, KF20, KF27; C294 Rule 5; C295).
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

readonly CHANNEL_README="${SCRIPT_DIR}/channel-readme.txt"
readonly UPLOADS=8

# put_object <file> <sha256> <key> [<curl option>...]: write one object, and print the HTTP status, or 000 without an answer.
# The signature holds the sha256, thus the store refuses other bytes.
put_object() {
  local file="$1" sha256="$2" key="$3" answer status code
  shift 3
  # curl 8.5.0 truncates the output before a retry, and stops when it is /dev/null.
  answer="$(mktemp "${PUBLISH_TMP_DIR}/answer.XXXXXXXXXX")"
  status="$(curl --config "${PUBLISH_CURL_CONFIG}" --output "${answer}" --write-out '%{http_code}' \
    --header "x-amz-content-sha256: ${sha256}" "$@" \
    --upload-file "${file}" "${PUBLISH_BUCKET_URL}/${key}")" || status="000"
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
  status="$(curl --config "${PUBLISH_CURL_CONFIG}" --output "${stored}" --write-out '%{http_code}' \
    "${PUBLISH_BUCKET_URL}/${key}")" || status="000"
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
  --corrections <corrections.toml> \
  [--inflexa-catalog <abs-path>] \
  [--channel <url-or-file://dir>] \
  [--reproducibility-out <path>] \
  [--effective-manifest-out <path>] \
  [--plan <plan.json>] \
  [--prefix <test-prefix>]

`dry-run` does each check and prints each source, the note, and each package that a publication writes. It
needs no credentials, no --rattler-index, and no --corrections.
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
corrections=""
repro_out=""
effective_manifest_out=""
plan_json=""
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
    --corrections) corrections="${2:-}"; shift 2 ;;
    --reproducibility-out) repro_out="${2:-}"; shift 2 ;;
    --effective-manifest-out) effective_manifest_out="${2:-}"; shift 2 ;;
    --plan) plan_json="${2:-}"; shift 2 ;;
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
  if [[ -z "${rattler_index_bin}" || "${rattler_index_bin}" != /* || ! -f "${rattler_index_bin}" || ! -x "${rattler_index_bin}" ]]; then
    echo "error: --rattler-index must be an absolute path to an executable binary" >&2
    exit 1
  fi
  if [[ ! -f "${corrections}" ]]; then
    echo "error: --corrections must be the file corrections.toml" >&2
    exit 1
  fi

  if [[ -z "${R2_BUCKET:-}" ]]; then
    echo "error: R2_BUCKET must be set" >&2
    exit 1
  fi
  if [[ ! "${R2_BUCKET}" =~ ^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$ ]]; then
    echo "error: R2_BUCKET is not a valid bucket name" >&2
    exit 1
  fi

  s3_region="${S3_REGION:-auto}"
  if [[ ! "${s3_region}" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ ]]; then
    echo "error: S3_REGION has invalid format" >&2
    exit 1
  fi

  if [[ -z "${S3_ACCESS_KEY_ID:-}" || "${S3_ACCESS_KEY_ID}" =~ [[:space:][:cntrl:]] ]]; then
    echo "error: S3_ACCESS_KEY_ID must be set without whitespace or control characters" >&2
    exit 1
  fi
  if [[ -z "${S3_SECRET_ACCESS_KEY:-}" || "${S3_SECRET_ACCESS_KEY}" =~ [[:space:][:cntrl:]] ]]; then
    echo "error: S3_SECRET_ACCESS_KEY must be set without whitespace or control characters" >&2
    exit 1
  fi

  endpoint=""
  if [[ "${backend_mode}" == "r2" ]]; then
    if [[ -n "${S3_ENDPOINT_URL:-}" ]]; then
      echo "error: S3_ENDPOINT_URL must not be set in r2 mode" >&2
      exit 1
    fi
    if [[ -z "${R2_ACCOUNT_ID:-}" ]]; then
      echo "error: R2_ACCOUNT_ID must be set" >&2
      exit 1
    fi
    if [[ ! "${R2_ACCOUNT_ID}" =~ ^[0-9a-f]{32}$ ]]; then
      echo "error: R2_ACCOUNT_ID must be a 32-character lowercase hex Cloudflare account ID" >&2
      exit 1
    fi
    endpoint="https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com"
  else
    if [[ -z "${S3_ENDPOINT_URL:-}" ]]; then
      echo "error: S3_ENDPOINT_URL must be set in s3-local mode" >&2
      exit 1
    fi
    if [[ ! "${S3_ENDPOINT_URL}" =~ ^http://(127\.0\.0\.1|localhost|\[::1\]):[0-9]{1,5}$ ]]; then
      echo "error: S3_ENDPOINT_URL in s3-local mode must target loopback http://127.0.0.1:<port>" >&2
      exit 1
    fi
    endpoint="${S3_ENDPOINT_URL}"
  fi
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
  echo "publish.sh: dry run, zero writes performed. A publication writes these objects, and then the index and each new mark:"
  cut -f 3 "${source_uploads}"
  echo "${key_root}README.txt"
  cut -f 3 "${package_uploads}"
  exit 0
fi

# ---------------------------------------------------------------------------
# Phase 2: Write-once upload + ETag-locked repodata indexing
# ---------------------------------------------------------------------------

bucket="${R2_BUCKET}"
access_key="${S3_ACCESS_KEY_ID}"
secret_key="${S3_SECRET_ACCESS_KEY}"

# Clear ALL ambient AWS_*, R2_*, and S3_* variables (KF20).
for pfx in AWS_ R2_ S3_; do
  while IFS= read -r var; do
    [[ -n "${var}" ]] && unset "${var}"
  done < <(compgen -v "${pfx}" || true)
done

if [[ "${publish_mode}" == "test-prefix" ]]; then
  target_s3_uri="s3://${bucket}/${prefix}"
else
  target_s3_uri="s3://${bucket}"
fi

export PUBLISH_BUCKET_URL="${endpoint}/${bucket}"
export PUBLISH_TMP_DIR="${tmp_dir}"
export PUBLISH_CURL_CONFIG="${tmp_dir}/curl.conf"
install -m 0600 /dev/null "${PUBLISH_CURL_CONFIG}"
curl_user="${access_key}:${secret_key}"
curl_user="${curl_user//\\/\\\\}"
cat > "${PUBLISH_CURL_CONFIG}" <<EOF
silent
show-error
retry = 2
retry-delay = 10
retry-all-errors
retry-max-time = 1800
connect-timeout = 30
speed-limit = 1000
speed-time = 60
aws-sigv4 = "aws:amz:${s3_region}:s3"
user = "${curl_user//\"/\\\"}"
EOF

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

# index_channel <s3-check|s3-uri>: run this mode of `index-channel.sh` on the target.
index_channel() {
  RATTLER_INDEX_BIN="${rattler_index_bin}" \
  S3_ENDPOINT_URL="${endpoint}" \
  S3_REGION="${s3_region}" \
  S3_ADDRESSING_STYLE="path" \
  S3_ACCESS_KEY_ID="${access_key}" \
  S3_SECRET_ACCESS_KEY="${secret_key}" \
    bash "${SCRIPT_DIR}/../index-channel.sh" "$1" "${target_s3_uri}"
}
index_channel s3-check

# An index run publishes each package of the bucket, also one of a publication that stopped. Thus each
# source is up before the first package.
echo "publish.sh: uploading the source of each archive"
upload_all "${source_uploads}"

# put_again <file> <path in the channel> <curl arguments>...: write an object that is not write-once.
put_again() {
  local file="$1" key="${key_root}$2" status
  shift 2
  status="$(put_object "${file}" "$(sha256_of "${file}")" "${key}" "$@")"
  if [[ "${status}" != "200" ]]; then
    echo "error: the upload of ${key} failed (HTTP ${status})" >&2
    exit 1
  fi
}
readonly TEXT=(--header "Content-Type: text/plain; charset=utf-8")
put_again "${CHANNEL_README}" README.txt "${TEXT[@]}"

package_count="$(wc -l < "${package_uploads}" | tr -d ' ')"
echo "publish.sh: uploading ${package_count} verified .conda archive(s) (mode=${publish_mode})"
upload_all "${package_uploads}"

# `rattler-index` writes repodata.json.zst before repodata.json, thus a run that stops there leaves an old
# repodata.json. Each publication writes the complete index, also without a new package, to repair it.
# NEVER pass --disable-precondition-checks: each write needs the ETag that the run read.
index_channel s3-uri

# The marks come from the index in the store, because the public address can give an old one. A row marks a build only
# when this index has its correction.
for subdir in noarch linux-64 linux-aarch64; do
  mkdir -p -- "${tmp_dir}/index/${subdir}"
  status="$(curl --config "${PUBLISH_CURL_CONFIG}" --output "${tmp_dir}/index/${subdir}/repodata.json" \
    --write-out '%{http_code}' "${PUBLISH_BUCKET_URL}/${key_root}${subdir}/repodata.json")" || status="000"
  if [[ "${status}" != "200" ]]; then
    echo "error: the download of ${key_root}${subdir}/repodata.json failed (HTTP ${status})" >&2
    exit 1
  fi
done
marks="${tmp_dir}/marks"
"${inflexa_catalog_bin}" mark-defects --index-dir "${tmp_dir}/index" --corrections "${corrections}" --out "${marks}"

if compgen -G "${marks}/*/*.defective.txt" >/dev/null; then
  # The reason comes before the mark, because Cloudflare keeps the answer for an absent file.
  for file in "${marks}"/*/*.defective.txt; do
    echo "publish.sh: marking ${file#"${marks}/"}"
    put_again "${file}" "${file#"${marks}/"}" "${TEXT[@]}"
  done
  put_again "${marks}/noarch/patches/inflexa.conda" noarch/patches/inflexa.conda
  index_channel s3-uri
fi

advice=""
echo "publish.sh: publication complete (mode=${publish_mode}, archives=${package_count})"
