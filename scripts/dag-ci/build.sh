#!/usr/bin/env bash
# Thin bash process glue for parallel topological per-recipe `rattler-build` inside
# digest-pinned `provisioner` (D2, Q4, C288, C293 Rules 1-3, C294 Rule 5, C295).
#
# - Zero format parsing and zero graph algorithms in bash (`inflexa-catalog` owns all
#   recipe parsing, topological waves, channel probing, manifest checks, and C295
#   reproducibility reconciliation; `inflexa-pkg extract` owns all archive unpacking).
# - A run that publishes has zero persistent build-output caches (C295). A dry run can keep its
#   outputs for the next dry run of the branch (`--kept-outputs`), and no build container mounts them.
# - `--cache-dir` holds ONLY SHA-256-verified downloaded archives (`r-sources/`)
#   and is mounted `:ro` into every build container (never build outputs, C295/C301).
set -euo pipefail

export LC_ALL=C

# A kept output that no dry run used for this number of days is deleted.
readonly KEPT_OUTPUT_DAYS=14

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

# Set `docker_args` and `rb_channels` to the container and the channels of each `rattler-build` run.
set_rattler_build_args() {
  set_docker_loopback_args
  docker_args=(
    --rm
    --user "${DAG_UID_GID}"
    --cap-drop ALL
    --security-opt no-new-privileges
    "${COMPILER_DOCKER_ARGS[@]}"
    "${DOCKER_LOOPBACK_ARGS[@]}"
    -e HOME=/tmp/home
    -e RATTLER_CACHE_DIR=/tmp/rattler-cache
    -e LC_ALL=C
    -v "${DAG_INTRA_CHAN}:/intra-channel:ro"
    -v "${DAG_LOCK_CHAN}:/lock-channel:ro"
  )
  if [[ -n "${DAG_NOARCH_ABS}" ]]; then
    docker_args+=(-v "${DAG_NOARCH_ABS}:/noarch-channel:ro")
  fi
  if [[ -n "${DAG_LOCAL_CHAN_ABS}" ]]; then
    docker_args+=(-v "${DAG_LOCAL_CHAN_ABS}:/r2-channel:ro")
  fi
  rb_channels=()
  local channel
  while IFS= read -r channel; do
    rb_channels+=(--channel "${channel}")
  done < "${DAG_TMP_WORK}/build-channels.txt"
}

# output_keys <render>: print `<package>\t<key>` for each output of a render (`inflexa-catalog output-keys`).
output_keys() {
  "${DAG_CATALOG_BIN}" output-keys \
    --rendered "$1" \
    --recipes-dir "${DAG_STAGED_RECIPES}" \
    --image "${DAG_PROVISIONER_IMAGE}" \
    --target-platform "${DAG_TARGET_PLATFORM}" \
    --noarch-build-platform "${DAG_NOARCH_BUILD_PLATFORM}" \
    --jobs "${DAG_JOBS_PER_BUILD}" \
    --build-script "${SCRIPT_DIR}/build.sh" \
    --build-script "${SCRIPT_DIR}/common.sh"
}

