#!/usr/bin/env bash
# Offline runtime verification gate for newly built packages (`packages`) and
# the full real `pixi.lock` catalog (`catalog`) inside digest-pinned
# `ghcr.io/inflexa-ai/runtime` (Rules D3, D4, D5; Q2, Q5, Q6; C288, C293, C294, C295).
#
# - Rule 1 (One extractor): all archive extraction runs exclusively through `inflexa-pkg extract`.
# - Rule 3 + C295 (Archive-only cache): `--cache-dir` holds ONLY SHA-256-verified downloaded
#   archives (`conda/`, `pypi/`), mounted `:ro` into throwaway sdist `provisioner` containers.
#   Zero persistent `built-wheels/` cache and zero extracted trees survive a run.
# - Rule 4 (Single-place link policy): `scripts/dag-ci/check-links.py` runs on the materialized
#   prefixes + `/pkg-cache` inside offline read-only `base-catalog` (`--user 1000:1000`).
# - Rule 5 (C294) + C301 Point 4: zero inline Python, zero PyYAML, zero format parsing in bash
#   (`inflexa-catalog` owns lockfile/manifest/wheel/JSON checks; `inflexa-pkg elf-audit` is the
#   single ELF reader; `compare-ldd.py` reads `elf-audit.json`, parses `ldd` streams, and compares).
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

