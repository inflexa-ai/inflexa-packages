#!/usr/bin/env bash
# Shared shell helpers for `scripts/dag-ci/` (C288, C293, C294, C295, KF27, KF37, KF43, TF5, TF6, TF11).
# Sourced by build.sh, gate.sh, publish.sh, smoke-install.sh, and test.sh.
# Obeys C294 Rule 5: zero PyYAML, zero `ctypes`, zero package-format parsing in bash or Python.

readonly DAG_CI_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly DAG_CI_REPO_ROOT="$(cd "${DAG_CI_DIR}/../.." && pwd)"

readonly DEFAULT_PROVISIONER_IMAGE="ghcr.io/inflexa-ai/provisioner:latest@sha256:6526a8e4a72688f305f5728f626e078169039570e6b6ad9d9d73bc1791cd20bc"
readonly DEFAULT_RUNTIME_IMAGE="ghcr.io/inflexa-ai/runtime:latest@sha256:8fdbe0e98767d4da1df645d4f2faea9a24a8529f96a672f7066fe560aedfe512"
readonly DEFAULT_PIXI_IMAGE="ghcr.io/prefix-dev/pixi:0.86.0@sha256:6cfb5a02a0574a627495fd4b31e639342f8888d4fd54430072e09307c10f8a50"
# GCC raises its own stack to 64 MiB, but not past the hard limit. With a hard limit of 8 MiB,
# cc1plus crashes on a large initializer, for example `named_entities.h` of `marquee`.
readonly COMPILER_DOCKER_ARGS=(--ulimit stack=8388608:67108864)
readonly DEFAULT_BASE_CATALOG_IMAGE="${DAG_CI_BASE_CATALOG_IMAGE:-inflexa-base-catalog:base-catalog}"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -- "$1" | awk '{print $1}'
  else
    shasum -a 256 -- "$1" | awk '{print $1}'
  fi
}

real_dir() {
  (cd -- "$1" && pwd -P)
}

mktemp_dir() {
  local base d
  base="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
  [[ -d "${base}" ]] || mkdir -p -- "${base}"
  d="$(TMPDIR="${base}" mktemp -d "${base%/}/dag-ci.XXXXXXXXXX")"
  real_dir "${d}"
}

