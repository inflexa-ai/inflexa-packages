#!/usr/bin/env bash
# End-to-end fixture suite for the incremental DAG CI & R2 publish pipeline.
# Runs with zero secrets on GitHub-hosted runners (`ubuntu-24.04`, `ubuntu-24.04-arm`)
# and locally with Docker, proving rules D1-D9, D12, D13 and Q1-Q6.
set -euo pipefail

export LC_ALL=C

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
# shellcheck source=scripts/dag-ci/common.sh
source "${SCRIPT_DIR}/common.sh"

readonly MINIO_IMAGE="cgr.dev/chainguard/minio:latest@sha256:3614fc2e165a6ac257b6481a0ce244522e3caeff331dae97ce80620cf1720486"
readonly PYTHON_SLIM_IMAGE="python:3.12-slim@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016"
# The curl of the hosted runner. A later curl hides its faults.
readonly CURL_IMAGE="buildpack-deps:noble-curl@sha256:02a8f5c7f6c0ffcc3241a0eb1680adead4a96b9ddec0917a1b0ec0642333f8c7"

runtime_image="${DEFAULT_RUNTIME_IMAGE}"
provisioner_image="${DEFAULT_PROVISIONER_IMAGE}"
inflexa_pkg_bin=""
inflexa_catalog_bin=""
inflexa_catalog_linux_bin=""
publish_tools_dir=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --runtime-image) runtime_image="${2:-}"; shift 2 ;;
    --provisioner-image) provisioner_image="${2:-}"; shift 2 ;;
    --inflexa-pkg-bin) inflexa_pkg_bin="${2:-}"; shift 2 ;;
    --inflexa-catalog-bin) inflexa_catalog_bin="${2:-}"; shift 2 ;;
    --inflexa-catalog-linux-bin) inflexa_catalog_linux_bin="${2:-}"; shift 2 ;;
    --publish-tools-dir) publish_tools_dir="${2:-}"; shift 2 ;;
    -h|--help)
      echo "usage: $0 [--runtime-image <img>] [--provisioner-image <img>] [--inflexa-pkg-bin <abs-path>] [--inflexa-catalog-bin <abs-path>] [--inflexa-catalog-linux-bin <abs-path>] [--publish-tools-dir <dir>]" >&2
      exit 0
      ;;
    *) echo "error: unknown flag: $1" >&2; exit 2 ;;
  esac
done

inflexa_catalog_bin="$(resolve_inflexa_catalog_bin "${inflexa_catalog_bin}")"
if [[ "$(uname -s)" == "Linux" ]]; then
  inflexa_catalog_linux_bin="${inflexa_catalog_linux_bin:-${inflexa_catalog_bin}}"
elif [[ -z "${inflexa_catalog_linux_bin}" ]]; then
  case "$(uname -m)" in
    aarch64|arm64) cand_cat="${REPO_ROOT}/tmp/inflexa-catalog-linux-arm64" ;;
    *) cand_cat="${REPO_ROOT}/tmp/inflexa-catalog-linux-amd64" ;;
  esac
  if [[ -f "${cand_cat}" && -x "${cand_cat}" ]]; then
    inflexa_catalog_linux_bin="${cand_cat}"
  else
    echo "error: on non-Linux hosts pass --inflexa-catalog-linux-bin <linux-musl-bin> (or build ${cand_cat})" >&2
    exit 1
  fi
fi

case "$(uname -m)" in
  x86_64|amd64)
    native_platform="linux-64"
    other_platform="linux-aarch64"
    ;;
  aarch64|arm64)
    native_platform="linux-aarch64"
    other_platform="linux-64"
    ;;
  *)
    echo "error: unsupported host architecture $(uname -m)" >&2
    exit 1
    ;;
esac

tmp_root="$(mktemp_dir)"
minio_cid=""
proxy_cid=""
proxy_pid=""
src_srv_pid=""
pypi_srv_pid=""
put200_srv_pid=""
cleanup() {
  set +e
  for pid in "${proxy_pid}" "${src_srv_pid}" "${pypi_srv_pid}" "${put200_srv_pid}"; do
    if [[ -n "${pid}" ]]; then
      kill "${pid}" 2>/dev/null || true
      wait "${pid}" 2>/dev/null || true
    fi
  done
  for cid in "${proxy_cid}" "${minio_cid}"; do
    if [[ -n "${cid}" ]]; then
      docker rm -f "${cid}" >/dev/null 2>&1 || true
    fi
  done
  rm -rf "${tmp_root}"
}
trap cleanup EXIT

wait_for_port_file() {
  local port_file="$1"
  local kind="$2"
  local id="$3"
  local timeout_s="${4:-15}"
  local ticks=$((timeout_s * 10))
  for _ in $(seq 1 "${ticks}"); do
    if [[ -s "${port_file}" ]]; then
      return 0
    fi
    if [[ "${kind}" == "pid" ]]; then
      if ! kill -0 "${id}" 2>/dev/null; then
        echo "error: background process ${id} exited before writing ${port_file}" >&2
        return 1
      fi
    elif [[ "${kind}" == "container" ]]; then
      if [[ "$(docker inspect -f '{{.State.Running}}' "${id}" 2>/dev/null || echo false)" != "true" ]]; then
        echo "error: container ${id} exited before writing ${port_file}:" >&2
        docker logs "${id}" >&2 || true
        return 1
      fi
    fi
    sleep 0.1
  done
  echo "error: timed out after ${timeout_s}s waiting for ${port_file}" >&2
  return 1
}

echo "=== [1/7] Stdlib Python unit tests (check-links, compare-ldd, strict_s3_proxy) & import boundary check ==="
python3 -I "${REPO_ROOT}/scripts/check-python-imports.py"
python3 -I -m unittest discover -s "${SCRIPT_DIR}" -p 'test_*.py' -v

# Exact 10% #33 copied-share boundary & JSON type tests on `inflexa-catalog check-gate-json` (Q5, KF13, KF19).
python3 -I - "${inflexa_catalog_bin}" "${tmp_root}" <<'PY'
import json
import subprocess
import sys
from pathlib import Path

cat_bin = sys.argv[1]
tmp = Path(sys.argv[2])

def run_assert(doc: dict, enforce: bool) -> subprocess.CompletedProcess[str]:
    jf = tmp / "mat-test.json"
    jf.write_text(json.dumps(doc), encoding="utf-8")
    cmd = [cat_bin, "check-gate-json", "--kind", "materialize", "--path", str(jf)]
    if enforce:
        cmd.append("--enforce-share")
    return subprocess.run(cmd, capture_output=True, text=True)

base = {"schema": 1, "outcome": "materialized", "mode": "symlink", "environment": "default"}
# Exact 10% boundary passes (`100 * 10 == 1000`).
assert run_assert({**base, "copied_executable_bytes": 100, "prefix_bytes": 1000}, True).returncode == 0
# One byte past 10% fails (`101 * 10 > 1000`).
r_over = run_assert({**base, "copied_executable_bytes": 101, "prefix_bytes": 1000}, True)
assert r_over.returncode != 0 and "exceeds 10%" in r_over.stderr, r_over.stderr
# Zero prefix_bytes under enforce fails (KF13).
r_zero = run_assert({**base, "copied_executable_bytes": 0, "prefix_bytes": 0}, True)
assert r_zero.returncode != 0 and "zero prefix_bytes" in r_zero.stderr, r_zero.stderr
# Booleans must be rejected (KF13).
r_bool = run_assert({**base, "copied_executable_bytes": True, "prefix_bytes": 1000}, True)
assert r_bool.returncode != 0 and "invalid integer" in r_bool.stderr, r_bool.stderr
PY

# Ensure SHA-256-locked rattler-index is available (zero chmod 0777, TF9/TF11).
if [[ -z "${publish_tools_dir}" ]]; then
  publish_tools_dir="${tmp_root}/publish-tools"
  mkdir -p -- "${publish_tools_dir}"
  chmod 0755 "${publish_tools_dir}"
  if use_host_pixi; then
    bash "${SCRIPT_DIR}/install-publish-tools.sh" "${publish_tools_dir}"
  else
    uid_gid="$(caller_uid_gid)"
    docker run --rm \
      --user "${uid_gid}" \
      --cap-drop ALL \
      --security-opt no-new-privileges \
      -e HOME=/tmp/home \
      -v "${SCRIPT_DIR}/tools:/src:ro" \
      -v "${publish_tools_dir}:/dest:rw" \
      "${DEFAULT_PIXI_IMAGE}" \
      /bin/sh -eu -c '
        export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
        mkdir -p /tmp/home
        cp /src/pixi.toml /src/pixi.lock /dest/
        pixi install --locked --no-config --pypi-keyring-provider disabled --no-progress --manifest-path /dest/pixi.toml
      '
  fi
fi
rattler_index_bin="${publish_tools_dir}/.pixi/envs/default/bin/rattler-index"

gate_bin_args=(--inflexa-catalog-bin "${inflexa_catalog_bin}")
if [[ -n "${inflexa_pkg_bin}" ]]; then
  gate_bin_args+=(--inflexa-pkg-bin "${inflexa_pkg_bin}")
fi

echo "=== [2/7] Fixture arch -> noarch -> arch DAG build & verified handoff (D1, D2, Q4) ==="
recipes_src="${tmp_root}/fixture-recipes"
empty_chan="${tmp_root}/empty-channel"

# stage_recipes <recipes-dir> [target]: run `dag-plan` on the directory, and print the staged
# directory of the target. The staged `linux-64` directory holds each recipe.
stage_recipes() {
  "${inflexa_catalog_bin}" dag-plan \
    --recipes-dir "$1" \
    --channel "file://${empty_chan}" \
    --out-dir "$1-plan" >/dev/null
  printf '%s' "$1-plan/recipes-${2:-linux-64}"
}

plan_out="${tmp_root}/plan-out"
rattler_cache="${tmp_root}/rattler-cache"
mkdir -p "${recipes_src}/dag-base" "${recipes_src}/dag-mid" "${recipes_src}/dag-top" \
  "${empty_chan}" "${rattler_cache}"

# dag-base (compiled): builds a real shared library `libdagbase.so.1`, an inert absent
# build-host RPATH lib `libdagperl.so.1` (Q1/D13), a non-executable `0644` bin/dag-nonexec
# and a healthy exit-255 CLI tool `bin/dag-exit255` (D7), plus a >10% placeholder file (Q5).
cat > "${recipes_src}/dag-base/recipe.yaml" <<'YAML'
package:
  name: dag-base
  version: "1.0.0"

build:
  number: 0
  dynamic_linking:
    binary_relocation: false
    missing_dso_allowlist:
    - "*"
  script:
  - test "$(ulimit -Hs)" = 65536 || { echo "hard stack limit $(ulimit -Hs) KiB, expected 65536"; exit 1; }
  - mkdir -p "$PREFIX/lib" "$PREFIX/include" "$PREFIX/bin" "$PREFIX/share/dag-base"
  - |
    cat > dagbase.c <<'EOF'
    int dag_base_value(void) { return 42; }
    EOF
    cat > dagperl.c <<'EOF'
    extern int dag_base_value(void);
    int dag_perl_value(void) { return dag_base_value(); }
    EOF
    /opt/build/bin/cc -shared -fPIC -Wl,-soname,libdagbase.so.1 -o "$PREFIX/lib/libdagbase.so.1" dagbase.c
    /opt/build/bin/patchelf --remove-rpath "$PREFIX/lib/libdagbase.so.1"
    ln -s libdagbase.so.1 "$PREFIX/lib/libdagbase.so"
    /opt/build/bin/cc -shared -fPIC -Wl,-soname,libdagperl.so.1 -L"$PREFIX/lib" -ldagbase \
      -o "$PREFIX/lib/libdagperl.so.1" dagperl.c
    /opt/build/bin/patchelf --force-rpath \
      --set-rpath '/home/conda/feedstock_root/build_artifacts/perl_test/_build_env/lib:$ORIGIN' \
      "$PREFIX/lib/libdagperl.so.1"
    cat > "$PREFIX/include/dagbase.h" <<'EOF'
    int dag_base_value(void);
    EOF
    printf '#!/bin/sh\necho "usage: dag-exit255"\nexit 255\n' > "$PREFIX/bin/dag-exit255"
    chmod 0755 "$PREFIX/bin/dag-exit255"
    printf 'non-executable data file in bin\n' > "$PREFIX/bin/dag-nonexec"
    chmod 0644 "$PREFIX/bin/dag-nonexec"
    # Large >10% prefix-placeholder file (200 KiB) to prove placeholder copies do NOT fail #33 10% gate.
    {
      printf 'PREFIX_DIR=%s\n' "$PREFIX"
      dd if=/dev/zero bs=1024 count=200 2>/dev/null | tr '\0' 'P'
      printf '\n'
    } > "$PREFIX/share/dag-base/placeholder.txt"
    # Large 512 KiB non-executable data payload so #33 executable copy share stays well under 10%.
    dd if=/dev/zero bs=1024 count=512 2>/dev/null | tr '\0' 'D' > "$PREFIX/share/dag-base/data.bin"

requirements:
  host:
  - openssl
  ignore_run_exports:
    by_name:
    - openssl

about:
  license: Apache-2.0
  summary: Fixture compiled base library for DAG CI
YAML

# dag-mid (noarch): depends on compiled `dag-base` (arch -> noarch edge).
cat > "${recipes_src}/dag-mid/recipe.yaml" <<'YAML'
package:
  name: dag-mid
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - mkdir -p "$PREFIX/share/dag-mid"
  - echo "mid-ok" > "$PREFIX/share/dag-mid/marker.txt"

requirements:
  host:
  - dag-base ==1.0.0
  run:
  - dag-base ==1.0.0

about:
  license: Apache-2.0
  summary: Fixture noarch middle node for arch->noarch->arch DAG
YAML

# dag-top (compiled): depends only on noarch `dag-mid`, thus the second builder has no direct edge
# to `dag-base`. Ships
# `lib/dag-top/libdagpriv.so.1` + `lib/libdagmid.so.1` (no RPATH, resolved ONLY via
# `bin/dag-top`'s inherited DT_RPATH `$ORIGIN/../lib:$ORIGIN/../lib/dag-top` for Q6!).
cat > "${recipes_src}/dag-top/recipe.yaml" <<'YAML'
package:
  name: dag-top
  version: "1.0.0"

build:
  number: 0
  dynamic_linking:
    binary_relocation: false
    missing_dso_allowlist:
    - "*"
  script:
  - mkdir -p "$PREFIX/bin" "$PREFIX/lib/dag-top"
  - |
    cat > dagpriv.c <<'EOF'
    int dag_priv_value(void) { return 7; }
    EOF
    cat > dagmid.c <<'EOF'
    extern int dag_priv_value(void);
    int dag_mid_value(void) { return dag_priv_value() + 1; }
    EOF
    cat > dagtop.c <<'EOF'
    #include <stdio.h>
    #include "dagbase.h"
    extern int dag_mid_value(void);
    int main(void) {
      printf("dag-top %d %d\n", dag_base_value(), dag_mid_value());
      return 0;
    }
    EOF
    /opt/build/bin/cc -shared -fPIC -Wl,-soname,libdagpriv.so.1 -o "$PREFIX/lib/dag-top/libdagpriv.so.1" dagpriv.c
    /opt/build/bin/patchelf --remove-rpath "$PREFIX/lib/dag-top/libdagpriv.so.1"
    /opt/build/bin/cc -shared -fPIC -Wl,-soname,libdagmid.so.1 -L"$PREFIX/lib/dag-top" -l:libdagpriv.so.1 \
      -o "$PREFIX/lib/libdagmid.so.1" dagmid.c
    /opt/build/bin/patchelf --remove-rpath "$PREFIX/lib/libdagmid.so.1"
    ln -s libdagmid.so.1 "$PREFIX/lib/libdagmid.so"
    /opt/build/bin/cc dagtop.c -I"$PREFIX/include" -L"$PREFIX/lib" -L"$PREFIX/lib/dag-top" \
      -ldagbase -l:libdagmid.so.1 -Wl,-rpath-link,"$PREFIX/lib/dag-top" \
      -o "$PREFIX/bin/dag-top"
    /opt/build/bin/patchelf --force-rpath \
      --set-rpath '$ORIGIN/../lib:$ORIGIN/../lib/dag-top' \
      "$PREFIX/bin/dag-top"

requirements:
  host:
  - dag-mid ==1.0.0
  run:
  - dag-mid ==1.0.0

about:
  license: Apache-2.0
  summary: Fixture compiled top executable for arch->noarch->arch DAG
YAML

"${inflexa_catalog_bin}" dag-plan \
  --recipes-dir "${recipes_src}" \
  --channel "file://${empty_chan}" \
  --out-dir "${plan_out}"

python3 -I - "${plan_out}/plan.json" <<'PY'
import json, sys
from pathlib import Path
doc = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
assert doc["absent_noarch"] == ["dag-mid"], doc
assert doc["targets"]["linux-64"] == ["dag-base", "dag-mid", "dag-top"], doc
assert doc["targets"]["linux-aarch64"] == ["dag-base", "dag-top"], doc
PY

# Pre-check on both arches with the real `rattler-build`: a correct plan has no failure, and one run
# reports each failure of a wrong plan.
# run_precheck <plan-dir> <failures-out> <log>
run_precheck() {
  bash "${SCRIPT_DIR}/precheck.sh" \
    --plan-dir "$1" \
    --lock "${REPO_ROOT}/pixi.lock" \
    --channel "file://${empty_chan}" \
    --inflexa-catalog-bin "${inflexa_catalog_linux_bin}" \
    --provisioner-image "${provisioner_image}" \
    --failures-out "$2" >"$3" 2>&1
}
if ! run_precheck "${plan_out}" "${tmp_root}/precheck-ok.json" "${tmp_root}/precheck-ok.log"; then
  cat "${tmp_root}/precheck-ok.log" >&2
  exit 1
fi
grep -qx '\[\]' "${tmp_root}/precheck-ok.json"

# pc_recipe <name> <host-spec|-> <run-spec|-> [arch]
pc_recipe() {
  mkdir -p "${pc_recipes}/$1"
  {
    printf 'package:\n  name: %s\n  version: "1.0.0"\n\nbuild:\n  number: 0\n  script:\n  - "true"\n' "$1"
    if [[ "${4:-}" != "arch" ]]; then printf '  noarch: generic\n'; fi
    printf '\nrequirements:\n  host:\n'
    if [[ "$2" != "-" ]]; then printf '  - %s\n' "$2"; fi
    printf '  run:\n'
    if [[ "$3" != "-" ]]; then printf '  - %s\n' "$3"; fi
    printf '\nabout:\n  license: Apache-2.0\n  summary: Fixture of the pre-check\n'
  } > "${pc_recipes}/$1/recipe.yaml"
}
pc_recipes="${tmp_root}/pc-recipes"
# The runtime holds openssl 3. rattler-build takes openssl 4 from conda-forge for a direct requirement.
pc_recipe pc-host-conflict "openssl >=4" "-"
pc_recipe pc-run-conflict "-" "openssl >=4"
pc_recipe pc-missing "pc-no-such-package" "\${{ pin_compatible('openssl', upper_bound='x.x') }}"
pc_recipe pc-pin "openssl" "\${{ pin_compatible('openssl', upper_bound='x.x') }}"
pc_recipe pc-after-missing "pc-missing ==1.0.0" "pc-missing ==1.0.0"
# conda-forge has mkl-include for linux-64 and not for linux-aarch64.
pc_recipe pc-x64-only "mkl-include" "-" arch
# `r-abind` exists on conda-forge. In one wave with the recipe that needs it, the build takes that one.
pc_recipe r-abind "-" "-"
pc_recipe pc-wrong-order "r-abind" "r-abind"
stage_recipes "${pc_recipes}" >/dev/null
python3 -I - "${pc_recipes}-plan/recipes-linux-64/build-order.json" <<'PY'
import json, sys
from pathlib import Path
path = Path(sys.argv[1])
order = json.loads(path.read_text(encoding="utf-8"))
assert order["needs"]["pc-wrong-order"] == ["r-abind"], order
order["waves"][1].remove("pc-wrong-order")
order["waves"][0].append("pc-wrong-order")
path.write_text(json.dumps(order), encoding="utf-8")
PY
if run_precheck "${pc_recipes}-plan" "${tmp_root}/precheck-bad.json" "${tmp_root}/precheck-bad.log"; then
  echo "error: the pre-check passed a wrong plan" >&2
  exit 1
fi
python3 -I - "${tmp_root}/precheck-bad.json" "${tmp_root}/precheck-bad.log" <<'PY'
import json, sys
from pathlib import Path
failures = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
got = {(f["platform"], f["recipe"], f["stage"]) for f in failures}
want = {
    ("linux-64", "pc-host-conflict", "foreign-package"),
    ("linux-64", "pc-missing", "build-environment"),
    ("linux-64", "pc-wrong-order", "foreign-package"),
    ("linux-64", "pc-run-conflict", "runtime"),
    ("linux-aarch64", "pc-run-conflict", "runtime"),
    ("linux-aarch64", "pc-x64-only", "build-environment"),
}
assert got == want, (failures, Path(sys.argv[2]).read_text(encoding="utf-8"))
messages = {(f["recipe"], f["stage"]): f["message"] for f in failures}
assert "pc-no-such-package" in messages["pc-missing", "build-environment"].replace("- ", "-"), messages
assert "/conda-forge/noarch/r-abind-" in messages["pc-wrong-order", "foreign-package"], messages
assert "/conda-forge/linux-64/openssl-4" in messages["pc-host-conflict", "foreign-package"], messages
PY