# Internal per-recipe worker invoked by `xargs -P` for one topological wave.
if [[ "${1:-}" == "_build-one" ]]; then
  shift
  row="$1"
  IFS=$'\t' read -r _wave pkg_name exp_sd pkg_ver is_noarch <<<"${row}"

  key=""
  kept_output=""
  if [[ -n "${DAG_KEPT_OUTPUTS}" ]]; then
    key="$(awk -F'\t' -v name="${pkg_name}" '$1 == name { print $2 }' "${DAG_TMP_WORK}/output-keys.tsv")"
    if [[ -n "${key}" && -d "${DAG_KEPT_OUTPUTS}/${key}" ]]; then
      kept_output="${DAG_KEPT_OUTPUTS}/${key}"
    fi
  fi
  # A kept output gets each check of a new one, in a process of its own. When it fails, the recipe builds.
  if [[ -n "${kept_output}" && -z "${DAG_USE_KEPT_OUTPUT:-}" ]]; then
    if DAG_USE_KEPT_OUTPUT=1 bash "${SCRIPT_DIR}/build.sh" _build-one "${row}"; then
      touch -- "${kept_output}"
      exit 0
    fi
    echo "build.sh: ${pkg_name}: the output of an earlier dry run fails a check, thus the recipe builds" >&2
    rm -rf -- "${kept_output}" "${DAG_TMP_WORK}/recipe-out/${pkg_name}"
    kept_output=""
  fi

  recipe_out="${DAG_TMP_WORK}/recipe-out/${pkg_name}"
  recipe_cache="${DAG_TMP_WORK}/recipe-cache/${pkg_name}"
  log_file="${DAG_TMP_WORK}/logs/${pkg_name}.log"
  mkdir -p -- "${recipe_out}" "${recipe_cache}" "${DAG_TMP_WORK}/logs" "${DAG_TMP_WORK}/pending" "${DAG_TMP_WORK}/results"
  chmod 0755 "${recipe_out}" "${recipe_cache}"

  rc=0
  if [[ -n "${kept_output}" ]]; then
    echo "build.sh: ${pkg_name}: output of an earlier dry run"
    mkdir -p -- "${recipe_out}/${exp_sd}"
    cp -- "${kept_output}"/*.conda "${recipe_out}/${exp_sd}/"
  else
    set_rattler_build_args
    docker_args+=(
      -v "${DAG_STAGED_RECIPES}/${pkg_name}:/recipe:ro"
      -v "${recipe_out}:/out:rw"
      -v "${DAG_CACHE_ABS}:/cache:ro"
      -v "${recipe_cache}:/tmp/rattler-cache:rw"
    )
    docker run "${docker_args[@]}" \
    "${DAG_PROVISIONER_IMAGE}" \
    /bin/bash -euo pipefail -c '
      export PATH=/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
      umask 022
      mkdir -p /tmp/home
      /opt/build/bin/rattler-build build --no-config --recipe /recipe/recipe.yaml \
        --target-platform "$1" --noarch-build-platform "$2" \
        --package-format conda --channel-priority strict --error-overlapping-files \
        --parallel-builds "1:$3" --output-dir /out "${@:4}"
      chmod 0644 /out/*/*.conda 2>/dev/null || true
    ' -- "${DAG_TARGET_PLATFORM}" "${DAG_NOARCH_BUILD_PLATFORM}" "${DAG_JOBS_PER_BUILD}" "${rb_channels[@]}" \
    >"${log_file}" 2>&1 || rc=$?
  fi
  rm -rf -- "${recipe_cache}"
  if [[ "${rc}" -ne 0 ]]; then
    echo "error: rattler-build failed for '${pkg_name}':" >&2
    cat "${log_file}" >&2
    exit 1
  fi

  # Inspect private `/out` (TF12, CF15): require exactly 1 regular matching `.conda`.
  found_pair="$("${DAG_CATALOG_BIN}" find-built-conda \
    --recipe-out "${recipe_out}" \
    --name "${pkg_name}" \
    --version "${pkg_ver}" \
    --subdir "${exp_sd}")"
  IFS=$'\t' read -r archive_path archive_fname <<<"${found_pair}"

  # Rule 1: extract strictly via `inflexa-pkg extract --archive`.
  verify_dir="${DAG_TMP_WORK}/verify/${pkg_name}"
  rm -rf -- "${verify_dir}"
  mkdir -p -- "${DAG_TMP_WORK}/verify"
  chmod 0755 "${DAG_TMP_WORK}/verify"
  run_inflexa_pkg_extract "${DAG_RUNTIME_IMAGE}" "${DAG_INFLEXA_PKG_BIN}" \
    --ro "$(dirname "${archive_path}")" --out "${verify_dir}" -- \
    --archive "${archive_path}" \
    --platform "${DAG_TARGET_PLATFORM}" \
    >"${DAG_TMP_WORK}/verify/${pkg_name}.extract.json"
  "${DAG_CATALOG_BIN}" check-gate-json --kind extract --path "${DAG_TMP_WORK}/verify/${pkg_name}.extract.json"

  stem="${archive_fname%.conda}"
  reconcile_args=()
  if [[ "${DAG_CHAN_STATE}" == "ready" ]]; then
    reconcile_args=(--channel "${DAG_CHANNEL}" --reconcile-dir "${DAG_TMP_WORK}/reconcile")
  fi

  res_pair="$("${DAG_CATALOG_BIN}" verify-built-conda \
    --archive "${archive_path}" \
    --extracted-dir "${verify_dir}/${stem}" \
    --name "${pkg_name}" \
    --version "${pkg_ver}" \
    --subdir "${exp_sd}" \
    --noarch "${is_noarch}" \
    ${reconcile_args[@]+"${reconcile_args[@]}"} \
    --build-channels "${DAG_TMP_WORK}/build-channels.json" \
    --result-out "${DAG_TMP_WORK}/pending/${pkg_name}.json")"
  if [[ -n "${key}" && -z "${kept_output}" ]]; then
    # The build can write the archive. Thus only an archive that agrees with the render before the build stays.
    archive_key=""
    if archive_keys="$(output_keys "${verify_dir}/${stem}/info/recipe/rendered_recipe.yaml")"; then
      archive_key="${archive_keys#*$'\t'}"
    fi
    if [[ "${archive_key}" == "${key}" ]]; then
      keep_dir="$(mktemp -d "${DAG_KEPT_OUTPUTS}/.new.XXXXXXXXXX")"
      cp -- "${archive_path}" "${keep_dir}/"
      chmod 0755 "${keep_dir}"
      # A rename is atomic, thus no reader sees a part of an output.
      mv -- "${keep_dir}" "${DAG_KEPT_OUTPUTS}/${key}"
    else
      echo "build.sh: ${pkg_name}: not kept: the archive does not have the environments of the render before the build" >&2
    fi
  fi
  rm -rf -- "${verify_dir}"

  # C295 + Rule 1: when reconciled to an already-published artifact, verify the downloaded
  # published archive through `inflexa-pkg extract --archive` under its expected package filename
  # so `info/index.json` and `info/paths.json` SHA-256s are checked before downstream waves use it.
  IFS=$'\t' read -r res_status res_archive_path <<<"${res_pair}"
  if [[ "${res_status}" == "published" ]]; then
    pub_stage_dir="${DAG_TMP_WORK}/verify-pub-in/${pkg_name}"
    pub_verify_dir="${DAG_TMP_WORK}/verify-pub/${pkg_name}"
    rm -rf -- "${pub_stage_dir}" "${pub_verify_dir}"
    mkdir -p -- "${pub_stage_dir}" "${DAG_TMP_WORK}/verify-pub"
    chmod 0755 "${pub_stage_dir}" "${DAG_TMP_WORK}/verify-pub"
    ln -- "${res_archive_path}" "${pub_stage_dir}/${archive_fname}" 2>/dev/null \
      || cp -p -- "${res_archive_path}" "${pub_stage_dir}/${archive_fname}"
    run_inflexa_pkg_extract "${DAG_RUNTIME_IMAGE}" "${DAG_INFLEXA_PKG_BIN}" \
      --ro "${pub_stage_dir}" --out "${pub_verify_dir}" -- \
      --archive "${pub_stage_dir}/${archive_fname}" \
      --platform "${DAG_TARGET_PLATFORM}" \
      >"${DAG_TMP_WORK}/verify-pub/${pkg_name}.extract.json"
    "${DAG_CATALOG_BIN}" check-gate-json --kind extract --path "${DAG_TMP_WORK}/verify-pub/${pkg_name}.extract.json"
    rm -rf -- "${pub_stage_dir}" "${pub_verify_dir}"
  fi
  # The result is the only record of a successful recipe (`skipped-recipes`, `check-build-complete`).
  mv -- "${DAG_TMP_WORK}/pending/${pkg_name}.json" "${DAG_TMP_WORK}/results/${pkg_name}.json"
  exit 0
