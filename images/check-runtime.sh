#!/usr/bin/env bash
# Checks of the runtime image (openspec spec `container-images`).
#   images/check-runtime.sh <runtime image>
# Needs docker and python3. The setup of the offline checks takes the pinned
# `pixi` from the `fetch` stage of images/Dockerfile, and fills the fixture
# pkg-cache with it in a container of the image, with network. The offline
# checks run with no network. The check of `solve --json` needs the network.
set -euo pipefail
export LC_ALL=C

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <runtime image>" >&2
  exit 2
fi
readonly image="$1"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
root="$(cd "${here}/.." && pwd)"
readonly root
readonly max_compressed=100000000
readonly max_inflexa_pkg=60000000
readonly contract_path="/opt/env/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin"
arch="$(docker image inspect --format '{{.Architecture}}' "${image}")"
case "${arch}" in
  amd64) platform="linux-64" ;;
  arm64) platform="linux-aarch64" ;;
  *)
    echo "unknown architecture of ${image}: ${arch}" >&2
    exit 2
    ;;
esac
readonly platform
# Each version bump merges before its pin, thus the expected version comes
# from the pin, not from crates/inflexa-pkg/Cargo.toml.
pinned_version="$(sed -nE 's|^ +https://github\.com/inflexa-ai/inflexa-packages/releases/download/inflexa-pkg-v([0-9]+\.[0-9]+\.[0-9]+)/inflexa-pkg-linux-[a-z0-9]+ .*$|\1|p' \
  "${root}/images/Dockerfile" | sort -u)"
if [[ -z "${pinned_version}" || "${pinned_version}" == *$'\n'* ]]; then
  echo "images/Dockerfile must pin one inflexa-pkg release, found: ${pinned_version:-none}" >&2
  exit 2
fi
readonly pinned_version
failures=()
work="$(mktemp -d)"
volume="runtime-smoke-$$"

cleanup() {
  rm -rf "${work}"
  docker volume rm --force "${volume}" >/dev/null 2>&1 || true
}
trap cleanup EXIT

fail() {
  echo "FAIL: $1: $2" >&2
  failures+=("$1")
}

pass() {
  echo "ok: $1"
}

summary() {
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    echo "$1" >> "${GITHUB_STEP_SUMMARY}"
  fi
}

check_size() {
  local name="runtime image is under 100 MB" sizes compressed uncompressed
  docker save --output "${work}/runtime.tar" "${image}"
  if ! sizes="$(python3 -I "${here}/layer-sizes.py" "${work}/runtime.tar")"; then
    fail "${name}" "cannot measure the layers"
    return
  fi
  rm -f "${work}/runtime.tar"
  read -r compressed uncompressed <<<"${sizes}"
  echo "runtime ${arch}: ${compressed} bytes compressed (gzip layers), ${uncompressed} bytes without compression"
  summary "| runtime | ${arch} | ${compressed} | ${uncompressed} |"
  if (( compressed < max_compressed )); then
    pass "${name}"
  else
    fail "${name}" "${compressed} bytes is not under ${max_compressed}"
  fi
}

check_inflexa_pkg_size() {
  local name="inflexa-pkg binary is at most 60 MB" size
  size="$(docker run --rm --network none "${image}" stat -c %s /usr/local/bin/inflexa-pkg)"
  if (( size <= max_inflexa_pkg )); then
    pass "${name} (${size} bytes)"
  else
    fail "${name}" "${size} bytes is more than ${max_inflexa_pkg}"
  fi
}

check_compilers() {
  local name="runtime contains zero compilers" found
  # Root reads each directory. A compiler name can have a target prefix
  # (x86_64-conda-linux-gnu-gcc) or a version suffix (gcc-14).
  found="$(docker run --rm --network none --user 0:0 "${image}" sh -c '
    for c in gcc g++ gfortran cc c++ cpp c89 c99 make gmake; do
      command -v "$c" || true
    done
    find / -xdev \( -type f -o -type l \) -regextype posix-extended \
      -regex ".*/([A-Za-z0-9_.]+-)*(gcc|g\+\+|gfortran|cc|c\+\+|cpp|c89|c99|make|gmake)(-[0-9][0-9.]*)?" \
      -print 2>/dev/null
  ')"
  if [[ -z "${found}" ]]; then
    pass "${name}"
  else
    fail "${name}" "found: $(tr '\n' ' ' <<<"${found}")"
  fi
}