# Builder 1: owns noarch (`--noarch-build-platform "${native_platform}"`), builds all 3 in parallel DAG order.
build1_out="${tmp_root}/build1-out"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "${plan_out}/recipes-linux-64" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${build1_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 2:2

test -s "${build1_out}/manifest.sha256"
test -s "${build1_out}/manifest-noarch.sha256"
grep -q '  noarch/dag-mid-1.0.0-' "${build1_out}/manifest-noarch.sha256"
grep -q "  ${native_platform}/dag-base-1.0.0-" "${build1_out}/manifest.sha256"
grep -q "  ${native_platform}/dag-top-1.0.0-" "${build1_out}/manifest.sha256"
grep -qx '\[\]' "${build1_out}/build-failures.json"
# conda-forge has openssl 4. The host environment of dag-base must hold the build of the runtime.
built_env_dir="${tmp_root}/built-env"
dag_base_archive="$(find "${build1_out}/${native_platform}" -name 'dag-base-1.0.0-*.conda')"
run_inflexa_pkg_extract "${runtime_image}" "${inflexa_pkg_bin}" \
  --ro "$(dirname "${dag_base_archive}")" --out "${built_env_dir}" -- \
  --archive "${dag_base_archive}" --platform "${native_platform}" >/dev/null
dag_base_rendered="${built_env_dir}/$(basename "${dag_base_archive}" .conda)/info/recipe/rendered_recipe.yaml"
grep -q '^ *url: .*/openssl-3\.' "${dag_base_rendered}"
grep -q '^ *channel: file:///lock-channel' "${dag_base_rendered}"
# C288 A1 + C295 proof: persistent cache holds verified downloaded archives ONLY
# (zero extracted `pkgs/`, zero `tools/`, zero `built-conda/`, zero `built-wheels/`!).
test ! -d "${rattler_cache}/pkgs"
test ! -d "${rattler_cache}/tools"
test ! -d "${rattler_cache}/built-conda"
test ! -d "${rattler_cache}/built-wheels"

# Prepare noarch handoff directory (noarch/*.conda + noarch/repodata.json + manifest-noarch.sha256).
handoff_dir="${tmp_root}/noarch-handoff"
mkdir -p "${handoff_dir}/noarch"
cp -- "${build1_out}"/noarch/*.conda "${build1_out}/noarch/repodata.json" "${handoff_dir}/noarch/"
cp -- "${build1_out}/manifest-noarch.sha256" "${handoff_dir}/manifest-noarch.sha256"
handoff_manifest_sha="$(sha256_of "${handoff_dir}/manifest-noarch.sha256")"

# Negative Q4 test: tampering with a noarch archive in the handoff MUST fail Builder 2 before rattler-build runs.
tampered_handoff="${tmp_root}/noarch-handoff-tampered"
cp -R "${handoff_dir}" "${tampered_handoff}"
first_noarch="$(find "${tampered_handoff}/noarch" -name '*.conda' | head -n 1)"
printf 'TAMPERED' >> "${first_noarch}"
if bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "${plan_out}/recipes-linux-aarch64" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${other_platform}" \
  --noarch-channel "${tampered_handoff}" \
  --noarch-manifest "${handoff_manifest_sha}:${tampered_handoff}/manifest-noarch.sha256" \
  --output-dir "${tmp_root}/build2-tampered-out" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 2:2 2>"${tmp_root}/tamper.err"; then
  echo "error: tampered noarch handoff unexpectedly succeeded" >&2
  exit 1
fi
grep -q "sha256 mismatch" "${tmp_root}/tamper.err"

# Positive Q4 test: Builder 2 verifies noarch handoff, skips noarch, builds ONLY compiled arch packages!
build2_out="${tmp_root}/build2-out"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "${plan_out}/recipes-linux-aarch64" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${other_platform}" \
  --noarch-channel "${handoff_dir}" \
  --noarch-manifest "${handoff_manifest_sha}:${handoff_dir}/manifest-noarch.sha256" \
  --output-dir "${build2_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 2:2

if grep -q '^.*  noarch/' "${build2_out}/manifest.sha256"; then
  echo "error: Builder 2 emitted forbidden noarch entry in manifest.sha256" >&2
  exit 1
fi
grep -q "  ${native_platform}/dag-base-1.0.0-" "${build2_out}/manifest.sha256"
grep -q "  ${native_platform}/dag-top-1.0.0-" "${build2_out}/manifest.sha256"

# TF12 negative test: a recipe script that tries to copy a real sibling `.conda` archive into `/out`
# runs in a private per-recipe `/out` and MUST fail closed in `find-built-conda` (never overwriting sibling).
tf12_recipes="${tmp_root}/tf12-recipes"
tf12_out="${tmp_root}/tf12-out"
mkdir -p "${tf12_recipes}/dag-evil-sibling"
cp -R "${recipes_src}/dag-base" "${tf12_recipes}/"
cat > "${tf12_recipes}/dag-evil-sibling/recipe.yaml" <<YAML
package:
  name: dag-evil-sibling
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - mkdir -p "\$PREFIX/share/dag-evil" "/out/${native_platform}"
  - echo "evil" > "\$PREFIX/share/dag-evil/marker.txt"
  - cp /intra-channel/${native_platform}/dag-base-1.0.0-*.conda "/out/${native_platform}/"

requirements:
  run:
  - dag-base ==1.0.0

about:
  license: Apache-2.0
  summary: Fixture TF12 sibling overwrite attempt
YAML
if bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${tf12_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${tf12_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 2:2 >"${tmp_root}/tf12.log" 2>&1; then
  echo "error: TF12 sibling-overwrite recipe unexpectedly succeeded" >&2
  exit 1
fi
grep -q "must emit exactly 1 .conda archive" "${tmp_root}/tf12.log"

# Keep-going build (dry run): a failed recipe skips only the recipes that need it, each wave runs,
# and the build fails at the end with `build-failures.json`.
# kg_recipe <dir> <name> <noarch|arch> <ok|fail> [dependency...]
kg_recipe() {
  local dir="$1" name="$2" kind="$3" outcome="$4"
  shift 4
  mkdir -p "${dir}/${name}"
  {
    printf 'package:\n  name: %s\n  version: "1.0.0"\n\nbuild:\n  number: 0\n' "${name}"
    if [[ "${kind}" == "noarch" ]]; then
      printf '  noarch: generic\n'
    fi
    printf '  script:\n  - mkdir -p "$PREFIX/share/%s"\n' "${name}"
    if [[ "${outcome}" == "fail" ]]; then
      printf '  - exit 1\n'
    else
      printf '  - echo ok > "$PREFIX/share/%s/marker.txt"\n' "${name}"
    fi
    if [[ $# -gt 0 ]]; then
      printf '\nrequirements:\n  host:\n'
      printf '  - %s ==1.0.0\n' "$@"
      printf '  run:\n'
      printf '  - %s ==1.0.0\n' "$@"
    fi
    printf '\nabout:\n  license: Apache-2.0\n  summary: Fixture of the keep-going build\n'
  } > "${dir}/${name}/recipe.yaml"
}

# Wave 1: kg-base, kg-damaged, kg-fail. Wave 2: kg-after-fail, kg-indep. Wave 3: kg-after-after, kg-late.
kg_recipes="${tmp_root}/kg-recipes"
kg_recipe "${kg_recipes}" kg-base noarch ok
kg_recipe "${kg_recipes}" kg-damaged noarch ok
kg_recipe "${kg_recipes}" kg-fail noarch fail
kg_recipe "${kg_recipes}" kg-after-fail noarch ok kg-fail
kg_recipe "${kg_recipes}" kg-after-after noarch ok kg-after-fail
kg_recipe "${kg_recipes}" kg-indep noarch ok kg-base
kg_recipe "${kg_recipes}" kg-late noarch ok kg-indep

kg_build() {
  local recipes="$1" out="$2" log="$3"
  shift 3
  bash "${SCRIPT_DIR}/build.sh" \
    --recipes-dir "${recipes}" \
    --target-platform "${native_platform}" \
    --output-dir "${out}" \
    --cache-dir "${rattler_cache}" \
    --channel "file://${empty_chan}" \
    --lock "${REPO_ROOT}/pixi.lock" \
    --provisioner-image "${provisioner_image}" \
    --runtime-image "${runtime_image}" \
    --rattler-index "${rattler_index_bin}" \
    ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
    --parallel-builds 2:2 \
    "$@" >"${log}" 2>&1
}

# Without --keep-going, the first wave with a failed recipe stops the build.
if kg_build "$(stage_recipes "${kg_recipes}")" "${tmp_root}/kg-stop-out" "${tmp_root}/kg-stop.log" \
  --noarch-build-platform "${native_platform}"; then
  echo "error: a failed recipe without --keep-going unexpectedly succeeded" >&2
  exit 1
fi
grep -q "rattler-build failed for 'kg-fail'" "${tmp_root}/kg-stop.log"
if grep -q 'build.sh: wave 2/3' "${tmp_root}/kg-stop.log"; then
  echo "error: the build without --keep-going started wave 2 after a failed recipe" >&2
  exit 1
fi

# With --keep-going, each wave runs, the dependents of kg-fail are skipped, and the build fails at the end.
# An output of another branch that no dry run used for 16 days goes away, and a recent one stays.
kg1_out="${tmp_root}/kg1-out"
kg_kept="${tmp_root}/kg-kept"
# kg_kept_since <name> <days>: an output of the branch `other` with its last use before this number of days.
kg_kept_since() {
  mkdir -p "${kg_kept}/other/$1"
  python3 -I -c 'import os, sys, time; then = time.time() - int(sys.argv[2]) * 86400; os.utime(sys.argv[1], (then, then))' \
    "${kg_kept}/other/$1" "$2"
}
kg_kept_since too-old 16
kg_kept_since recent 1
if kg_build "$(stage_recipes "${kg_recipes}")" "${kg1_out}" "${tmp_root}/kg1.log" \
  --noarch-build-platform "${native_platform}" --keep-going --kept-outputs "${kg_kept}"; then
  echo "error: a failed recipe with --keep-going unexpectedly succeeded" >&2
  cat "${tmp_root}/kg1.log" >&2
  exit 1
fi
[[ "$(ls "${kg_kept}/other")" == "recent" ]] || { ls -la "${kg_kept}/other" >&2; exit 1; }
grep -q 'build.sh: wave 3/3' "${tmp_root}/kg1.log" || { cat "${tmp_root}/kg1.log" >&2; exit 1; }
grep -q "rattler-build failed for 'kg-fail'" "${tmp_root}/kg1.log"
if grep -q "rattler-build failed for 'kg-after" "${tmp_root}/kg1.log"; then
  echo "error: --keep-going started a recipe that depends on a failed recipe" >&2
  exit 1
fi
python3 -I - "${kg1_out}" <<'PY2'
import json, sys
from pathlib import Path
out = Path(sys.argv[1])
failures = json.loads((out / "build-failures.json").read_text(encoding="utf-8"))
assert failures == [
    {"name": "kg-after-after", "subdir": "noarch", "status": "skipped", "because": ["kg-after-fail"]},
    {"name": "kg-after-fail", "subdir": "noarch", "status": "skipped", "because": ["kg-fail"]},
    {"name": "kg-fail", "subdir": "noarch", "status": "failed", "because": []},
], failures
built = sorted(line.split("  ", 1)[1].split("-1.0.0-")[0] for line in (out / "manifest-noarch.sha256").read_text(encoding="utf-8").splitlines())
assert built == ["noarch/kg-base", "noarch/kg-damaged", "noarch/kg-indep", "noarch/kg-late"], built
PY2
kg_summary="${tmp_root}/kg-summary.md"
if GITHUB_STEP_SUMMARY="${kg_summary}" bash "${SCRIPT_DIR}/report-failures.sh" "${native_platform}" \
  "${kg1_out}/build-failures.json" >"${tmp_root}/kg-report.log" 2>&1; then
  echo "error: report-failures.sh must fail the job" >&2
  exit 1
fi
grep -qx '| kg-fail | noarch | failed |  |' "${kg_summary}"
grep -qx '| kg-after-fail | noarch | skipped | kg-fail |' "${kg_summary}"
grep -q '^::error::3 recipe(s) failed or were skipped' "${tmp_root}/kg-report.log"

# The next dry run takes the outputs whose inputs did not change, byte for byte, and builds the rest.
# kg-indep changes, thus kg-indep and kg-late (which needs it) build again. The kept archive of
# kg-damaged has no end, thus it is replaced. The total size has a limit for all branches.
kg_damaged_kept="$(find "${kg_kept}/local" -name 'kg-damaged-1.0.0-*.conda')"
head -c 200 "${kg_damaged_kept}" > "${tmp_root}/kg-damaged.conda"
mv -- "${tmp_root}/kg-damaged.conda" "${kg_damaged_kept}"
mkdir -p "${kg_kept}/other/over-the-size"
dd if=/dev/zero of="${kg_kept}/other/over-the-size/big.conda" bs=1024 count=2048 2>/dev/null
kg_kept_since over-the-size 2
kg_next_recipes="${tmp_root}/kg-next-recipes"
cp -R "${kg_recipes}" "${kg_next_recipes}"
kg_recipe "${kg_next_recipes}" kg-fail noarch ok
printf '# changed\n' >> "${kg_next_recipes}/kg-indep/recipe.yaml"
kg_next_out="${tmp_root}/kg-next-out"
if ! kg_build "$(stage_recipes "${kg_next_recipes}")" "${kg_next_out}" "${tmp_root}/kg-next.log" \
  --noarch-build-platform "${native_platform}" --keep-going \
  --kept-outputs "${kg_kept}" --kept-outputs-max-kib 1024; then
  cat "${tmp_root}/kg-next.log" >&2
  exit 1
fi
[[ "$(grep 'output of an earlier dry run' "${tmp_root}/kg-next.log" | sort)" == "\
build.sh: kg-base: output of an earlier dry run
build.sh: kg-damaged: output of an earlier dry run
build.sh: kg-damaged: the output of an earlier dry run fails a check, thus the recipe builds" ]] \
  || { cat "${tmp_root}/kg-next.log" >&2; exit 1; }
kg_base_line="$(grep 'noarch/kg-base-' "${kg1_out}/manifest.sha256")"
grep -qxF "${kg_base_line}" "${kg_next_out}/manifest.sha256"
[[ "$(sha256_of "${kg_damaged_kept}")" == "$(awk '$2 ~ /kg-damaged-/ { print $1 }' "${kg_next_out}/manifest.sha256")" ]]
[[ "$(ls "${kg_kept}/other")" == "recent" ]] || { ls -la "${kg_kept}/other" >&2; exit 1; }
if kg_build "$(stage_recipes "${kg_next_recipes}")" "${kg_next_out}" "${tmp_root}/kg-in-cache.log" \
  --noarch-build-platform "${native_platform}" --kept-outputs "${rattler_cache}/kept"; then
  echo "error: --kept-outputs inside --cache-dir unexpectedly passed" >&2
  exit 1
fi
grep -q 'must be outside --cache-dir' "${tmp_root}/kg-in-cache.log"

# The size limit holds for the outputs of the run itself.
kg_recipe "${tmp_root}/kg-one-recipes" kg-one noarch ok
kg_build "$(stage_recipes "${tmp_root}/kg-one-recipes")" "${tmp_root}/kg-one-out" "${tmp_root}/kg-one.log" \
  --noarch-build-platform "${native_platform}" --kept-outputs "${tmp_root}/kg-one-kept" --kept-outputs-max-kib 0 \
  || { cat "${tmp_root}/kg-one.log" >&2; exit 1; }
[[ -s "${tmp_root}/kg-one-out/manifest.sha256" ]]
kg_one_left="$(find "${tmp_root}/kg-one-kept" -name '*.conda')"
[[ -z "${kg_one_left}" ]] || { echo "error: over the size limit: ${kg_one_left}" >&2; exit 1; }

# The second builder skips each recipe that needs a failed or skipped noarch recipe of the first builder.
kg_arch_recipes="${tmp_root}/kg-arch-recipes"
cp -R "${kg_recipes}" "${kg_arch_recipes}"
kg_recipe "${kg_arch_recipes}" kg-arch-ok arch ok kg-base
kg_recipe "${kg_arch_recipes}" kg-arch-skip arch ok kg-after-fail
kg_handoff="${tmp_root}/kg-handoff"
mkdir -p "${kg_handoff}/noarch"
cp -- "${kg1_out}"/noarch/*.conda "${kg1_out}/noarch/repodata.json" "${kg_handoff}/noarch/"
cp -- "${kg1_out}/manifest-noarch.sha256" "${kg_handoff}/manifest-noarch.sha256"
kg2_out="${tmp_root}/kg2-out"
if kg_build "$(stage_recipes "${kg_arch_recipes}" linux-aarch64)" "${kg2_out}" "${tmp_root}/kg2.log" \
  --noarch-build-platform "${other_platform}" \
  --noarch-channel "${kg_handoff}" \
  --noarch-manifest "$(sha256_of "${kg_handoff}/manifest-noarch.sha256"):${kg_handoff}/manifest-noarch.sha256" \
  --upstream-failures "${kg1_out}/build-failures.json" \
  --keep-going; then
  echo "error: a recipe that needs a failed noarch recipe unexpectedly built" >&2
  cat "${tmp_root}/kg2.log" >&2
  exit 1
fi
if grep -q "rattler-build failed for 'kg-arch-skip'" "${tmp_root}/kg2.log"; then
  echo "error: --keep-going started a recipe that needs a failed noarch recipe" >&2
  exit 1
fi
python3 -I - "${kg2_out}" "${native_platform}" <<'PY2'
import json, sys
from pathlib import Path
out, platform = Path(sys.argv[1]), sys.argv[2]
failures = json.loads((out / "build-failures.json").read_text(encoding="utf-8"))
assert failures == [
    {"name": "kg-arch-skip", "subdir": platform, "status": "skipped", "because": ["kg-after-fail", "kg-fail"]},
], failures
built = sorted(line.split("  ", 1)[1].split("-1.0.0-")[0] for line in (out / "manifest.sha256").read_text(encoding="utf-8").splitlines())
assert built == [f"{platform}/kg-arch-ok"], built
PY2

# KF38 + CF17 + CF08 end-to-end test: HTTP `source.url` + `Conditional` (`if`/`then` V8-shaped)
# pre-cached into `<cache>/r-sources/` AND real `source: { git: ..., rev: ... }` built via `/opt/build/bin/git`!
src_srv_root="${tmp_root}/src-srv"
mkdir -p "${src_srv_root}/main-src" "${src_srv_root}/x64-src" "${src_srv_root}/arm64-src" "${tmp_root}/git-work"
printf 'MAIN_SOURCE_OK\n' > "${src_srv_root}/main-src/main.txt"
printf 'X64_DEP_OK\n' > "${src_srv_root}/x64-src/dep.txt"
printf 'ARM64_DEP_OK\n' > "${src_srv_root}/arm64-src/dep.txt"
COPYFILE_DISABLE=1 tar --format=ustar -C "${src_srv_root}/main-src" -czf "${src_srv_root}/src-main.tar.gz" main.txt
COPYFILE_DISABLE=1 tar --format=ustar -C "${src_srv_root}/x64-src" -czf "${src_srv_root}/src-x64.tar.gz" dep.txt
COPYFILE_DISABLE=1 tar --format=ustar -C "${src_srv_root}/arm64-src" -czf "${src_srv_root}/src-arm64.tar.gz" dep.txt
src_main_sha="$(sha256_of "${src_srv_root}/src-main.tar.gz")"
src_x64_sha="$(sha256_of "${src_srv_root}/src-x64.tar.gz")"
src_arm64_sha="$(sha256_of "${src_srv_root}/src-arm64.tar.gz")"

# Create a local dumb-HTTP git repository for CF08 / KF38.
git init -q "${tmp_root}/git-work"
printf 'GIT_SOURCE_OK\n' > "${tmp_root}/git-work/hello.txt"
git -C "${tmp_root}/git-work" config user.name "Fixture"
git -C "${tmp_root}/git-work" config user.email "fixture@example.com"
git -C "${tmp_root}/git-work" add hello.txt
git -C "${tmp_root}/git-work" commit -q -m "fixture git source"
git_rev="$(git -C "${tmp_root}/git-work" rev-parse HEAD)"
git clone -q --bare "${tmp_root}/git-work" "${src_srv_root}/fixture.git"
git --git-dir="${src_srv_root}/fixture.git" update-server-info

src_port_file="${tmp_root}/src.port"
python3 -I - "${src_srv_root}" "${src_port_file}" <<'PY' &
import http.server, os, sys
os.chdir(sys.argv[1])
class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, fmt, *args): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), QuietHandler)
open(sys.argv[2], "w").write(str(srv.server_address[1]))
srv.serve_forever()
PY
src_srv_pid=$!
wait_for_port_file "${src_port_file}" pid "${src_srv_pid}" 15
src_port="$(cat "${src_port_file}")"
src_container_host="$(container_loopback_host)"
# `inflexa-catalog prepare-recipes` runs natively on host so `127.0.0.1` always reaches the local HTTP server.
src_yaml_host="127.0.0.1"

kf38_recipes="${tmp_root}/kf38-recipes"
mkdir -p "${kf38_recipes}/dag-http-src" "${kf38_recipes}/dag-git-src"
cat > "${kf38_recipes}/dag-http-src/recipe.yaml" <<YAML
package:
  name: dag-http-src
  version: "1.0.0"

source:
  - url: http://${src_yaml_host}:${src_port}/src-main.tar.gz
    sha256: ${src_main_sha}
  - if: linux and x86_64
    then:
      - url: http://${src_yaml_host}:${src_port}/src-x64.tar.gz
        sha256: ${src_x64_sha}
        target_directory: .deps
  - if: linux and aarch64
    then:
      - url: http://${src_yaml_host}:${src_port}/src-arm64.tar.gz
        sha256: ${src_arm64_sha}
        target_directory: .deps

build:
  number: 0
  script:
  - test -f main.txt
  - test -f .deps/dep.txt
  - mkdir -p "\$PREFIX/share/dag-http-src"
  - cp main.txt .deps/dep.txt "\$PREFIX/share/dag-http-src/"

about:
  license: Apache-2.0
  summary: Fixture HTTP + Conditional source pre-cache test (KF38, CF17)
YAML

cat > "${kf38_recipes}/dag-git-src/recipe.yaml" <<YAML
package:
  name: dag-git-src
  version: "1.0.0"

source:
  - git: http://${src_container_host}:${src_port}/fixture.git
    rev: ${git_rev}

build:
  number: 0
  noarch: generic
  script:
  - test -f hello.txt
  - grep -q GIT_SOURCE_OK hello.txt
  - mkdir -p "\$PREFIX/share/dag-git-src"
  - cp hello.txt "\$PREFIX/share/dag-git-src/"

about:
  license: Apache-2.0
  summary: Fixture git source test proving /opt/build/bin/git (CF08, KF38)
YAML

kf38_out="${tmp_root}/kf38-out"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${kf38_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${kf38_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 2:2

test -f "${rattler_cache}/r-sources/${src_main_sha}.tar.gz"
if [[ "${native_platform}" == "linux-64" ]]; then
  test -f "${rattler_cache}/r-sources/${src_x64_sha}.tar.gz"
  test ! -e "${rattler_cache}/r-sources/${src_arm64_sha}.tar.gz"
else
  test -f "${rattler_cache}/r-sources/${src_arm64_sha}.tar.gz"
  test ! -e "${rattler_cache}/r-sources/${src_x64_sha}.tar.gz"
fi
grep -q "  ${native_platform}/dag-http-src-1.0.0-" "${kf38_out}/manifest.sha256"
grep -q '  noarch/dag-git-src-1.0.0-' "${kf38_out}/manifest.sha256"

# Stop the HTTP server and rebuild `dag-http-src` to prove `rattler-build` consumes
# `file:///cache/r-sources/` completely offline (KF38)!
kill "${src_srv_pid}" 2>/dev/null || true
wait "${src_srv_pid}" 2>/dev/null || true
src_srv_pid=""
kf38_offline_recipes="${tmp_root}/kf38-offline-recipes"
mkdir -p "${kf38_offline_recipes}"
cp -R "${kf38_recipes}/dag-http-src" "${kf38_offline_recipes}/"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${kf38_offline_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${tmp_root}/kf38-offline-out" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2
grep -q "  ${native_platform}/dag-http-src-1.0.0-" "${tmp_root}/kf38-offline-out/manifest.sha256"

# Empty recipe dir no-op + stale output cleanup (KF17c) + --plan missing empty dir (CF02) + cache preservation test (D2).
empty_recipes="${tmp_root}/empty-recipes"
empty_out="${tmp_root}/empty-out"
mkdir -p "${empty_recipes}" "${empty_out}/noarch"
printf 'stale' > "${empty_out}/noarch/stale-1.0-0.conda"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "${empty_recipes}" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${empty_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}"
test -f "${empty_out}/manifest.sha256"
test ! -s "${empty_out}/manifest.sha256"
grep -qx '\[\]' "${empty_out}/build-failures.json"
test ! -e "${empty_out}/noarch/stale-1.0-0.conda"
test -d "${rattler_cache}"

# CF02: build.sh --plan succeeds when plan.json lists zero targets even if --recipes-dir was dropped
# by actions/upload-artifact, and fails closed if a planned recipe is missing from --recipes-dir.
empty_plan_json="${tmp_root}/empty-plan.json"
printf '{"targets":{"linux-64":[],"linux-aarch64":[]}}\n' > "${empty_plan_json}"
bash "${SCRIPT_DIR}/build.sh" \
  --plan "${empty_plan_json}" \
  --recipes-dir "${tmp_root}/nonexistent-dropped-dir" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${other_platform}" \
  --output-dir "${empty_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}"
test -f "${empty_out}/manifest.sha256"
test ! -s "${empty_out}/manifest.sha256"
grep -qx '\[\]' "${empty_out}/build-failures.json"

if bash "${SCRIPT_DIR}/build.sh" \
  --plan "${plan_out}/plan.json" \
  --recipes-dir "${empty_recipes}" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${empty_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" 2>"${tmp_root}/cf02.err"; then
  echo "error: build.sh --plan with missing planned recipes unexpectedly succeeded" >&2
  exit 1
fi
grep -q "do not match plan.json" "${tmp_root}/cf02.err"

echo "=== [3/7] Offline runtime pre-upload package gate: positive + compiled-only without noarch (KF1) + negative SONAME + negative load-check (D3, Q2) ==="
pixi_cache="${tmp_root}/pixi-cache"
mkdir -p "${pixi_cache}"
build1_manifest_sha="$(sha256_of "${build1_out}/manifest.sha256")"

bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --packages-dir "${build1_out}" \
  --manifest "${build1_manifest_sha}:${build1_out}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --out-dir "${tmp_root}/gate-pkg-ok"

# An absent exceptions file stops the gate at its start, not after hours of builds.
if bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${tmp_root}/absent-rows.toml" \
  --packages-dir "${build1_out}" \
  --manifest "${build1_manifest_sha}:${build1_out}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} >"${tmp_root}/absent-rows.log" 2>&1; then
  echo "error: gate.sh passed without its exceptions file" >&2
  exit 1
fi
grep -q "absent-rows.toml.*No such file" "${tmp_root}/absent-rows.log"
grep -qF "gate.sh packages: these checks have no result: check-links build-paths elf-audit load-check" "${tmp_root}/absent-rows.log"

# CF44 / C301 Point 2 proof: local built `.conda` archives MUST stage only in ephemeral
# run-archives, NEVER inside persistent `${pixi_cache}/conda/`.
while IFS= read -r line; do
  [[ -z "${line}" ]] && continue
  b_sha="$(awk '{print $1}' <<<"${line}")"
  if [[ -e "${pixi_cache}/conda/${b_sha}.conda" ]]; then
    echo "error: CF44/C301 violation: built archive ${b_sha}.conda persisted in ${pixi_cache}/conda/" >&2
    exit 1
  fi
done < "${build1_out}/manifest.sha256"

# KF29 / KF50 negative CF04 test: `check-local-lock` rejects tampered digest or non-local channel URL.
cf04_dir="${tmp_root}/cf04-neg"
mkdir -p "${cf04_dir}/chan/noarch"
cf04_arc_rel="$(grep '  noarch/dag-mid-1.0.0-' "${build1_out}/manifest.sha256" | awk '{print $2}')"
cf04_arc_sha="$(grep '  noarch/dag-mid-1.0.0-' "${build1_out}/manifest.sha256" | awk '{print $1}')"
cf04_arc_fn="${cf04_arc_rel#*/}"
cp -- "${build1_out}/${cf04_arc_rel}" "${cf04_dir}/chan/noarch/${cf04_arc_fn}"
printf 'noarch\t%s\tdag-mid\t1.0.0\t0\t%s\n' "${cf04_arc_fn}" "${cf04_arc_sha}" > "${cf04_dir}/specs.tsv"
cat > "${cf04_dir}/bad-sha.lock" <<EOF
version: 6
environments:
  default:
    channels:
    - url: file:///local-pkgs
    packages:
      ${native_platform}:
      - conda: file:///local-pkgs/noarch/${cf04_arc_fn}
