#!/usr/bin/env bash
# Unauthenticated repodata, write-rejection, and anonymous `pixi install` smoke check
# for published `.conda` packages (Rule D9; Codex W3, CF07; KF5, KF15, KF27, TF11, C294 Rule 5).
# Zero Python, zero PyYAML: all URL/manifest/repodata/lockfile validation runs in `inflexa-catalog`.
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

readonly SUBDIRS=(noarch linux-64 linux-aarch64)
readonly CURL_TIMEOUT_ARGS=(--connect-timeout 10 --max-time 30)
readonly MAX_REPODATA_BYTES=67108864

usage() {
  cat >&2 <<'EOF'
usage: smoke-install.sh <channel-url> \
  [--local-http] \
  [--check-write-reject] \
  [--platform <linux-64|linux-aarch64>] \
  [--inflexa-catalog-bin <abs-path>] \
  [--expect-archive <subdir>/<filename>.conda ...] \
  [--manifest <path> ...] \
  [--retry-seconds <seconds>]
EOF
  exit 2
}

[[ $# -ge 1 ]] || usage
raw_url="$1"
shift

local_http="false"
check_write_reject=""
platform="linux-64"
inflexa_catalog_arg=""
expect_archives=()
manifest_files=()
retry_seconds=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --local-http) local_http="true"; shift ;;
    --check-write-reject) check_write_reject="true"; shift ;;
    --platform) platform="${2:-}"; shift 2 ;;
    --inflexa-catalog-bin) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --expect-archive) expect_archives+=("${2:-}"); shift 2 ;;
    --manifest) manifest_files+=("${2:-}"); shift 2 ;;
    --retry-seconds) retry_seconds="${2:-}"; shift 2 ;;
    -h|--help) usage ;;
    *) echo "error: unknown flag: $1" >&2; usage ;;
  esac
done

if [[ "${platform}" != "linux-64" && "${platform}" != "linux-aarch64" ]]; then
  echo "error: --platform must be linux-64 or linux-aarch64" >&2
  exit 2
fi

catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"

# Single-owner URL & test-prefix validation in Rust (rejects `//`, `.` segments, rewrites `[::1]`, KF27/KF37).
local_http_flag=()
if [[ "${local_http}" == "true" ]]; then
  local_http_flag=(--local-http)
fi
url_lines="$("${catalog_bin}" validate-smoke-url \
  ${local_http_flag[@]+"${local_http_flag[@]}"} -- "${raw_url}")"

{
  IFS= read -r mode
  IFS= read -r channel_url
  IFS= read -r origin_url
  IFS= read -r local_dir
  IFS= read -r docker_channel_url
} <<<"${url_lines}"

if [[ -z "${retry_seconds}" ]]; then
  if [[ "${mode}" == "https" ]]; then
    retry_seconds=90
  else
    retry_seconds=5
  fi
fi
if [[ ! "${retry_seconds}" =~ ^[0-9]+$ ]]; then
  echo "error: --retry-seconds must be a non-negative integer" >&2
  exit 2
fi

if [[ -z "${check_write_reject}" ]]; then
  if [[ "${mode}" == "https" ]]; then
    check_write_reject="true"
  else
    check_write_reject="false"
  fi
fi

# Clear ALL ambient credentials so every HTTP and pixi call runs anonymously.
for pfx in AWS_ S3_ R2_ PIXI_ RATTLER_ CONDA_; do
  while IFS= read -r var; do
    [[ -n "${var}" ]] && unset "${var}"
  done < <(compgen -v "${pfx}" || true)
done
unset NETRC CURL_HOME BINSTAR_TOKEN ANACONDA_TOKEN

tmp_dir="$(mktemp_dir)"
cleanup() { rm -rf "${tmp_dir}"; }
trap cleanup EXIT
mkdir -p "${tmp_dir}/home" "${tmp_dir}/workspace" "${tmp_dir}/cache" \
  "${tmp_dir}/xdg-config" "${tmp_dir}/xdg-data" "${tmp_dir}/xdg-cache"

