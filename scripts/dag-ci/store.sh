#!/usr/bin/env bash
# The store of the channel, for the scripts that write it. Source `common.sh` before it.

# require_store <r2|s3-local> <rattler-index>: examine the variables of the store (`R2_*`, `S3_*`). It prints no value.
require_store() {
  STORE_INDEX_BIN="$2"
  if [[ -z "${STORE_INDEX_BIN}" || "${STORE_INDEX_BIN}" != /* || ! -f "${STORE_INDEX_BIN}" || ! -x "${STORE_INDEX_BIN}" ]]; then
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

  STORE_REGION="${S3_REGION:-auto}"
  if [[ ! "${STORE_REGION}" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ ]]; then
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

  if [[ "$1" == "r2" ]]; then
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
    STORE_ENDPOINT="https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com"
  else
    if [[ -z "${S3_ENDPOINT_URL:-}" ]]; then
      echo "error: S3_ENDPOINT_URL must be set in s3-local mode" >&2
      exit 1
    fi
    if [[ ! "${S3_ENDPOINT_URL}" =~ ^http://(127\.0\.0\.1|localhost|\[::1\]):[0-9]{1,5}$ ]]; then
      echo "error: S3_ENDPOINT_URL in s3-local mode must target loopback http://127.0.0.1:<port>" >&2
      exit 1
    fi
    STORE_ENDPOINT="${S3_ENDPOINT_URL}"
  fi
}

# open_store <private-dir> <test-prefix>: after `require_store`, clear the ambient variables (KF20), write the
# credentials into `STORE_CURL_CONFIG`, and set `STORE_URL`, the URL of the bucket. An empty prefix is production.
open_store() {
  local pfx var user
  STORE_ACCESS_KEY="${S3_ACCESS_KEY_ID}"
  STORE_SECRET_KEY="${S3_SECRET_ACCESS_KEY}"
  STORE_TARGET="s3://${R2_BUCKET}${2:+/$2}"
  export STORE_URL="${STORE_ENDPOINT}/${R2_BUCKET}"
  for pfx in AWS_ R2_ S3_; do
    while IFS= read -r var; do
      [[ -n "${var}" ]] && unset "${var}"
    done < <(compgen -v "${pfx}" || true)
  done
  export STORE_CURL_CONFIG="$1/curl.conf"
  install -m 0600 /dev/null "${STORE_CURL_CONFIG}"
  user="${STORE_ACCESS_KEY}:${STORE_SECRET_KEY}"
  user="${user//\\/\\\\}"
  cat > "${STORE_CURL_CONFIG}" <<EOF
silent
show-error
retry = 2
retry-delay = 10
retry-all-errors
retry-max-time = 1800
connect-timeout = 30
speed-limit = 1000
speed-time = 60
aws-sigv4 = "aws:amz:${STORE_REGION}:s3"
user = "${user//\"/\\\"}"
EOF
}

# index_channel <s3-check|s3-uri>: after `open_store`, run this mode of `index-channel.sh` on the target.
index_channel() {
  RATTLER_INDEX_BIN="${STORE_INDEX_BIN}" \
  S3_ENDPOINT_URL="${STORE_ENDPOINT}" \
  S3_REGION="${STORE_REGION}" \
  S3_ADDRESSING_STYLE="path" \
  S3_ACCESS_KEY_ID="${STORE_ACCESS_KEY}" \
  S3_SECRET_ACCESS_KEY="${STORE_SECRET_KEY}" \
    bash "${DAG_CI_DIR}/../index-channel.sh" "$1" "${STORE_TARGET}"
}