# Resolve the `inflexa-catalog` binary path (C294 Rule 5).
resolve_inflexa_catalog_bin() {
  local explicit="${1:-${INFLEXA_CATALOG_BIN:-}}"
  if [[ -n "${explicit}" ]]; then
    if [[ "${explicit}" != /* || ! -f "${explicit}" || ! -x "${explicit}" ]]; then
      echo "error: --inflexa-catalog-bin must be an absolute path to an executable inflexa-catalog binary: ${explicit}" >&2
      return 1
    fi
    printf '%s' "${explicit}"
    return 0
  fi
  local cand
  for cand in \
    "${DAG_CI_REPO_ROOT}/target/release/inflexa-catalog" \
    "${DAG_CI_REPO_ROOT}/target/debug/inflexa-catalog"; do
    if [[ -f "${cand}" && -x "${cand}" ]]; then
      printf '%s' "${cand}"
      return 0
    fi
  done
  echo "error: inflexa-catalog binary not found; build it with 'cargo build --locked -p inflexa-catalog' or pass --inflexa-catalog-bin" >&2
  return 1
}

# Use host `pixi` ONLY on ephemeral GitHub-hosted Linux runners (TF6, TF11).
use_host_pixi() {
  [[ "$(uname -s)" == "Linux" && "${RUNNER_ENVIRONMENT:-}" == "github-hosted" ]] && command -v pixi >/dev/null 2>&1
}

# KF37: Standardize Linux container loopback networking on `--network host` with `127.0.0.1`;
# restrict `host.docker.internal` rewriting strictly to non-Linux hosts.
container_loopback_host() {
  if [[ "$(uname -s)" == "Linux" ]]; then
    printf '127.0.0.1'
  else
    printf 'host.docker.internal'
  fi
}

set_docker_loopback_args() {
  if [[ "$(uname -s)" == "Linux" ]]; then
    DOCKER_LOOPBACK_ARGS=(--network host)
  else
    DOCKER_LOOPBACK_ARGS=(--add-host=host.docker.internal:host-gateway)
  fi
}

caller_uid_gid() {
  local uid gid
  uid="$(id -u)"
  gid="$(id -g)"
  if [[ "${uid}" -eq 0 ]]; then
    uid=1000
    gid=1000
  fi
  printf '%s:%s' "${uid}" "${gid}"
}

ensure_docker_image() {
  local img="$1"
  if ! docker image inspect "${img}" >/dev/null 2>&1; then
    docker pull --quiet "${img}" >/dev/null
  fi
}

# Build the snapshot-pinned `base-catalog` stage (`FROM runtime` + `python3`) for `check-links.py` (Rule 4).
# It builds once in each run (a process and its children), never from a tag alone: the daemon
# of a self-hosted builder keeps the tag of an older commit. The builders leave the predefined
# TARGETARCH empty at a FROM interpolation, thus the build passes the arch of the docker server.
ensure_base_catalog_image() {
  local img="${1:-${DEFAULT_BASE_CATALOG_IMAGE}}"
  if [[ "${DAG_CI_BASE_CATALOG_BUILT:-}" == "${img}" ]]; then
    return 0
  fi
  docker build --quiet \
    --file "${DAG_CI_REPO_ROOT}/images/Dockerfile" \
    --target base-catalog \
    --build-arg "TARGETARCH=$(docker version --format '{{.Server.Arch}}')" \
    --tag "${img}" \
    "${DAG_CI_REPO_ROOT}" >/dev/null
  export DAG_CI_BASE_CATALOG_BUILT="${img}"
}

# Ensure a SHA-256-locked `rattler-index` binary exists in an EPHEMERAL work directory
# (never inside persistent `--cache-dir`, C295 Rule 3).
ensure_rattler_index_bin() {
  local explicit_bin="$1"
  local install_root="$2"
  if [[ -n "${explicit_bin}" ]]; then
    if [[ "${explicit_bin}" != /* || ! -f "${explicit_bin}" || ! -x "${explicit_bin}" ]]; then
      echo "error: --rattler-index must be an absolute path to an executable rattler-index binary" >&2
      return 1
    fi
    printf '%s' "${explicit_bin}"
    return 0
  fi

  local dest_dir="${install_root}/rattler-index-0.34.12"
  local bin_path="${dest_dir}/.pixi/envs/default/bin/rattler-index"
  if [[ -f "${bin_path}" && -x "${bin_path}" ]]; then
    printf '%s' "${bin_path}"
    return 0
  fi

  mkdir -p -- "${dest_dir}"
  chmod 0755 "${dest_dir}"
  if use_host_pixi; then
    bash "${DAG_CI_REPO_ROOT}/scripts/install-rattler-index.sh" "${dest_dir}" >/dev/null
  else
    ensure_docker_image "${DEFAULT_PIXI_IMAGE}"
    local uid_gid
    uid_gid="$(caller_uid_gid)"
    if [[ "$(id -u)" -eq 0 ]]; then
      chown -R "${uid_gid}" "${dest_dir}" 2>/dev/null || true
    fi
    docker run --rm \
      --user "${uid_gid}" \
      --cap-drop ALL \
      --security-opt no-new-privileges \
      -e HOME=/tmp/home \
      -v "${DAG_CI_REPO_ROOT}/scripts/channel-index:/src:ro" \
      -v "${dest_dir}:/dest:rw" \
      "${DEFAULT_PIXI_IMAGE}" \
      /bin/sh -eu -c '
        export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
        mkdir -p /tmp/home
        cp /src/pixi.toml /src/pixi.lock /dest/
        pixi install --locked --no-config --pypi-keyring-provider disabled --no-progress --manifest-path /dest/pixi.toml
      ' >/dev/null
  fi

  if [[ ! -f "${bin_path}" || ! -x "${bin_path}" ]]; then
    echo "error: locked rattler-index binary not found at ${bin_path}" >&2
    return 1
  fi
  printf '%s' "${bin_path}"
}

# Index a local filesystem channel directory exclusively via `scripts/index-channel.sh fs`
# (C293: zero hand-made `repodata.json`).
run_index_channel_fs() {
  local ri_bin="$1"
  local channel_dir="$2"
  local runtime_img="${3:-${DEFAULT_RUNTIME_IMAGE}}"

  mkdir -p -- "${channel_dir}/noarch" "${channel_dir}/linux-64" "${channel_dir}/linux-aarch64"
  chmod 0755 "${channel_dir}" "${channel_dir}/noarch" "${channel_dir}/linux-64" "${channel_dir}/linux-aarch64"

  if [[ "$(uname -s)" == "Linux" ]]; then
    RATTLER_INDEX_BIN="${ri_bin}" bash "${DAG_CI_REPO_ROOT}/scripts/index-channel.sh" fs "${channel_dir}" >/dev/null
  else
    ensure_docker_image "${runtime_img}"
    local uid_gid ri_env_dir
    uid_gid="$(caller_uid_gid)"
    ri_env_dir="$(real_dir "$(dirname "${ri_bin}")/..")"
    docker run --rm \
      --network none \
      --user "${uid_gid}" \
      --cap-drop ALL \
      --security-opt no-new-privileges \
      --read-only \
      --tmpfs /tmp:rw,nosuid,nodev \
      -e "RATTLER_INDEX_BIN=${ri_bin}" \
      -e LC_ALL=C \
      -v "${DAG_CI_REPO_ROOT}/scripts/index-channel.sh:/index-channel.sh:ro" \
      -v "${ri_env_dir}:${ri_env_dir}:ro" \
      -v "${channel_dir}:${channel_dir}:rw" \
      "${runtime_img}" \
      /bin/bash /index-channel.sh fs "${channel_dir}" >/dev/null
  fi
}

# Run `inflexa-pkg extract --json` on the host (Linux with commit binary) or in the offline
# read-only `runtime` stage (never inside a build container, C288 + C293 Rule 1).
run_inflexa_pkg_extract() {
  local rt_img="$1"
  local pkg_bin="$2"
  shift 2

  local ro_paths=()
  local out_dir=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --ro) ro_paths+=("${2:-}"); shift 2 ;;
      --out) out_dir="${2:-}"; shift 2 ;;
      --) shift; break ;;
      *) echo "error: run_inflexa_pkg_extract: unexpected arg $1" >&2; return 2 ;;
    esac
  done
  if [[ -z "${out_dir}" ]]; then
    echo "error: run_inflexa_pkg_extract requires --out <dir>" >&2
    return 2
  fi
  mkdir -p -- "${out_dir}"
  chmod 0755 "${out_dir}"

  if [[ "$(uname -s)" == "Linux" && -n "${pkg_bin}" ]]; then
    "${pkg_bin}" extract --json --out "${out_dir}" "$@"
    return $?
  fi

  ensure_docker_image "${rt_img}"
  local uid_gid
  uid_gid="$(caller_uid_gid)"
  if [[ "$(id -u)" -eq 0 ]]; then
    chown -R "${uid_gid}" "${out_dir}" 2>/dev/null || true
  fi

  local docker_args=(
    --rm
    --network none
    --user "${uid_gid}"
    --cap-drop ALL
    --security-opt no-new-privileges
    --read-only
    --tmpfs /tmp:rw,nosuid,nodev
    -e HOME=/tmp/home
    -e LC_ALL=C
    -v "${out_dir}:${out_dir}:rw"
  )
  if [[ -n "${pkg_bin}" ]]; then
    docker_args+=(-v "${pkg_bin}:/usr/local/bin/inflexa-pkg:ro")
  fi
  local p
  for p in ${ro_paths[@]+"${ro_paths[@]}"}; do
    [[ -n "${p}" ]] && docker_args+=(-v "${p}:${p}:ro")
  done

  docker run "${docker_args[@]}" \
    "${rt_img}" \
    /bin/sh -eu -c '
      export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
      umask 022
      mkdir -p /tmp/home
      exec /usr/local/bin/inflexa-pkg "$@"
    ' -- extract --json --out "${out_dir}" "$@"
}