# Strictly validate all --manifest and --expect-archive entries via `inflexa-catalog select-smoke-target`
# (KF15, CF07, KF43) and prioritize compatible explicit --expect-archive over manifest entries (CF20).
expected_file="${tmp_dir}/expected.txt"
target_file="${tmp_dir}/target.tsv"
select_args=(
  --platform "${platform}"
  --expected-out "${expected_file}"
  --target-out "${target_file}"
)
for mf in ${manifest_files[@]+"${manifest_files[@]}"}; do
  select_args+=(--manifest "${mf}")
done
for ea in ${expect_archives[@]+"${expect_archives[@]}"}; do
  select_args+=(--expect-archive "${ea}")
done
"${catalog_bin}" select-smoke-target "${select_args[@]}"

# Poll repodata (bounded by retry_seconds to accommodate the 60s Cloudflare edge TTL, KF5).
deadline=$(( $(date +%s) + retry_seconds ))
while :; do
  all_ok=1
  if [[ "${mode}" == "file" ]]; then
    for subdir in "${SUBDIRS[@]}"; do
      repodata_file="${local_dir}/${subdir}/repodata.json"
      if [[ ! -f "${repodata_file}" ]]; then
        echo "error: missing ${repodata_file}" >&2
        exit 1
      fi
      cp -- "${repodata_file}" "${tmp_dir}/${subdir}-repodata.json"
      "${catalog_bin}" check-repodata \
        --subdir "${subdir}" \
        --path "${tmp_dir}/${subdir}-repodata.json" \
        --label "${repodata_file}"
      if [[ ! -s "${local_dir}/${subdir}/repodata.json.zst" ]]; then
        echo "error: missing or empty ${local_dir}/${subdir}/repodata.json.zst" >&2
        exit 1
      fi
      if [[ -e "${local_dir}/${subdir}/repodata_shards.msgpack.zst" ]]; then
        echo "error: ${local_dir}/${subdir} has an index of the shards" >&2
        exit 1
      fi
    done
  else
    curl_proto=()
    if [[ "${mode}" == "https" ]]; then
      curl_proto=(--proto =https --proto-redir =https)
    fi
    for subdir in "${SUBDIRS[@]}"; do
      repodata_url="${channel_url}/${subdir}/repodata.json"
      body_file="${tmp_dir}/${subdir}-repodata.json"
      status="$(HOME="${tmp_dir}/home" curl -q -sS "${CURL_TIMEOUT_ARGS[@]}" \
        ${curl_proto[@]+"${curl_proto[@]}"} \
        --max-filesize "${MAX_REPODATA_BYTES}" \
        -o "${body_file}" -w '%{http_code}' "${repodata_url}" 2>/dev/null || true)"
      [[ -n "${status}" ]] || status="000"
      if [[ "${status}" != "200" ]]; then
        all_ok=0
        echo "waiting: GET ${repodata_url} returned HTTP ${status}" >&2
        break
      fi
      if ! "${catalog_bin}" check-repodata \
        --subdir "${subdir}" \
        --path "${body_file}" \
        --label "${repodata_url}"; then
        all_ok=0
        break
      fi
      # A client takes an index of the shards that is there, and an old one hides each newer package.
      for artifact in "repodata.json.zst 200" "repodata_shards.msgpack.zst 404"; do
        artifact_url="${channel_url}/${subdir}/${artifact% *}"
        astatus="$(HOME="${tmp_dir}/home" curl -q -sS "${CURL_TIMEOUT_ARGS[@]}" \
          ${curl_proto[@]+"${curl_proto[@]}"} \
          -I -o /dev/null -w '%{http_code}' "${artifact_url}" 2>/dev/null || true)"
        [[ -n "${astatus}" ]] || astatus="000"
        if [[ "${astatus}" != "${artifact#* }" ]]; then
          all_ok=0
          echo "waiting: HEAD ${artifact_url} returned HTTP ${astatus} (expected ${artifact#* })" >&2
          break 2
        fi
      done
    done
  fi

  if [[ "${all_ok}" == "1" ]] && "${catalog_bin}" check-repodata --dir "${tmp_dir}" --expected "${expected_file}"; then
    break
  fi
  if [[ "$(date +%s)" -ge "${deadline}" ]]; then
    echo "error: repodata verification did not converge within ${retry_seconds}s for ${channel_url}" >&2
    exit 1
  fi
  sleep 3