check_exceptions() {
  local name="runtime holds check-exceptions.toml of the commit"
  if docker run --rm --network none "${image}" cat /usr/local/share/inflexa/check-exceptions.toml |
    cmp - "${root}/check-exceptions.toml"; then
    pass "${name}"
  else
    fail "${name}" "the file of the image is different or not readable"
  fi
}

check_profile() {
  local name="runtime holds the site profile of R of the commit"
  if docker run --rm --network none "${image}" cat /usr/local/share/inflexa/Rprofile.site |
    cmp - "${root}/images/Rprofile.site"; then
    pass "${name}"
  else
    fail "${name}" "the file of the image is different or not readable"
  fi
}

check_licenses() {
  local name="runtime has each license text and no license label" label missing
  label="$(docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.licenses"}}' "${image}")"
  missing="$(docker run --rm --network none "${image}" sh -c '
    texts=/usr/local/share/licenses/inflexa-pkg-licenses.txt
    [ "$(head -n 1 "$texts")" = "License texts of inflexa-pkg $1" ] || echo "inflexa-pkg $1"
    sed "/^Crates$/q" "$texts" | grep -q "\] crates/inflexa-pkg/src/solve/conda_names/LICENSE$" || echo parselmouth
    dpkg-query -W -f "\${Package}\n" | while read -r p; do
      [ -s "/usr/share/doc/$p/copyright" ] || echo "$p"
    done
    grep -q "sha256-<hex>-source" /usr/local/share/inflexa/SOURCES.txt || echo SOURCES.txt
  ' sh "${pinned_version}" 2>&1)"
  if [[ -z "${label}" && -z "${missing}" ]]; then
    pass "${name}"
  else
    fail "${name}" "label '${label}', no text for: $(tr '\n' ' ' <<<"${missing}")"
  fi
}

check_user() {
  local name="runtime runs as uid 1000 with HOME mode 1777" config_user ids home
  config_user="$(docker image inspect --format '{{.Config.User}}' "${image}")"
  ids="$(docker run --rm --network none "${image}" sh -c 'echo "$(id -u):$(id -g)"')"
  home="$(docker run --rm --network none "${image}" sh -c 'stat -c "%n %a %u" "$HOME"')"
  if [[ "${config_user}" == "1000:1000" && "${ids}" == "1000:1000" && "${home}" == "/home/sandbox 1777 1000" ]]; then
    pass "${name}"
  else
    fail "${name}" "config user '${config_user}', ids '${ids}', HOME '${home}'"
  fi
}

check_apt_source() {
  local name="runtime apt source is one snapshot of snapshot.debian.org" sources uris stamps
  sources="$(docker run --rm --network none "${image}" sh -c 'cat /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null || true')"
  uris="$(grep -c '^URIs:' <<<"${sources}" || true)"
  stamps="$(sed -nE 's|^URIs: http://snapshot\.debian\.org/archive/debian(-security)?/([0-9]{8}T[0-9]{6}Z)$|\2|p' <<<"${sources}" | sort -u)"
  if [[ "${uris}" -gt 0 && -n "${stamps}" && "$(wc -l <<<"${stamps}")" -eq 1 &&
        "$(grep -cE '^URIs: http://snapshot\.debian\.org/archive/debian(-security)?/[0-9]{8}T[0-9]{6}Z$' <<<"${sources}")" -eq "${uris}" &&
        "$(grep -c '^Check-Valid-Until: no$' <<<"${sources}")" -eq "${uris}" &&
        "$(grep -c '^Signed-By: /usr/share/keyrings/debian-archive-keyring\.pgp$' <<<"${sources}")" -eq "${uris}" ]] &&
     ! grep -qiE '^(deb[[:space:]]|deb-src[[:space:]]|Trusted:)' <<<"${sources}"; then
    pass "${name} (${stamps})"
  else
    fail "${name}" "$(tr '\n' ' ' <<<"${sources}")"
  fi
}

