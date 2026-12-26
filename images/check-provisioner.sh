#!/usr/bin/env bash
# Checks of the provisioner image (openspec spec `container-images`).
#   images/check-provisioner.sh <provisioner image> <runtime image of the same build>
# Needs docker and python3. The proxy check needs internet access on the host.
set -euo pipefail
export LC_ALL=C

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <provisioner image> <runtime image>" >&2
  exit 2
fi
readonly image="$1"
readonly runtime="$2"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
root="$(cd "${here}/.." && pwd)"
readonly root
readonly provisioner_path="/opt/env/bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin"
readonly locked_run=(docker run --rm --cap-drop ALL --security-opt no-new-privileges)

arch="$(docker image inspect --format '{{.Architecture}}' "${image}")"
case "${arch}" in
  amd64) platform=linux-64 ;;
  arm64) platform=linux-aarch64 ;;
  *)
    echo "unknown architecture ${arch}" >&2
    exit 2
    ;;
esac
failures=()
net="provisioner-internal-$$"
proxy="provisioner-proxy-$$"
cleanup() {
  docker rm --force "${proxy}" >/dev/null 2>&1 || true
  docker network rm "${net}" >/dev/null 2>&1 || true
}
trap cleanup EXIT

fail() {
  echo "FAIL: $1: $2" >&2
  failures+=("$1")
}

pass() {
  echo "ok: $1"
}

check_from_runtime() {
  local name="provisioner is built from runtime" runtime_layers provisioner_layers
  runtime_layers="$(docker image inspect --format '{{range .RootFS.Layers}}{{println .}}{{end}}' "${runtime}" | sed '/^$/d')"
  provisioner_layers="$(docker image inspect --format '{{range .RootFS.Layers}}{{println .}}{{end}}' "${image}" | sed '/^$/d')"
  if [[ -n "${runtime_layers}" && "$(head -n "$(wc -l <<<"${runtime_layers}")" <<<"${provisioner_layers}")" == "${runtime_layers}" ]] &&
    (( $(wc -l <<<"${provisioner_layers}") > $(wc -l <<<"${runtime_layers}") )); then
    pass "${name}"
  else
    fail "${name}" "the provisioner layers do not start with the runtime layers"
  fi
}

check_environment() {
  local name="provisioner environment and user" actual expected user
  user="$(docker image inspect --format '{{.Config.User}}' "${image}")"
  actual="$(docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "${image}" | sed '/^$/d' | sort)"
  expected="$(
    docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "${runtime}" |
      sed '/^$/d' | sed "s|^PATH=.*|PATH=${provisioner_path}|" | sort
  )"
  if [[ "${user}" == "1000:1000" && "${actual}" == "${expected}" ]]; then
    pass "${name}"
  else
    fail "${name}" "user '${user}', env diff: $(diff <(echo "${expected}") <(echo "${actual}") | tr '\n' ' ')"
  fi
}

package_name() {
  sed -E 's|.*/||; s/-[^-]+-[^-]+\.(conda|tar\.bz2)$//'
}

check_pinned() {
  local name="provisioner toolchain is pinned to base.lock" build_urls default_urls installed shared_names mismatch forbidden
  build_urls="$(python3 -I "${here}/lock-urls.py" "${root}/pixi.lock" build "${platform}")"
  default_urls="$(python3 -I "${here}/lock-urls.py" "${root}/pixi.lock" default "${platform}")"
  installed="$(docker run --rm --network none "${image}" sh -c \
    'for f in /opt/build/conda-meta/*.json; do sed -n "s/^ *\"url\": *\"\([^\"]*\)\".*/\1/p" "$f"; done' | sort)"
  # A package that build and default both lock must have the same record.
  mismatch="$(
    join <(while read -r u; do echo "$(package_name <<<"$u") $u"; done <<<"${build_urls}" | sort) \
      <(while read -r u; do echo "$(package_name <<<"$u") $u"; done <<<"${default_urls}" | sort) |
      awk '$2 != $3'
  )"
  shared_names="$(join <(package_name <<<"${build_urls}" | sort) <(package_name <<<"${default_urls}" | sort))"
  forbidden="$(docker run --rm --network none "${image}" sh -c \
    'ls /opt/build/bin | grep -E "^(python[0-9.]*|R|Rscript)$" || true')"
  if [[ "${installed}" != "${build_urls}" ]]; then
    fail "${name}" "/opt/build differs from the build environment of pixi.lock: $(diff <(echo "${build_urls}") <(echo "${installed}") | tr '\n' ' ')"
  elif [[ -n "${mismatch}" ]]; then
    fail "${name}" "build and default lock different records: $(tr '\n' ' ' <<<"${mismatch}")"
  elif ! grep -q '^gcc_impl_' <<<"${shared_names}"; then
    fail "${name}" "build and default share no gcc_impl record"
  elif [[ -n "${forbidden}" ]]; then
    fail "${name}" "/opt/build/bin holds ${forbidden}"
  else
    pass "${name} ($(wc -l <<<"${shared_names}" | tr -d ' ') records shared with default)"
  fi
}