done

if [[ "${check_write_reject}" == "true" ]]; then
  curl_proto=()
  if [[ "${mode}" == "https" ]]; then
    curl_proto=(--proto =https --proto-redir =https)
  fi
  probe_id="$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
  probe_url="${origin_url}/_smoke-write-probe/${probe_id}.txt"
  put_status="$(HOME="${tmp_dir}/home" curl -q -sS "${CURL_TIMEOUT_ARGS[@]}" \
    ${curl_proto[@]+"${curl_proto[@]}"} \
    -X PUT --data 'smoke-write-probe' -o /dev/null -w '%{http_code}' "${probe_url}" 2>/dev/null || true)"
  [[ -n "${put_status}" ]] || put_status="000"
  if [[ "${put_status}" != "401" && "${put_status}" != "403" ]]; then
    echo "error: anonymous PUT ${probe_url} returned HTTP ${put_status} (expected 401 or 403)" >&2
    exit 1
  fi
fi

target_pkg="$(cat "${target_file}")"
printf '{}\n' > "${tmp_dir}/auth.json"

# TF11 & KF37: Restrict host `pixi` strictly to ephemeral GitHub-hosted Linux runners;
# on Linux containers use `--network host` with `127.0.0.1`, non-Linux uses `host.docker.internal`.
pixi_channel_url="${channel_url}"
extra_docker_args=()
if ! use_host_pixi; then
  pixi_channel_url="${docker_channel_url}"
  if [[ "${mode}" == "http-local" ]]; then
    set_docker_loopback_args
    extra_docker_args+=("${DOCKER_LOOPBACK_ARGS[@]}")
  elif [[ "${mode}" == "file" ]]; then
    extra_docker_args+=(-v "${local_dir}:/smoke-channel:ro")
  fi
fi

if [[ -n "${target_pkg}" ]]; then
  IFS=$'\t' read -r pkg_sd pkg_fn pkg_name pkg_ver pkg_build pkg_exp_sha <<<"${target_pkg}"
  cat > "${tmp_dir}/workspace/pixi.toml" <<EOF
[workspace]
name = "dag-ci-smoke"
channels = ["${pixi_channel_url}", "conda-forge"]
platforms = ["${platform}"]
channel-priority = "strict"

[dependencies]
"${pkg_name}" = { version = "==${pkg_ver}", build = "${pkg_build}", channel = "${pixi_channel_url}" }
EOF
  pixi_subcmd="install"
else
  cat > "${tmp_dir}/workspace/pixi.toml" <<EOF
[workspace]
name = "dag-ci-smoke"
channels = ["${pixi_channel_url}", "conda-forge"]
platforms = ["${platform}"]
channel-priority = "strict"

[dependencies]
ca-certificates = "*"
EOF
  pixi_subcmd="lock"
fi

uid_gid="$(caller_uid_gid)"
if [[ "$(id -u)" -eq 0 ]]; then
  chown -R "${uid_gid}" "${tmp_dir}" 2>/dev/null || true
fi