check_environment() {
  local name="runtime environment equals the contract" actual expected
  actual="$(
    {
      docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "${image}" | sed '/^$/d'
      docker run --rm --network none "${image}" readlink /usr/local/python/bin/python || true
    } | sort
  )"
  expected="$(
    {
      echo "PATH=${contract_path}"
      echo "R_LIBS_SITE=/opt/env/lib/R/library"
      echo "HOME=/home/sandbox"
      echo "RGL_USE_NULL=TRUE"
      echo "RETICULATE_PYTHON_FALLBACK=/usr/local/python/bin/python"
      echo "/opt/env/bin/python"
      echo "R_PROFILE=/usr/local/share/inflexa/Rprofile.site"
      echo "NUMBA_CPU_NAME=generic"
      echo "NUMBA_THREADING_LAYER_PRIORITY=omp tbb workqueue"
    } | sort
  )"
  if [[ "${actual}" == "${expected}" ]]; then
    pass "${name}"
  else
    fail "${name}" "$(diff <(echo "${expected}") <(echo "${actual}") | tr '\n' ' ')"
  fi
}

check_mount_points() {
  local name="runtime has empty mount points" out
  out="$(docker run --rm --network none "${image}" sh -c '
    for d in /opt/env /opt/tools; do
      [ -d "$d" ] || echo "$d is not a directory"
      [ -z "$(ls -A "$d")" ] || echo "$d is not empty"
    done
  ')"
  if [[ -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "${out}"
  fi
}

# fill_fixture: the setup of the offline checks. It fills the fixture
# pkg-cache in the volume with the pinned `pixi` of the `fetch` stage.
fill_fixture() {
  if ! docker build --quiet --file "${root}/images/Dockerfile" --target fetch --platform "linux/${arch}" \
    --output "type=local,dest=${work}/fetch" "${root}" >/dev/null; then
    echo "cannot build the fetch stage for pixi" >&2
    return 1
  fi
  # pixi goes in on stdin: a bind mount of a temporary file of the host is
  # empty on a Docker host that does not share that directory.
  docker volume create "${volume}" >/dev/null
  docker run --rm -i --user 0:0 -v "${volume}:/opt" -v "${here}/smoke:/src:ro" "${image}" sh -ec '
      cat > /tmp/pixi
      chmod 0755 /tmp/pixi
      mkdir -p /opt/smoke /opt/env
      cp /src/pixi.toml /src/pixi.lock /opt/smoke/
      PIXI_CACHE_DIR=/opt/cache /tmp/pixi install --locked --manifest-path /opt/smoke/pixi.toml >/dev/null
      chown -R 1000:1000 /opt
    ' < "${work}/fetch/fetch/pixi"
}

readonly offline_name="runtime runs inflexa-pkg materialize and load-check offline"
readonly symlink_name="runtime checks a symlink-mode prefix with --pkg-cache offline"

check_offline() {
  local name="${offline_name}" out rc
  # One volume at /opt holds the lock, pkg-cache/, and the prefix /opt/env, so
  # materialize uses hardlinks.
  rc=0
  out="$(docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    -v "${volume}:/opt" "${image}" sh -ec '
      inflexa-pkg --version
      inflexa-pkg materialize --lock /opt/smoke/pixi.lock --pkg-cache /opt/cache/pkgs --prefix /opt/env
      inflexa-pkg load-check --prefix /opt/env
    ' 2>&1)" || rc=$?
  echo "${out}"
  if [[ "${rc}" -ne 0 ]] || ! grep -qxF "inflexa-pkg ${pinned_version}" <<<"${out}" || ! grep -q '^load-check ok: /opt/env' <<<"${out}"; then
    fail "${name}" "materialize and load-check on the fixture exited ${rc}"
    return
  fi

  rc=0
  out="$(docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    -v "${volume}:/opt" "${image}" sh -c '
      rm -f /opt/env/lib/libonig.so.5*
      inflexa-pkg load-check --prefix /opt/env
    ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 1 ]] && grep -q 'libonig\.so\.5' <<<"${out}"; then
    pass "${name}"
  else
    echo "${out}"
    fail "${name}" "load-check without libonig.so.5 exited ${rc}, expected 1 and the SONAME"
  fi
}