fi

usage() {
  cat >&2 <<'EOF'
usage: build.sh \
  --recipes-dir <dir> \
  --target-platform <linux-64|linux-aarch64> \
  --output-dir <dir> \
  --cache-dir <dir> \
  --channel <r2-channel-url-or-file://dir> \
  --lock <pixi.lock> \
  [--plan <plan.json>] \
  [--branch-slug <slug>] \
  [--provisioner-image <image>] \
  [--runtime-image <image>] \
  [--inflexa-pkg-bin <abs-path>] \
  [--inflexa-catalog-bin <abs-path>] \
  [--rattler-index <abs-path>] \
  [--noarch-build-platform <linux-64|linux-aarch64>] \
  [--noarch-channel <dir> --noarch-manifest <sha256>:<path>] \
  [--parallel-builds <BUILDS[:JOBS]>] \
  [--keep-going] \
  [--upstream-failures <build-failures.json>] \
  [--kept-outputs <dir> [--kept-outputs-max-kib <n>]]

--kept-outputs is for dry runs only: it takes each output whose inputs did not change from an
earlier dry run of the branch, and keeps the new outputs. A run that publishes must build each
output. The directory holds the outputs of all branches, and has a limit of 50 GiB by default.
EOF
  exit 2
}

recipes_dir=""
plan_json=""
branch_slug="local"
target_platform=""
output_dir=""
cache_dir=""
channel=""
lock=""
provisioner_image="${DEFAULT_PROVISIONER_IMAGE}"
runtime_image="${DEFAULT_RUNTIME_IMAGE}"
inflexa_pkg_bin=""
inflexa_catalog_arg=""
rattler_index_arg=""
noarch_build_platform="linux-64"
noarch_channel=""
noarch_manifest_spec=""
parallel_builds="4:4"
keep_going="false"
upstream_failures=""
kept_outputs=""
kept_outputs_max_kib=$((50 * 1024 * 1024))