# Retry `pixi install`/`lock` within the remaining `--retry-seconds` budget so incremental
# publications survive Cloudflare's 60 s edge cache on `repodata.json.zst` (KF5).
pixi_log="${tmp_dir}/pixi.log"
while :; do
  rm -rf "${tmp_dir}/cache" "${tmp_dir}/workspace/.pixi" "${tmp_dir}/workspace/pixi.lock"
  mkdir -p "${tmp_dir}/cache"
  pixi_rc=0
  if use_host_pixi; then
    HOME="${tmp_dir}/home" \
    RATTLER_CACHE_DIR="${tmp_dir}/cache" \
    PIXI_CACHE_DIR="${tmp_dir}/cache" \
    XDG_CONFIG_HOME="${tmp_dir}/xdg-config" \
    XDG_DATA_HOME="${tmp_dir}/xdg-data" \
    XDG_CACHE_HOME="${tmp_dir}/xdg-cache" \
      pixi "${pixi_subcmd}" \
        --no-config \
        --auth-file "${tmp_dir}/auth.json" \
        --pypi-keyring-provider disabled \
        --manifest-path "${tmp_dir}/workspace/pixi.toml" \
        --no-progress >"${pixi_log}" 2>&1 || pixi_rc=$?
  else
    ensure_docker_image "${DEFAULT_PIXI_IMAGE}"
    docker run --rm \
      --user "${uid_gid}" \
      --cap-drop ALL \
      --security-opt no-new-privileges \
      -e HOME=/work/home \
      -e RATTLER_CACHE_DIR=/work/cache \
      -e PIXI_CACHE_DIR=/work/cache \
      -e XDG_CONFIG_HOME=/work/xdg-config \
      -e XDG_DATA_HOME=/work/xdg-data \
      -e XDG_CACHE_HOME=/work/xdg-cache \
      -v "${tmp_dir}:/work:rw" \
      ${extra_docker_args[@]+"${extra_docker_args[@]}"} \
      "${DEFAULT_PIXI_IMAGE}" \
      pixi "${pixi_subcmd}" \
        --no-config \
        --auth-file /work/auth.json \
        --pypi-keyring-provider disabled \
        --manifest-path /work/workspace/pixi.toml \
        --no-progress >"${pixi_log}" 2>&1 || pixi_rc=$?
  fi

  if [[ "${pixi_rc}" -eq 0 ]]; then
    cat "${pixi_log}"
    break
  fi
  if [[ "$(date +%s)" -ge "${deadline}" ]]; then
    cat "${pixi_log}" >&2
    echo "error: anonymous pixi ${pixi_subcmd} failed and did not converge within ${retry_seconds}s" >&2
    exit 1
  fi
  echo "waiting: anonymous pixi ${pixi_subcmd} exited ${pixi_rc} (possible CDN TTL of the index); retrying in 5s" >&2
  sleep 5
done

# KF27 & C294 Rule 5: Verify generated pixi.lock via `inflexa-catalog check-smoke-lock` (`rattler_lock`).
lock_check_args=(
  --lock "${tmp_dir}/workspace/pixi.lock"
  --mode "${mode}"
  --channel "${pixi_channel_url}"
  --platform "${platform}"
)
if [[ -n "${local_dir}" ]]; then
  lock_check_args+=(--local-dir "${local_dir}")
fi
if [[ -n "${target_pkg}" ]]; then
  lock_check_args+=(--rel "${pkg_sd}/${pkg_fn}")
  if [[ -n "${pkg_exp_sha}" && "${pkg_exp_sha}" != "-" ]]; then
    lock_check_args+=(--expected-sha256 "${pkg_exp_sha}")
  fi
  "${catalog_bin}" check-smoke-lock "${lock_check_args[@]}"
  expected_meta="${tmp_dir}/workspace/.pixi/envs/default/conda-meta/${pkg_fn%.conda}.json"
  if [[ ! -f "${expected_meta}" ]]; then
    echo "error: pixi install did not install expected package record ${pkg_fn%.conda}.json" >&2
    exit 1
  fi
  echo "smoke-install.sh: anonymous pixi install verified ${pkg_sd}/${pkg_fn} from ${channel_url}"
else
  "${catalog_bin}" check-smoke-lock "${lock_check_args[@]}"
  echo "smoke-install.sh: anonymous repodata + pixi lock verified for ${channel_url}"
fi