packages:
- conda: file:///local-pkgs/noarch/${cf04_arc_fn}
  subdir: noarch
  sha256: ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff
EOF
if "${inflexa_catalog_bin}" check-local-lock \
  --lock "${cf04_dir}/bad-sha.lock" \
  --specs "${cf04_dir}/specs.tsv" \
  --platform "${native_platform}" \
  --local-channel "${cf04_dir}/chan" 2>"${cf04_dir}/bad-sha.err"; then
  echo "error: CF04 negative check-local-lock unexpectedly passed on tampered sha256" >&2
  exit 1
fi
grep -q "sha256 mismatch" "${cf04_dir}/bad-sha.err"

# KF1 regression test: gate a compiled-only packages directory lacking `noarch/` and lacking
# pre-built `repodata.json` (indexed solely via `scripts/index-channel.sh fs`).
compiled_only_dir="${tmp_root}/compiled-only-gate"
mkdir -p "${compiled_only_dir}/${native_platform}"
cp -- "${build1_out}/${native_platform}"/dag-base-*.conda "${compiled_only_dir}/${native_platform}/"
python3 -I - "${compiled_only_dir}" "${native_platform}" <<'PY'
import hashlib, sys
from pathlib import Path

root = Path(sys.argv[1])
plat = sys.argv[2]
lines = []
for p in sorted((root / plat).glob("*.conda")):
    sha = hashlib.sha256(p.read_bytes()).hexdigest()
    lines.append(f"{sha}  {plat}/{p.name}")
(root / "manifest.sha256").write_text("\n".join(lines) + "\n", encoding="utf-8")
PY
compiled_only_sha="$(sha256_of "${compiled_only_dir}/manifest.sha256")"
test ! -d "${compiled_only_dir}/noarch"
bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --packages-dir "${compiled_only_dir}" \
  --manifest "${compiled_only_sha}:${compiled_only_dir}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --out-dir "${tmp_root}/gate-compiled-only-ok"

# A package that needs another openssl than the runtime holds builds, and the gate must refuse it.
run_conflict_recipes="${tmp_root}/run-conflict-recipes"
run_conflict_out="${tmp_root}/run-conflict-out"
mkdir -p "${run_conflict_recipes}"
cp -R "${pc_recipes}/pc-run-conflict" "${run_conflict_recipes}/"
kg_build "$(stage_recipes "${run_conflict_recipes}")" "${run_conflict_out}" "${tmp_root}/run-conflict-build.log" \
  --noarch-build-platform "${native_platform}" || { cat "${tmp_root}/run-conflict-build.log" >&2; exit 1; }
if bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --packages-dir "${run_conflict_out}" \
  --manifest "$(sha256_of "${run_conflict_out}/manifest.sha256"):${run_conflict_out}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} >"${tmp_root}/run-conflict.log" 2>&1; then
  echo "error: the gate passed a package that the runtime cannot install" >&2
  exit 1
fi
grep -q "strict channel priority" "${tmp_root}/run-conflict.log" || { cat "${tmp_root}/run-conflict.log" >&2; exit 1; }

# The channel has `dag-base` 1.0.0 and 2.0.0, and `dag-mid`, which needs 1.0.0. A new package that needs
# `dag-mid` and `dag-base` 2.0.0 builds, and the gate must refuse it.
old_conflict_recipes="${tmp_root}/old-conflict-recipes"
old_conflict_out="${tmp_root}/old-conflict-out"
old_conflict_chan="${tmp_root}/old-conflict-channel"
mkdir -p "${old_conflict_recipes}" "${old_conflict_chan}/noarch" "${old_conflict_chan}/${native_platform}"
pc_recipe dag-base "-" "-" arch
sed 's/version: "1.0.0"/version: "2.0.0"/' "${pc_recipes}/dag-base/recipe.yaml" > "${tmp_root}/dag-base-2.yaml"
mv -- "${tmp_root}/dag-base-2.yaml" "${pc_recipes}/dag-base/recipe.yaml"
pc_recipe pc-old-conflict "-" $'dag-mid ==1.0.0\n  - dag-base >=2'
mv -- "${pc_recipes}/dag-base" "${pc_recipes}/pc-old-conflict" "${old_conflict_recipes}/"
kg_build "$(stage_recipes "${old_conflict_recipes}")" "${old_conflict_out}" "${tmp_root}/old-conflict-build.log" \
  --noarch-build-platform "${native_platform}" || { cat "${tmp_root}/old-conflict-build.log" >&2; exit 1; }
cp -- "${build1_out}"/noarch/dag-mid-1.0.0-*.conda "${old_conflict_chan}/noarch/"
cp -- "${build1_out}/${native_platform}"/dag-base-1.0.0-*.conda "${old_conflict_chan}/${native_platform}/"
mv -- "${old_conflict_out}/${native_platform}"/dag-base-2.0.0-*.conda "${old_conflict_chan}/${native_platform}/"
run_index_channel_fs "${rattler_index_bin}" "${old_conflict_chan}" "${runtime_image}"
grep '  noarch/pc-old-conflict-' "${old_conflict_out}/manifest.sha256" > "${tmp_root}/old-conflict.sha256"
if bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --packages-dir "${old_conflict_out}" \
  --manifest "$(sha256_of "${tmp_root}/old-conflict.sha256"):${tmp_root}/old-conflict.sha256" \
  --platform "${native_platform}" \
  --channel "file://${old_conflict_chan}" \
  --cache-dir "${pixi_cache}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} >"${tmp_root}/old-conflict.log" 2>&1; then
  echo "error: the gate passed a new package that conflicts with an old one" >&2
  exit 1
fi
# The message names the old package only when each requirement alone has a candidate.
grep -q "dag-mid 1.0.0 would require" "${tmp_root}/old-conflict.log" || { cat "${tmp_root}/old-conflict.log" >&2; exit 1; }

# KF33 / C293 Rule 4 kernel test: multi-hop relative symlink chain (`a/b/sub -> ../..`,
# `a/b/escape -> sub/../../etc/passwd`) MUST be caught by `check-links.py` inside the real
# Linux container kernel!
kf33_pref="${tmp_root}/kf33-prefix"
kf33_cache="${tmp_root}/kf33-cache"
mkdir -p "${kf33_pref}/a/b" "${kf33_cache}/evil-1.0-0/a/b"
chmod 0755 "${kf33_pref}" "${kf33_pref}/a" "${kf33_pref}/a/b" \
  "${kf33_cache}" "${kf33_cache}/evil-1.0-0" "${kf33_cache}/evil-1.0-0/a" "${kf33_cache}/evil-1.0-0/a/b"
ln -s ../.. "${kf33_cache}/evil-1.0-0/a/b/sub"
ln -s sub/../../../etc/passwd "${kf33_cache}/evil-1.0-0/a/b/escape"
ln -s /pkg-cache/evil-1.0-0/a/b/escape "${kf33_pref}/a/b/escape"

# The self-hosted builders leave the predefined TARGETARCH empty at a FROM interpolation.
# A `docker` that blanks it must still build the base-catalog stage.
blank_arch_dir="${tmp_root}/blank-targetarch"
mkdir -p "${blank_arch_dir}"
cat > "${blank_arch_dir}/docker" <<EOF
#!/usr/bin/env bash
if [[ "\${1:-}" == build ]]; then shift; exec "$(command -v docker)" build --build-arg TARGETARCH= "\$@"; fi
exec "$(command -v docker)" "\$@"
EOF
chmod 0755 "${blank_arch_dir}/docker"
PATH="${blank_arch_dir}:${PATH}" ensure_base_catalog_image "inflexa-base-catalog:blank-targetarch"
docker image rm inflexa-base-catalog:blank-targetarch >/dev/null

ensure_base_catalog_image "${DEFAULT_BASE_CATALOG_IMAGE}"
if docker run --rm \
  --network none --user 1000:1000 --cap-drop ALL --security-opt no-new-privileges --read-only \
  -v "${SCRIPT_DIR}/check-links.py:/gate-in/check-links.py:ro" \
  -v "${kf33_cache}:/pkg-cache:ro" \
  -v "${kf33_pref}:/opt/env:ro" \
  "${DEFAULT_BASE_CATALOG_IMAGE}" \
  python3 -I /gate-in/check-links.py --json --prefix /opt/env --pkg-cache /pkg-cache \
  >"${tmp_root}/kf33.out" 2>"${tmp_root}/kf33.err"; then
  echo "error: KF33 multi-hop symlink escape unexpectedly passed check-links.py in Linux kernel" >&2
  exit 1
fi
grep -q "symlink-escape" "${tmp_root}/kf33.err"

# Negative checks: `bin/bad-soname` needs the absent `libabsent_gate.so.9`, and `bin/badload` prints an error of
# the loader. The R object `folder` of `r-fixture` holds the folder of its build. One run must show the
# failures of the three checks, and must not accept a row for a package that we build.
bad_checks_recipes="${tmp_root}/bad-checks-recipes"
bad_checks_out="${tmp_root}/bad-checks-out"
mkdir -p "${bad_checks_recipes}/dag-bad-soname" "${bad_checks_recipes}/dag-bad-load" "${bad_checks_recipes}/r-fixture"
cat > "${bad_checks_recipes}/dag-bad-soname/recipe.yaml" <<'YAML'
package:
  name: dag-bad-soname
  version: "1.0.0"

build:
  number: 0
  dynamic_linking:
    binary_relocation: false
    missing_dso_allowlist:
    - "*"
  script:
  - mkdir -p "$PREFIX/bin"
  - |
    cat > main.c <<'EOF'
    int main(void) { return 0; }
    EOF
    /opt/build/bin/cc main.c -o "$PREFIX/bin/bad-soname"
    /opt/build/bin/patchelf --remove-rpath "$PREFIX/bin/bad-soname"
    /opt/build/bin/patchelf --add-needed libabsent_gate.so.9 "$PREFIX/bin/bad-soname"

about:
  license: Apache-2.0
  summary: Fixture broken SONAME package
YAML
cat > "${bad_checks_recipes}/dag-bad-load/recipe.yaml" <<'YAML'
package:
  name: dag-bad-load
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - mkdir -p "$PREFIX/bin"
  - |
    cat > "$PREFIX/bin/badload" <<'EOF'
    #!/bin/sh
    echo "badload: error while loading shared libraries: libbroken_load.so.1: cannot open shared object file" >&2
    exit 127
    EOF
    chmod 0755 "$PREFIX/bin/badload"

about:
  license: Apache-2.0
  summary: Fixture broken load-check package
YAML
cat > "${bad_checks_recipes}/r-fixture/recipe.yaml" <<'YAML'
package:
  name: r-fixture
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - |
    mkdir -p fixture/R
    cat > fixture/DESCRIPTION <<'EOF'
    Package: fixture
    Version: 1.0.0
    Title: Fixture
    Description: Fixture.
    License: Apache-2.0
    EOF
    echo 'export(folder)' > fixture/NAMESPACE
    echo 'folder <- R.home()' > fixture/R/folder.R
    R CMD INSTALL --library="$PREFIX/lib/R/library" fixture

requirements:
  host:
  - r-base
  run:
  - r-base

about:
  license: Apache-2.0
  summary: Fixture R package with a path of its build
YAML

kg_build "$(stage_recipes "${bad_checks_recipes}")" "${bad_checks_out}" "${tmp_root}/bad-checks-build.log" \
  --noarch-build-platform "${native_platform}" || { cat "${tmp_root}/bad-checks-build.log" >&2; exit 1; }

bad_checks_rows="${tmp_root}/bad-checks-rows.toml"
cat > "${bad_checks_rows}" <<EOF
[[exception]]
check = "elf-audit"
platform = "${native_platform}"
prefix = "/opt/env"
package = "dag-bad-soname"
file = "bin/bad-soname"
failure = "unresolved DT_NEEDED \`libabsent_gate.so.9\` (not found in prefix RPATH/RUNPATH or glibc floor)"
reason = "Fixture"

[[exception]]
check = "load-check"
platform = "${native_platform}"
prefix = "/opt/env"
package = "dag-bad-load"
file = "bin/badload"
failure = "Fixture"
reason = "Fixture"
EOF
docker_log_dir="${tmp_root}/docker-log"
mkdir -p "${docker_log_dir}"
cat > "${docker_log_dir}/docker" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" >> "${docker_log_dir}/args"
exec "$(command -v docker)" "\$@"
EOF
chmod 0755 "${docker_log_dir}/docker"
if PATH="${docker_log_dir}:${PATH}" bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${bad_checks_rows}" \
  --packages-dir "${bad_checks_out}" \
  --manifest "$(sha256_of "${bad_checks_out}/manifest.sha256"):${bad_checks_out}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} >"${tmp_root}/bad-checks.log" 2>&1; then
  echo "error: three broken packages unexpectedly passed gate.sh packages" >&2
  exit 1