check_symlink_mode() {
  local name="${symlink_name}" out rc=0
  # The read-only cache and the tmpfs prefix are on different devices, thus
  # materialize links in symlink mode. Without --pkg-cache, load-check refuses
  # each symlink into the cache.
  out="$(docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    -v "${volume}:/cache:ro" --tmpfs /opt/env:exec,uid=1000,gid=1000,mode=0755 "${image}" sh -ec '
      inflexa-pkg materialize --lock /cache/smoke/pixi.lock --pkg-cache /cache/cache/pkgs --prefix /opt/env
      inflexa-pkg load-check --prefix /opt/env --pkg-cache /cache/cache/pkgs
      rc=0
      inflexa-pkg load-check --prefix /opt/env || rc=$?
      echo "load-check without --pkg-cache exited ${rc}"
    ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 ]] && grep -q 'mode: symlink)$' <<<"${out}" && grep -q '^load-check ok: /opt/env' <<<"${out}" &&
     grep -qx 'load-check without --pkg-cache exited 1' <<<"${out}" && grep -q 'symlink escapes prefix to `/cache/cache/pkgs/' <<<"${out}"; then
    pass "${name}"
  else
    echo "${out}"
    fail "${name}" "expected symlink mode, load-check --pkg-cache ok, and exit 1 with 'symlink escapes prefix to /cache/cache/pkgs/' without --pkg-cache (exit ${rc})"
  fi
}

check_solve_json() {
  local name="runtime solves the fixture project with --json" out rc=0
  # lz4-c is not in the fixture lockfile, thus the solve must add it. solve
  # writes each record into an environment, thus no record is unreferenced.
  out="$(docker run --rm --cap-drop ALL --security-opt no-new-privileges \
    --tmpfs /work:uid=1000,gid=1000 --workdir /work -v "${here}/smoke/pixi.lock:/smoke/pixi.lock:ro" \
    "${image}" sh -ec '
      printf "[dependencies]\nlz4-c = \"*\"\n" > project.toml
      inflexa-pkg solve --json --base-lock /smoke/pixi.lock --project project.toml --output project.lock \
        --platform "$1" --cache-dir /work/cache
      grep -q "/$1/lz4-c-" project.lock || { echo "project.lock has no lz4-c for $1" >&2; exit 1; }
    ' sh "${platform}" 2>"${work}/solve.err")" || rc=$?
  if [[ "${rc}" -eq 0 ]] && python3 -I -c '
import json, sys
result = json.load(sys.stdin)
sys.exit(0 if result.get("outcome") == "solved" else 1)
' <<<"${out}"; then
    pass "${name}"
  else
    echo "${out}"
    cat "${work}/solve.err"
    fail "${name}" "solve --json exited ${rc}, expected 0, one JSON document with outcome solved, and lz4-c in project.lock"
  fi
}

summary "| Image | Architecture | Compressed bytes | Bytes without compression |"
summary "| --- | --- | --- | --- |"
check_size
check_inflexa_pkg_size
check_compilers
check_exceptions
check_profile
check_licenses
check_user
check_apt_source
check_environment
check_mount_points
if fill_fixture; then
  check_offline
  check_symlink_mode
else
  fail "${offline_name}" "cannot fill the fixture pkg-cache"
  fail "${symlink_name}" "cannot fill the fixture pkg-cache"
fi
check_solve_json

if [[ "${#failures[@]}" -ne 0 ]]; then
  echo "${#failures[@]} runtime check(s) failed" >&2
  exit 1
fi
echo "all runtime checks passed (${arch})"