while [[ $# -gt 0 ]]; do
  case "$1" in
    --recipes-dir) recipes_dir="${2:-}"; shift 2 ;;
    --plan) plan_json="${2:-}"; shift 2 ;;
    --branch-slug) branch_slug="${2:-}"; shift 2 ;;
    --target-platform) target_platform="${2:-}"; shift 2 ;;
    --output-dir) output_dir="${2:-}"; shift 2 ;;
    --cache-dir) cache_dir="${2:-}"; shift 2 ;;
    --channel) channel="${2:-}"; shift 2 ;;
    --lock) lock="${2:-}"; shift 2 ;;
    --provisioner-image) provisioner_image="${2:-}"; shift 2 ;;
    --runtime-image) runtime_image="${2:-}"; shift 2 ;;
    --inflexa-pkg-bin) inflexa_pkg_bin="${2:-}"; shift 2 ;;
    --inflexa-catalog-bin) inflexa_catalog_arg="${2:-}"; shift 2 ;;
    --rattler-index) rattler_index_arg="${2:-}"; shift 2 ;;
    --noarch-build-platform) noarch_build_platform="${2:-}"; shift 2 ;;
    --noarch-channel) noarch_channel="${2:-}"; shift 2 ;;
    --noarch-manifest) noarch_manifest_spec="${2:-}"; shift 2 ;;
    --parallel-builds) parallel_builds="${2:-}"; shift 2 ;;
    --keep-going) keep_going="true"; shift ;;
    --upstream-failures) upstream_failures="${2:-}"; shift 2 ;;
    --kept-outputs) kept_outputs="${2:-}"; shift 2 ;;
    --kept-outputs-max-kib) kept_outputs_max_kib="${2:-}"; shift 2 ;;
    -h|--help) usage ;;
    *) echo "error: unknown flag: $1" >&2; usage ;;
  esac
done

if [[ -z "${recipes_dir}" || -z "${target_platform}" || -z "${output_dir}" || -z "${cache_dir}" || -z "${channel}" || -z "${lock}" ]]; then
  usage
fi

if [[ "${target_platform}" != "linux-64" && "${target_platform}" != "linux-aarch64" ]]; then
  echo "error: --target-platform must be linux-64 or linux-aarch64" >&2
  exit 2
fi

if [[ "${noarch_build_platform}" != "linux-64" && "${noarch_build_platform}" != "linux-aarch64" ]]; then
  echo "error: --noarch-build-platform must be linux-64 or linux-aarch64" >&2
  exit 2
fi

if [[ ! "${parallel_builds}" =~ ^[1-9][0-9]*(:[1-9][0-9]*)?$ ]]; then
  echo "error: --parallel-builds must match <BUILDS> or <BUILDS:JOBS>" >&2
  exit 2
fi

if [[ -n "${noarch_channel}" && -z "${noarch_manifest_spec}" ]] || [[ -z "${noarch_channel}" && -n "${noarch_manifest_spec}" ]]; then
  echo "error: --noarch-channel and --noarch-manifest <sha256>:<path> must be passed together" >&2
  exit 2
