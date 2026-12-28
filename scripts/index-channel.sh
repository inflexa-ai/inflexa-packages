#!/usr/bin/env bash
set -euo pipefail

export LC_ALL=C

readonly SUBDIRS=(noarch linux-64 linux-aarch64)

if [[ -z "${RATTLER_INDEX_BIN:-}" || "${RATTLER_INDEX_BIN}" != /* || ! -f "${RATTLER_INDEX_BIN}" || ! -x "${RATTLER_INDEX_BIN}" ]]; then
  echo "error: RATTLER_INDEX_BIN must be an absolute path to an executable rattler-index binary" >&2
  exit 1
fi

# index_subdirs <fs|s3> <channel>: write the index of each subdir, without shards.
index_subdirs() {
  local subdir cores
  # With `--config`, the default is 50 packages in memory at the same time.
  cores="$(getconf _NPROCESSORS_ONLN)"
  for subdir in "${SUBDIRS[@]}"; do
    echo "Indexing subdir: ${subdir}"
    # `common.sh` mounts only this script into a container, thus the configuration is not a file of the repository.
    "${RATTLER_INDEX_BIN}" --config <(printf '[index-config]\nwrite-shards = false\n') --max-parallel "${cores}" \
      "$1" --target-platform "${subdir}" -- "$2"
  done
}

# refuse_shard_index <s3://bucket[/prefix]>: stop when the channel has an index of the shards. rattler-index does not
# delete it, and a client takes it in place of `repodata.json.zst`. Thus the client sees no package that came later.
refuse_shard_index() {
  local path="${1#s3://}" user="${S3_ACCESS_KEY_ID}:${S3_SECRET_ACCESS_KEY}" subdir object status found=false
  user="${user//\\/\\\\}"
  for subdir in "${SUBDIRS[@]}"; do
    object="${path}/${subdir}/repodata_shards.msgpack.zst"
    status="$(curl -q --config <(printf 'user = "%s"\n' "${user//\"/\\\"}") --aws-sigv4 "aws:amz:${S3_REGION}:s3" \
      --silent --connect-timeout 30 --max-time 60 \
      --retry 2 --retry-delay 10 --retry-all-errors --head --output /dev/null --write-out '%{http_code}' \
      "${S3_ENDPOINT_URL}/${object}")" || status="000, curl error $?"
    # The name of the bucket and the host are secrets.
    case "${status}" in
      404) ;;
      200)
        echo "error: the channel has an index of the shards: ${object#*/}" >&2
        found=true
        ;;
      *)
        echo "error: the request for ${object#*/} failed (HTTP ${status})" >&2
        exit 1
        ;;
    esac
  done
  if [[ "${found}" == true ]]; then
    echo "error: a client does not see new packages in this channel; see 'The channel has an index of the shards' in README.md" >&2
    exit 1
  fi
}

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
      if [[ -e "${target_dir}/${subdir}/repodata_shards.msgpack.zst" ]]; then
        echo "error: the channel has an index of the shards: ${target_dir}/${subdir}/repodata_shards.msgpack.zst" >&2
        exit 1
      fi
    done
    index_subdirs fs "${target_dir}"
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

    refuse_shard_index "s3://${R2_BUCKET}"
    index_subdirs s3 "s3://${R2_BUCKET}"
    ;;
  s3-check | s3-uri)
    # Only for `index_channel` of `store.sh`, whose callers examined the `S3_*` variables and the URI. They ask before
    # their first write, and no other job writes the channel until their index.
    if [[ $# -ne 2 ]]; then
      echo "usage: $0 ${mode} <s3-uri>" >&2
      exit 2
    fi
    if [[ "${mode}" == "s3-check" ]]; then
      refuse_shard_index "$2"
    else
      index_subdirs s3 "$2"
    fi
    ;;
  *)
    echo "usage: $0 [s3 | fs <channel-dir>]" >&2
    exit 2
    ;;
esac