check_r_lock() {
  local name="provisioner holds r-lock.json of the commit"
  if docker run --rm --network none "${image}" cat /usr/local/share/inflexa/r-lock.json |
    cmp - "${root}/r-lock.json"; then
    pass "${name}"
  else
    fail "${name}" "the file of the image is different or not readable"
  fi
}

check_licenses() {
  local name="provisioner has the license texts of each package and program, and no license label" label wrong
  label="$(docker image inspect --format '{{index .Config.Labels "org.opencontainers.image.licenses"}}' "${image}")"
  wrong="$(docker run --rm --network none "${image}" bash -c '
    texts=/usr/local/share/licenses/conda
    diff <(cd /opt/build/conda-meta && ls -- *.json | sed "s/\.json$//") <(ls "$texts")
    for package in "$texts"/*; do
      [ -n "$(find -L "$package" -type f -size +200c -print -quit)" ] || echo "no text in $package"
      find -L "$package" -type l
    done
    for text in gcc_impl_*/{GPL-3,LGPL-3,copyright,isl-LICENSE} sysroot_*/{LGPL-2.1,GPL-2} git-*/LGPL-2.1 pcre2-*/copyright; do
      [ -s "$texts"/$text ] || echo "no $text"
    done
    for program in uv rattler-build inflexa-r-recipes; do
      version="$("$program" --version | cut -d " " -f 2)"
      title="$(head -n 1 "/usr/local/share/licenses/$program-licenses.txt")"
      [ "$title" = "License texts of $program ${version:?}" ] || echo "$program $version has the file: $title"
    done
    for data in inflexa-pkg/src/solve/conda_names inflexa-r-recipes/src/sysreqs; do
      sed "/^Crates$/q" /usr/local/share/licenses/inflexa-r-recipes-licenses.txt |
        grep -q "\] crates/$data/LICENSE$" || echo "no license of $data"
    done
  ' 2>&1)"
  if [[ -z "${label}" && -z "${wrong}" ]]; then
    pass "${name}"
  else
    fail "${name}" "label '${label}', packages: $(tr '\n' ' ' <<<"${wrong}")"
  fi
}

# No recipe names the static libraries of GCC, thus source-pins.txt does.
check_compiler_sources() {
  local name="provisioner has a pinned source for each static library of its compiler" out libraries library missing=""
  out="$(docker run --rm --network none "${image}" \
    bash -c '"$(/opt/build/bin/gcc -print-prog-name=cc1)" -version </dev/null' 2>&1)" || true
  libraries="$(sed -nE 's/.*GMP version ([0-9.]+), MPFR version ([0-9.]+).*, MPC version ([0-9.]+), isl version isl-([0-9.]+).*/gmp-\1 mpfr-\2 mpc-\3 isl-\4/p' <<<"${out}")"
  for library in ${libraries}; do
    grep -qF -- "/${library}.tar." "${here}/source-pins.txt" || missing+=" ${library}"
  done
  if [[ -n "${libraries}" && -z "${missing}" ]]; then
    pass "${name}: ${libraries}"
  else
    fail "${name}" "no pin for:${missing}, cc1 says: ${out}"
  fi
}

check_toolchain() {
  local name="provisioner compiles C, C++, and Fortran without capabilities" out rc=0
  out="$("${locked_run[@]}" --network none --tmpfs "/work:exec,uid=1000,gid=1000" --workdir /work "${image}" bash -ec '
    printf "#include <stdio.h>\nint main(void) { puts(\"c ok\"); return 0; }\n" > a.c
    gcc a.c -o a && ./a
    printf "#include <iostream>\nint main() { std::cout << \"cxx ok\" << std::endl; }\n" > b.cpp
    g++ b.cpp -o b && ./b
    printf "program hello\n  print \"(a)\", \"fortran ok\"\nend program hello\n" > c.f90
    gfortran c.f90 -o c && ./c
    cmake --version
    make --version
    git --version
    uv --version
    rattler-build --version
    inflexa-r-recipes --version
  ' 2>&1)" || rc=$?
  echo "${out}"
  if [[ "${rc}" -eq 0 ]] && grep -qx 'c ok' <<<"${out}" && grep -qx 'cxx ok' <<<"${out}" &&
    grep -qx 'fortran ok' <<<"${out}" && grep -q '^cmake version ' <<<"${out}" && grep -q '^GNU Make ' <<<"${out}"; then
    pass "${name}"
  else
    fail "${name}" "exited ${rc}"
  fi
}