fi

if [[ -n "${upstream_failures}" && ! -f "${upstream_failures}" ]]; then
  echo "error: --upstream-failures file does not exist: ${upstream_failures}" >&2
  exit 1
fi

if [[ -n "${inflexa_pkg_bin}" ]]; then
  if [[ "${inflexa_pkg_bin}" != /* || ! -f "${inflexa_pkg_bin}" || ! -x "${inflexa_pkg_bin}" ]]; then
    echo "error: --inflexa-pkg-bin must be an absolute path to an executable inflexa-pkg binary" >&2
    exit 1
  fi
fi

catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_arg}")"

# Never pass R2/S3/AWS write credentials to builder containers.
for pfx in R2_ S3_ AWS_; do
  while IFS= read -r var; do
    [[ -n "${var}" ]] && unset "${var}"
  done < <(compgen -v "${pfx}" || true)
done

mkdir -p -- "${output_dir}" "${cache_dir}"
output_abs="$(real_dir "${output_dir}")"
cache_abs="$(real_dir "${cache_dir}")"

kept_abs=""
if [[ -n "${kept_outputs}" ]]; then
  mkdir -p -- "${kept_outputs}/${branch_slug}"
  kept_root="$(real_dir "${kept_outputs}")"
  if [[ "${kept_root}/" == "${cache_abs}/"* ]]; then
    echo "error: --kept-outputs must be outside --cache-dir, which each build container mounts" >&2
    exit 1
  fi
  kept_abs="${kept_root}/${branch_slug}"
fi

# A branch that ends has no later dry run, thus each dry run cleans the outputs of all branches.
clean_kept_outputs() {
  [[ -n "${kept_abs}" ]] || return 0
  local kept_kib=0 entry_kib entry
  find "${kept_root}" -mindepth 2 -maxdepth 2 -type d -mtime "+${KEPT_OUTPUT_DAYS}" -exec rm -rf -- {} +
  while IFS=$'\t' read -r entry_kib entry; do
    [[ "${entry}" == ./*/* ]] || continue
    kept_kib=$((kept_kib + entry_kib))
    if [[ "${kept_kib}" -gt "${kept_outputs_max_kib}" ]]; then
      rm -rf -- "${kept_root:?}/${entry}"
    fi
  done < <(cd "${kept_root}" && find . -mindepth 2 -maxdepth 2 -type d -print0 | xargs -0 ls -dt \
    | tr '\n' '\0' | xargs -0 du -sk)
}
clean_kept_outputs

tmp_work="$(mktemp_dir)"
cleanup() { rm -rf -- "${tmp_work}"; }
trap cleanup EXIT

# Clean prior build outputs in `--output-dir` BEFORE any zero-recipe early exit (KF17c)
# while keeping persistent archive `--cache-dir` intact.
rm -rf -- "${output_abs}/noarch" "${output_abs}/linux-64" "${output_abs}/linux-aarch64" \
  "${output_abs}/manifest.sha256" "${output_abs}/manifest-noarch.sha256" \
  "${output_abs}/manifest-linux-64.sha256" "${output_abs}/manifest-linux-aarch64.sha256" \
  "${output_abs}/manifest-reconciled.sha256" \
  "${output_abs}/reproducibility-findings.json" \
  "${output_abs}/build-failures.json"

# Verify the noarch handoff artifact 1-to-1 against its independent SHA-256 job output (Q4, KF16).
noarch_abs=""
if [[ -n "${noarch_channel}" ]]; then
  if [[ ! -d "${noarch_channel}" ]]; then
    echo "error: --noarch-channel does not exist: ${noarch_channel}" >&2
    exit 1
  fi
  noarch_abs="$(real_dir "${noarch_channel}")"
  "${catalog_bin}" verify-manifest \
    --packages-dir "${noarch_abs}" \
    --manifest "${noarch_manifest_spec}" \
    --allowed-subdir noarch \
    --check-noarch-repodata
fi

