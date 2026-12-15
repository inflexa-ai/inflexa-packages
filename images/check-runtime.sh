#!/usr/bin/env bash
# Checks of the runtime image (openspec spec `container-images`).
#   images/check-runtime.sh <runtime image>
# Needs docker and python3. The check of the offline run takes the pinned `pixi`
# from the `fetch` stage of images/Dockerfile, and fills the fixture pkg-cache
# with it in a container of the image, with network. The run itself is offline.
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
  actual="$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "${image}" | sed '/^$/d' | sort)"
  expected="$(
    {
      echo "PATH=${contract_path}"
      echo "R_LIBS_SITE=/opt/env/lib/R/library"
      echo "HOME=/home/sandbox"
      echo "RGL_USE_NULL=TRUE"
      if [[ "${arch}" == "arm64" ]]; then
        echo "NUMBA_CPU_NAME=generic"
      fi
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

check_offline() {
  local name="runtime runs inflexa-pkg materialize and load-check offline" out rc
  if ! docker build --quiet --file "${root}/images/Dockerfile" --target fetch --platform "linux/${arch}" \
    --output "type=local,dest=${work}/fetch" "${root}" >/dev/null; then
    fail "${name}" "cannot build the fetch stage for pixi"
    return
  fi
  # One volume at /opt holds the lock, pkg-cache/, and the prefix /opt/env, so
  # materialize uses hardlinks. load-check refuses symlinks into a cache on
  # another mount (#30).
  # pixi goes in on stdin: a bind mount of a temporary file of the host is
  # empty on a Docker host that does not share that directory.
  docker volume create "${volume}" >/dev/null
  if ! docker run --rm -i --user 0:0 -v "${volume}:/opt" -v "${here}/smoke:/src:ro" "${image}" sh -ec '
      cat > /tmp/pixi
      chmod 0755 /tmp/pixi
      mkdir -p /opt/smoke /opt/env
      cp /src/pixi.toml /src/pixi.lock /opt/smoke/
      PIXI_CACHE_DIR=/opt/cache /tmp/pixi install --locked --manifest-path /opt/smoke/pixi.toml >/dev/null
      chown -R 1000:1000 /opt
    ' < "${work}/fetch/fetch/pixi"; then
    fail "${name}" "cannot fill the fixture pkg-cache"
    return
  fi

  rc=0
  out="$(docker run --rm --network none --cap-drop ALL --security-opt no-new-privileges \
    -v "${volume}:/opt" "${image}" sh -ec '
      inflexa-pkg --version
      inflexa-pkg materialize --lock /opt/smoke/pixi.lock --pkg-cache /opt/cache/pkgs --prefix /opt/env
      inflexa-pkg load-check --prefix /opt/env
    ' 2>&1)" || rc=$?
  echo "${out}"
  if [[ "${rc}" -ne 0 ]] || ! grep -q '^inflexa-pkg 0\.1\.0$' <<<"${out}" || ! grep -q '^load-check ok: /opt/env' <<<"${out}"; then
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

summary "| Image | Architecture | Compressed bytes | Bytes without compression |"
summary "| --- | --- | --- | --- |"
check_size
check_inflexa_pkg_size
check_compilers
check_user
check_apt_source
check_environment
check_mount_points
check_offline

if [[ "${#failures[@]}" -ne 0 ]]; then
  echo "${#failures[@]} runtime check(s) failed" >&2
  exit 1
fi
echo "all runtime checks passed (${arch})"