# The build script of some packages calls `ar` and `ranlib` without the triplet, for example `s2`.
check_archiver() {
  local name="provisioner has ar and ranlib, and no other plain name of binutils" out
  out="$("${locked_run[@]}" --network none --tmpfs "/work:exec,uid=1000,gid=1000" --workdir /work "${image}" bash -c '
    printf "int two(void) { return 2; }\n" > two.c
    printf "int two(void);\nint main(void) { return two() - 2; }\n" > main.c
    gcc -c two.c && ar rcs libtwo.a two.o && ranlib libtwo.a && gcc main.c libtwo.a -o main && ./main || echo "no static library"
    tools="$(ls /opt/build/*-conda-linux-gnu/bin)"
    grep -qx objdump <<<"${tools}" || echo "no list of the tools"
    for tool in ${tools}; do
      [[ "${tool}" == ar || "${tool}" == ranlib ]] || ! command -v "${tool}" || echo "has ${tool}"
    done
  ' 2>&1)"
  if [[ -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "$(tr '\n' ' ' <<<"${out}")"
  fi
}

check_proxy() {
  local name="provisioner works under HTTP_PROXY with all capabilities dropped"
  local out rc=0 ready=0 subnet
  if ! docker network create --internal "${net}" >/dev/null ||
    ! subnet="$(docker network inspect --format '{{(index .IPAM.Config 0).Subnet}}' "${net}")" ||
    [[ -z "${subnet}" ]]; then
    fail "${name}" "cannot make the internal network"
    return
  fi
  # The proxy runs in the runtime image as root, with egress on the default
  # network and a leg on the internal network, the only route out of it. It
  # admits only the clients of the internal network.
  if ! docker run -d --name "${proxy}" --user 0:0 -e SUBNET="${subnet}" "${runtime}" sh -ec '
    apt-get update -qq >/dev/null
    apt-get install -y -qq --no-install-recommends tinyproxy >/dev/null
    printf "Port 8888\nListen 0.0.0.0\nAllow %s\nTimeout 600\nMaxClients 64\nLogLevel Connect\n" "${SUBNET}" \
      > /etc/tinyproxy/check.conf
    exec tinyproxy -d -c /etc/tinyproxy/check.conf
  ' >/dev/null || ! docker network connect --alias proxy "${net}" "${proxy}"; then
    fail "${name}" "cannot start the proxy"
    return
  fi
  for _ in $(seq 1 180); do
    if docker exec "${proxy}" bash -c 'exec 3<>/dev/tcp/127.0.0.1/8888' 2>/dev/null; then
      ready=1
      break
    fi
    sleep 1
  done
  if [[ "${ready}" -ne 1 ]]; then
    docker logs "${proxy}" 2>&1 | tail -n 20
    fail "${name}" "the proxy did not listen in 180 s"
    return
  fi

  local client=("${locked_run[@]}" --network "${net}" --tmpfs "/work:exec,uid=1000,gid=1000" --workdir /work
    -v "${here}/smoke/pixi.lock:/smoke/pixi.lock:ro")
  out="$("${client[@]}" -e HTTP_PROXY=http://proxy:8888 -e HTTPS_PROXY=http://proxy:8888 \
    "${image}" bash -ec '
    set -o pipefail
    grep "^CapEff:" /proc/self/status
    printf "[dependencies]\nzstd = \"*\"\n" > project.toml
    inflexa-pkg solve --base-lock /smoke/pixi.lock --project project.toml --output project.lock \
      --platform "$1" --cache-dir /work/cache
    inflexa-r-recipes generate --cran jsonlite --out /work/recipes
    test -f /work/recipes/r-jsonlite/recipe.yaml
    uv pip compile --no-cache --quiet - <<<"six" | grep "^six=="
    git ls-remote https://github.com/inflexa-ai/inflexa-packages HEAD
    printf "%s\n" "package: {name: proxy-check, version: 1.0.0}" "requirements: {host: [tzdata]}" \
      "build: {noarch: generic, script: test -d \$PREFIX/share/zoneinfo && touch \$PREFIX/proxy-check}" > recipe.yaml
    rattler-build build --no-config --log-style plain --color never --channel conda-forge \
      --recipe recipe.yaml --output-dir /work/built
    test -f /work/built/noarch/proxy-check-1.0.0-*.conda
  ' bash "${platform}" 2>&1)" || rc=$?
  echo "${out}"
  local proxied=0
  if [[ "${rc}" -eq 0 ]] && grep -qx 'CapEff:[[:space:]]*0000000000000000' <<<"${out}"; then
    proxied=1
  fi

  local control rc_control=0
  control="$("${client[@]}" "${image}" bash -c '
    printf "[dependencies]\nzstd = \"*\"\n" > project.toml
    inflexa-pkg solve --base-lock /smoke/pixi.lock --project project.toml --output project.lock \
      --platform "$1" --cache-dir /work/cache
  ' bash "${platform}" 2>&1)" || rc_control=$?
  echo "control without the proxy (exit ${rc_control}): ${control}"

  if [[ "${proxied}" -ne 1 ]]; then
    fail "${name}" "the run through the proxy exited ${rc}"
  elif [[ "${rc_control}" -eq 0 ]] || ! grep -q 'network error' <<<"${control}"; then
    fail "${name}" "inflexa-pkg solve without the proxy did not fail with a network error"
  else
    pass "${name}"
  fi
}

check_from_runtime
check_environment
check_pinned
check_r_lock
check_licenses
check_compiler_sources
check_toolchain
check_archiver
check_proxy

if [[ "${#failures[@]}" -ne 0 ]]; then
  echo "${#failures[@]} provisioner check(s) failed" >&2
  exit 1
fi
echo "all provisioner checks passed (${arch})"
