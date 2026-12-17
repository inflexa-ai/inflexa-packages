#!/usr/bin/env bash
# Two-phase digest-verified R2/S3 publisher for `.conda` archives and sharded repodata
# (Rule D8; Codex C1, C2, W2, CF12; KF16, KF20, KF27; C294 Rule 5; C295).
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

readonly SUBDIRS=(noarch linux-64 linux-aarch64)

usage() {
  cat >&2 <<'EOF'
usage: publish.sh <r2|s3-local> \
  --publish-mode <test-prefix|production> \
  --packages-dir <dir> \
  --manifest <sha256>:<path> [--manifest <sha256>:<path> ...] \
  [--reconciled-manifest <sha256>:<path> ...] \
  --rattler-build <abs-path> \
  --rattler-index <abs-path> \
  [--inflexa-catalog <abs-path>] \
  [--channel <url-or-file://dir>] \
  [--reproducibility-out <path>] \
  [--effective-manifest-out <path>] \
  [--plan <plan.json>] \
  [--prefix <test-prefix>]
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
rattler_build_bin=""
rattler_index_bin=""
inflexa_catalog_arg=""
channel_url=""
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
    --rattler-build) rattler_build_bin="${2:-}"; shift 2 ;;
    --rattler-index) rattler_index_bin="${2:-}"; shift 2 ;;
    --inflexa-catalog) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --channel) channel_url="${2:-}"; shift 2 ;;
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

if [[ "${publish_mode}" != "test-prefix" && "${publish_mode}" != "production" ]]; then
  echo "error: --publish-mode must be 'test-prefix' or 'production'" >&2
  exit 1
fi

if [[ "${publish_mode}" == "test-prefix" ]]; then
  if [[ -z "${prefix}" ]]; then
    echo "error: --prefix is required and must be non-empty when --publish-mode is test-prefix" >&2
    exit 1
  fi
  # Single-owner prefix validator in Rust (C294 Rule 5, KF27).
  "${inflexa_catalog_bin}" validate-prefix "${prefix}" >/dev/null
else
  if [[ -n "${prefix}" ]]; then
    echo "error: --prefix must be empty when --publish-mode is production" >&2
    exit 1
  fi
fi

if [[ -z "${packages_dir}" || ! -d "${packages_dir}" ]]; then
  echo "error: --packages-dir must be an existing directory" >&2
  exit 1
fi

if [[ "${#manifests[@]}" -eq 0 ]]; then
  echo "error: at least one --manifest <sha256>:<path> is required" >&2
  exit 1
fi

if [[ -z "${rattler_build_bin}" || "${rattler_build_bin}" != /* || ! -f "${rattler_build_bin}" || ! -x "${rattler_build_bin}" ]]; then
  echo "error: --rattler-build must be an absolute path to an executable binary" >&2
  exit 1
fi

if [[ -z "${rattler_index_bin}" || "${rattler_index_bin}" != /* || ! -f "${rattler_index_bin}" || ! -x "${rattler_index_bin}" ]]; then
  echo "error: --rattler-index must be an absolute path to an executable binary" >&2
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

packages_abs="$(real_dir "${packages_dir}")"

tmp_dir="$(mktemp_dir)"
chmod 0700 "${tmp_dir}"
cleanup() {
  rm -rf "${tmp_dir}"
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

verified_list="${tmp_dir}/verified-archives.txt"
"${inflexa_catalog_bin}" verify-manifest \
  --packages-dir "${packages_abs}" \
  --write-paths "${verified_list}" \
  ${extra_verify_flags[@]+"${extra_verify_flags[@]}"} \
  "${manifest_flags[@]}"

if [[ ! -s "${verified_list}" ]]; then
  echo "publish.sh: zero new archives to publish; zero writes performed"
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

config_file="${tmp_dir}/config.toml"
auth_file="${tmp_dir}/auth.json"
install -m 0600 /dev/null "${config_file}"
install -m 0600 /dev/null "${auth_file}"

cat > "${config_file}" <<EOF
[s3-options.${bucket}]
endpoint-url = "${endpoint}"
region = "${s3_region}"
addressing-style = "path"
EOF

# Write auth.json via env without exposing secrets in argv or process list.
AUTH_BUCKET="${bucket}" AUTH_KEY="${access_key}" AUTH_SECRET="${secret_key}" \
  "${inflexa_catalog_bin}" write-s3-auth --out "${auth_file}"

if [[ "${publish_mode}" == "test-prefix" ]]; then
  target_s3_uri="s3://${bucket}/${prefix}"
else
  target_s3_uri="s3://${bucket}"
fi

verified_archives=()
while IFS= read -r archive_path; do
  [[ -z "${archive_path}" ]] && continue
  verified_archives+=("${archive_path}")
done < "${verified_list}"

echo "publish.sh: uploading ${#verified_archives[@]} verified .conda archive(s) (mode=${publish_mode})"
# Write-once upload: NEVER pass --force; rattler-build sends `If-None-Match: *`.
RATTLER_AUTH_FILE="${auth_file}" \
  "${rattler_build_bin}" publish \
    --config-file "${config_file}" \
    --to "${target_s3_uri}" \
    -- "${verified_archives[@]}"

# Re-index every subdir with conditional ETag preconditions enabled.
# NEVER pass --disable-precondition-checks.
for subdir in "${SUBDIRS[@]}"; do
  echo "publish.sh: indexing subdir ${subdir}"
  S3_ENDPOINT_URL="${endpoint}" \
  S3_REGION="${s3_region}" \
  S3_ADDRESSING_STYLE="path" \
  S3_ACCESS_KEY_ID="${access_key}" \
  S3_SECRET_ACCESS_KEY="${secret_key}" \
    "${rattler_index_bin}" s3 --target-platform "${subdir}" -- "${target_s3_uri}"
done

echo "publish.sh: publication complete (mode=${publish_mode}, archives=${#verified_archives[@]})"