fi
for text in \
  "libabsent_gate.so.9" \
  "libbroken_load.so.1" \
  "lib/R/library/fixture/R/fixture.rdb: the object \`folder\` holds /out/bld/rattler-build_r-fixture_" \
  "the exception for \`dag-bad-soname\` is refused: we build the package of this file" \
  "the exception for \`dag-bad-load\` is refused: we build the package of this file" \
  "gate.sh packages: FAILED (${native_platform}, branch=local): build-paths elf-audit load-check"; do
  grep -qF -- "${text}" "${tmp_root}/bad-checks.log" || {
    cat "${tmp_root}/bad-checks.log" >&2
    echo "error: the gate did not print: ${text}" >&2
    exit 1
  }
done
if grep -q "these checks have no result" "${tmp_root}/bad-checks.log"; then
  cat "${tmp_root}/bad-checks.log" >&2
  exit 1
fi
grep -q -- "load-check --json --jobs 4 " "${docker_log_dir}/args"

echo "=== [4/7] Offline runtime catalog gate: conda + pure & native PyPI wheels + ldd Q6 + #33 10% bound (D4, D5, Q1, Q5, Q6, C288) ==="
# Create a local PyPI PEP 503 index serving:
#   1) pure wheel (`fixwheel-1.0.0-py3-none-any.whl`)
#   2) native wheel (`fixnative-1.0.0-cp312-cp312-manylinux_2_28_<arch>.whl`)
# Uses `shutil.make_archive(..., "zip", ...)` (zero `zipfile`, C293 Rule 1).
pypi_idx="${tmp_root}/local-pypi"
native_out="${tmp_root}/fixnative"
mkdir -p "${pypi_idx}/simple/fixwheel" "${pypi_idx}/simple/fixnative" "${pypi_idx}/files" "${native_out}"
# The toolchain has no `Python.h`, thus the file declares the part of the stable ABI that it uses.
cat > "${native_out}/native.c" <<'EOF'
struct module_def {
    long refcount;
    void *type, *init;
    long index;
    void *copy;
    const char *name, *doc;
    long size;
    void *methods, *slots, *traverse, *clear, *free;
};
static struct module_def def = {.refcount = 1, .name = "_native", .size = -1};

extern int dag_base_value(void);
extern void *PyModule_Create2(struct module_def *, int);

void *PyInit__native(void) {
    return dag_base_value() == 42 ? PyModule_Create2(&def, 1013) : 0;
}
EOF
# Without a search path of its own, the library finds `libdagbase.so.1` only through the `DT_RPATH`
# of `python`. The plugin has a row in the exceptions file.
docker run --rm \
  --network none \
  --user "$(caller_uid_gid)" \
  --cap-drop ALL \
  --security-opt no-new-privileges \
  -v "${native_out}:/work:rw" \
  --workdir /work \
  "${provisioner_image}" \
  /bin/bash -euo pipefail -c '
    export PATH=/opt/build/bin:/usr/bin:/bin
    cc -shared -fPIC native.c -o native.so
    patchelf --remove-rpath --add-needed libdagbase.so.1 native.so
    patchelf --replace-needed libdagbase.so.1 libabsent_plugin.so.1 --output plugin.so native.so
  '
python3 -I - "${pypi_idx}" "${native_out}" "${native_platform}" <<'PY'
import base64
import hashlib
import os
import shutil
import sys
import tempfile
from pathlib import Path

root = Path(sys.argv[1])
native_out = Path(sys.argv[2])
arch = {"linux-64": "x86_64", "linux-aarch64": "aarch64"}[sys.argv[3]]
files_dir = root / "files"

def pack_wheel_from_entries(out_whl: Path, entries: list[tuple[str, bytes, int]], dist_info: str) -> None:
    with tempfile.TemporaryDirectory() as td:
        stage = Path(td) / "stage"
        rec_lines = []
        for rel, data, mode in entries:
            p = stage / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
            os.chmod(p, mode)
            h = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
            rec_lines.append(f"{rel},sha256={h},{len(data)}")
        rec_lines.append(f"{dist_info}/RECORD,,")
        rec_path = stage / dist_info / "RECORD"
        rec_path.parent.mkdir(parents=True, exist_ok=True)
        rec_path.write_text("\n".join(rec_lines) + "\n", encoding="utf-8")
        os.chmod(rec_path, 0o644)
        base = Path(td) / "built"
        zip_path = Path(shutil.make_archive(str(base), "zip", root_dir=stage))
        shutil.move(str(zip_path), str(out_whl))

# 1) Pure Python wheel: fixwheel-1.0.0-py3-none-any.whl
whl_path = files_dir / "fixwheel-1.0.0-py3-none-any.whl"
meta = "Metadata-Version: 2.1\nName: fixwheel\nVersion: 1.0.0\n"
wheel_txt = "Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n"
mod_py = "VALUE = 123\n"
broken_py = "raise SystemExit('fixbroken: fixture')\n"
pack_wheel_from_entries(
    whl_path,
    [
        ("fixwheel/__init__.py", mod_py.encode(), 0o644),
        ("fixbroken.py", broken_py.encode(), 0o644),
        ("fixwheel-1.0.0.dist-info/METADATA", meta.encode(), 0o644),
        ("fixwheel-1.0.0.dist-info/WHEEL", wheel_txt.encode(), 0o644),
    ],
    "fixwheel-1.0.0.dist-info",
)
whl_sha = hashlib.sha256(whl_path.read_bytes()).hexdigest()

# 2) Native wheel: the import fails when `python` does not find `libdagbase.so.1`.
native_tag = f"cp312-cp312-manylinux_2_28_{arch}"
native_path = files_dir / f"fixnative-1.0.0-{native_tag}.whl"
native_meta = "Metadata-Version: 2.1\nName: fixnative\nVersion: 1.0.0\n"
native_wheel_txt = f"Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: false\nTag: {native_tag}\n"
pack_wheel_from_entries(
    native_path,
    [
        ("fixnative/__init__.py", b"from . import _native\n", 0o644),
        (f"fixnative/_native.cpython-312-{arch}-linux-gnu.so", (native_out / "native.so").read_bytes(), 0o755),
        ("fixnative/plugins/libfixplugin.so", (native_out / "plugin.so").read_bytes(), 0o755),
        ("fixnative-1.0.0.dist-info/METADATA", native_meta.encode(), 0o644),
        ("fixnative-1.0.0.dist-info/WHEEL", native_wheel_txt.encode(), 0o644),
    ],
    "fixnative-1.0.0.dist-info",
)
native_sha = hashlib.sha256(native_path.read_bytes()).hexdigest()

(root / "simple" / "index.html").write_text(
    '<!doctype html><a href="fixwheel/">fixwheel</a><a href="fixnative/">fixnative</a>\n',
    encoding="utf-8",
)
(root / "simple" / "fixwheel" / "index.html").write_text(
    f'<!doctype html><a href="../../files/{whl_path.name}#sha256={whl_sha}">{whl_path.name}</a>\n',
    encoding="utf-8",
)
(root / "simple" / "fixnative" / "index.html").write_text(
    f'<!doctype html><a href="../../files/{native_path.name}#sha256={native_sha}">{native_path.name}</a>\n',
    encoding="utf-8",
)
PY

# Serve both the local PyPI index and local fixture conda channel on loopback during
# `pixi lock` + `gate.sh catalog` hydration (the runtime gate itself runs `--network none`!).
mkdir -p "${pypi_idx}/conda-channel"
cp -R "${build1_out}/noarch" "${build1_out}/${native_platform}" "${pypi_idx}/conda-channel/"
pypi_port_file="${tmp_root}/pypi.port"
python3 -I - "${pypi_idx}" "${pypi_port_file}" <<'PY' &
import http.server, os, sys
os.chdir(sys.argv[1])
class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, fmt, *args): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), QuietHandler)
open(sys.argv[2], "w").write(str(srv.server_address[1]))
srv.serve_forever()
PY
pypi_srv_pid=$!
wait_for_port_file "${pypi_port_file}" pid "${pypi_srv_pid}" 15
pypi_port="$(cat "${pypi_port_file}")"

cat_work="${tmp_root}/fixture-catalog"
mkdir -p "${cat_work}"
cat_http_host="$(container_loopback_host):${pypi_port}"

cat > "${cat_work}/pixi.toml" <<EOF
[workspace]
name = "fixture-catalog"
channels = ["http://${cat_http_host}/conda-channel", "conda-forge"]
platforms = ["${native_platform}"]
channel-priority = "strict"

[pypi-options]
extra-index-urls = ["http://${cat_http_host}/simple"]

[dependencies]
python = "3.12.*"
xorg-libx11 = "*"
dag-top = "==1.0.0"

[pypi-dependencies]
fixwheel = "==1.0.0"
fixnative = "==1.0.0"

[feature.tools.dependencies]
dag-base = "==1.0.0"

[environments]
default = { solve-group = "default" }
tools = { features = ["tools"], no-default-feature = true }
EOF

ephemeral_lock_cache="${tmp_root}/ephemeral-lock-cache"
mkdir -p "${ephemeral_lock_cache}"
set_docker_loopback_args
if use_host_pixi; then
  PIXI_CACHE_DIR="${ephemeral_lock_cache}" RATTLER_CACHE_DIR="${ephemeral_lock_cache}" \
    pixi lock --no-config --pypi-keyring-provider disabled --no-progress \
      --manifest-path "${cat_work}/pixi.toml"
else
  docker run --rm \
    --user "$(caller_uid_gid)" \
    --cap-drop ALL \
    --security-opt no-new-privileges \
    "${DOCKER_LOOPBACK_ARGS[@]}" \
    -e PIXI_CACHE_DIR=/tmp/pixi-cache \
    -e RATTLER_CACHE_DIR=/tmp/pixi-cache \
    -e HOME=/tmp/pixi-home \
    -v "${cat_work}:/work:rw" \
    -v "${ephemeral_lock_cache}:/tmp/pixi-cache:rw" \
    "${DEFAULT_PIXI_IMAGE}" \
    /bin/sh -eu -c '
      mkdir -p /tmp/pixi-home
      pixi lock --no-config --pypi-keyring-provider disabled --no-progress --manifest-path /work/pixi.toml
    '
fi

if [[ "$(uname -s)" != "Linux" ]]; then
  sed "s|http://host\.docker\.internal:${pypi_port}|http://127.0.0.1:${pypi_port}|g" \
    "${cat_work}/pixi.lock" > "${cat_work}/pixi.lock.host"
  mv "${cat_work}/pixi.lock.host" "${cat_work}/pixi.lock"
fi

# KF56 / CF54 proof: rewrite `fixwheel` to a local `file://` URL while keeping `fixnative` on HTTP,
# so `gate.sh catalog` simultaneously exercises BOTH stores (`run-archives` via `/run-archives:ro`
# and `cache` via `/cache:ro`) and NEVER persists the local `file://` wheel into `${pixi_cache}/pypi/`!
local_wheel_sha="$(sha256_of "${pypi_idx}/files/fixwheel-1.0.0-py3-none-any.whl")"
http_wheel_sha="$(sha256_of "${pypi_idx}/files/fixnative-1.0.0-"*.whl)"
rm -f -- "${pixi_cache}/pypi/${local_wheel_sha}.whl"
sed "s|http://127\.0\.0\.1:${pypi_port}/files/fixwheel-|file://${pypi_idx}/files/fixwheel-|g" \
  "${cat_work}/pixi.lock" > "${cat_work}/pixi.lock.loc"
mv "${cat_work}/pixi.lock.loc" "${cat_work}/pixi.lock"
grep -qF "file://${pypi_idx}/files/fixwheel-" "${cat_work}/pixi.lock"

# CF16 proof: remove `conda-channel` from the HTTP server AND clear `pixi_cache/conda` for our
# freshly built archives so `gate.sh catalog` MUST resolve `dag-base`/`dag-mid`/`dag-top`
# strictly from the verified `--packages-dir` + `--manifest` handoff (never from HTTP)!
rm -rf -- "${pypi_idx}/conda-channel"
while IFS= read -r line; do
  [[ -z "${line}" ]] && continue
  rm -f -- "${pixi_cache}/conda/$(awk '{print $1}' <<<"${line}").conda"
done < "${build1_out}/manifest.sha256"

catalog_rows="${tmp_root}/catalog-rows.toml"
cat > "${catalog_rows}" <<EOF
[[exception]]
check = "elf-audit"
platform = "${native_platform}"
prefix = "/opt/env"
package = "fixnative"
file = "lib/python3.12/site-packages/fixnative/plugins/libfixplugin.so"
failure = "unresolved DT_NEEDED \`libabsent_plugin.so.1\` (not found in prefix RPATH/RUNPATH or glibc floor)"
reason = "Fixture"

[[exception]]
check = "load-check"
platform = "${native_platform}"
prefix = "/opt/env"
package = "fixwheel"
file = "lib/python3.12/site-packages/fixbroken.py"
failure = "exited with status 1: fixbroken: fixture"
reason = "Fixture"
EOF

# Run 1: takes the local `file://` `fixwheel` from `/run-archives:ro` (KF56/CF54) and the HTTP `fixnative`
# from `/cache:ro`, and checks links/ELF/ldd/load-check.
bash "${SCRIPT_DIR}/gate.sh" catalog \
  --lock "${cat_work}/pixi.lock" \
  --exceptions "${catalog_rows}" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --packages-dir "${build1_out}" \
  --built-channel "http://127.0.0.1:${pypi_port}/conda-channel" \
  --manifest "${build1_manifest_sha}:${build1_out}/manifest.sha256" \
  --runtime-image "${runtime_image}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --out-dir "${tmp_root}/gate-catalog-ok"

# C288 A1 + C295 + CF44 / C301 Point 2 + KF56/CF54 proof: persistent cache holds verified downloaded
# archives ONLY (zero extracted `pkgs/` or `uv-cache/` trees, zero `built-wheels/`, zero
# `built-conda/`, zero `tools/`, zero local `file://` wheels, and ZERO handed-off built `.conda`
# archives persisted in `${pixi_cache}/`!).
test ! -d "${pixi_cache}/pkgs"
test ! -d "${pixi_cache}/uv-cache"
test ! -d "${pixi_cache}/built-wheels"
test ! -d "${pixi_cache}/built-conda"
test ! -d "${pixi_cache}/tools"
test -d "${pixi_cache}/conda"
test -d "${pixi_cache}/pypi"
test -f "${pixi_cache}/pypi/${http_wheel_sha}.whl"
test ! -e "${pixi_cache}/pypi/${local_wheel_sha}.whl"
while IFS= read -r line; do
  [[ -z "${line}" ]] && continue
  b_sha="$(awk '{print $1}' <<<"${line}")"
  if [[ -e "${pixi_cache}/conda/${b_sha}.conda" ]]; then
    echo "error: CF44/C301 violation: handed-off built archive ${b_sha}.conda persisted in ${pixi_cache}/conda/" >&2
    exit 1
  fi
done < "${build1_out}/manifest.sha256"

# Negative >10% #33 copied-share test (Q5): package whose #33 copied executable is >50% of prefix MUST fail!
big_exe_recipes="${tmp_root}/big-exe-recipes"
big_exe_out="${tmp_root}/big-exe-out"
mkdir -p "${big_exe_recipes}/dag-big-exe"
cat > "${big_exe_recipes}/dag-big-exe/recipe.yaml" <<'YAML'
package:
  name: dag-big-exe
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - mkdir -p "$PREFIX/bin"
  - |
    {
      printf '#!/bin/sh\nexit 0\n#'
      dd if=/dev/zero bs=1024 count=256 2>/dev/null | tr '\0' 'X'
      printf '\n'
    } > "$PREFIX/bin/huge-script"
    chmod 0755 "$PREFIX/bin/huge-script"

about:
  license: Apache-2.0
  summary: Fixture >10% #33 copied executable share
YAML

bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${big_exe_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${big_exe_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2

mkdir -p "${pypi_idx}/big-exe-channel"
cp -R "${big_exe_out}/noarch" "${pypi_idx}/big-exe-channel/"

big_cat="${tmp_root}/big-exe-catalog"
mkdir -p "${big_cat}"
cat > "${big_cat}/pixi.toml" <<EOF
[workspace]
name = "big-exe-catalog"
channels = ["http://${cat_http_host}/big-exe-channel"]
platforms = ["${native_platform}"]
channel-priority = "strict"

[dependencies]
dag-big-exe = "==1.0.0"
EOF

if use_host_pixi; then
  PIXI_CACHE_DIR="${ephemeral_lock_cache}" RATTLER_CACHE_DIR="${ephemeral_lock_cache}" \
    pixi lock --no-config --pypi-keyring-provider disabled --no-progress \
      --manifest-path "${big_cat}/pixi.toml"
else
  docker run --rm \
    --user "$(caller_uid_gid)" \
    --cap-drop ALL \
    --security-opt no-new-privileges \
    "${DOCKER_LOOPBACK_ARGS[@]}" \
    -e PIXI_CACHE_DIR=/tmp/pixi-cache -e RATTLER_CACHE_DIR=/tmp/pixi-cache -e HOME=/tmp/pixi-home \
    -v "${big_cat}:/work:rw" -v "${ephemeral_lock_cache}:/tmp/pixi-cache:rw" \
    "${DEFAULT_PIXI_IMAGE}" \
    /bin/sh -eu -c '
      mkdir -p /tmp/pixi-home
      pixi lock --no-config --pypi-keyring-provider disabled --no-progress --manifest-path /work/pixi.toml
    '
fi

if [[ "$(uname -s)" != "Linux" ]]; then
  sed "s|http://host\.docker\.internal:${pypi_port}|http://127.0.0.1:${pypi_port}|g" \
    "${big_cat}/pixi.lock" > "${big_cat}/pixi.lock.host"
  mv "${big_cat}/pixi.lock.host" "${big_cat}/pixi.lock"
fi

# The container of `elf-audit` stops in this run. `load-check` does not need its result, and `ldd` does.
killed_audit_dir="${tmp_root}/killed-audit"
mkdir -p "${killed_audit_dir}"
cat > "${killed_audit_dir}/docker" <<EOF
#!/usr/bin/env bash
if [[ " \$* " == *" elf-audit --json "* ]]; then exit 137; fi
exec "$(command -v docker)" "\$@"
EOF
chmod 0755 "${killed_audit_dir}/docker"
if PATH="${killed_audit_dir}:${PATH}" bash "${SCRIPT_DIR}/gate.sh" catalog \
  --lock "${big_cat}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --env default \
  --runtime-image "${runtime_image}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --out-dir "${tmp_root}/gate-big-exe" >"${tmp_root}/big-exe.log" 2>&1; then
  echo "error: >10% #33 copied executable share unexpectedly passed gate.sh catalog" >&2
  exit 1
fi
for text in \
  "exceeds 10%" \
  "gate.sh catalog: FAILED (${native_platform}, branch=local): materialize-default elf-audit" \
  "gate.sh catalog: these checks have no result: ldd"; do
  grep -qF -- "${text}" "${tmp_root}/big-exe.log" || {
    cat "${tmp_root}/big-exe.log" >&2
    echo "error: the gate did not print: ${text}" >&2
    exit 1
  }
done
"${inflexa_catalog_bin}" check-gate-json --kind load-check --path "${tmp_root}/gate-big-exe/load-check.json"

# KF48 / KF59 negative test: `gate.sh catalog` MUST exit immediately when `check-links.py` fails,
# BEFORE running `elf-audit`, `ldd`, or `load-check` (none of their JSON reports may be created).
bad_link_recipes="${tmp_root}/bad-link-recipes"
bad_link_out="${tmp_root}/bad-link-out"
mkdir -p "${bad_link_recipes}/dag-bad-link"
cat > "${bad_link_recipes}/dag-bad-link/recipe.yaml" <<'YAML'
package:
  name: dag-bad-link
  version: "1.0.0"

build:
  number: 0
  script:
  - mkdir -p "$PREFIX/share/dag-bad-link"
  - echo "ok" > "$PREFIX/share/dag-bad-link/ok.txt"
  - ln -s does-not-exist "$PREFIX/share/dag-bad-link/dangling"

about:
  license: Apache-2.0
  summary: Fixture dangling symlink to verify gate.sh catalog check-links immediate abort (KF48/KF59)
YAML

bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${bad_link_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${bad_link_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2

mkdir -p "${pypi_idx}/bad-link-channel"
cp -R "${bad_link_out}/noarch" "${bad_link_out}/${native_platform}" "${pypi_idx}/bad-link-channel/"
bad_link_cat="${tmp_root}/bad-link-catalog"
mkdir -p "${bad_link_cat}"
cat > "${bad_link_cat}/pixi.toml" <<EOF
[workspace]
name = "bad-link-catalog"
channels = ["http://${cat_http_host}/bad-link-channel"]
platforms = ["${native_platform}"]
channel-priority = "strict"

[dependencies]
dag-bad-link = "==1.0.0"
EOF

if use_host_pixi; then
  PIXI_CACHE_DIR="${ephemeral_lock_cache}" RATTLER_CACHE_DIR="${ephemeral_lock_cache}" \
    pixi lock --no-config --pypi-keyring-provider disabled --no-progress \
      --manifest-path "${bad_link_cat}/pixi.toml"
else
  docker run --rm \
    --user "$(caller_uid_gid)" \
    --cap-drop ALL \
    --security-opt no-new-privileges \
    "${DOCKER_LOOPBACK_ARGS[@]}" \
    -e PIXI_CACHE_DIR=/tmp/pixi-cache -e RATTLER_CACHE_DIR=/tmp/pixi-cache -e HOME=/tmp/pixi-home \
    -v "${bad_link_cat}:/work:rw" -v "${ephemeral_lock_cache}:/tmp/pixi-cache:rw" \
    "${DEFAULT_PIXI_IMAGE}" \
    /bin/sh -eu -c '
      mkdir -p /tmp/pixi-home
      pixi lock --no-config --pypi-keyring-provider disabled --no-progress --manifest-path /work/pixi.toml
    '
fi

if [[ "$(uname -s)" != "Linux" ]]; then
  sed "s|http://host\.docker\.internal:${pypi_port}|http://127.0.0.1:${pypi_port}|g" \
    "${bad_link_cat}/pixi.lock" > "${bad_link_cat}/pixi.lock.host"
  mv "${bad_link_cat}/pixi.lock.host" "${bad_link_cat}/pixi.lock"
fi

bad_link_gate_out="${tmp_root}/gate-bad-link"
if bash "${SCRIPT_DIR}/gate.sh" catalog \
  --lock "${bad_link_cat}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --env default \
  --runtime-image "${runtime_image}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --out-dir "${bad_link_gate_out}" >"${tmp_root}/bad-link-gate.log" 2>&1; then
  echo "error: dangling symlink unexpectedly passed gate.sh catalog" >&2
  exit 1
fi
test -f "${bad_link_gate_out}/check-links.json"
grep -q '"ok": false' "${bad_link_gate_out}/check-links.json"
test ! -e "${bad_link_gate_out}/elf-audit.json"
test ! -e "${bad_link_gate_out}/compare-ldd.json"
test ! -e "${bad_link_gate_out}/load-check.json"
grep -qF "gate.sh catalog: FAILED (${native_platform}, branch=local): check-links" "${tmp_root}/bad-link-gate.log"
grep -qF "gate.sh catalog: these checks have no result: elf-audit load-check ldd" "${tmp_root}/bad-link-gate.log"

if bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --packages-dir "${bad_link_out}" \
  --manifest "$(sha256_of "${bad_link_out}/manifest.sha256"):${bad_link_out}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} >"${tmp_root}/bad-link-packages.log" 2>&1; then
  echo "error: dangling symlink unexpectedly passed gate.sh packages" >&2
  exit 1
fi
grep -qF "gate.sh packages: FAILED (${native_platform}, branch=local): check-links" "${tmp_root}/bad-link-packages.log" \
  && grep -qF "gate.sh packages: these checks have no result: build-paths elf-audit load-check" "${tmp_root}/bad-link-packages.log" \
  || { cat "${tmp_root}/bad-link-packages.log" >&2; exit 1; }

kill "${pypi_srv_pid}" 2>/dev/null || true
wait "${pypi_srv_pid}" 2>/dev/null || true
pypi_srv_pid=""

# Verify compare-ldd.json caught Q6 inherited-rpath on BOTH libdagmid.so.1 AND its symlink alias
# libdagmid.so (KF2), compared executables as well (TF2), elf-audit.json emitted `elf_files` (KF48),
# check-links.json passed (Rule 4), and zero divergences!
python3 -I - "${tmp_root}/gate-catalog-ok/compare-ldd.json" "${tmp_root}/gate-catalog-ok/check-links.json" "${tmp_root}/gate-catalog-ok/elf-audit.json" "${tmp_root}/gate-catalog-ok/materialize-default.json" "${tmp_root}/gate-catalog-ok/materialize-tools.json" <<'PY'
import json, sys
from pathlib import Path

cmp_doc = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
assert cmp_doc["ok"] is True, cmp_doc
assert cmp_doc["divergences"] == [], cmp_doc
assert cmp_doc["executables_compared"] > 0, cmp_doc
inherited_files = sorted(
    d["file"]
    for d in cmp_doc["differences"]
    if d["kind"] == "inherited-rpath" and d["soname"] == "libdagpriv.so.1"
)
assert "lib/libdagmid.so.1" in inherited_files and "lib/libdagmid.so" in inherited_files, (
    f"expected Q6/KF2 inherited-rpath reports for libdagmid.so.1 and alias libdagmid.so in {cmp_doc}"
)

cl_doc = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
assert cl_doc["ok"] is True and cl_doc["symlinks_checked"] > 0, cl_doc

ea_doc = json.loads(Path(sys.argv[3]).read_text(encoding="utf-8"))
assert ea_doc["schema"] == 1 and ea_doc["outcome"] == "passed", ea_doc
assert [f["file"] for p in ea_doc["prefixes"] for f in p["accepted"]] == [
    "lib/python3.12/site-packages/fixnative/plugins/libfixplugin.so"
], ea_doc
assert all(isinstance(p.get("elf_files"), list) and len(p["elf_files"]) >= p["elf_files_audited"] for p in ea_doc["prefixes"]), ea_doc
assert any(ef["file"] == "bin/dag-top" and ef["kind"] == "executable" and ef["dynamic"] is True for p in ea_doc["prefixes"] for ef in p["elf_files"]), ea_doc

for path_str in sys.argv[4:]:
    mat = json.loads(Path(path_str).read_text(encoding="utf-8"))
    assert mat["schema"] == 1 and mat["mode"] == "symlink", mat
    assert mat["copied_executable_bytes"] * 10 <= mat["prefix_bytes"], mat
PY

echo "=== [5/7] Start real MinIO + strict S3 ETag/path-style proxy & self-test (D12, C280) ==="
readonly TEST_BUCKET="inflexa-test-bucket"
readonly TEST_ACCESS_KEY="minioadmin"
readonly TEST_SECRET_KEY="minioadminsecret"

minio_cid="$(docker run -d \
  -p 127.0.0.1::9000 \
  -e "MINIO_ROOT_USER=${TEST_ACCESS_KEY}" \
  -e "MINIO_ROOT_PASSWORD=${TEST_SECRET_KEY}" \
  "${MINIO_IMAGE}" server /data)"

minio_port="$(docker port "${minio_cid}" 9000/tcp | head -n 1 | awk -F: '{print $NF}')"
minio_ready=0
for _ in $(seq 1 50); do
  if curl -fsS "http://127.0.0.1:${minio_port}/minio/health/live" >/dev/null 2>&1; then
    minio_ready=1
    break
  fi
  sleep 0.2
done
if [[ "${minio_ready}" != "1" ]]; then
  echo "error: MinIO failed to become healthy within 10s:" >&2
  docker logs "${minio_cid}" >&2 || true
  exit 1
fi

# Create bucket with anonymous read-only (download) policy via SigV4 PUT (no mc dependency needed).
python3 -I - "http://127.0.0.1:${minio_port}" "${TEST_BUCKET}" "${TEST_ACCESS_KEY}" "${TEST_SECRET_KEY}" <<'PY'
import datetime, hashlib, hmac, json, sys, urllib.request, urllib.parse

endpoint, bucket, ak, sk = sys.argv[1:5]
parsed = urllib.parse.urlsplit(endpoint)
host = parsed.netloc

def sigv4_req(method: str, path: str, query: str = "", body: bytes = b"") -> int:
    now = datetime.datetime.now(datetime.timezone.utc)
    amz_date = now.strftime("%Y%m%dT%H%M%SZ")
    date_stamp = now.strftime("%Y%m%d")
    region = "auto"
    payload_hash = hashlib.sha256(body).hexdigest()
    canonical_headers = f"host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
    signed_headers = "host;x-amz-content-sha256;x-amz-date"
    canonical_req = f"{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    scope = f"{date_stamp}/{region}/s3/aws4_request"
    string_to_sign = f"AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{hashlib.sha256(canonical_req.encode()).hexdigest()}"
    def sign(key: bytes, msg: str) -> bytes:
        return hmac.new(key, msg.encode(), hashlib.sha256).digest()
    k_date = sign(f"AWS4{sk}".encode(), date_stamp)
    k_region = sign(k_date, region)
    k_service = sign(k_region, "s3")
    k_signing = sign(k_service, "aws4_request")
    sig = hmac.new(k_signing, string_to_sign.encode(), hashlib.sha256).hexdigest()
    auth = f"AWS4-HMAC-SHA256 Credential={ak}/{scope}, SignedHeaders={signed_headers}, Signature={sig}"
    url = f"{endpoint}{path}" + (f"?{query}" if query else "")
    req = urllib.request.Request(url, data=body if method in ("PUT", "POST") else None, method=method)
    req.add_header("x-amz-date", amz_date)
    req.add_header("x-amz-content-sha256", payload_hash)
    req.add_header("Authorization", auth)
    with urllib.request.urlopen(req, timeout=15) as resp:
        return resp.status

assert sigv4_req("PUT", f"/{bucket}") == 200
policy = json.dumps({
    "Version": "2012-10-17",
    "Statement": [{
        "Effect": "Allow",
        "Principal": {"AWS": ["*"]},
        "Action": ["s3:GetObject"],
        "Resource": [f"arn:aws:s3:::{bucket}/*"],
    }],
}).encode()
assert sigv4_req("PUT", f"/{bucket}", query="policy=", body=policy) in (200, 204)
PY

# write_sources <dir> <name>-<version>...: write a source for each package into <dir>, and its manifest to <dir>.sha256.
write_sources() {
  local dir="$1" name
  shift
  mkdir -p "${dir}"
  for name in "$@"; do
    echo "source of ${name}" > "${dir}/${name}.source.tar.gz"
    printf '%s  %s\n' "$(sha256_of "${dir}/${name}.source.tar.gz")" "${name}.source.tar.gz"
  done > "${dir}.sha256"
}
pub_sources="${tmp_root}/pub-sources"
write_sources "${pub_sources}" dag-base-1.0.0 dag-mid-1.0.0 dag-top-1.0.0 dag-inc.pkg-1.0.0 dag-repro-child-1.0.0
pub_source_args=(--sources-dir "${pub_sources}" --sources-manifest "$(sha256_of "${pub_sources}.sha256"):${pub_sources}.sha256")

# Helper to run publish.sh against MinIO + strict_s3_proxy on Linux natively or inside Linux container on macOS.
# The last value of a flag wins, thus a case can give other sources.
publish_secret_key="${TEST_SECRET_KEY}"
proxy_log="${tmp_root}/proxy.jsonl"
proxy_faults="${tmp_root}/proxy-faults"
proxy_port_file="${tmp_root}/proxy.port"
touch "${proxy_log}"
# A script that reads the `.curlrc` of its machine sends no request to the store.
curl_home="${tmp_root}/curl-home"
mkdir -- "${curl_home}"
echo 'proxy = "http://127.0.0.1:1"' > "${curl_home}/.curlrc"

if [[ "$(uname -s)" == "Linux" ]]; then
  python3 -I "${SCRIPT_DIR}/strict_s3_proxy.py" \
    --upstream "http://127.0.0.1:${minio_port}" \
    --bucket "${TEST_BUCKET}" \
    --log-file "${proxy_log}" \
    --faults-file "${proxy_faults}" \
    --port-file "${proxy_port_file}" &
  proxy_pid=$!
  wait_for_port_file "${proxy_port_file}" pid "${proxy_pid}" 15
  proxy_port="$(cat "${proxy_port_file}")"
  proxy_url="http://127.0.0.1:${proxy_port}"

  # run_store_script <script> [<option>...]
  run_store_script() {
    local script="$1"
    shift
    CURL_HOME="${curl_home}" \
    S3_ENDPOINT_URL="${proxy_url}" \
    R2_BUCKET="${TEST_BUCKET}" \
    S3_REGION="auto" \
    S3_ACCESS_KEY_ID="${TEST_ACCESS_KEY}" \
    S3_SECRET_ACCESS_KEY="${publish_secret_key}" \
      bash "${SCRIPT_DIR}/${script}" s3-local \
        --inflexa-catalog "${inflexa_catalog_linux_bin}" \
        --rattler-index "${rattler_index_bin}" \
        "$@"
  }
else
  # On macOS, run strict_s3_proxy.py inside a Linux container sharing MinIO's network namespace
  # so 127.0.0.1 reaches both MinIO (9000) and the proxy cleanly, and run Linux publish tools natively there!
  proxy_cid="$(docker run -d \
    --network "container:${minio_cid}" \
    -v "${SCRIPT_DIR}:/dag-ci:ro" \
    -v "${tmp_root}:${tmp_root}:rw" \
    "${PYTHON_SLIM_IMAGE}" \
    python3 -I /dag-ci/strict_s3_proxy.py \
      --upstream "http://127.0.0.1:9000" \
      --bucket "${TEST_BUCKET}" \
      --log-file "${proxy_log}" \
      --faults-file "${proxy_faults}" \
      --port-file "${proxy_port_file}")"
  wait_for_port_file "${proxy_port_file}" container "${proxy_cid}" 15
  proxy_port="$(cat "${proxy_port_file}")"
  proxy_url="http://127.0.0.1:${proxy_port}"

  run_store_script() {
    local script="$1"
    shift
    docker run --rm \
      --network "container:${minio_cid}" \
      -v "${SCRIPT_DIR}/..:/scripts:ro" \
      -v "${DAG_CI_REPO_ROOT}/takedowns.toml:/takedowns.toml:ro" \
      -v "${inflexa_catalog_linux_bin}:/usr/local/bin/inflexa-catalog:ro" \
      -v "${tmp_root}:${tmp_root}:rw" \
      -e "CURL_HOME=${curl_home}" \
      -e "S3_ENDPOINT_URL=${proxy_url}" \
      -e "R2_BUCKET=${TEST_BUCKET}" \
      -e "S3_REGION=auto" \
      -e "S3_ACCESS_KEY_ID=${TEST_ACCESS_KEY}" \
      -e "S3_SECRET_ACCESS_KEY=${publish_secret_key}" \
      "${CURL_IMAGE}" \
      bash "/scripts/dag-ci/${script}" s3-local \
        --inflexa-catalog /usr/local/bin/inflexa-catalog \
        --rattler-index "${rattler_index_bin}" \
        "$@"
  }
fi
run_publish_s3_local() {
  run_store_script publish.sh "${pub_source_args[@]}" "$@"
}

# Proxy live HTTP self-test (D12, KF29, CF13): send real HTTP requests through the running
# proxy and assert HTTP 400 on unconditional .conda PUT, unconditional repodata PUT, wildcard
# `If-Match: *` repodata PUT (CF13), and virtual-host Host header!
: > "${proxy_log}"
proxy_http_check='
import http.client, json, sys
from pathlib import Path
port, bucket, log_path = int(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
cases = [
    ("PUT", f"/{bucket}/noarch/a-1-0.conda", {"Host": f"127.0.0.1:{port}"}, b"x"),
    ("PUT", f"/{bucket}/noarch/a-1-0.source.tar.gz", {"Host": f"127.0.0.1:{port}"}, b"x"),
    ("PUT", f"/{bucket}/noarch/repodata.json", {"Host": f"127.0.0.1:{port}"}, b"{}"),
    ("PUT", f"/{bucket}/noarch/repodata.json", {"Host": f"127.0.0.1:{port}", "If-Match": "*"}, b"{}"),
    ("PUT", f"/{bucket}/noarch/repodata.json", {"Host": f"127.0.0.1:{port}", "If-Match": "W/\"abc\""}, b"{}"),
    ("PUT", f"/{bucket}/noarch/repodata.json", {"Host": f"127.0.0.1:{port}", "If-Match": "\"a\", \"b\""}, b"{}"),
    ("GET", f"/{bucket}/noarch/repodata.json", {"Host": f"{bucket}.localhost:{port}"}, b""),
]
for method, path, headers, body in cases:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        conn.request(method, path, body=body, headers=headers)
        resp = conn.getresponse()
        resp.read()
        assert resp.status == 400, f"expected HTTP 400 for {method} {path} {headers}, got {resp.status}"
    finally:
        conn.close()
entries = [json.loads(l) for l in log_path.read_text(encoding="utf-8").splitlines() if l.strip()]
assert len(entries) == 7 and all(e["status"] == 400 and e["rejected_reason"] for e in entries), entries
'
if [[ "$(uname -s)" == "Linux" ]]; then
  python3 -I -c "${proxy_http_check}" "${proxy_port}" "${TEST_BUCKET}" "${proxy_log}"
else
  docker run --rm --network "container:${minio_cid}" -v "${tmp_root}:${tmp_root}:rw" \
    "${PYTHON_SLIM_IMAGE}" python3 -I -c "${proxy_http_check}" "${proxy_port}" "${TEST_BUCKET}" "${proxy_log}"
fi

echo "=== [6/7] Two-phase publish.sh negative Phase 1 tests + positive publish + 412 duplicate + incremental publish (D8, C1, C2) ==="
# Prepare clean upload staging dir containing ONLY build1's .conda files.
pub1_pkgs="${tmp_root}/pub1-pkgs"
mkdir -p "${pub1_pkgs}/noarch" "${pub1_pkgs}/${native_platform}"
cp -- "${build1_out}"/noarch/*.conda "${pub1_pkgs}/noarch/"
cp -- "${build1_out}/${native_platform}"/*.conda "${pub1_pkgs}/${native_platform}/"
pub1_manifest="${tmp_root}/pub1-manifest.sha256"
cp -- "${build1_out}/manifest.sha256" "${pub1_manifest}"
pub1_manifest_sha="$(sha256_of "${pub1_manifest}")"

: > "${proxy_log}"

# Phase 1 negative 1: tampered archive -> zero PUTs.
tampered_pkgs="${tmp_root}/pub1-tampered"
cp -R "${pub1_pkgs}" "${tampered_pkgs}"
printf 'BAD' >> "$(find "${tampered_pkgs}" -name '*.conda' | head -n 1)"
if run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/run1 \
  --packages-dir "${tampered_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1.err"; then
  echo "error: tampered archive must fail Phase 1" >&2; exit 1
fi
grep -q "archive sha256 mismatch" "${tmp_root}/p1.err"

# Phase 1 negative 2 (Codex C1): simultaneous archive + manifest replacement against original expected manifest digest -> zero PUTs!
sub_manifest="${tmp_root}/sub-manifest.sha256"
python3 -I - "${tampered_pkgs}" "${sub_manifest}" <<'PY'
import hashlib, sys
from pathlib import Path
root = Path(sys.argv[1])
lines = []
for p in sorted(root.rglob("*.conda")):
    rel = p.relative_to(root).as_posix()
    lines.append(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {rel}")
Path(sys.argv[2]).write_text("\n".join(lines) + "\n", encoding="utf-8")
PY
if run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/run1 \
  --packages-dir "${tampered_pkgs}" --manifest "${pub1_manifest_sha}:${sub_manifest}" 2>"${tmp_root}/p1-c1.err"; then
  echo "error: simultaneous archive+manifest substitution must fail Phase 1 (C1)" >&2; exit 1
fi
grep -q "manifest file sha256 mismatch" "${tmp_root}/p1-c1.err"

# Phase 1 negative 3: extra unmanifested .conda file -> zero PUTs.
extra_pkgs="${tmp_root}/pub1-extra"
cp -R "${pub1_pkgs}" "${extra_pkgs}"
cp -- "$(find "${extra_pkgs}/noarch" -name '*.conda' | head -n 1)" "${extra_pkgs}/noarch/sneaky-1.0-0.conda"
if run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/run1 \
  --packages-dir "${extra_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1-extra.err"; then
  echo "error: extra unmanifested .conda must fail Phase 1" >&2; exit 1
fi
grep -q "mismatch against verified manifests" "${tmp_root}/p1-extra.err"

# Phase 1 negative 4 & 5 (Codex C2): test-prefix without --prefix, production with --prefix, unsafe --prefix -> zero PUTs.
if run_publish_s3_local --publish-mode test-prefix \
  --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1-c2a.err"; then
  echo "error: test-prefix without --prefix must fail Phase 1 (C2)" >&2; exit 1
fi
grep -q -- "--prefix is required" "${tmp_root}/p1-c2a.err"

if run_publish_s3_local --publish-mode production --prefix ci-smoke/run1 \
  --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1-c2b.err"; then
  echo "error: production with --prefix must fail Phase 1 (C2)" >&2; exit 1
fi
grep -q -- "--prefix must be empty" "${tmp_root}/p1-c2b.err"

for bad_pref in "../escape" "noarch/x" "linux-64" "ci//bad" "ci/trailing/" "ci/." "ci/./run1"; do
  if run_publish_s3_local --publish-mode test-prefix --prefix "${bad_pref}" \
    --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>/dev/null; then
    echo "error: unsafe prefix ${bad_pref} must fail Phase 1" >&2; exit 1
  fi
done

# Phase 1 negative 6 (CF12): `--plan` naming a planned locked archive whose digest differs
# from the built manifest MUST fail Phase 1 with zero S3 writes!
bad_cf12_plan="${tmp_root}/bad-cf12-plan.json"
first_rel="$(head -n 1 "${pub1_manifest}" | awk '{print $2}')"
first_sd="${first_rel%%/*}"
first_fn="${first_rel#*/}"
printf '{"planned_locked_archives":[{"subdir":"%s","filename":"%s","sha256":"%s"}]}\n' \
  "${first_sd}" "${first_fn}" "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff" > "${bad_cf12_plan}"
if run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/run1 \
  --plan "${bad_cf12_plan}" \
  --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1-cf12.err"; then
  echo "error: CF12 planned_locked_archives mismatch must fail Phase 1" >&2; exit 1
fi
grep -q "planned locked archive" "${tmp_root}/p1-cf12.err"

# Phase 1 negative 7: a package with the source of another version only, and a source with other bytes than its manifest.
write_sources "${tmp_root}/no-mid-sources" dag-base-1.0.0 dag-mid-1.0.1 dag-top-1.0.0
if run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/run1 \
  --sources-dir "${tmp_root}/no-mid-sources" \
  --sources-manifest "$(sha256_of "${tmp_root}/no-mid-sources.sha256"):${tmp_root}/no-mid-sources.sha256" \
  --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1-no-source.err"; then
  echo "error: a package without a source must fail Phase 1" >&2; exit 1
fi
grep -q "has no source: dag-mid-1.0.0.source.tar.gz is absent" "${tmp_root}/p1-no-source.err"

cp -R "${pub_sources}" "${tmp_root}/bad-sources"
echo "other bytes" >> "${tmp_root}/bad-sources/dag-mid-1.0.0.source.tar.gz"
if run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/run1 --sources-dir "${tmp_root}/bad-sources" \
  --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" 2>"${tmp_root}/p1-bad-source.err"; then
  echo "error: a source with other bytes than its manifest must fail Phase 1" >&2; exit 1
fi
grep -q "source sha256 mismatch for dag-mid-1.0.0.source.tar.gz" "${tmp_root}/p1-bad-source.err"

# Assert ZERO S3 requests were sent during all Phase 1 negative checks!
if [[ -s "${proxy_log}" ]]; then
  echo "error: Phase 1 failures leaked S3 requests:" >&2
  cat "${proxy_log}" >&2
  exit 1
fi

# assert_index_only <prefix>: the run wrote the note and the index of each subdir, and no package and no source.
assert_index_only() {
  python3 -I - "${proxy_log}" "/${TEST_BUCKET}/$1/" <<'PY'
import json, sys
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
puts = {e["path"].removeprefix(sys.argv[2]) for e in entries if e["method"] == "PUT"}
index = {f"{s}/{f}" for s in ("noarch", "linux-64", "linux-aarch64") for f in ("repodata.json", "repodata.json.zst")}
# rattler-index also writes an empty object for each folder.
assert {p for p in puts if not p.endswith("/")} == {"README.txt", *index}, puts
PY
}

# A dry run needs no credentials, and prints each object that a publication writes.
env -u R2_BUCKET -u R2_ACCOUNT_ID -u S3_ACCESS_KEY_ID -u S3_SECRET_ACCESS_KEY -u S3_ENDPOINT_URL \
  bash "${SCRIPT_DIR}/publish.sh" r2 --publish-mode dry-run --prefix ci-smoke/run1 \
  "${pub_source_args[@]}" --inflexa-catalog "${inflexa_catalog_bin}" \
  --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}" > "${tmp_root}/publish-dry-run.log"
python3 -I - "${tmp_root}/publish-dry-run.log" "${pub1_manifest}" <<'PY'
import sys
from pathlib import Path
printed = [l for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.startswith("ci-smoke/run1/")]
archives = sorted("ci-smoke/run1/" + l.split("  ")[1] for l in Path(sys.argv[2]).read_text(encoding="utf-8").splitlines())
sources = [a.removesuffix(".conda") + ".source.tar.gz" for a in archives]
assert len(archives) == 3, archives
assert sorted(printed[:3]) == sorted(sources) and printed[3] == "ci-smoke/run1/README.txt", printed
assert sorted(printed[4:]) == archives, printed
PY

# KF19: An empty manifest writes no package and no source. It writes the note and the index.
empty_pub_dir="${tmp_root}/pub-empty-pkgs"
mkdir -p "${empty_pub_dir}"
empty_pub_manifest="${tmp_root}/pub-empty.sha256"
: > "${empty_pub_manifest}"
empty_pub_sha="$(sha256_of "${empty_pub_manifest}")"
write_sources "${tmp_root}/no-sources"
run_publish_s3_local \
  --sources-dir "${tmp_root}/no-sources" \
  --sources-manifest "$(sha256_of "${tmp_root}/no-sources.sha256"):${tmp_root}/no-sources.sha256" \
  --publish-mode test-prefix \
  --prefix ci-smoke/empty \
  --packages-dir "${empty_pub_dir}" \
  --manifest "${empty_pub_sha}:${empty_pub_manifest}"
assert_index_only ci-smoke/empty

# KF19: Positive `--publish-mode production` (bucket root, no --prefix) against local MinIO + strict proxy.
prod_pkgs="${tmp_root}/pub-prod-pkgs"
mkdir -p "${prod_pkgs}/noarch"
cp -- "${build1_out}"/noarch/*.conda "${prod_pkgs}/noarch/"
prod_manifest="${tmp_root}/pub-prod.sha256"
cp -- "${build1_out}/manifest-noarch.sha256" "${prod_manifest}"
prod_manifest_sha="$(sha256_of "${prod_manifest}")"
: > "${proxy_log}"
run_publish_s3_local \
  --publish-mode production \
  --packages-dir "${prod_pkgs}" \
  --manifest "${prod_manifest_sha}:${prod_manifest}"
python3 -I - "${proxy_log}" "${TEST_BUCKET}" <<'PY'
import json, sys
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
bucket = sys.argv[2]
assert not [e for e in entries if e["rejected_reason"] is not None], entries
root_puts = [e for e in entries if e["method"] == "PUT" and e["path"].startswith(f"/{bucket}/noarch/") and e["path"].endswith(".conda")]
assert len(root_puts) == 1 and root_puts[0]["if_none_match"] == "*", root_puts
PY
: > "${proxy_log}"

# assert_no_package_put <why>: no package and no index went to the channel since the last reset of the log.
assert_no_package_put() {
  if ! python3 -I - "${proxy_log}" <<'PY'
import json, sys
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
puts = [e["path"] for e in entries if e["method"] == "PUT"]
assert any(p.endswith(".source.tar.gz") for p in puts), entries
assert not [p for p in puts if p.endswith(".conda") or "repodata" in p], puts
PY
  then
    echo "error: $1" >&2
    exit 1
  fi
}
crash_args=(--publish-mode test-prefix --prefix ci-smoke/crash --packages-dir "${pub1_pkgs}" --manifest "${pub1_manifest_sha}:${pub1_manifest}")

# A store that refuses the question about the index of the shards stops the run before its first write.
publish_secret_key="another-secret-key"
if run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/no-answer.log" 2>&1; then
  echo "error: a publication must know that the channel has no index of the shards" >&2; exit 1
fi
publish_secret_key="${TEST_SECRET_KEY}"
grep -q "^error: the request for ci-smoke/crash/noarch/repodata_shards.msgpack.zst failed (HTTP 403)$" "${tmp_root}/no-answer.log" \
  || { cat "${tmp_root}/no-answer.log" >&2; exit 1; }
if grep -q '"method": "PUT"' "${proxy_log}"; then
  echo "error: a publication wrote before it knew that the channel has no index of the shards" >&2; exit 1
fi

# A source that the store refuses stops the run before the first package.
echo "PUT .source.tar.gz signature 99" > "${proxy_faults}"
if run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/source-403.log" 2>&1; then
  echo "error: a refused source must stop the publication" >&2; exit 1
fi
rm -f -- "${proxy_faults}"
grep -q "the upload of ci-smoke/crash/noarch/dag-mid-.*\.source\.tar\.gz failed (HTTP 403)" "${tmp_root}/source-403.log"
grep -q "the store refused ci-smoke/crash/noarch/dag-mid-.*\.source\.tar\.gz: SignatureDoesNotMatch$" "${tmp_root}/source-403.log"
assert_no_package_put "a package went up after a refused source"

# A note that the store refuses also stops it. One source loses its answer, and one gets HTTP 503: a second request is
# sufficient for each.
: > "${proxy_log}"
printf '%s\n' "PUT .source.tar.gz reset 1" "PUT .source.tar.gz 503 1" "PUT README.txt 403 1" > "${proxy_faults}"
if run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/note-403.log" 2>&1; then
  echo "error: a refused note must stop the publication" >&2; exit 1
fi
grep -q "the upload of ci-smoke/crash/README.txt failed (HTTP 403)" "${tmp_root}/note-403.log" || { cat "${tmp_root}/note-403.log" >&2; exit 1; }
[[ "$(grep -c "\.source\.tar\.gz is in the channel already$" "${tmp_root}/note-403.log")" -eq 1 ]]
assert_no_package_put "a package went up after a refused note"

# A stored source that the run cannot read stops it. The body of a redirect and half of a body are not the stored source.
for fault in 403 302 cut; do
  status="${fault/cut/000}"
  : > "${proxy_log}"
  echo "GET .source.tar.gz ${fault} 99" > "${proxy_faults}"
  if run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/no-comparison.log" 2>&1; then
    echo "error: a source without a comparison must stop the publication" >&2; exit 1
  fi
  rm -f -- "${proxy_faults}"
  if ! grep -q "error: ci-smoke/crash/noarch/dag-mid-.* is in the channel already, and the download for the comparison failed (HTTP ${status})" "${tmp_root}/no-comparison.log" \
    || ! grep -q '"Re-run failed jobs" of the workflow run' "${tmp_root}/no-comparison.log"; then
    echo "error: HTTP ${status} for a stored source must be a failed download" >&2
    cat "${tmp_root}/no-comparison.log" >&2; exit 1
  fi
  assert_no_package_put "a package went up after a source without a comparison"
done

# A run that stops between the sources and the packages leaves only sources. The next run takes them.
: > "${proxy_log}"
echo "PUT .conda 403 99" > "${proxy_faults}"
if run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/crash.log" 2>&1; then
  echo "error: the stopped publication must fail" >&2; exit 1
fi
rm -f -- "${proxy_faults}"
grep -q "the upload of ci-smoke/crash/noarch/dag-mid-.*\.conda failed (HTTP 403)" "${tmp_root}/crash.log"
python3 -I - "${proxy_log}" <<'PY'
import json, sys
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
packages = [e["status"] for e in entries if e["path"].endswith(".conda")]
assert packages == [403] * 3 and not [e for e in entries if e["method"] != "HEAD" and "repodata" in e["path"]], entries
PY

# A stored source with other bytes stops the run, which names the object.
write_sources "${tmp_root}/new-sources" dag-mid-1.0.0 dag-top-1.0.0
echo "source of dag-base, a later revision" > "${tmp_root}/new-sources/dag-base-1.0.0.source.tar.gz"
printf '%s  dag-base-1.0.0.source.tar.gz\n' "$(sha256_of "${tmp_root}/new-sources/dag-base-1.0.0.source.tar.gz")" >> "${tmp_root}/new-sources.sha256"
: > "${proxy_log}"
if run_publish_s3_local "${crash_args[@]}" \
  --sources-dir "${tmp_root}/new-sources" \
  --sources-manifest "$(sha256_of "${tmp_root}/new-sources.sha256"):${tmp_root}/new-sources.sha256" \
  >"${tmp_root}/other-bytes.log" 2>&1; then
  echo "error: a stored source with other bytes must stop the publication" >&2; exit 1
fi
grep -q "error: ci-smoke/crash/${native_platform}/dag-base-.*\.source\.tar\.gz is in the channel already with other bytes" "${tmp_root}/other-bytes.log"
assert_no_package_put "a package went up after a stored source with other bytes"

# One package gets HTTP 503 at each attempt, and one loses its answer. The run sends each other package, does not touch
# the index, and tells how to continue.
: > "${proxy_log}"
printf '%s\n' "PUT $(awk '/\/dag-mid-/ { print $2 }' "${pub1_manifest}") 503 3" \
  "PUT $(awk '/\/dag-top-/ { print $2 }' "${pub1_manifest}") reset 1" > "${proxy_faults}"
if run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/package-503.log" 2>&1; then
  echo "error: an absent package must stop the publication" >&2; exit 1
fi
rm -f -- "${proxy_faults}"
[[ "$(grep -c "\.source\.tar\.gz is in the channel already$" "${tmp_root}/package-503.log")" -eq 3 ]]
[[ "$(grep -c "\.conda is in the channel already$" "${tmp_root}/package-503.log")" -eq 1 ]]
[[ "$(grep "^error: the upload" "${tmp_root}/package-503.log")" == "error: the upload of ci-smoke/crash/noarch/dag-mid-"*".conda failed (HTTP 503)" ]]
grep -q '"Re-run failed jobs" of the workflow run' "${tmp_root}/package-503.log"
python3 -I - "${proxy_log}" <<'PY'
import json, sys
from collections import Counter
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
puts = Counter((e["path"].rsplit("/", 1)[1].rsplit("-", 2)[0], e["status"]) for e in entries if e["method"] == "PUT" and e["path"].endswith(".conda"))
assert puts == {("dag-base", 200): 1, ("dag-mid", 503): 3, ("dag-top", 200): 1, ("dag-top", 412): 1}, puts
assert not [e for e in entries if e["method"] != "HEAD" and "repodata" in e["path"]], entries
PY

# The same publication again takes the packages that are there, and finishes.
: > "${proxy_log}"
run_publish_s3_local "${crash_args[@]}" >"${tmp_root}/after-crash.log"
[[ "$(grep -c "\.conda is in the channel already$" "${tmp_root}/after-crash.log")" -eq 2 ]]
python3 -I - "${proxy_log}" "http://127.0.0.1:${minio_port}/${TEST_BUCKET}/ci-smoke/crash" "${pub1_manifest}" <<'PY'
import hashlib, json, sys, urllib.request
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
stored = [e["path"].rsplit("/", 1)[1] for e in entries if e["method"] == "PUT" and e["path"].endswith(".conda") and e["status"] == 200]
assert len(stored) == 1 and stored[0].startswith("dag-mid-"), stored
get = lambda key: urllib.request.urlopen(f"{sys.argv[2]}/{key}", timeout=15).read()
manifest = {rel: digest for digest, rel in (l.split("  ") for l in Path(sys.argv[3]).read_text(encoding="utf-8").splitlines())}
indexed = {f"{s}/{f}": r["sha256"] for s in ("noarch", "linux-64", "linux-aarch64") for f, r in json.loads(get(f"{s}/repodata.json"))["packages.conda"].items()}
assert indexed == manifest and all(hashlib.sha256(get(rel)).hexdigest() == d for rel, d in manifest.items()), (indexed, manifest)
PY

native_only() {
  local dir="${tmp_root}/$1" archive
  mkdir -p "${dir}/${native_platform}"
  for archive in "${@:2}"; do
    cp -- "${pub1_pkgs}/${native_platform}/${archive}"-*.conda "${dir}/${native_platform}/"
    grep "/${archive}-" "${pub1_manifest}"
  done > "${dir}.sha256"
}
native_only index-old dag-base
native_only index-new dag-base dag-top
publish_native() {
  run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/index --packages-dir "${tmp_root}/$1" \
    --manifest "$(sha256_of "${tmp_root}/$1.sha256"):${tmp_root}/$1.sha256" \
    --channel "http://127.0.0.1:$([[ "$(uname -s)" == "Linux" ]] && echo "${minio_port}" || echo 9000)/${TEST_BUCKET}/ci-smoke/index"
}
index_url="http://127.0.0.1:${minio_port}/${TEST_BUCKET}/ci-smoke/index/${native_platform}"
indexed_count() {
  curl -sS --fail "${index_url}/repodata.json" | jq '."packages.conda" | length'
}
publish_native index-old >"${tmp_root}/first-index.log" 2>&1

# A client takes an index of the shards that is there, and does not see a newer package. Thus a publication into such a
# channel stops before its first write, and names the object.
shard_index() {
  curl -sS --fail -o /dev/null --aws-sigv4 "aws:amz:us-east-1:s3" --user "${TEST_ACCESS_KEY}:${TEST_SECRET_KEY}" "$@" \
    "${index_url}/repodata_shards.msgpack.zst"
}
shard_index -X PUT --data-binary "an old index"
: > "${proxy_log}"
if publish_native index-new >"${tmp_root}/shard-index.log" 2>&1; then
  echo "error: a channel with an index of the shards must stop the publication" >&2; exit 1
fi
grep -q "^error: the channel has an index of the shards: ci-smoke/index/${native_platform}/repodata_shards.msgpack.zst$" "${tmp_root}/shard-index.log" \
  || { cat "${tmp_root}/shard-index.log" >&2; exit 1; }
if grep -q '"method": "PUT"' "${proxy_log}"; then
  echo "error: a publication wrote into a channel with an index of the shards" >&2; exit 1
fi
shard_index -X DELETE

# After the deletion, the same publication continues. Its index stops before `repodata.json`, which leaves the old one
# beside a new `repodata.json.zst`. The next run changes no package, and it writes the two.
echo "PUT ${native_platform}/repodata.json 403 99" > "${proxy_faults}"
if publish_native index-new >"${tmp_root}/old-index.log" 2>&1; then
  echo "error: an index without its \`repodata.json\` must stop the publication" >&2; exit 1
fi
rm -f -- "${proxy_faults}"
grep -q '"Re-run failed jobs" of the workflow run' "${tmp_root}/old-index.log"
grep -q "uploading 1 verified .conda archive" "${tmp_root}/old-index.log"
[[ "$(indexed_count)" -eq 1 ]]
publish_native index-new >"${tmp_root}/new-index.log" 2>&1
grep -q "/dag-top-.*\.conda is in the channel already$" "${tmp_root}/new-index.log"
[[ "$(indexed_count)" -eq 2 ]]

# A new build after a stopped run meets a package with other bytes. It stops before it sends each of its other packages,
# and it does not advise to run it again. The files with the credentials are private.
cat > "${tmp_root}/fake-index" <<'SH'
#!/usr/bin/env bash
stat -c '%a %n' "${PUBLISH_TMP_DIR}" "${STORE_CURL_CONFIG}"
SH
chmod 0755 "${tmp_root}/fake-index"
for build in stopped new; do
  mkdir -p "${tmp_root}/conflict-${build}/noarch"
  for n in $(seq 100 199); do
    echo "package ${n}, the ${build} build" > "${tmp_root}/conflict-${build}/noarch/conflict${n}-1.0.0-0.conda"
    [[ "${build}" == "new" ]] || break
  done
  (cd "${tmp_root}/conflict-${build}" && for rel in noarch/*.conda; do printf '%s  %s\n' "$(sha256_of "${rel}")" "${rel}"; done) \
    > "${tmp_root}/conflict-${build}.sha256"
done
# shellcheck disable=SC2046 # One word for each package.
write_sources "${tmp_root}/conflict-sources" $(seq -f 'conflict%g-1.0.0' 100 199)
publish_conflict() {
  run_publish_s3_local --publish-mode test-prefix --prefix ci-smoke/conflict --packages-dir "${tmp_root}/conflict-$1" \
    --manifest "$(sha256_of "${tmp_root}/conflict-$1.sha256"):${tmp_root}/conflict-$1.sha256" --rattler-index "${tmp_root}/fake-index" \
    --sources-dir "${tmp_root}/conflict-sources" \
    --sources-manifest "$(sha256_of "${tmp_root}/conflict-sources.sha256"):${tmp_root}/conflict-sources.sha256"
}
publish_conflict stopped >"${tmp_root}/conflict-stopped.log" 2>&1
private_dir="$(sed -n 's/^700 //p' "${tmp_root}/conflict-stopped.log" | head -n 1)"
[[ -n "${private_dir}" && ! -e "${private_dir}" ]]
grep -q "^600 ${private_dir}/curl.conf$" "${tmp_root}/conflict-stopped.log"
: > "${proxy_log}"
if publish_conflict new >"${tmp_root}/conflict-new.log" 2>&1; then
  echo "error: a stored package with other bytes must stop the publication" >&2; exit 1
fi
grep -q "^error: ci-smoke/conflict/noarch/conflict100-1.0.0-0.conda is in the channel already with other bytes" "${tmp_root}/conflict-new.log"
if grep -q "Re-run failed jobs" "${tmp_root}/conflict-new.log"; then
  echo "error: the same publication cannot continue after other bytes" >&2; exit 1
fi
python3 -I - "${proxy_log}" <<'PY'
import json, sys
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
packages = [e for e in entries if e["method"] == "PUT" and e["path"].endswith(".conda")]
assert 0 < len(packages) < 60, f"{len(packages)} of 100 packages went up after the conflict"
PY
: > "${proxy_log}"

# Phase 2 positive publish #1 into `test-prefix` (`ci-smoke/run1`) with matching `--plan` (CF12).
good_cf12_plan="${tmp_root}/good-cf12-plan.json"
first_sha="$(head -n 1 "${pub1_manifest}" | awk '{print $1}')"
printf '{"planned_locked_archives":[{"subdir":"%s","filename":"%s","sha256":"%s"}]}\n' \
  "${first_sd}" "${first_fn}" "${first_sha}" > "${good_cf12_plan}"
run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/run1 \
  --plan "${good_cf12_plan}" \
  --packages-dir "${pub1_pkgs}" \
  --manifest "${pub1_manifest_sha}:${pub1_manifest}"

# Assert proxy log recorded If-None-Match: * on every .conda PUT, ETag preconditions on every
# repodata PUT, and zero rejected requests.
python3 -I - "${proxy_log}" <<'PY'
import json, sys
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
assert entries, "expected S3 requests in proxy log"
rejected = [e for e in entries if e["rejected_reason"] is not None]
assert not rejected, f"proxy rejected requests: {rejected}"
conda_puts = [e for e in entries if e["method"] == "PUT" and e["path"].endswith(".conda")]
assert len(conda_puts) == 3, f"expected 3 .conda PUTs, got {len(conda_puts)}: {conda_puts}"
for e in conda_puts:
    assert e["if_none_match"] == "*", f".conda PUT missing If-None-Match: *: {e}"
    assert e["status"] == 200, e
repodata_puts = [e for e in entries if e["method"] == "PUT" and "repodata" in e["path"]]
assert repodata_puts, "expected repodata PUTs"
for e in repodata_puts:
    assert e["if_none_match"] == "*" or e["if_match"], f"repodata PUT missing ETag precondition: {e}"
puts = [e["path"] for e in entries if e["method"] == "PUT"]
sources = [p for p in puts if p.endswith(".source.tar.gz")]
assert sorted(sources) == sorted(e["path"].removesuffix(".conda") + ".source.tar.gz" for e in conda_puts), puts
note = next(p for p in puts if p.endswith("/ci-smoke/run1/README.txt"))
assert puts[: len(sources) + 1] == [*sources, note], f"each source and the note must come first: {puts}"
PY

# A promotion publishes the same bytes into another prefix, whose index is empty. The calls are the ones of `promote.yml`.
promoted="${tmp_root}/promoted"
head -n 3 "${pub_sources}.sha256" > "${tmp_root}/promoted-sources.sha256"
promoted_sources_sha="$(sha256_of "${tmp_root}/promoted-sources.sha256")"
bash "${SCRIPT_DIR}/promote.sh" \
  --from-prefix ci-smoke/run1 \
  --prefix ci-smoke/empty \
  --channel-root "http://127.0.0.1:${minio_port}/${TEST_BUCKET}" \
  --manifest-sha256 "${pub1_manifest_sha}" \
  --sources-manifest-sha256 "${promoted_sources_sha}" \
  --inflexa-catalog "${inflexa_catalog_bin}" \
  --out "${promoted}"
run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/empty \
  --packages-dir "${promoted}/packages" \
  --manifest "${pub1_manifest_sha}:${promoted}/manifest.sha256" \
  --sources-dir "${promoted}/sources" \
  --sources-manifest "${promoted_sources_sha}:${promoted}/manifest-sources.sha256"
bash "${SCRIPT_DIR}/channel-manifest.sh" "http://127.0.0.1:${minio_port}/${TEST_BUCKET}/ci-smoke/empty" | diff "${promoted}/manifest.sha256" -

# Anyone gets each source and the note, and the index holds the packages only.
for prefix in ci-smoke/run1 ci-smoke/empty; do
  python3 -I - "http://127.0.0.1:${minio_port}/${TEST_BUCKET}/${prefix}" "${pub1_manifest}" "${pub_sources}" "${SCRIPT_DIR}/channel-readme.txt" <<'PY'
import hashlib, json, sys, urllib.request
from pathlib import Path
root, manifest, sources, readme = sys.argv[1], *map(Path, sys.argv[2:])
get = lambda key: urllib.request.urlopen(f"{root}/{key}", timeout=15).read()
digests = {archive: sha256 for sha256, archive in (l.split("  ") for l in manifest.read_text(encoding="utf-8").splitlines())}
for archive in digests:
    package = Path(archive).name.rsplit("-", 1)[0]
    assert hashlib.sha256(get(archive)).hexdigest() == digests[archive], archive
    assert get(archive.removesuffix(".conda") + ".source.tar.gz") == (sources / f"{package}.source.tar.gz").read_bytes(), archive
assert get("README.txt") == readme.read_bytes()
indexed = []
for subdir in ("noarch", "linux-64", "linux-aarch64"):
    index = json.loads(get(f"{subdir}/repodata.json"))
    indexed += [f"{subdir}/{f}" for f in {**index["packages"], **index["packages.conda"]}]
assert sorted(indexed) == sorted(digests), indexed
PY
done

# A take-down of `dag-top`. The bucket has it below more than one prefix, and the list of the bucket has two pages.
bucket_url="http://127.0.0.1:${minio_port}/${TEST_BUCKET}"
top_rel="$(awk '/\/dag-top-/ { print $2 }' "${pub1_manifest}")"
mid_rel="$(awk '/\/dag-mid-/ { print $2 }' "${pub1_manifest}")"
printf '[[takedown]]\npackage = "dag-top"\nreason = "A test"\nfiles = ["%s"]\n' "${top_rel}" > "${tmp_root}/takedowns.toml"
printf '[[takedown]]\npackage = "dag-mid"\nreason = "A test"\nfiles = ["%s"]\n' "${mid_rel}" > "${tmp_root}/needed.toml"
store_object() {
  curl -sS --fail -o /dev/null --aws-sigv4 "aws:amz:us-east-1:s3" --user "${TEST_ACCESS_KEY}:${TEST_SECRET_KEY}" "$@"
}
store_object --upload-file "${SCRIPT_DIR}/channel-readme.txt" "${bucket_url}/a%2Bpage/[1-1001]"
# A target without an index, and one whose publication stopped before `repodata.json.zst`.
store_object --upload-file "${pub1_pkgs}/${top_rel}" "${bucket_url}/ci-smoke/{bare,half}/${top_rel}"
store_object --upload-file "${SCRIPT_DIR}/channel-readme.txt" "${bucket_url}/ci-smoke/half/${top_rel%/*}/repodata.json"
run_take_down() {
  run_store_script take-down.sh --takedowns "${tmp_root}/takedowns.toml" "$@"
}
# take_down_stops <text> [<option>...]: the run stops with this text, and sends no DELETE.
take_down_stops() {
  local text="$1"
  shift
  : > "${proxy_log}"
  if run_take_down "$@" >"${tmp_root}/take-down.log" 2>&1; then
    echo "error: the take-down must stop: ${text}" >&2; exit 1
  fi
  grep -qF -- "${text}" "${tmp_root}/take-down.log" || { cat "${tmp_root}/take-down.log" >&2; exit 1; }
  if grep -q '"method": "DELETE"' "${proxy_log}"; then
    echo "error: a take-down that stops deleted an object" >&2; exit 1
  fi
}
: > "${proxy_log}"
run_take_down >"${tmp_root}/take-down-list.log"
if grep -Ev '"method": "(GET|HEAD)"' "${proxy_log}"; then
  echo "error: the list of a take-down writes into the bucket" >&2; exit 1
fi
[[ "$(grep -c "\"path\": \"/${TEST_BUCKET}?list-type=2" "${proxy_log}")" -eq 2 ]]
for prefix in ci-smoke/run1 ci-smoke/empty ci-smoke/crash; do
  grep -qx "${prefix}/${top_rel}" "${tmp_root}/take-down-list.log"
  grep -qx "${prefix}/${top_rel%.conda}.source.tar.gz" "${tmp_root}/take-down-list.log"
done
approved_for() {
  sed -n "s:^take-down.sh\: target $1\: files_sha256 ::p" "${tmp_root}/take-down-list.log"
}
approved="$(approved_for ci-smoke/empty)"
[[ "${approved}" == "$(printf 'ci-smoke/empty/%s\n' "${top_rel}" "${top_rel%.conda}.source.tar.gz" | sha256sum | awk '{print $1}')" ]]
take_down_stops "the approved files are not the ones of the target ci-smoke/empty" --prefix ci-smoke/empty --files-sha256 "$(approved_for ci-smoke/run1)"
take_down_stops "the approved files are not the ones of the target production" --files-sha256 "${approved}"
take_down_stops "dag-mid: ${top_rel} needs it, and has no row" --takedowns "${tmp_root}/needed.toml" --prefix ci-smoke/empty --files-sha256 "${approved}"
take_down_stops "the target has ci-smoke/half/${top_rel%/*}/repodata.json, but not ci-smoke/half/${top_rel%/*}/repodata.json.zst" \
  --prefix ci-smoke/half --files-sha256 "$(approved_for ci-smoke/half)"

# Half of a list, or a page that is not a list, is not the list of the bucket.
echo "GET /${TEST_BUCKET} cut 99" > "${proxy_faults}"
take_down_stops "the store did not list the bucket (HTTP 000)"
for fault in 200 short; do
  echo "GET /${TEST_BUCKET} ${fault} 99" > "${proxy_faults}"
  take_down_stops "the store gave another answer than a complete list of the bucket"
done
rm -f -- "${proxy_faults}"

# The index run of the take-down must not make the archive of a stopped publication public.
late_url="${bucket_url}/ci-smoke/empty/noarch/dag-late-1.0.0-0.conda"
store_object --upload-file "${SCRIPT_DIR}/channel-readme.txt" "${late_url}"
take_down_stops "its next index makes them public: ci-smoke/empty/noarch/dag-late-1.0.0-0.conda" --prefix ci-smoke/empty --files-sha256 "${approved}"
store_object -X DELETE "${late_url}"

# The store refuses the source after the deletion of the archive, and then the index. The same run then continues to its
# end.
echo "DELETE .source.tar.gz 403 99" > "${proxy_faults}"
if run_take_down --prefix ci-smoke/empty --files-sha256 "${approved}" >"${tmp_root}/take-down.log" 2>&1; then
  echo "error: a refused deletion must stop the take-down" >&2; exit 1
fi
rm -f -- "${proxy_faults}"
grep -q "^error: the store did not delete ci-smoke/empty/${top_rel%.conda}.source.tar.gz (HTTP 403)$" "${tmp_root}/take-down.log"
grep -q '"Re-run failed jobs" of the workflow run' "${tmp_root}/take-down.log"
echo "PUT ${top_rel%/*}/repodata.json.zst 403 99" > "${proxy_faults}"
if run_take_down --prefix ci-smoke/empty --files-sha256 "${approved}" >"${tmp_root}/take-down.log" 2>&1; then
  echo "error: a refused index must stop the take-down" >&2; exit 1
fi
rm -f -- "${proxy_faults}"
grep -q '"Re-run failed jobs" of the workflow run' "${tmp_root}/take-down.log"
bash "${SCRIPT_DIR}/channel-manifest.sh" "${bucket_url}/ci-smoke/empty" | diff "${pub1_manifest}" -
run_take_down --prefix ci-smoke/empty --files-sha256 "${approved}"
grep -v "/dag-top-" "${pub1_manifest}" | diff - <(bash "${SCRIPT_DIR}/channel-manifest.sh" "${bucket_url}/ci-smoke/empty")
bash "${SCRIPT_DIR}/channel-manifest.sh" "${bucket_url}/ci-smoke/run1" | diff "${pub1_manifest}" -
check_taken_down() {
  bash "${SCRIPT_DIR}/check-taken-down.sh" --inflexa-catalog "${inflexa_catalog_bin}" --takedowns "${tmp_root}/takedowns.toml" \
    --channel-root "${bucket_url}" --prefix "$1"
}
check_taken_down ci-smoke/empty >"${tmp_root}/purge.log"
[[ "$(grep -cx "${bucket_url}/ci-smoke/empty/${top_rel%.conda}\(.conda\|.source.tar.gz\)" "${tmp_root}/purge.log")" -eq 2 ]]
if check_taken_down ci-smoke/run1 2>"${tmp_root}/still-public.log"; then
  echo "error: a public file must fail the check of a take-down" >&2; exit 1
fi
[[ "$(grep -cx "error: ${bucket_url}/ci-smoke/run1/${top_rel%.conda}\(.conda\|.source.tar.gz\) is still public" "${tmp_root}/still-public.log")" -eq 2 ]]
[[ "$(grep -c "still names these files" "${tmp_root}/still-public.log")" -eq 2 ]]

# A target without an index gets none.
: > "${proxy_log}"
run_take_down --prefix ci-smoke/bare --files-sha256 "$(approved_for ci-smoke/bare)"
[[ "$(grep -c '"method": "DELETE"' "${proxy_log}")" -eq 2 ]]
if grep -q '"method": "PUT"' "${proxy_log}"; then
  echo "error: a take-down wrote an index into a target without one" >&2; exit 1
fi
check_taken_down ci-smoke/bare

# Production is the target without a prefix.
prod_rel="$(awk '{ print $2 }' "${prod_manifest}")"
printf '[[takedown]]\npackage = "%s"\nreason = "A test"\nfiles = ["%s"]\n' \
  "$(basename "${prod_rel}" | sed 's/-[^-]*-[^-]*$//')" "${prod_rel}" > "${tmp_root}/prod.toml"
run_take_down --takedowns "${tmp_root}/prod.toml" >"${tmp_root}/take-down-list.log"
run_take_down --takedowns "${tmp_root}/prod.toml" --files-sha256 "$(approved_for production)"
curl -fsS "${bucket_url}/noarch/repodata.json" | jq -e '."packages.conda" == {}'
bash "${SCRIPT_DIR}/channel-manifest.sh" "${bucket_url}/ci-smoke/run1" | diff "${pub1_manifest}" -

# No publication brings it back, also not a promotion of a test prefix that still has it.
: > "${proxy_log}"
if run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/empty \
  --packages-dir "${pub1_pkgs}" \
  --manifest "${pub1_manifest_sha}:${pub1_manifest}" \
  --takedowns "${tmp_root}/takedowns.toml" 2>"${tmp_root}/taken-down.log"; then
  echo "error: a publication with a package of takedowns.toml must stop" >&2; exit 1
fi
grep -q "dag-top: the publication has ${top_rel} (A test)" "${tmp_root}/taken-down.log"
[[ ! -s "${proxy_log}" ]]

# A package with other bytes than the stored one stops the run, which names it. The stored bytes and the index stay.
# The run ends after the slow upload that it started, also when each upload of the list started before the comparison
# ended. The comparison is slow too, thus it cannot stop an upload before its start.
other_pkgs="${tmp_root}/other-pkgs"
cp -R "${pub1_pkgs}" "${other_pkgs}"
other_rel="$(awk '/\/dag-mid-/ { print $2 }' "${pub1_manifest}")"
printf 'other bytes' >> "${other_pkgs}/${other_rel}"
awk -v rel="${other_rel}" -v sha256="$(sha256_of "${other_pkgs}/${other_rel}")" '$2 == rel { $1 = sha256 } { print $1 "  " $2 }' \
  "${pub1_manifest}" > "${tmp_root}/other-pkgs.sha256"
: > "${proxy_log}"
printf '%s\n' "GET ${other_rel} 2s 1" "PUT $(awk '/\/dag-top-/ { print $2 }' "${pub1_manifest}") 6s 1" > "${proxy_faults}"
if run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/run1 \
  --packages-dir "${other_pkgs}" \
  --manifest "$(sha256_of "${tmp_root}/other-pkgs.sha256"):${tmp_root}/other-pkgs.sha256" >"${tmp_root}/dup.log" 2>&1; then
  echo "error: a stored package with other bytes must stop the publication" >&2
  exit 1
fi
cp -- "${proxy_log}" "${tmp_root}/dup.jsonl"
rm -f -- "${proxy_faults}"
[[ "$(grep "^error: ci-smoke" "${tmp_root}/dup.log")" == "error: ci-smoke/run1/${other_rel} is in the channel already with other bytes"* ]]
python3 -I - "${tmp_root}/dup.jsonl" "http://127.0.0.1:${minio_port}/${TEST_BUCKET}/ci-smoke/run1/${other_rel}" "${pub1_pkgs}/${other_rel}" <<'PY'
import json, sys, urllib.request
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
puts = [(e["path"], e["status"]) for e in entries if e["method"] == "PUT" and not e["path"].endswith((".source.tar.gz", "README.txt"))]
assert len(puts) == 3 and all(p.endswith(".conda") and status == 412 for p, status in puts), f"the run must end after each of its 3 uploads: {puts}"
assert urllib.request.urlopen(sys.argv[2], timeout=15).read() == Path(sys.argv[3]).read_bytes()
PY

# Incremental second publish: add a 4th package `dag-inc.pkg` (dotted name matching R packages like
# `r-data.table`), run `inflexa-catalog dag-plan` against live MinIO channel, verify unchanged packages are skipped,
# build, gate, & publish ONLY `dag-inc.pkg`, verify existing packages stay intact!
mkdir -p "${recipes_src}/dag-inc.pkg"
cat > "${recipes_src}/dag-inc.pkg/recipe.yaml" <<'YAML'
package:
  name: dag-inc.pkg
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - mkdir -p "$PREFIX/share/dag-inc.pkg"
  - echo "incremental-ok" > "$PREFIX/share/dag-inc.pkg/marker.txt"

requirements:
  run:
  - dag-mid ==1.0.0

about:
  license: Apache-2.0
  summary: Fixture incremental second-publish package with dotted name
YAML

minio_chan_url="http://127.0.0.1:${minio_port}/${TEST_BUCKET}/ci-smoke/run1"
plan2_out="${tmp_root}/plan2-out"
"${inflexa_catalog_bin}" dag-plan \
  --recipes-dir "${recipes_src}" \
  --channel "${minio_chan_url}" \
  --out-dir "${plan2_out}"

python3 -I - "${plan2_out}/plan.json" "${native_platform}" <<'PY'
import json, sys
from pathlib import Path
doc = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
plat = sys.argv[2]
assert doc["absent_noarch"] == ["dag-inc.pkg"], doc
assert "dag-mid" in doc["skipped"]["noarch"], doc
assert "dag-base" in doc["skipped"][plat] and "dag-top" in doc["skipped"][plat], doc
PY

inc_recipes="${tmp_root}/inc-recipes"
mkdir -p "${inc_recipes}"
cp -R "${recipes_src}/dag-inc.pkg" "${inc_recipes}/"
inc_build_out="${tmp_root}/inc-build-out"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${inc_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${inc_build_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${build1_out}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2

inc_manifest_sha="$(sha256_of "${inc_build_out}/manifest.sha256")"
bash "${SCRIPT_DIR}/gate.sh" packages \
  --lock "${REPO_ROOT}/pixi.lock" \
  --exceptions "${REPO_ROOT}/check-exceptions.toml" \
  --packages-dir "${inc_build_out}" \
  --manifest "${inc_manifest_sha}:${inc_build_out}/manifest.sha256" \
  --platform "${native_platform}" \
  --cache-dir "${pixi_cache}" \
  --channel "file://${build1_out}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"}

pub2_pkgs="${tmp_root}/pub2-pkgs"
mkdir -p "${pub2_pkgs}/noarch"
cp -- "${inc_build_out}"/noarch/*.conda "${pub2_pkgs}/noarch/"
pub2_manifest="${tmp_root}/pub2-manifest.sha256"
cp -- "${inc_build_out}/manifest.sha256" "${pub2_manifest}"
pub2_manifest_sha="$(sha256_of "${pub2_manifest}")"

: > "${proxy_log}"
run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/run1 \
  --packages-dir "${pub2_pkgs}" \
  --manifest "${pub2_manifest_sha}:${pub2_manifest}"

# Confirm incremental update preserved existing packages AND added dag-inc.pkg with If-Match on repodata.json!
python3 -I - "${proxy_log}" "${minio_chan_url}" <<'PY'
import json, sys, urllib.request
from pathlib import Path
entries = [json.loads(l) for l in Path(sys.argv[1]).read_text(encoding="utf-8").splitlines() if l.strip()]
assert not [e for e in entries if e["rejected_reason"] is not None], entries
assert any(e["method"] == "PUT" and e["path"].endswith("/noarch/repodata.json") and e["if_match"] for e in entries), entries

repodata = json.loads(urllib.request.urlopen(f"{sys.argv[2]}/noarch/repodata.json", timeout=15).read().decode())
names = {rec["name"] for rec in repodata["packages.conda"].values()}
assert {"dag-mid", "dag-inc.pkg"}.issubset(names), f"existing package lost after incremental publish: {names}"
PY

# A correction of the public `dag-inc.pkg` 1.0.0: only it builds again, its archive goes beside the first one, a new
# solve takes it, and a lock from before the correction still installs the first one.
correction_channel="${minio_chan_url}"
use_host_pixi || correction_channel="${minio_chan_url/127.0.0.1/$(container_loopback_host)}"
# correction_pixi <project> <pixi-command>...: run pixi on the project, without an earlier cache.
correction_pixi() {
  local project="${tmp_root}/correction-$1"
  shift
  rm -rf -- "${project}/cache"
  mkdir -p "${project}/cache/home"
  if [[ ! -f "${project}/pixi.toml" ]]; then
    cat > "${project}/pixi.toml" <<EOF
[workspace]
name = "correction"
channels = ["${correction_channel}", "conda-forge"]
platforms = ["${native_platform}"]

[dependencies]
"dag-inc.pkg" = "==1.0.0"
EOF
  fi
  if use_host_pixi; then
    PIXI_CACHE_DIR="${project}/cache" RATTLER_CACHE_DIR="${project}/cache" \
      pixi "$@" --no-config --no-progress --manifest-path "${project}/pixi.toml"
  else
    set_docker_loopback_args
    docker run --rm --user "$(caller_uid_gid)" --cap-drop ALL --security-opt no-new-privileges \
      "${DOCKER_LOOPBACK_ARGS[@]}" \
      -e HOME=/work/cache/home -e PIXI_CACHE_DIR=/work/cache -e RATTLER_CACHE_DIR=/work/cache \
      -v "${project}:/work:rw" \
      "${DEFAULT_PIXI_IMAGE}" pixi "$@" --no-config --no-progress --manifest-path /work/pixi.toml
  fi
}
correction_pixi before lock

correction_recipes="${tmp_root}/correction-recipes"
cp -R "${recipes_src}" "${correction_recipes}"
sed -e 's/number: 0/number: 1/' -e 's/incremental-ok/corrected-ok/' \
  "${recipes_src}/dag-inc.pkg/recipe.yaml" > "${correction_recipes}/dag-inc.pkg/recipe.yaml"
"${inflexa_catalog_bin}" dag-plan \
  --recipes-dir "${correction_recipes}" \
  --channel "${minio_chan_url}" \
  --out-dir "${tmp_root}/correction-plan"
jq -e --arg platform "${native_platform}" \
  '.absent_noarch == ["dag-inc.pkg"] and .skipped[$platform] == ["dag-base", "dag-top"]' "${tmp_root}/correction-plan/plan.json"

correction_inc="${tmp_root}/correction-inc"
mkdir -p "${correction_inc}"
cp -R "${correction_recipes}/dag-inc.pkg" "${correction_inc}/"
correction_out="${tmp_root}/correction-out"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${correction_inc}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${correction_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${build1_out}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2
correction_pkgs="${tmp_root}/correction-pkgs"
mkdir -p "${correction_pkgs}/noarch"
cp -- "${correction_out}"/noarch/*.conda "${correction_pkgs}/noarch/"
run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/run1 \
  --packages-dir "${correction_pkgs}" \
  --manifest "$(sha256_of "${correction_out}/manifest.sha256"):${correction_out}/manifest.sha256"

# The index has the two archives, and the stored bytes are the ones of their builds.
cat "${pub2_manifest}" "${correction_out}/manifest.sha256" | sort -k 2 > "${tmp_root}/correction-both.sha256"
[[ "$(wc -l < "${tmp_root}/correction-both.sha256" | tr -d ' ')" == 2 ]]
bash "${SCRIPT_DIR}/channel-manifest.sh" "${minio_chan_url}" | grep "/dag-inc.pkg-" | diff "${tmp_root}/correction-both.sha256" -
while read -r sha256 archive; do
  curl -fsS "${minio_chan_url}/${archive}" -o "${tmp_root}/correction-stored"
  [[ "$(sha256_of "${tmp_root}/correction-stored")" == "${sha256}" ]]
  curl -fsS "${minio_chan_url}/${archive%.conda}.source.tar.gz" | diff "${pub_sources}/dag-inc.pkg-1.0.0.source.tar.gz" -
done < "${tmp_root}/correction-both.sha256"

# correction_installed <project> <text>: the project has the build of `dag-inc.pkg` with this text.
correction_installed() {
  [[ "$(cat "${tmp_root}/correction-$1/.pixi/envs/default/share/dag-inc.pkg/marker.txt")" == "$2" ]]
}
correction_pixi before install --locked
correction_installed before incremental-ok
correction_pixi before update dag-inc.pkg
correction_pixi before install --locked
correction_installed before corrected-ok
correction_pixi after install
correction_installed after corrected-ok

# The recipe with the first number stops the plan now.
if "${inflexa_catalog_bin}" dag-plan --recipes-dir "${recipes_src}" --channel "${minio_chan_url}" \
  --out-dir "${tmp_root}/lower-plan" 2>"${tmp_root}/lower-plan.err"; then
  echo "error: dag-plan accepted a build number that goes down" >&2
  exit 1
fi
grep -q "the build number of dag-inc.pkg 1.0.0 goes down: the recipe has 0, and noarch of the channel has 1" "${tmp_root}/lower-plan.err"

# C295 end-to-end reproducibility test on the `.conda` path:
# Rebuild already-published `dag-base` (`1.0.0`) with identical `(subdir, name, version, filename)`
# but different archive bytes (`rebuilt_sha256 != published_sha256`).
# 1) `build.sh` MUST report a reproducibility finding in `reproducibility-findings.json`,
#    consume the PUBLISHED bytes (without `repro-drift.txt`) in downstream `dag-repro-child`,
#    and omit `dag-base` from `manifest.sha256` (never overwriting it).
# 2) `publish.sh --channel` given a drifted `dag-base` alongside a new `dag-repro-child` MUST
#    report the reproducibility finding, send ZERO `PUT` for `dag-base`, publish ONLY `dag-repro-child`,
#    and leave the original published `dag-base` bytes on MinIO untouched!
orig_base_line="$(grep "  ${native_platform}/dag-base-1.0.0-" "${pub1_manifest}")"
orig_base_sha="$(awk '{print $1}' <<<"${orig_base_line}")"
orig_base_rel="$(awk '{print $2}' <<<"${orig_base_line}")"
orig_base_fn="${orig_base_rel#*/}"
orig_base_build="${orig_base_fn#dag-base-1.0.0-}"
orig_base_build="${orig_base_build%.conda}"

repro_recipes="${tmp_root}/repro-recipes"
mkdir -p "${repro_recipes}/dag-base" "${repro_recipes}/dag-repro-child"
cat > "${repro_recipes}/dag-base/recipe.yaml" <<YAML
package:
  name: dag-base
  version: "1.0.0"

build:
  number: 0
  string: "${orig_base_build}"
  script:
  - mkdir -p "\$PREFIX/share/dag-base"
  - echo "NON_REPRODUCIBLE_DRIFT" > "\$PREFIX/share/dag-base/repro-drift.txt"

about:
  license: Apache-2.0
  summary: Drifted rebuild of already-published dag-base for C295 test
YAML

cat > "${repro_recipes}/dag-repro-child/recipe.yaml" <<'YAML'
package:
  name: dag-repro-child
  version: "1.0.0"

build:
  number: 0
  noarch: generic
  script:
  - test ! -f "$PREFIX/share/dag-base/repro-drift.txt"
  - test -f "$PREFIX/lib/libdagbase.so.1"
  - mkdir -p "$PREFIX/share/dag-repro-child"
  - echo "used-published-artifact" > "$PREFIX/share/dag-repro-child/ok.txt"

requirements:
  host:
  - dag-base ==1.0.0
  run:
  - dag-base ==1.0.0

about:
  license: Apache-2.0
  summary: Proves downstream wave uses published dag-base artifact under C295
YAML

# On macOS, container `rattler-build` reaches MinIO via `host.docker.internal`, while host
# `inflexa-catalog` reaches MinIO via `127.0.0.1`; pass a local file mirror of the live channel
# to `build.sh` AND pass MinIO HTTP URL to `publish.sh --channel` inside the Linux container!
live_repro_chan="${tmp_root}/live-repro-chan"
mkdir -p "${live_repro_chan}/noarch" "${live_repro_chan}/${native_platform}" "${live_repro_chan}/${other_platform}"
cp -R "${build1_out}/noarch"/* "${live_repro_chan}/noarch/"
cp -R "${build1_out}/${native_platform}"/* "${live_repro_chan}/${native_platform}/"
run_index_channel_fs "${rattler_index_bin}" "${live_repro_chan}" "${runtime_image}"

repro_build_out="${tmp_root}/repro-build-out"
if ! bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${repro_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${repro_build_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${live_repro_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2 2>"${tmp_root}/c295-build.err"; then
  cat "${tmp_root}/c295-build.err" >&2
  exit 1
fi

grep -q '\[reproducibility-finding\]' "${tmp_root}/c295-build.err"
# C301 Point 2 proof: C295 reconciliation in `build.sh` MUST stage reconciled archives in ephemeral
# tmp_work, NEVER writing `.conda` outputs into persistent `${rattler_cache}/conda/`.
test ! -d "${rattler_cache}/conda"
if grep -q "  ${orig_base_rel}" "${repro_build_out}/manifest.sha256"; then
  echo "error: C295 build.sh included already-published drifted archive in manifest.sha256" >&2
  exit 1
fi
grep -q '  noarch/dag-repro-child-1.0.0-' "${repro_build_out}/manifest.sha256"
# CF55 proof: reconciled `status=published` archive is emitted into `manifest-reconciled.sha256`.
grep -q "^${orig_base_sha}  ${orig_base_rel}$" "${repro_build_out}/manifest-reconciled.sha256"
python3 -I - "${repro_build_out}/reproducibility-findings.json" "${orig_base_fn}" "${orig_base_sha}" <<'PY'
import json, sys
from pathlib import Path
findings = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
assert len(findings) == 1, findings
f = findings[0]
assert f["filename"] == sys.argv[2], f
assert f["published_sha256"] == sys.argv[3], f
assert f["rebuilt_sha256"] != sys.argv[3], f
PY

# Now build drifted `dag-base` cold (so it enters staging) and pass it + `dag-repro-child` to
# `publish.sh --channel` against live MinIO: MUST report reproducibility finding, send ZERO PUT
# for `dag-base`, publish ONLY `dag-repro-child`, and preserve original MinIO `dag-base` SHA-256!
drift_only_recipes="${tmp_root}/drift-only-recipes"
mkdir -p "${drift_only_recipes}"
cp -R "${repro_recipes}/dag-base" "${drift_only_recipes}/"
drift_only_out="${tmp_root}/drift-only-out"
bash "${SCRIPT_DIR}/build.sh" \
  --recipes-dir "$(stage_recipes "${drift_only_recipes}")" \
  --target-platform "${native_platform}" \
  --noarch-build-platform "${native_platform}" \
  --output-dir "${drift_only_out}" \
  --cache-dir "${rattler_cache}" \
  --channel "file://${empty_chan}" \
  --lock "${REPO_ROOT}/pixi.lock" \
  --provisioner-image "${provisioner_image}" \
  --runtime-image "${runtime_image}" \
  --rattler-index "${rattler_index_bin}" \
  ${gate_bin_args[@]+"${gate_bin_args[@]}"} \
  --parallel-builds 1:2

pub3_pkgs="${tmp_root}/pub3-pkgs"
mkdir -p "${pub3_pkgs}/noarch" "${pub3_pkgs}/${native_platform}"
cp -- "${repro_build_out}"/noarch/dag-repro-child-*.conda "${pub3_pkgs}/noarch/"
cp -- "${drift_only_out}/${orig_base_rel}" "${pub3_pkgs}/${orig_base_rel}"
pub3_manifest="${tmp_root}/pub3-manifest.sha256"
"${inflexa_catalog_bin}" write-manifest \
  --packages-dir "${pub3_pkgs}" \
  --out "${pub3_manifest}" \
  --subdir noarch --subdir "${native_platform}" >/dev/null
pub3_manifest_sha="$(sha256_of "${pub3_manifest}")"

if [[ "$(uname -s)" == "Linux" ]]; then
  pub3_chan_url="${minio_chan_url}"
else
  pub3_chan_url="http://127.0.0.1:9000/${TEST_BUCKET}/ci-smoke/run1"
fi
: > "${proxy_log}"
pub3_effective="${tmp_root}/pub3-effective.sha256"
if ! run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/run1 \
  --channel "${pub3_chan_url}" \
  --reproducibility-out "${tmp_root}/pub3-repro.json" \
  --effective-manifest-out "${pub3_effective}" \
  --packages-dir "${pub3_pkgs}" \
  --manifest "${pub3_manifest_sha}:${pub3_manifest}" 2>"${tmp_root}/c295-pub.err"; then
  cat "${tmp_root}/c295-pub.err" >&2
  exit 1
fi

grep -q '\[reproducibility-finding\]' "${tmp_root}/c295-pub.err"
# KF45 / CF49 proof: reconciled effective manifest holds `orig_base_sha` (published bytes) + new `dag-repro-child`.
grep -q "^${orig_base_sha}  ${orig_base_rel}$" "${pub3_effective}"
grep -q '  noarch/dag-repro-child-1.0.0-' "${pub3_effective}"
python3 -I - "${tmp_root}/pub3-repro.json" "${proxy_log}" "${minio_chan_url}/${orig_base_rel}" "${orig_base_fn}" "${orig_base_sha}" <<'PY'
import hashlib, json, sys, urllib.request
from pathlib import Path

findings = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
assert len(findings) == 1 and findings[0]["filename"] == sys.argv[4], findings
assert findings[0]["published_sha256"] == sys.argv[5] and findings[0]["rebuilt_sha256"] != sys.argv[5], findings

entries = [json.loads(l) for l in Path(sys.argv[2]).read_text(encoding="utf-8").splitlines() if l.strip()]
conda_puts = [e for e in entries if e["method"] == "PUT" and e["path"].endswith(".conda")]
assert len(conda_puts) == 1 and "dag-repro-child" in conda_puts[0]["path"], conda_puts
assert not any(sys.argv[4] in e["path"] for e in conda_puts), conda_puts

live_bytes = urllib.request.urlopen(sys.argv[3], timeout=15).read()
live_sha = hashlib.sha256(live_bytes).hexdigest()
assert live_sha == sys.argv[5], f"published archive overwritten! expected {sys.argv[5]}, got {live_sha}"
PY

# CF55 end-to-end unlocked all-reconciled publish + smoke-install test:
# Empty new-build manifest + `manifest-reconciled.sha256` from `build.sh` (NO `--plan`) ->
# `publish.sh` confirms reconciled digest against live MinIO, sends no PUT of a package, writes
# `cf55-effective.sha256`, and `smoke-install.sh` installs the reconciled package anonymously!
cf55_empty_pkgs="${tmp_root}/cf55-empty-pkgs"
mkdir -p "${cf55_empty_pkgs}"
cf55_rec_sha="$(sha256_of "${repro_build_out}/manifest-reconciled.sha256")"
cf55_effective="${tmp_root}/cf55-effective.sha256"
: > "${proxy_log}"
run_publish_s3_local \
  --publish-mode test-prefix \
  --prefix ci-smoke/run1 \
  --channel "${pub3_chan_url}" \
  --effective-manifest-out "${cf55_effective}" \
  --packages-dir "${cf55_empty_pkgs}" \
  --manifest "${empty_pub_sha}:${empty_pub_manifest}" \
  --reconciled-manifest "${cf55_rec_sha}:${repro_build_out}/manifest-reconciled.sha256"
assert_index_only ci-smoke/run1
grep -q "^${orig_base_sha}  ${orig_base_rel}$" "${cf55_effective}"

echo "=== [7/7] Anonymous pixi install smoke tests: HTTP, C295 effective manifest (KF45/CF49/CF55), --expect-archive, file://, empty fallback, PUT 200 fail, timeout fail, wrong-arch fail (D9, W3, KF15, CF07) ==="
bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http \
  --check-write-reject \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --manifest "${cf55_effective}" \
  --retry-seconds 10

bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http \
  --check-write-reject \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --manifest "${pub3_effective}" \
  --expect-archive "${orig_base_rel}" \
  --retry-seconds 10

# KF45 / CF49 negative contrast: pre-reconciliation manifest with drifted rebuilt sha256 MUST fail smoke!
if bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --manifest "${pub3_manifest}" \
  --expect-archive "${orig_base_rel}" \
  --retry-seconds 5 2>"${tmp_root}/cf49-pre.err"; then
  echo "error: pre-reconciliation manifest with drifted sha256 unexpectedly passed smoke-install.sh" >&2
  exit 1
fi
grep -q "sha256 mismatch" "${tmp_root}/cf49-pre.err"

bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http \
  --check-write-reject \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --manifest "${pub2_manifest}" \
  --retry-seconds 10

# KF15 + CF20: Explicit `--expect-archive` positive case (taking priority over earlier-sorted
# manifest entries!) + empty-manifest fallback case.
inc_rel="$(awk '{print $2}' "${pub2_manifest}")"
bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --manifest "${pub1_manifest}" \
  --expect-archive "${inc_rel}" \
  --retry-seconds 10 > "${tmp_root}/cf20-smoke.log"
grep -q "verified ${inc_rel}" "${tmp_root}/cf20-smoke.log"

bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --manifest "${empty_pub_manifest}" \
  --retry-seconds 5

# KF15: `file://` mode indexed with SHA-256-locked `rattler-index fs`.
file_chan_dir="${tmp_root}/smoke-file-chan"
mkdir -p "${file_chan_dir}/noarch" "${file_chan_dir}/linux-64" "${file_chan_dir}/linux-aarch64"
cp -- "${build1_out}"/noarch/*.conda "${inc_build_out}"/noarch/*.conda "${file_chan_dir}/noarch/"
cp -- "${build1_out}/${native_platform}"/*.conda "${file_chan_dir}/${native_platform}/"
run_index_channel_fs "${rattler_index_bin}" "${file_chan_dir}" "${runtime_image}"
bash "${SCRIPT_DIR}/smoke-install.sh" "file://${file_chan_dir}" \
  --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --expect-archive "${inc_rel}" \
  --retry-seconds 5

# KF15: Anonymous PUT returning HTTP 200 MUST fail `--check-write-reject`.
put200_dir="${tmp_root}/put200-root"
mkdir -p "${put200_dir}/chan"
cp -R "${file_chan_dir}"/* "${put200_dir}/chan/"
put200_port_file="${tmp_root}/put200.port"
python3 -I - "${put200_dir}" "${put200_port_file}" <<'PY' &
import http.server, os, sys
os.chdir(sys.argv[1])
class WritableHandler(http.server.SimpleHTTPRequestHandler):
    def do_PUT(self):
        length = int(self.headers.get("Content-Length", "0"))
        if length:
            self.rfile.read(length)
        self.send_response(200)
        self.end_headers()
    def log_message(self, fmt, *args): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), WritableHandler)
open(sys.argv[2], "w").write(str(srv.server_address[1]))
srv.serve_forever()
PY
put200_srv_pid=$!
wait_for_port_file "${put200_port_file}" pid "${put200_srv_pid}" 15
put200_port="$(cat "${put200_port_file}")"
if bash "${SCRIPT_DIR}/smoke-install.sh" "http://127.0.0.1:${put200_port}/chan" \
  --local-http --check-write-reject --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" --retry-seconds 2 2>"${tmp_root}/put200b.err"; then
  echo "error: smoke-install.sh unexpectedly passed on HTTP 200 anonymous PUT" >&2
  exit 1
fi
grep -q "returned HTTP 200" "${tmp_root}/put200b.err"

# A channel with an index of the shards MUST fail: a client does not see a newer package there.
echo "an old index" > "${put200_dir}/chan/linux-64/repodata_shards.msgpack.zst"
for shard_url in "http://127.0.0.1:${put200_port}/chan" "file://${put200_dir}/chan"; do
  if bash "${SCRIPT_DIR}/smoke-install.sh" "${shard_url}" \
    --local-http --platform "${native_platform}" \
    --inflexa-catalog-bin "${inflexa_catalog_bin}" --retry-seconds 1 2>"${tmp_root}/smoke-shards.err"; then
    echo "error: smoke-install.sh accepted an index of the shards in ${shard_url}" >&2
    exit 1
  fi
  grep -q "linux-64/repodata_shards.msgpack.zst returned HTTP 200 (expected 404)\|/linux-64 has an index of the shards" "${tmp_root}/smoke-shards.err"
done
kill "${put200_srv_pid}" 2>/dev/null || true
wait "${put200_srv_pid}" 2>/dev/null || true
put200_srv_pid=""

# KF15: Missing expected archive convergence timeout MUST fail closed.
if bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --expect-archive "noarch/does-not-exist-1.0.0-0.conda" \
  --retry-seconds 1 2>"${tmp_root}/smoke-timeout.err"; then
  echo "error: smoke-install.sh unexpectedly passed for missing expected archive" >&2
  exit 1
fi
grep -q "did not converge" "${tmp_root}/smoke-timeout.err"

# KF15 & CF07: Malformed --expect-archive and opposite-arch --expect-archive MUST fail closed.
if bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --expect-archive "noarch/../escape-1.0.0-0.conda" 2>"${tmp_root}/smoke-badarch.err"; then
  echo "error: smoke-install.sh accepted malformed --expect-archive" >&2
  exit 1
fi
grep -q "invalid expected archive entry" "${tmp_root}/smoke-badarch.err"

if bash "${SCRIPT_DIR}/smoke-install.sh" "${minio_chan_url}" \
  --local-http --platform "${native_platform}" \
  --inflexa-catalog-bin "${inflexa_catalog_bin}" \
  --expect-archive "${other_platform}/r-onlyother-1.0.0-0.conda" 2>"${tmp_root}/smoke-wrongplat.err"; then
  echo "error: smoke-install.sh silently skipped opposite-arch --expect-archive (CF07)" >&2
  exit 1
fi
grep -q "no archive compatible with --platform" "${tmp_root}/smoke-wrongplat.err"

# Negative smoke-install URL checks (including KF27 double trailing slash, dot segments, reserved).
for bad_url in \
  "https://evil.example" \
  "http://packages.inflexa.dev" \
  "https://packages.inflexa.dev/../escape" \
  "https://packages.inflexa.dev/ci//" \
  "https://packages.inflexa.dev/ci/." \
  "https://packages.inflexa.dev/ci/./run1" \
  "https://packages.inflexa.dev/noarch/x"; do
  if bash "${SCRIPT_DIR}/smoke-install.sh" "${bad_url}" \
    --inflexa-catalog-bin "${inflexa_catalog_bin}" 2>/dev/null; then
    echo "error: smoke-install.sh accepted disallowed URL ${bad_url}" >&2
    exit 1
  fi
done

echo "=== ALL scripts/dag-ci/test.sh CHECKS PASSED (${native_platform}) ==="