# Validate target recipe directory against optional `--plan <plan.json>` (CF02).
if [[ -n "${plan_json}" ]]; then
  if [[ ! -f "${plan_json}" ]]; then
    echo "error: --plan file does not exist: ${plan_json}" >&2
    exit 1
  fi
  recipe_count="$("${catalog_bin}" check-plan-dir \
    --plan "${plan_json}" \
    --target-platform "${target_platform}" \
    --recipes-dir "${recipes_dir}")"
else
  if [[ ! -d "${recipes_dir}" ]]; then
    echo "error: --recipes-dir does not exist: ${recipes_dir}" >&2
    exit 1
  fi
  recipe_count="$(find "${recipes_dir}" -type f -name 'recipe.yaml' | wc -l | tr -d ' ')"
fi

if [[ "${recipe_count}" -eq 0 ]]; then
  : > "${output_abs}/manifest.sha256"
  : > "${output_abs}/manifest-reconciled.sha256"
  printf '[]\n' > "${output_abs}/reproducibility-findings.json"
  printf '[]\n' > "${output_abs}/build-failures.json"
  if [[ "${target_platform}" == "${noarch_build_platform}" ]]; then
    : > "${output_abs}/manifest-noarch.sha256"
    : > "${output_abs}/manifest-${target_platform}.sha256"
  fi
  echo "build.sh: zero recipes for ${target_platform}; wrote empty manifest.sha256"
  exit 0
fi

recipes_abs="$(real_dir "${recipes_dir}")"

# C288 + C293 + C294 + C295: `inflexa-catalog prepare-recipes` pre-caches repo-anchored
# recipe `source.sha256` tarballs (including `Conditional` `if`/`then`/`else` such as `V8`, CF17)
# into `<cache-dir>/r-sources/` and emits topological waves (`build-plan.json` + `waves.tsv`).
staged_recipes="${tmp_work}/staged-recipes"
build_plan="${tmp_work}/build-plan.json"
waves_tsv="${tmp_work}/waves.tsv"
"${catalog_bin}" prepare-recipes \
  --recipes-dir "${recipes_abs}" \
  --cache-dir "${cache_abs}" \
  --out-recipes "${staged_recipes}" \
  --plan-out "${build_plan}" \
  --waves-tsv-out "${waves_tsv}" \
  --target-platform "${target_platform}" \
  --noarch-build-platform "${noarch_build_platform}"

# Ensure SHA-256-locked `rattler-index` in EPHEMERAL `tmp_work` (never inside `--cache-dir`, C295 Rule 3).
rattler_index_bin="$(ensure_rattler_index_bin "${rattler_index_arg}" "${tmp_work}/tools")"

lock_chan="${tmp_work}/lock-channel"

intra_chan="${tmp_work}/intra-channel"
run_index_channel_fs "${rattler_index_bin}" "${intra_chan}" "${runtime_image}"

