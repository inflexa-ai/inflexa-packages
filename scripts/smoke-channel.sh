#!/usr/bin/env bash
set -euo pipefail

export LC_ALL=C

readonly DEFAULT_CHANNEL_URL="https://packages.inflexa.dev"
readonly SUBDIRS=(noarch linux-64 linux-aarch64)
readonly CURL_TIMEOUT_ARGS=(--connect-timeout 10 --max-time 30)
readonly MAX_REPODATA_BYTES=67108864

if [[ $# -gt 1 ]]; then
  echo "usage: $0 [channel-url]" >&2
  exit 2
fi

if [[ $# -eq 0 ]]; then
  raw_url="${DEFAULT_CHANNEL_URL}"
else
  raw_url="$1"
fi

channel_url="${raw_url%/}"

if [[ "${channel_url}" =~ ^https://packages\.inflexa\.dev$ ]]; then
  mode="https"
elif [[ "${raw_url}" =~ ^file://(/[A-Za-z0-9._/@+-]+)+/?$ && "${raw_url}" != *".."* && "${raw_url#file://}" != *"//"* ]]; then
  local_dir="${channel_url#file://}"
  if [[ ! -d "${local_dir}" ]]; then
    echo "error: local channel directory does not exist: ${local_dir}" >&2
    exit 1
  fi
  mode="file"
else
  echo "error: channel URL must be https://packages.inflexa.dev or file://<absolute-dir>" >&2
  exit 1
fi

# Clear ambient credentials so every HTTP and pixi request runs unauthenticated.
for var in "${!AWS_@}" "${!S3_@}" "${!R2_@}" "${!PIXI_@}" "${!RATTLER_@}" "${!CONDA_@}"; do
  unset "${var}"
done
unset NETRC CURL_HOME BINSTAR_TOKEN ANACONDA_TOKEN

tmp_dir="$(mktemp -d)"
cleanup() {
  rm -rf "${tmp_dir}"
}
trap cleanup EXIT

mkdir -p "${tmp_dir}/home" "${tmp_dir}/workspace" "${tmp_dir}/cache" \
  "${tmp_dir}/xdg-config" "${tmp_dir}/xdg-data" "${tmp_dir}/xdg-cache"

validate_repodata_json() {
  local subdir="$1"
  local file_path="$2"
  local label="$3"
  if ! jq -e --arg subdir "${subdir}" \
    '.info.subdir == $subdir and (.packages | type == "object") and (.["packages.conda"] | type == "object")' \
    "${file_path}" >/dev/null; then
    echo "error: invalid repodata JSON at ${label}" >&2
    exit 1
  fi
}

if [[ "${mode}" == "https" ]]; then
  for subdir in "${SUBDIRS[@]}"; do
    repodata_url="${channel_url}/${subdir}/repodata.json"
    body_file="${tmp_dir}/${subdir}-repodata.json"
    status="$(HOME="${tmp_dir}/home" curl -q -sS "${CURL_TIMEOUT_ARGS[@]}" \
      --proto =https --proto-redir =https \
      --max-filesize "${MAX_REPODATA_BYTES}" \
      -o "${body_file}" -w '%{http_code}' "${repodata_url}")"
    if [[ "${status}" != "200" ]]; then
      echo "error: GET ${repodata_url} returned HTTP ${status} (expected 200)" >&2
      exit 1
    fi
    validate_repodata_json "${subdir}" "${body_file}" "${repodata_url}"

    # A client takes an index of the shards that is there, and an old one hides each newer package.
    for artifact in "repodata.json.zst 200" "repodata_shards.msgpack.zst 404"; do
      artifact_url="${channel_url}/${subdir}/${artifact% *}"
      artifact_status="$(HOME="${tmp_dir}/home" curl -q -sS "${CURL_TIMEOUT_ARGS[@]}" \
        --proto =https --proto-redir =https \
        -I -o /dev/null -w '%{http_code}' "${artifact_url}")"
      if [[ "${artifact_status}" != "${artifact#* }" ]]; then
        echo "error: HEAD ${artifact_url} returned HTTP ${artifact_status} (expected ${artifact#* })" >&2
        exit 1
      fi
    done
  done

  # Use a unique key outside indexed subdirs so an unexpected write cannot clobber repodata.
  probe_id="$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
  probe_key="_smoke-write-probe/${probe_id}.txt"
  probe_url="${channel_url}/${probe_key}"
  put_status="$(HOME="${tmp_dir}/home" curl -q -sS "${CURL_TIMEOUT_ARGS[@]}" \
    --proto =https --proto-redir =https \
    -X PUT --data 'smoke-write-probe' -o /dev/null -w '%{http_code}' "${probe_url}")"
  if [[ "${put_status}" != "401" && "${put_status}" != "403" ]]; then
    echo "error: anonymous PUT ${probe_url} returned HTTP ${put_status} (expected 401 or 403; probe key: ${probe_key})" >&2
    exit 1
  fi
else
  for subdir in "${SUBDIRS[@]}"; do
    repodata_file="${local_dir}/${subdir}/repodata.json"
    if [[ ! -f "${repodata_file}" ]]; then
      echo "error: missing ${repodata_file}" >&2
      exit 1
    fi
    validate_repodata_json "${subdir}" "${repodata_file}" "${repodata_file}"

    if [[ ! -s "${local_dir}/${subdir}/repodata.json.zst" ]]; then
      echo "error: missing or empty ${local_dir}/${subdir}/repodata.json.zst" >&2
      exit 1
    fi
    if [[ -e "${local_dir}/${subdir}/repodata_shards.msgpack.zst" ]]; then
      echo "error: ${local_dir}/${subdir} has an index of the shards" >&2
      exit 1
    fi
  done
fi

printf '{}\n' > "${tmp_dir}/auth.json"
cat > "${tmp_dir}/workspace/pixi.toml" << EOF
[workspace]
name = "channel-smoke"
channels = ["${channel_url}", "conda-forge"]
platforms = ["linux-64", "linux-aarch64"]
channel-priority = "strict"

[dependencies]
ca-certificates = "*"
EOF

HOME="${tmp_dir}/home" \
RATTLER_CACHE_DIR="${tmp_dir}/cache" \
PIXI_CACHE_DIR="${tmp_dir}/cache" \
XDG_CONFIG_HOME="${tmp_dir}/xdg-config" \
XDG_DATA_HOME="${tmp_dir}/xdg-data" \
XDG_CACHE_HOME="${tmp_dir}/xdg-cache" \
  pixi lock \
    --no-config \
    --auth-file "${tmp_dir}/auth.json" \
    --pypi-keyring-provider disabled \
    --manifest-path "${tmp_dir}/workspace/pixi.toml" \
    --no-progress

if ! grep -Fq -- "- url: ${channel_url}/" "${tmp_dir}/workspace/pixi.lock"; then
  echo "error: pixi.lock did not record channel ${channel_url}/" >&2
  exit 1
fi

echo "Channel smoke check passed for ${channel_url}"