usage() {
  cat >&2 <<'EOF'
usage:
  gate.sh packages \
    --packages-dir <dir> \
    --manifest <sha256>:<path> [--manifest <sha256>:<path> ...] \
    --platform <linux-64|linux-aarch64> \
    --lock <pixi.lock> \
    --cache-dir <dir> \
    --exceptions <check-exceptions.toml> \
    [--branch-slug <slug>] \
    [--runtime-image <image>] \
    [--inflexa-pkg-bin <abs-path>] \
    [--inflexa-catalog-bin <abs-path>] \
    [--rattler-index <abs-path>] \
    [--channel <url-or-file://dir>] \
    [--out-dir <dir>]

  gate.sh catalog \
    --lock <pixi.lock> \
    --platform <linux-64|linux-aarch64> \
    --cache-dir <dir> \
    --exceptions <check-exceptions.toml> \
    [--branch-slug <slug>] \
    [--packages-dir <dir> --built-channel <url> --manifest <sha256>:<path> ...] \
    [--env <name> ...] \
    [--runtime-image <image>] \
    [--provisioner-image <image>] \
    [--inflexa-pkg-bin <abs-path>] \
    [--inflexa-catalog-bin <abs-path>] \
    [--out-dir <dir>]
EOF
  exit 2
}

# Clear ambient credentials so gate containers never see R2/S3/AWS secrets.
for pfx in R2_ S3_ AWS_; do
  while IFS= read -r var; do
    [[ -n "${var}" ]] && unset "${var}"
  done < <(compgen -v "${pfx}" || true)
done

# One job of `load-check` loads 48 R packages. On all R packages of the catalog, 3 jobs used 4.1 GB at
# most, and signal 9 stopped one of 12 jobs on a machine with 7.8 GB. The default is one job for each CPU.
readonly LOAD_CHECK_JOBS=4

# The checks of the prefixes, each with a space after it, that have no result yet, and those that failed.
checks_left=""
failed_checks=""

start_gate() {
  checks_left="$1"
  tmp_work="$(mktemp_dir)"
  trap finish_gate EXIT
  # The user of the image must read the file, and Docker makes a directory for an absent file of a mount.
  install -m 0644 -- "${exceptions}" "${tmp_work}/check-exceptions.toml"
  docker info --format "gate.sh ${subcmd}: the containers have {{.NCPU}} CPUs and {{.MemTotal}} bytes of memory"
  df -h -- "${tmp_work}" "${cache_abs}"
}

finish_gate() {
  if [[ -n "${failed_checks}" ]]; then
    echo "gate.sh ${subcmd}: FAILED (${platform}, branch=${branch_slug}):${failed_checks}" >&2
  fi
  if [[ -n "${checks_left}" ]]; then
    echo "gate.sh ${subcmd}: these checks have no result: ${checks_left% }" >&2
  fi
  rm -rf -- "${tmp_work}"
}

record_check() {
  local check="$1" rc="$2"
  checks_left="${checks_left/${check} /}"
  if [[ "${rc}" != "0" ]]; then
    failed_checks+=" ${check}"
  fi
}

# Run `pixi lock` ONLY (zero package code executed, ephemeral cache inside tmp_work).
run_pixi_lock_only() {
  local work_dir="$1"
  local ephemeral_cache="$2"
  local local_pkgs_dir="$3"
  shift 3
  local extra_chans=("$@")

  mkdir -p -- "${ephemeral_cache}"
  if use_host_pixi; then
    PIXI_CACHE_DIR="${ephemeral_cache}" RATTLER_CACHE_DIR="${ephemeral_cache}" \
      pixi lock \
        --no-config \
        --pypi-keyring-provider disabled \
        --no-progress \
        --manifest-path "${work_dir}/pixi.toml"
  else
    local uid_gid
    uid_gid="$(caller_uid_gid)"
    if [[ "$(id -u)" -eq 0 ]]; then
      chown -R "${uid_gid}" "${work_dir}" "${ephemeral_cache}" 2>/dev/null || true
    fi
    local mounts=(
      -v "${work_dir}:/work:rw"
      -v "${ephemeral_cache}:/tmp/pixi-cache:rw"
      -v "${local_pkgs_dir}:/local-pkgs:ro"
    )
    sed "s|file://${local_pkgs_dir}|file:///local-pkgs|g" "${work_dir}/pixi.toml" > "${work_dir}/pixi.toml.docker"
    mv "${work_dir}/pixi.toml.docker" "${work_dir}/pixi.toml"
    local idx=0
    for ch in ${extra_chans[@]+"${extra_chans[@]}"}; do
      if [[ "${ch}" == file://* ]]; then
        local ch_dir="${ch#file://}"
        local ch_abs
        ch_abs="$(real_dir "${ch_dir}")"
        idx=$((idx + 1))
        mounts+=(-v "${ch_abs}:/extra-chan-${idx}:ro")
        sed "s|file://${ch_dir}|file:///extra-chan-${idx}|g" "${work_dir}/pixi.toml" > "${work_dir}/pixi.toml.docker"
        mv "${work_dir}/pixi.toml.docker" "${work_dir}/pixi.toml"
      fi
    done
    ensure_docker_image "${DEFAULT_PIXI_IMAGE}"
    set_docker_loopback_args
    docker run --rm \
      --user "${uid_gid}" \
      --cap-drop ALL \
      --security-opt no-new-privileges \
      "${DOCKER_LOOPBACK_ARGS[@]}" \
      -e PIXI_CACHE_DIR=/tmp/pixi-cache \
      -e RATTLER_CACHE_DIR=/tmp/pixi-cache \
      -e HOME=/tmp/pixi-home \
      "${mounts[@]}" \
      "${DEFAULT_PIXI_IMAGE}" \
      /bin/sh -eu -c '
        export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
        mkdir -p /tmp/pixi-home
        pixi lock \
          --no-config \
          --pypi-keyring-provider disabled \
          --no-progress \
          --manifest-path /work/pixi.toml
      '
  fi
}

validate_inflexa_pkg_bin() {
  local bin_path="$1"
  if [[ -z "${bin_path}" ]]; then
    return 0
  fi
  if [[ "${bin_path}" != /* || ! -f "${bin_path}" || ! -x "${bin_path}" ]]; then
    echo "error: --inflexa-pkg-bin must be an absolute path to an executable inflexa-pkg binary" >&2
    exit 1
  fi
}

# Materialize one environment offline inside `runtime` as caller UID:GID with `umask 022`
# and zero `chmod 0777` (TF1, TF9).
run_runtime_materialize() {
  local rt_img="$1"
  local staged_cache="$2"
  local container_pkg_cache="$3"
  local lock_file="$4"
  local env_name="$5"
  local host_pref="$6"
  local c_pref="$7"
  local plat="$8"
  local out_json="$9"
  shift 9
  local extra_mounts=("$@")

  local uid_gid
  uid_gid="$(caller_uid_gid)"
  mkdir -p -- "${host_pref}"
  chmod 0755 "${host_pref}"
  if [[ "$(id -u)" -eq 0 ]]; then
    chown -R "${uid_gid}" "${host_pref}" 2>/dev/null || true
  fi

  docker run --rm \
    --network none \
    --user "${uid_gid}" \
    --cap-drop ALL \
    --security-opt no-new-privileges \
    --read-only \
    --tmpfs /tmp:rw,nosuid,nodev \
    -e HOME=/tmp/home \
    -v "${staged_cache}:/pkg-cache:ro" \
    -v "${lock_file}:/gate-in/pixi.lock:ro" \
    -v "${host_pref}:${c_pref}:rw" \
    ${extra_mounts[@]+"${extra_mounts[@]}"} \
    "${rt_img}" \
    /bin/sh -eu -c '
      export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
      umask 022
      mkdir -p /tmp/home
      exec /usr/local/bin/inflexa-pkg "$@"
    ' -- materialize --json \
      --lock /gate-in/pixi.lock \
      --pkg-cache "${container_pkg_cache}" \
      --env "${env_name}" \
      --prefix "${c_pref}" \
      --platform "${plat}" \
    > "${out_json}"
}

# Rule 4 (KF33): Run `check-links.py` directly against the Linux kernel inside offline
# read-only `base-catalog` (`FROM runtime` + `python3`, `--user 1000:1000`, zero `/gate-out:rw`).
run_check_links() {
  local staged_cache="$1"
  local out_json="$2"
  shift 2

  local mounts=()
  local pref_flags=()
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --mount) mounts+=(-v "${2:-}"); shift 2 ;;
      --prefix) pref_flags+=(--prefix "${2:-}"); shift 2 ;;
      *) echo "error: run_check_links: unexpected arg $1" >&2; return 2 ;;
    esac
  done

  local rc=0
  ensure_base_catalog_image "${DEFAULT_BASE_CATALOG_IMAGE}"
  docker run --rm \
    --network none \
    --user 1000:1000 \
    --cap-drop ALL \
    --security-opt no-new-privileges \
    --read-only \
    --tmpfs /tmp:rw,nosuid,nodev \
    -v "${SCRIPT_DIR}/check-links.py:/gate-in/check-links.py:ro" \
    -v "${staged_cache}:/pkg-cache:ro" \
    "${mounts[@]}" \
    "${DEFAULT_BASE_CATALOG_IMAGE}" \
    /bin/sh -eu -c '
      export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
      exec python3 -I /gate-in/check-links.py --json "$@"
    ' -- "${pref_flags[@]}" --pkg-cache /pkg-cache \
    > "${out_json}" || rc=$?
  record_check check-links "${rc}"
  # No other check opens a file of a prefix that has a bad link (KF48).
  [[ "${rc}" == "0" ]] || exit 1
}

# Run `elf-audit` or `load-check` on the prefixes `audit_mounts` and `prefix_args`, in a read-only
# container as the user of the image (TF1). The gate goes on after a failure, because one run must
# show the failures of all checks.
run_inflexa_pkg_check() {
  local check="$1" rc=0
  shift
  docker run --rm \
    --network none \
    --user 1000:1000 \
    --cap-drop ALL \
    --security-opt no-new-privileges \
    --read-only \
    --tmpfs /tmp:rw,nosuid,nodev \
    -v "${staged_cache}:/pkg-cache:ro" \
    -v "${tmp_work}/check-exceptions.toml:/gate-in/check-exceptions.toml:ro" \
    "${audit_mounts[@]}" \
    ${bin_mount[@]+"${bin_mount[@]}"} \
    "${runtime_image}" \
    /bin/sh -eu -c '
      export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
      exec /usr/local/bin/inflexa-pkg "$@"
    ' -- "${check}" --json "$@" "${prefix_args[@]}" --pkg-cache /pkg-cache \
      --exceptions /gate-in/check-exceptions.toml \
    > "${gate_out}/${check}.json" || rc=$?
  "${catalog_bin}" check-gate-json --kind "${check}" --path "${gate_out}/${check}.json" || rc=1
  record_check "${check}" "${rc}"
}

[[ $# -ge 1 ]] || usage
subcmd="$1"
shift

case "${subcmd}" in
  packages)
    packages_dir=""
    manifests=()
    platform=""
    cache_dir=""
    branch_slug="local"
    runtime_image="${DEFAULT_RUNTIME_IMAGE}"
    inflexa_pkg_bin=""
    inflexa_catalog_arg=""
    rattler_index_arg=""
    extra_channels=()
    lock=""
    exceptions=""
    out_dir=""

    while [[ $# -gt 0 ]]; do
      case "$1" in
        --packages-dir) packages_dir="${2:-}"; shift 2 ;;
        --manifest) manifests+=("${2:-}"); shift 2 ;;
        --platform) platform="${2:-}"; shift 2 ;;
        --cache-dir) cache_dir="${2:-}"; shift 2 ;;
        --branch-slug) branch_slug="${2:-}"; shift 2 ;;
        --runtime-image) runtime_image="${2:-}"; shift 2 ;;
        --inflexa-pkg-bin) inflexa_pkg_bin="${2:-}"; shift 2 ;;
        --inflexa-catalog-bin) inflexa_catalog_arg="${2:-}"; shift 2 ;;
        --rattler-index) rattler_index_arg="${2:-}"; shift 2 ;;
        --channel) extra_channels+=("${2:-}"); shift 2 ;;
        --lock) lock="${2:-}"; shift 2 ;;
        --exceptions) exceptions="${2:-}"; shift 2 ;;
        --out-dir) out_dir="${2:-}"; shift 2 ;;
        -h|--help) usage ;;
        *) echo "error: unknown flag: $1" >&2; usage ;;
      esac
    done

    if [[ -z "${packages_dir}" || "${#manifests[@]}" -eq 0 || -z "${platform}" || -z "${lock}" || -z "${cache_dir}" || -z "${exceptions}" ]]; then
      usage
    fi
    if [[ "${platform}" != "linux-64" && "${platform}" != "linux-aarch64" ]]; then
      echo "error: --platform must be linux-64 or linux-aarch64" >&2
      exit 2
    fi
    validate_inflexa_pkg_bin "${inflexa_pkg_bin}"
    catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"

    packages_abs="$(real_dir "${packages_dir}")"
    mkdir -p -- "${cache_dir}"
    cache_abs="$(real_dir "${cache_dir}")"

    start_gate "check-links build-paths elf-audit load-check "

    if [[ -n "${out_dir}" ]]; then
      mkdir -p -- "${out_dir}"
      gate_out="$(real_dir "${out_dir}")"
    else
      gate_out="${tmp_work}/gate-out"
      mkdir -p -- "${gate_out}"
    fi

    # Verify manifest digests and 1-to-1 `.conda` archive SHA-256s in Rust (KF13, KF16, C294).
    manifest_flags=()
    for m in "${manifests[@]}"; do
      manifest_flags+=(--manifest "${m}")
    done
    verified_specs_file="${tmp_work}/specs.tsv"
    "${catalog_bin}" verify-manifest \
      --packages-dir "${packages_abs}" \
      --platform "${platform}" \
      --write-specs "${verified_specs_file}" \
      "${manifest_flags[@]}"

    if [[ ! -s "${verified_specs_file}" ]]; then
      echo "gate.sh packages: zero newly built packages for ${platform}; skipping gate"
      checks_left=""
      exit 0
    fi

    # Stage an isolated local channel containing ONLY verified `.conda` files and index it
    # exclusively via `scripts/index-channel.sh fs` (C293: zero hand-made repodata.json, KF1).
    local_chan="${tmp_work}/local-channel"
    mkdir -p -- "${local_chan}/noarch" "${local_chan}/linux-64" "${local_chan}/linux-aarch64"
    chmod 0755 "${local_chan}" "${local_chan}/noarch" "${local_chan}/linux-64" "${local_chan}/linux-aarch64"
    while IFS=$'\t' read -r sd fn _rest; do
      [[ -z "${sd}" ]] && continue
      if [[ "${sd}" == "noarch" || "${sd}" == "${platform}" ]]; then
        ln -- "${packages_abs}/${sd}/${fn}" "${local_chan}/${sd}/${fn}" 2>/dev/null \
          || cp -p -- "${packages_abs}/${sd}/${fn}" "${local_chan}/${sd}/${fn}"
      fi
    done < "${verified_specs_file}"

    # Ephemeral `rattler-index` in `${tmp_work}/tools` (never inside persistent `--cache-dir`, C295).
    rattler_index_bin="$(ensure_rattler_index_bin "${rattler_index_arg}" "${tmp_work}/tools")"
    run_index_channel_fs "${rattler_index_bin}" "${local_chan}" "${runtime_image}"
    "${catalog_bin}" gate-exceptions --exceptions "${exceptions}" --lock "${lock}" \
      --platform "${platform}" --local-channel "${local_chan}" > "${tmp_work}/check-exceptions.toml"

    # Filter out uninitialized cold channels (noarch 404/absent) via `inflexa-catalog probe-channel`.
    active_extra_channels=()
    extra_stage_maps=()
    extra_idx=0
    for ch in ${extra_channels[@]+"${extra_channels[@]}"}; do
      ch_state="$("${catalog_bin}" probe-channel --channel "${ch}" --platform "${platform}")"
      if [[ "${ch_state}" == "ready" ]]; then
        active_extra_channels+=("${ch}")
        if [[ "${ch}" == file://* ]]; then
          ch_abs="$(real_dir "${ch#file://}")"
          extra_idx=$((extra_idx + 1))
          extra_stage_maps+=(--local-channel-map "/extra-chan-${extra_idx}=${ch_abs}")
        fi
      fi
    done
    # Ahead of conda-forge, with strict priority: each package of the runtime that a built package
    # needs is the one of the lock, or the solve fails.
    lock_chan="${tmp_work}/lock-channel"
    "${catalog_bin}" lock-channel --lock "${lock}" --platform "${platform}" --out-dir "${lock_chan}" >/dev/null
    active_extra_channels+=("file://${lock_chan}")

    # Generate temporary pixi.toml pinning EVERY newly built package to `file://${local_chan}` (CF04).
    pixi_work="${tmp_work}/pixi-work"
    mkdir -p -- "${pixi_work}"
    {
      echo '[workspace]'
      echo 'name = "dag-ci-pkg-gate"'
      printf 'channels = ["file://%s"' "${local_chan}"
      for ch in ${active_extra_channels[@]+"${active_extra_channels[@]}"}; do
        printf ', "%s"' "${ch}"
      done
      echo ', "conda-forge"]'
      printf 'platforms = ["%s"]\n' "${platform}"
      echo 'channel-priority = "strict"'
      echo ''
      echo '[dependencies]'
      while IFS=$'\t' read -r _sd _fn pkg_name pkg_ver pkg_build _sha; do
        printf '"%s" = { version = "==%s", build = "%s", channel = "file://%s" }\n' \
          "${pkg_name}" "${pkg_ver}" "${pkg_build}" "${local_chan}"
      done < "${verified_specs_file}"
      # A Python package of ours can need wheels, and no conda package can name them as a dependency.
      "${catalog_bin}" gate-requirements --lock "${lock}" --platform "${platform}" --local-channel "${local_chan}"
    } > "${pixi_work}/pixi.toml"

    # Run `pixi lock` ONLY (zero package code, ephemeral lock cache inside tmp_work).
    run_pixi_lock_only "${pixi_work}" "${tmp_work}/pixi-lock-cache" "${local_chan}" \
      ${active_extra_channels[@]+"${active_extra_channels[@]}"}
    chmod 0644 "${pixi_work}/pixi.lock"

    # Verify generated pixi.lock via `inflexa-catalog check-local-lock` (`rattler_lock`, CF04).
    "${catalog_bin}" check-local-lock \
      --lock "${pixi_work}/pixi.lock" \
      --specs "${verified_specs_file}" \
      --platform "${platform}" \
      --local-channel "${local_chan}"

    # C288 + C293 Rule 1 + C294 + C301 Point 2: Host fetches/verifies upstream conda archives into
    # `<cache-dir>/conda/` and stages local/built `.conda` archives strictly in ephemeral `run_archives`
    # (outputs never touch `--cache-dir`, CF44), then `inflexa-pkg extract` unpacks fresh `pkg-cache/`.
    run_archives="${tmp_work}/run-archives"
    mkdir -p -- "${run_archives}"
    chmod 0755 "${run_archives}"
    "${catalog_bin}" fetch-cache \
      --lock "${pixi_work}/pixi.lock" \
      --cache-dir "${cache_abs}" \
      --run-archives-dir "${run_archives}" \
      --platform "${platform}" \
      --env default \
      --local-channel-map "/local-pkgs=${local_chan}" \
      ${extra_stage_maps[@]+"${extra_stage_maps[@]}"}

    staged_cache="${tmp_work}/pkg-cache"
    run_inflexa_pkg_extract "${runtime_image}" "${inflexa_pkg_bin}" \
      --ro "${pixi_work}" --ro "${cache_abs}" --ro "${run_archives}" --out "${staged_cache}" -- \
      --lock "${pixi_work}/pixi.lock" \
      --archives-dir "${cache_abs}" \
      --archives-dir "${run_archives}" \
      --platform "${platform}" \
      --env default \
      > "${gate_out}/extract-default.json"
    "${catalog_bin}" check-gate-json --kind extract --path "${gate_out}/extract-default.json"

    bin_mount=()
    if [[ -n "${inflexa_pkg_bin}" ]]; then
      # Q2: mount commit binary read-only at /usr/local/bin/inflexa-pkg, never under /opt/env/bin.
      bin_mount=(-v "${inflexa_pkg_bin}:/usr/local/bin/inflexa-pkg:ro")
    fi

    ensure_docker_image "${runtime_image}"

    prefix_env="${tmp_work}/opt-env"
    run_runtime_materialize "${runtime_image}" "${staged_cache}" "/pkg-cache" "${pixi_work}/pixi.lock" \
      default "${prefix_env}" "/opt/env" "${platform}" "${gate_out}/materialize-default.json" \
      ${bin_mount[@]+"${bin_mount[@]}"}
    "${catalog_bin}" check-gate-json --kind materialize --path "${gate_out}/materialize-default.json"

    # Rule 4 (KF33): kernel link-policy gate on the materialized prefix + /pkg-cache.
    run_check_links "${staged_cache}" "${gate_out}/check-links.json" \
      --mount "${prefix_env}:/opt/env:ro" \
      --prefix /opt/env

    rc=0
    "${catalog_bin}" check-build-paths --pkg-cache "${staged_cache}" --specs "${verified_specs_file}" || rc=$?
    record_check build-paths "${rc}"

    audit_mounts=(-v "${prefix_env}:/opt/env:ro")
    prefix_args=(--prefix /opt/env)
    run_inflexa_pkg_check elf-audit
    run_inflexa_pkg_check load-check --jobs "${LOAD_CHECK_JOBS}"
    ;;

  catalog)
    lock_path=""
    exceptions=""
    platform=""
    cache_dir=""
    branch_slug="local"
    built_packages_dir=""
    built_channel=""
    built_manifests=()
    envs=()
    runtime_image="${DEFAULT_RUNTIME_IMAGE}"
    provisioner_image="${DEFAULT_PROVISIONER_IMAGE}"
    inflexa_pkg_bin=""
    inflexa_catalog_arg=""
    out_dir=""

    while [[ $# -gt 0 ]]; do
      case "$1" in
        --lock) lock_path="${2:-}"; shift 2 ;;
        --exceptions) exceptions="${2:-}"; shift 2 ;;
        --platform) platform="${2:-}"; shift 2 ;;
        --cache-dir) cache_dir="${2:-}"; shift 2 ;;
        --branch-slug) branch_slug="${2:-}"; shift 2 ;;
        --packages-dir) built_packages_dir="${2:-}"; shift 2 ;;
        --built-channel) built_channel="${2:-}"; shift 2 ;;
        --manifest) built_manifests+=("${2:-}"); shift 2 ;;
        --env) envs+=("${2:-}"); shift 2 ;;
        --runtime-image) runtime_image="${2:-}"; shift 2 ;;
        --provisioner-image) provisioner_image="${2:-}"; shift 2 ;;
        --inflexa-pkg-bin) inflexa_pkg_bin="${2:-}"; shift 2 ;;
        --inflexa-catalog-bin) inflexa_catalog_arg="${2:-}"; shift 2 ;;
        --out-dir) out_dir="${2:-}"; shift 2 ;;
        -h|--help) usage ;;
        *) echo "error: unknown flag: $1" >&2; usage ;;
      esac
    done

    if [[ -z "${lock_path}" || -z "${platform}" || -z "${cache_dir}" || -z "${exceptions}" ]]; then
      usage
    fi
    if [[ "${platform}" != "linux-64" && "${platform}" != "linux-aarch64" ]]; then
      echo "error: --platform must be linux-64 or linux-aarch64" >&2
      exit 2
    fi
    if [[ -n "${built_packages_dir}" && "${#built_manifests[@]}" -eq 0 ]] || [[ -z "${built_packages_dir}" && "${#built_manifests[@]}" -gt 0 ]]; then
      echo "error: --packages-dir and --manifest <sha256>:<path> must be passed together" >&2
      exit 2
    fi
    if [[ -n "${built_packages_dir}" && -z "${built_channel}" ]]; then
      echo "error: --built-channel <url> is required with --packages-dir (CF47)" >&2
      exit 2
    fi
    if [[ "${#envs[@]}" -eq 0 ]]; then
      envs=(default tools)
    fi
    validate_inflexa_pkg_bin "${inflexa_pkg_bin}"
    catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"

    lock_abs="$(real_dir "$(dirname "${lock_path}")")/$(basename "${lock_path}")"
    mkdir -p -- "${cache_dir}"
    cache_abs="$(real_dir "${cache_dir}")"

    start_gate "check-links elf-audit load-check ldd "

    if [[ -n "${out_dir}" ]]; then
      mkdir -p -- "${out_dir}"
      gate_out="$(real_dir "${out_dir}")"
    else
      gate_out="${tmp_work}/gate-out"
      mkdir -p -- "${gate_out}"
    fi

    # CF16: Verify handed-off `build-*` `.conda` artifacts 1-to-1 before making them available
    # for unpublished `planned_locked_archives` in `pixi.lock`.
    built_pkg_fetch_args=()
    if [[ -n "${built_packages_dir}" ]]; then
      built_pkg_abs="$(real_dir "${built_packages_dir}")"
      bm_flags=()
      for m in "${built_manifests[@]}"; do
        bm_flags+=(--manifest "${m}")
      done
      "${catalog_bin}" verify-manifest \
        --packages-dir "${built_pkg_abs}" \
        --allowed-subdir noarch \
        --allowed-subdir "${platform}" \
        "${bm_flags[@]}"
      built_pkg_fetch_args=(--built-packages-dir "${built_pkg_abs}" --built-channel "${built_channel}")
    fi

    # Copy lockfile readable into an isolated subdir so runtime containers mount only the lockfile `:ro`.
    lock_in_dir="${tmp_work}/lock-in"
    mkdir -p -- "${lock_in_dir}"
    chmod 0755 "${lock_in_dir}"
    lock_copy="${lock_in_dir}/pixi.lock"
    install -m 0644 -- "${lock_abs}" "${lock_copy}"

    # C288 + C293 + C294 + C295 + C301 Point 2: Host downloads & verifies upstream locked conda,
    # PyPI wheel, and PyPI sdist archives into `<cache-dir>/{conda,pypi}/`, while staging any
    # local/handed-off built `.conda` archives strictly in ephemeral `run_archives` (CF44).
    run_archives="${tmp_work}/run-archives"
    mkdir -p -- "${run_archives}"
    chmod 0755 "${run_archives}"
    sdist_plan="${tmp_work}/sdist-plan.json"
    sdist_rows="${tmp_work}/sdist-rows.tsv"
    conda_locks_dir="${tmp_work}/conda-locks"
    stage_env_args=()
    for e in "${envs[@]}"; do
      stage_env_args+=(--env "${e}")
    done
    "${catalog_bin}" fetch-cache \
      --lock "${lock_abs}" \
      --cache-dir "${cache_abs}" \
      --run-archives-dir "${run_archives}" \
      --platform "${platform}" \
      --sdist-plan-out "${sdist_plan}" \
      --sdist-rows-out "${sdist_rows}" \
      --conda-lock-dir "${conda_locks_dir}" \
      ${built_pkg_fetch_args[@]+"${built_pkg_fetch_args[@]}"} \
      "${stage_env_args[@]}"

    bin_mount=()
    if [[ -n "${inflexa_pkg_bin}" ]]; then
      # Q2: mount commit binary read-only at /usr/local/bin/inflexa-pkg, never under /opt/env/bin.
      bin_mount=(-v "${inflexa_pkg_bin}:/usr/local/bin/inflexa-pkg:ro")
    fi

    ensure_docker_image "${runtime_image}"

    # C295: Rebuild EVERY locked PyPI sdist fresh inside a throwaway `provisioner` container
    # (`--cache-dir` mounted `:ro`, fresh `/out:rw` inside `tmp_work`, `/tmp/cc-bin` target-prefix
    # GCC wrappers + `/opt/build/bin` + system paths + `${prefix}/bin` at end of `PATH`, KF35).
    if [[ -s "${sdist_rows}" ]]; then
      ensure_docker_image "${provisioner_image}"
      uid_gid="$(caller_uid_gid)"
      set_docker_loopback_args
      sdist_outs_dir="${tmp_work}/sdist-outs"
      mkdir -p -- "${sdist_outs_dir}"

      # Extract & materialize each sdist env's conda-only prefix via `inflexa-pkg extract` + `materialize`.
      while IFS= read -r senv; do
        [[ -z "${senv}" ]] && continue
        case "${senv}" in
          default) sc_pref="/opt/env" ;;
          tools) sc_pref="/opt/tools" ;;
          *) sc_pref="/opt/${senv}" ;;
        esac
        sdist_conda_cache="${tmp_work}/sdist-pkg-cache-${senv}"
        run_inflexa_pkg_extract "${runtime_image}" "${inflexa_pkg_bin}" \
          --ro "${conda_locks_dir}" --ro "${cache_abs}" --ro "${run_archives}" --out "${sdist_conda_cache}" -- \
          --lock "${conda_locks_dir}/conda-only-${senv}.lock" \
          --archives-dir "${cache_abs}" \
          --archives-dir "${run_archives}" \
          --platform "${platform}" \
          --env "${senv}" \
          > "${tmp_work}/sdist-ext-${senv}.json"
        "${catalog_bin}" check-gate-json --kind extract --path "${tmp_work}/sdist-ext-${senv}.json"

        run_runtime_materialize "${runtime_image}" "${sdist_conda_cache}" "/pkg-cache" \
          "${conda_locks_dir}/conda-only-${senv}.lock" "${senv}" \
          "${tmp_work}/sdist-conda-${senv}" "${sc_pref}" "${platform}" \
          "${tmp_work}/sdist-mat-${senv}.json" \
          ${bin_mount[@]+"${bin_mount[@]}"}
      done < <(cut -f1 "${sdist_rows}" | LC_ALL=C sort -u)

      while IFS=$'\t' read -r senv sc_pref sname sver sdist_store sdist_rel sdist_sha spy_ver sglibc; do
        [[ -z "${senv}" ]] && continue
        case "${sdist_store}" in
          cache) sdist_container_path="/cache/${sdist_rel}" ;;
          run-archives) sdist_container_path="/run-archives/${sdist_rel}" ;;
          *)
            echo "error: unknown sdist archive store '${sdist_store}' for ${sname}==${sver}" >&2
            exit 1
            ;;
        esac
        echo "gate.sh catalog: building PyPI sdist ${sname}==${sver} (${senv}) fresh in throwaway provisioner"
        item_out="${sdist_outs_dir}/${senv}/${sdist_sha}"
        mkdir -p -- "${item_out}"
        chmod 0755 "${item_out}"
        if [[ "$(id -u)" -eq 0 ]]; then
          chown -R "${uid_gid}" "${item_out}" 2>/dev/null || true
        fi
        docker run --rm \
          --user "${uid_gid}" \
          --cap-drop ALL \
          --security-opt no-new-privileges \
          "${COMPILER_DOCKER_ARGS[@]}" \
          "${DOCKER_LOOPBACK_ARGS[@]}" \
          -e HOME=/tmp/home \
          -e TMPDIR=/tmp/work \
          -e UV_CACHE_DIR=/tmp/uv-cache \
          -e LC_ALL=C \
          -v "${cache_abs}:/cache:ro" \
          -v "${run_archives}:/run-archives:ro" \
          -v "${tmp_work}/sdist-pkg-cache-${senv}:/pkg-cache:ro" \
          -v "${tmp_work}/sdist-conda-${senv}:${sc_pref}:ro" \
          -v "${item_out}:/out:rw" \
          "${provisioner_image}" \
          /bin/bash -euo pipefail -c '
            prefix="$1"
            sdist_path="$2"
            umask 022
            mkdir -p /tmp/home /tmp/work /tmp/uv-cache /tmp/cc-bin
            # conda-gcc-specs in /opt/build injects `-rpath /opt/build/lib` into every
            # linked ELF via conda.specs; rewrite it to the target runtime prefix so
            # compiled PyPI extensions carry clean in-prefix DT_RPATH and pass elf-audit.
            conda_specs="$(find /opt/build/lib/gcc -name conda.specs -print -quit)"
            if [[ -z "${conda_specs}" || ! -f "${conda_specs}" ]]; then
              echo "error: conda.specs not found under /opt/build/lib/gcc" >&2
              exit 1
            fi
            specs_body="$(<"${conda_specs}")"
            printf "%s\n" "${specs_body//\/opt\/build\/lib/${prefix}/lib}" > /tmp/target.specs
            for tool_path in /opt/build/bin/cc /opt/build/bin/gcc /opt/build/bin/c++ \
              /opt/build/bin/g++ /opt/build/bin/gfortran \
              /opt/build/bin/*-conda-linux-gnu-cc /opt/build/bin/*-conda-linux-gnu-gcc \
              /opt/build/bin/*-conda-linux-gnu-c++ /opt/build/bin/*-conda-linux-gnu-g++ \
              /opt/build/bin/*-conda-linux-gnu-gfortran; do
              [[ -x "${tool_path}" ]] || continue
              tool_name="$(basename "${tool_path}")"
              cat > "/tmp/cc-bin/${tool_name}" <<WRAP
#!/bin/sh
exec "${tool_path}" -specs=/tmp/target.specs "\$@"
WRAP
              chmod 0755 "/tmp/cc-bin/${tool_name}"
            done
            # KF35: Append `${prefix}/bin` at the end of PATH so sdists like rpy2_rinterface
            # (`R`) and pybigwig (`curl-config`) find target-prefix tools without shadowing compilers.
            export PATH="/tmp/cc-bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:${prefix}/bin"
            export CC=/tmp/cc-bin/gcc
            export CXX=/tmp/cc-bin/g++
            export FC=/tmp/cc-bin/gfortran
            export CPPFLAGS="-I${prefix}/include"
            export LDFLAGS="-L${prefix}/lib"
            /opt/build/bin/uv build \
              --wheel \
              --python "${prefix}/bin/python" \
              --no-python-downloads \
              --out-dir /out \
              "${sdist_path}"
            chmod 0644 /out/*.whl 2>/dev/null || true
          ' -- "${sc_pref}" "${sdist_container_path}"

        # Rule 5 & KF36 & KF46 & C305: Validate PEP 427/503/440/425 wheel filename via `inflexa-catalog verify-built-wheel` (delegating to `inflexa-pkg::materialize::pypi`).
        py_ver_args=()
        if [[ -n "${spy_ver}" && "${spy_ver}" != "-" ]]; then
          py_ver_args=(--python-version "${spy_ver}")
        fi
        whl_path="$("${catalog_bin}" verify-built-wheel \
          --out-dir "${item_out}" \
          --name "${sname}" \
          --version "${sver}" \
          --platform "${platform}" \
          --glibc "${sglibc:-2.28}" \
          ${py_ver_args[@]+"${py_ver_args[@]}"})"

        # Rule 1: Validate emitted `.whl` contents (`METADATA`, `WHEEL` tags, `RECORD` SHA-256)
        # via `inflexa-pkg extract --archive`. Never persist into `<cache-dir>` (C295).
        whl_verify_dir="${tmp_work}/verify-whl-${senv}-${sdist_sha}"
        run_inflexa_pkg_extract "${runtime_image}" "${inflexa_pkg_bin}" \
          --ro "$(dirname "${whl_path}")" --out "${whl_verify_dir}" -- \
          --archive "${whl_path}" \
          --platform "${platform}" \
          > "${tmp_work}/verify-whl-${senv}-${sdist_sha}.json"
        "${catalog_bin}" check-gate-json --kind extract --path "${tmp_work}/verify-whl-${senv}-${sdist_sha}.json"
        rm -rf -- "${whl_verify_dir}"

        printf '%s\n' "${whl_path}" >> "${tmp_work}/env-wheels-${senv}.txt"
      done < "${sdist_rows}"
      rm -rf -- "${tmp_work}/sdist-pkg-cache-"* "${tmp_work}/sdist-conda-"*
    fi

    # Rule 1 & KF36: Extract each environment into its own `<staged_cache>/<env>/` directory
    # solely via `inflexa-pkg extract` so distinct environments never collide on built-wheel stems
    # while every symlink in `/opt/env` and `/opt/tools` resolves inside `/pkg-cache`.
    staged_cache="${tmp_work}/pkg-cache"
    mkdir -p -- "${staged_cache}"
    chmod 0755 "${staged_cache}"

    declare -a audit_mounts=()
    declare -a check_links_args=()
    declare -a container_prefixes=()
    declare -a env_host_pairs=()

    for e in "${envs[@]}"; do
      env_wheel_flags=()
      env_wheel_ro=()
      if [[ -f "${tmp_work}/env-wheels-${e}.txt" ]]; then
        while IFS= read -r wpath; do
          [[ -z "${wpath}" ]] && continue
          env_wheel_flags+=(--wheel "${wpath}")
          env_wheel_ro+=(--ro "$(dirname "${wpath}")")
        done < "${tmp_work}/env-wheels-${e}.txt"
      fi
      run_inflexa_pkg_extract "${runtime_image}" "${inflexa_pkg_bin}" \
        --ro "${lock_in_dir}" --ro "${cache_abs}" --ro "${run_archives}" ${env_wheel_ro[@]+"${env_wheel_ro[@]}"} \
        --out "${staged_cache}/${e}" -- \
        --lock "${lock_copy}" \
        --archives-dir "${cache_abs}" \
        --archives-dir "${run_archives}" \
        --platform "${platform}" \
        --env "${e}" \
        ${env_wheel_flags[@]+"${env_wheel_flags[@]}"} \
        > "${gate_out}/extract-${e}.json"
      "${catalog_bin}" check-gate-json --kind extract --path "${gate_out}/extract-${e}.json"

      host_pref="${tmp_work}/prefix-${e}"
      mkdir -p -- "${host_pref}"
      chmod 0755 "${host_pref}"
      case "${e}" in
        default) c_pref="/opt/env" ;;
        tools) c_pref="/opt/tools" ;;
        *) c_pref="/opt/${e}" ;;
      esac
      audit_mounts+=(-v "${host_pref}:${c_pref}:ro")
      check_links_args+=(--mount "${host_pref}:${c_pref}:ro" --prefix "${c_pref}")
      container_prefixes+=("${c_pref}")
      env_host_pairs+=("${e}=${host_pref}=${c_pref}")
    done

    # Phase A: Materialize each environment offline in symlink mode inside `runtime`
    # as caller UID:GID with zero `chmod 0777` and NO `/gate-out:rw` mount (TF1, TF9).
    for triple in "${env_host_pairs[@]}"; do
      env_name="${triple%%=*}"
      rest="${triple#*=}"
      host_pref="${rest%%=*}"
      c_pref="${rest#*=}"
      run_runtime_materialize "${runtime_image}" "${staged_cache}" "/pkg-cache/${env_name}" \
        "${lock_copy}" "${env_name}" "${host_pref}" "${c_pref}" "${platform}" \
        "${gate_out}/materialize-${env_name}.json" \
        ${bin_mount[@]+"${bin_mount[@]}"}

      if ! "${catalog_bin}" check-gate-json --kind materialize --enforce-share \
        --path "${gate_out}/materialize-${env_name}.json"; then
        record_check "materialize-${env_name}" 1
      fi
    done

    # Phase B0: Single-place kernel link-policy check on materialized prefixes + `/pkg-cache` (Rule 4, KF33, KF48).
    run_check_links "${staged_cache}" "${gate_out}/check-links.json" "${check_links_args[@]}"

    prefix_args=()
    for p in "${container_prefixes[@]}"; do
      prefix_args+=(--prefix "${p}")
    done

    # Phase C1: The two checks of `inflexa-pkg`. `load-check` runs before `ldd`, because `ldd` needs
    # the list of files of a complete `elf-audit`, and without it the gate stops.
    run_inflexa_pkg_check elf-audit
    run_inflexa_pkg_check load-check --jobs "${LOAD_CHECK_JOBS}"

    # Phase C1b: Extract dynamic ELF targets directly from `elf-audit.json` (zero Python ELF parsing, KF48).
    python3 -I "${SCRIPT_DIR}/compare-ldd.py" targets \
      --elf-audit-json "${gate_out}/elf-audit.json" \
      --out "${gate_out}/elf-targets.tsv"
    chmod 0644 "${gate_out}/elf-targets.tsv"

    # Phase C2: Run `/usr/bin/ldd` (`LD_LIBRARY_PATH` / `LD_PRELOAD` unset via `env -i`) inside
    # the exact same pinned `runtime` image with read-only mounts and NO `/gate-out:rw` mount (Q6, TF1).
    # `ldd` does not know that `python` loads a library of `site-packages`, thus it does not use the
    # `DT_RPATH` of `python`. When it misses a library there, the loader traces `python` with the file.
    ldd_stream="${tmp_work}/ldd.stream"
    docker run --rm \
      --network none \
      --user 1000:1000 \
      --cap-drop ALL \
      --security-opt no-new-privileges \
      --read-only \
      --tmpfs /tmp:rw,nosuid,nodev \
      -v "${staged_cache}:/pkg-cache:ro" \
      -v "${gate_out}/elf-targets.tsv:/gate-in/elf-targets.tsv:ro" \
      "${audit_mounts[@]}" \
      "${runtime_image}" \
      /bin/bash -euo pipefail -c '
        export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
        idx=0
        while IFS="$(printf "\t")" read -r pref rel kind real_path; do
          [[ -z "${pref}" ]] && continue
          idx=$((idx + 1))
          ldd_rc=0
          env -i PATH=/usr/bin:/bin /usr/bin/ldd "${pref}/${rel}" > /tmp/ldd.out 2>&1 || ldd_rc=$?
          if [[ "${kind}" == lib && "${rel}" =~ ^lib/(python[^/]+)/site-packages/ ]] \
            && /usr/bin/grep -q "=> not found" /tmp/ldd.out; then
            ldd_rc=0
            env -i LD_TRACE_LOADED_OBJECTS=1 LD_PRELOAD="${pref}/${rel}" \
              "${pref}/bin/${BASH_REMATCH[1]}" > /tmp/ldd.out 2>&1 || ldd_rc=$?
          fi
          sz="$(/usr/bin/wc -c < /tmp/ldd.out | /usr/bin/tr -d " ")"
          printf "LDD_REC %d %d %d\n" "${idx}" "${ldd_rc}" "${sz}"
          /bin/cat /tmp/ldd.out
          printf "\n"
          /bin/rm -f /tmp/ldd.out
        done < /gate-in/elf-targets.tsv
      ' > "${ldd_stream}"

    # Phase D: Parse byte-framed ldd stream via `compare-ldd.py parse-stream` and compare against elf-audit JSON.
    python3 -I "${SCRIPT_DIR}/compare-ldd.py" parse-stream \
      --targets "${gate_out}/elf-targets.tsv" \
      --stream "${ldd_stream}" \
      --out "${gate_out}/ldd.jsonl"

    ldd_failed=0
    python3 -I "${SCRIPT_DIR}/compare-ldd.py" compare \
      --elf-audit-json "${gate_out}/elf-audit.json" \
      --ldd-jsonl "${gate_out}/ldd.jsonl" \
      --pkg-cache /pkg-cache \
      --out "${gate_out}/compare-ldd.json" || ldd_failed=1
    record_check ldd "${ldd_failed}"
    ;;

  *)
    usage
    ;;
esac

if [[ -n "${failed_checks}" ]]; then
  exit 1
fi
echo "gate.sh ${subcmd}: PASSED (${platform}, branch=${branch_slug})"