chan_state="$("${catalog_bin}" probe-channel --channel "${channel}" --platform "${target_platform}")"
local_chan_abs=""
r2_channel_arg=""
if [[ "${chan_state}" == "ready" ]]; then
  if [[ "${channel}" == file://* ]]; then
    local_chan_abs="$(real_dir "${channel#file://}")"
    r2_channel_arg="file:///r2-channel"
  else
    r2_channel_arg="${channel}"
  fi
else
  echo "build.sh: target channel has no noarch/repodata.json yet; building cold without it"
fi

own_channels=(--own-channel "file:///intra-channel")
if [[ -n "${noarch_abs}" ]]; then
  own_channels+=(--own-channel "file:///noarch-channel")
fi
if [[ -n "${r2_channel_arg}" ]]; then
  own_channels+=(--own-channel "${r2_channel_arg}")
fi
"${catalog_bin}" build-channels \
  --recipes-dir "${recipes_abs}" \
  --lock "${lock}" \
  --platform "${target_platform}" \
  "${own_channels[@]}" \
  --lock-channel "file:///lock-channel" \
  --lock-channel-dir "${lock_chan}" \
  --out "${tmp_work}/build-channels.json" > "${tmp_work}/build-channels.txt"

ensure_docker_image "${provisioner_image}"
if [[ "$(uname -s)" != "Linux" || -z "${inflexa_pkg_bin}" ]]; then
  ensure_docker_image "${runtime_image}"
fi

max_builds="${parallel_builds%%:*}"
if [[ "${parallel_builds}" == *:* ]]; then
  jobs_per_build="${parallel_builds#*:}"
else
  jobs_per_build="4"
fi
uid_gid="$(caller_uid_gid)"

export DAG_CATALOG_BIN="${catalog_bin}"
export DAG_INFLEXA_PKG_BIN="${inflexa_pkg_bin}"
export DAG_PROVISIONER_IMAGE="${provisioner_image}"
export DAG_RUNTIME_IMAGE="${runtime_image}"
export DAG_TARGET_PLATFORM="${target_platform}"
export DAG_NOARCH_BUILD_PLATFORM="${noarch_build_platform}"
export DAG_STAGED_RECIPES="${staged_recipes}"
export DAG_CACHE_ABS="${cache_abs}"
export DAG_TMP_WORK="${tmp_work}"
export DAG_INTRA_CHAN="${intra_chan}"
export DAG_LOCK_CHAN="${lock_chan}"
export DAG_NOARCH_ABS="${noarch_abs}"
export DAG_CHANNEL="${channel}"
export DAG_CHAN_STATE="${chan_state}"
export DAG_LOCAL_CHAN_ABS="${local_chan_abs}"
export DAG_JOBS_PER_BUILD="${jobs_per_build}"
export DAG_UID_GID="${uid_gid}"
export DAG_KEPT_OUTPUTS="${kept_abs}"

upstream_args=()
if [[ -n "${upstream_failures}" ]]; then
  upstream_args=(--upstream-failures "${upstream_failures}")
fi

total_waves="$(awk -F'\t' 'NF { if ($1+0 > m) m = $1+0 } END { print m+0 }' "${waves_tsv}")"
wave_idx=1
while [[ "${wave_idx}" -le "${total_waves}" ]]; do
  wave_file="${tmp_work}/wave-${wave_idx}.tsv"
  skip_file="${tmp_work}/skip-${wave_idx}.txt"
  "${catalog_bin}" skipped-recipes \
    --plan "${build_plan}" \
    --wave "${wave_idx}" \
    --results-dir "${tmp_work}/results" \
    ${upstream_args[@]+"${upstream_args[@]}"} > "${skip_file}"
  awk -F'\t' -v w="${wave_idx}" 'FILENAME == ARGV[1] { skip[$0] = 1; next } $1 == w && !($2 in skip)' \
    "${skip_file}" "${waves_tsv}" > "${wave_file}"
  wave_names="$(awk -F'\t' '{ printf "%s%s", (NR>1?", ":""), $2 }' "${wave_file}")"
  wave_len="$(wc -l < "${wave_file}" | tr -d ' ')"
  echo "build.sh: wave ${wave_idx}/${total_waves} (${wave_len} recipe(s)): ${wave_names}"

  if [[ -n "${kept_abs}" && -s "${wave_file}" ]]; then
    set_rattler_build_args
    mkdir -p -- "${tmp_work}/render-cache"
    render_args=()
    while IFS=$'\t' read -r _ pkg_name _; do
      render_args+=(--recipe "/recipes/${pkg_name}/recipe.yaml")
    done < "${wave_file}"
    # A recipe without a key builds, and its build reports the error.
    if docker run "${docker_args[@]}" \
      -v "${staged_recipes}:/recipes:ro" \
      -v "${tmp_work}/render-cache:/tmp/rattler-cache:rw" \
      "${provisioner_image}" \
      /opt/build/bin/rattler-build build --no-config --render-only --with-solve --continue-on-failure \
      --log-style plain --color never --channel-priority strict \
      --target-platform "${target_platform}" --noarch-build-platform "${noarch_build_platform}" \
      "${rb_channels[@]}" "${render_args[@]}" \
      > "${tmp_work}/wave-render.json" 2> "${tmp_work}/wave-render.log" \
      && output_keys "${tmp_work}/wave-render.json" \
        > "${tmp_work}/output-keys.tsv" 2>> "${tmp_work}/wave-render.log"; then
      :
    else
      echo "build.sh: wave ${wave_idx}/${total_waves}: no output keys, thus each recipe builds:" >&2
      tail -n 20 "${tmp_work}/wave-render.log" >&2
      : > "${tmp_work}/output-keys.tsv"
    fi
  fi

  # Fixed-width parallel worker pool over one ephemeral container per recipe (Rule 2, TF12).
  # Use NUL-delimited `xargs -0 -n 1` so tab-separated fields stay intact on both BSD and GNU xargs.
  if [[ -s "${wave_file}" ]]; then
    if [[ "${keep_going}" == "true" ]]; then
      tr '\n' '\0' < "${wave_file}" | xargs -0 -P "${max_builds}" -n 1 bash "${SCRIPT_DIR}/build.sh" _build-one \
        || echo "build.sh: wave ${wave_idx}/${total_waves}: a recipe failed; --keep-going continues"
    else
      tr '\n' '\0' < "${wave_file}" | xargs -0 -P "${max_builds}" -n 1 bash "${SCRIPT_DIR}/build.sh" _build-one
    fi
  fi

  "${catalog_bin}" collect-wave \
    --plan "${build_plan}" \
    --wave "${wave_idx}" \
    --results-dir "${tmp_work}/results" \
    --output-dir "${output_abs}" \
    --intra-channel "${intra_chan}" \
    --reproducibility-out "${output_abs}/reproducibility-findings.json"
  rm -rf -- "${tmp_work}/recipe-out"

  if [[ "${wave_idx}" -lt "${total_waves}" ]]; then
    run_index_channel_fs "${rattler_index_bin}" "${intra_chan}" "${runtime_image}"
  fi
  clean_kept_outputs
  wave_idx=$((wave_idx + 1))
done

# C293 Rule 2 & CF15 & CF55: Completed (built or reconciled-published) set MUST equal planned set;
# emit `manifest-reconciled.sha256` covering `status=published` entries for unlocked publish handoff.
# With `--keep-going`, a failed or skipped recipe fails the build only after the manifests of the
# built recipes, so that the noarch handoff and `build-failures.json` reach the next builder.
failures_tmp="${tmp_work}/build-failures.json"
build_complete="true"
if ! "${catalog_bin}" check-build-complete \
  --plan "${build_plan}" \
  --results-dir "${tmp_work}/results" \
  --reconciled-manifest-out "${output_abs}/manifest-reconciled.sha256" \
  ${upstream_args[@]+"${upstream_args[@]}"} \
  --failures-out "${failures_tmp}"; then
  if [[ "${keep_going}" != "true" || ! -s "${failures_tmp}" ]]; then
    exit 1
  fi
  build_complete="false"
fi

if [[ "${target_platform}" != "${noarch_build_platform}" ]]; then
  if [[ -d "${output_abs}/noarch" && -n "$(find "${output_abs}/noarch" -maxdepth 1 -type f -name '*.conda' -print -quit)" ]]; then
    echo "error: ${target_platform} build emitted forbidden noarch/*.conda archives" >&2
    exit 1
  fi
fi

# Index `${output_abs}` exclusively via `scripts/index-channel.sh fs` (zero hand-made repodata.json).
run_index_channel_fs "${rattler_index_bin}" "${output_abs}" "${runtime_image}"

# Emit deterministic LC_ALL=C-sorted manifest.sha256 covering only newly built .conda archives.
built_count="$("${catalog_bin}" write-manifest \
  --packages-dir "${output_abs}" \
  --out "${output_abs}/manifest.sha256" \
  --subdir noarch --subdir linux-64 --subdir linux-aarch64)"
if [[ "${target_platform}" == "${noarch_build_platform}" ]]; then
  "${catalog_bin}" write-manifest \
    --packages-dir "${output_abs}" \
    --out "${output_abs}/manifest-noarch.sha256" \
    --subdir noarch >/dev/null
  "${catalog_bin}" write-manifest \
    --packages-dir "${output_abs}" \
    --out "${output_abs}/manifest-${target_platform}.sha256" \
    --subdir "${target_platform}" >/dev/null
fi

mv -- "${failures_tmp}" "${output_abs}/build-failures.json"
if [[ "${build_complete}" != "true" ]]; then
  echo "error: build.sh: built ${built_count} new .conda archive(s) for ${target_platform}, and a recipe failed or was skipped (${output_abs}/build-failures.json)" >&2
  exit 1
fi
echo "build.sh: built ${built_count} new .conda archive(s) for ${target_platform} (branch=${branch_slug})"
