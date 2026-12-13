#!/usr/bin/env bash
set -euo pipefail

export LC_ALL=C

readonly SUBDIRS=(noarch linux-64 linux-aarch64)

if [[ -z "${RATTLER_INDEX_BIN:-}" || "${RATTLER_INDEX_BIN}" != /* || ! -f "${RATTLER_INDEX_BIN}" || ! -x "${RATTLER_INDEX_BIN}" ]]; then
  echo "error: RATTLER_INDEX_BIN must be an absolute path to an executable rattler-index binary" >&2
  exit 1
fi

mode="${1:-s3}"
case "${mode}" in
  fs)
    if [[ $# -ne 2 || -z "$2" || ! -d "$2" ]]; then
      echo "usage: $0 fs <channel-dir>" >&2
      exit 2
    fi
    target_dir="$2"
    for var in "${!AWS_@}" "${!S3_@}" "${!R2_@}"; do
      unset "${var}"
    done
    for subdir in "${SUBDIRS[@]}"; do
      echo "Indexing subdir: ${subdir}"
      "${RATTLER_INDEX_BIN}" fs --target-platform "${subdir}" -- "${target_dir}"
    done
    ;;
  s3)
    if [[ $# -gt 1 ]]; then
      echo "usage: $0 [s3]" >&2
      exit 2
    fi
    if [[ -n "${S3_ENDPOINT_URL:-}" ]]; then
      echo "error: S3_ENDPOINT_URL must not be set in s3 mode" >&2
      exit 1
    fi
    if [[ -z "${R2_BUCKET:-}" ]]; then
      echo "error: R2_BUCKET must be set" >&2
      exit 1
    fi
    if [[ ! "${R2_BUCKET}" =~ ^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$ ]]; then
      echo "error: R2_BUCKET is not a valid R2 bucket name" >&2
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
    S3_REGION="${S3_REGION:-auto}"
    if [[ ! "${S3_REGION}" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ ]]; then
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

    S3_ENDPOINT_URL="https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com"
    for var in "${!AWS_@}"; do
      unset "${var}"
    done
    unset R2_ACCOUNT_ID R2_ACCESS_KEY_ID R2_SECRET_ACCESS_KEY S3_SESSION_TOKEN

    export S3_ENDPOINT_URL
    export S3_REGION
    # Cloudflare R2 requires path-style addressing; rattler-index defaults to virtual-host.
    export S3_ADDRESSING_STYLE="path"
    export S3_ACCESS_KEY_ID
    export S3_SECRET_ACCESS_KEY

    for subdir in "${SUBDIRS[@]}"; do
      echo "Indexing subdir: ${subdir}"
      "${RATTLER_INDEX_BIN}" s3 --target-platform "${subdir}" -- "s3://${R2_BUCKET}"
    done
    ;;
  *)
    echo "usage: $0 [s3 | fs <channel-dir>]" >&2
    exit 2
    ;;
esac
