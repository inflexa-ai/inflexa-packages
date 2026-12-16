#!/usr/bin/env bash
# Tests of build.sh, check.sh, and publish.sh of the SquashFS base catalog on
# the fixture of scripts/base-catalog/smoke (openspec spec
# `squashfs-base-catalog`). Each scenario of the spec has one case, and each
# check of check.sh has one case that shows the defect that the check reports.
#   scripts/base-catalog/test.sh
# Needs root (check.sh mounts the image) and docker, on Linux, and 1 GB in its
# temporary directory. Without sudo, run it through
# scripts/base-catalog/host-run.sh. It builds the `runtime` and `base-catalog`
# images of images/Dockerfile.
#
# The window: some cases put programs in /opt/env/bin of the host for a moment,
# because the PATH of the runtime image has /opt/env/bin first, thus only a
# program there can shadow a tool of the stage. The script refuses to run when
# /opt/env is on the host, the EXIT trap removes what the cases make, and the
# host must run no other job that uses the PATH of the runtime image.
set -euo pipefail
export LC_ALL=C

if [[ "${EUID}" -ne 0 ]]; then
  echo "must run as root: check.sh mounts the image with a loop device" >&2
  exit 2
fi
if [[ -e /opt/env ]]; then
  echo "refuses to run: /opt/env is on this host, and a case puts two programs in /opt/env/bin" >&2
  exit 2
fi
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "${here}/../.." && pwd)"
readonly here root fixture="${here}/smoke" version="test"
readonly runtime="inflexa-runtime:base-catalog-test" builder="inflexa-base-catalog:base-catalog-test"

case "$(docker info --format '{{.Architecture}}')" in
  aarch64 | arm64) arch="arm64" other_arch="amd64" ;;
  x86_64 | amd64) arch="amd64" other_arch="arm64" ;;
  *)
    echo "unknown architecture of the docker daemon" >&2
    exit 2
    ;;
esac
readonly arch other_arch

work="$(mktemp -d)"
# The directory of the host that holds the programs of the window, when this
# script made it.
made_opt_env=""
# remove_opt_env: what the window made in /opt/env of the host, then the two
# directories when no case left another file there.
remove_opt_env() {
  if [[ -e /opt/env ]]; then
    rm -f /opt/env/bin/env /opt/env/bin/find
    rmdir /opt/env/bin /opt/env 2>/dev/null ||
      echo "left on the host: /opt/env holds a file that no case made" >&2
  fi
  made_opt_env=""
}
cleanup() {
  [[ -z "${made_opt_env}" ]] || remove_opt_env
  rm -rf "${work}"
}
trap cleanup EXIT
failures=0

# expect <name> <exit status> <text> <command...>: the command exits with the
# status, and a line of its output contains the text.
expect() {
  local name="$1" want_rc="$2" want_text="$3" rc=0 out
  shift 3
  out="$("$@" 2>&1)" || rc=$?
  if [[ "${rc}" -eq "${want_rc}" ]] && grep -qF -- "${want_text}" <<<"${out}"; then
    echo "ok: ${name}"
  else
    echo "FAIL: ${name}: exit ${rc}, expected ${want_rc} and '${want_text}':" >&2
    echo "${out}" | tail -n 20 >&2
    failures=$((failures + 1))
  fi
}

# build <directory> <directory of the manifest and the lockfile> [version]
build() {
  mkdir -p "$1"
  "${here}/build.sh" --builder "${builder}" --manifest "$2/pixi.toml" --lock "$2/pixi.lock" \
    --arch "${arch}" --version "${3:-${version}}" --out "$1" >"$1/build.log" 2>&1 || {
    cat "$1/build.log"
    return 1
  }
}

# check <image> [version]: the image has its contract name in its directory.
check() {
  "${here}/check.sh" --image "$1" --builder "${builder}" --runtime "${runtime}" \
    --arch "${arch}" --version "${2:-${version}}" --lock "${fixture}/pixi.lock"
}

image() {
  echo "${work}/$1/base-catalog-${version}-${arch}.sqfs"
}

# repack <bash statements on the unpacked tree>: unpacks the image of the first
# build into the builder, runs the statements as root as one mutation, and
# packs the tree again with the flags of build.sh into <work>/mutant/ under
# the contract name. A mutation replaces the earlier one, thus the test holds
# one mutant image at a time.
repack() {
  docker run --rm --network none --mount "type=bind,source=${work},target=/w" \
    --env "VERSION=${version}" --env "ARCH=${arch}" "${builder}" \
    bash -euo pipefail -c '
      name="base-catalog-${VERSION}-${ARCH}.sqfs"
      rm -rf /work
      install -d -m 0755 /work /w/mutant
      # One processor: one run lost a hardlink of the extracted tree,
      # and the probe did not show it again. One processor takes the scheduling
      # of the extraction out of the fixture.
      unsquashfs -quiet -no-progress -no-xattrs -processors 1 -dest /work/x "/w/a/${name}" >/dev/null
      cd /work/x
      eval "$1"
      cd /work
      mksquashfs /work/x "/w/mutant/${name}" -noappend -no-recovery -no-progress -quiet -exit-on-error \
        -comp zstd -all-root -mkfs-time 0 -all-time 0 -no-xattrs
      cd /w/mutant
      sha256sum "${name}" >"${name}.sha256"
    ' bash "$1"
}

# The defect cases of publish.sh run against a fake of the AWS CLI that keeps
# the bucket in a directory: `<key>` is the object, `<key>.stored` its stored
# SHA-256, `.puts` the log of the writes. A bucket with "forbidden" in its name
# denies each request, and a bucket with "nowrite" the write of each image.
# publish.sh runs
# with bash, thus it gets the function from the environment.
aws() {
  local operation bucket="" key="" body="" if_none_match="" checksum_mode="" object
  [[ "${1:-}" == s3api ]] || { echo "fake aws: unknown command ${1:-}" >&2; return 254; }
  operation="$2"
  shift 2
  while [[ $# -ne 0 ]]; do
    case "$1" in
      --bucket) bucket="$2"; shift 2 ;;
      --key) key="$2"; shift 2 ;;
      --body) body="$2"; shift 2 ;;
      --if-none-match) if_none_match="$2"; shift 2 ;;
      --checksum-mode) checksum_mode="$2"; shift 2 ;;
      --checksum-algorithm | --output | --query) shift 2 ;;
      *) echo "fake aws: unknown argument $1" >&2; return 254 ;;
    esac
  done
  if [[ "${bucket}" == *forbidden* ]]; then
    echo "An error occurred (403) when calling the ${operation} operation: Access Denied" >&2
    return 254
  fi
  if [[ "${bucket}" == *nowrite* && "${operation}" == put-object && "${key}" == *.sqfs ]]; then
    echo "An error occurred (403) when calling the PutObject operation: Access Denied" >&2
    return 254
  fi
  object="${FAKE_S3_DIR:?}/${key}"
  case "${operation}" in
    head-object)
      if [[ ! -f "${object}" ]]; then
        echo "An error occurred (404) when calling the HeadObject operation: Not Found" >&2
        return 254
      fi
      # S3 gives a checksum only to a request with the checksum mode enabled.
      if [[ "${checksum_mode}" == "ENABLED" && -f "${object}.stored" ]]; then cat "${object}.stored"; else echo "None"; fi
      ;;
    put-object)
      echo "put ${key}" >>"${FAKE_S3_DIR}/.puts"
      if [[ -n "${if_none_match}" && -e "${object}" ]]; then
        echo "An error occurred (412) when calling the PutObject operation: PreconditionFailed" >&2
        return 254
      fi
      mkdir -p "$(dirname "${object}")"
      cp "${body}" "${object}"
      openssl dgst -sha256 -binary "${body}" | base64 | tr -d '\n' >"${object}.stored"
      echo >>"${object}.stored"
      echo "\"ETag\""
      ;;
    *) echo "fake aws: unknown operation ${operation}" >&2; return 254 ;;
  esac
}
export -f aws
# publish <bucket> <directory> <version> <arch>...: the sha256 that `build`
# exported is the one of the sidecar of each architecture, or zeros when the
# sidecar is absent.
publish() {
  local bucket="$1" directory="$2" version_of="$3" architecture sha256 arguments=()
  shift 3
  for architecture in "$@"; do
    sha256=0000000000000000000000000000000000000000000000000000000000000000
    [[ ! -f "${directory}/base-catalog-${version_of}-${architecture}.sqfs.sha256" ]] ||
      sha256="$(cut -d ' ' -f 1 "${directory}/base-catalog-${version_of}-${architecture}.sqfs.sha256")"
    arguments+=(--sha256 "${architecture}=${sha256}")
  done
  FAKE_S3_DIR="${work}/bucket" "${here}/publish.sh" --bucket "${bucket}" --directory "${directory}" \
    --version "${version_of}" "${arguments[@]}" "$@"
}

# writes <count>: the bucket got this count of writes.
writes() {
  local count=0
  [[ ! -f "${work}/bucket/.puts" ]] || count="$(wc -l <"${work}/bucket/.puts")"
  echo "the bucket got ${count} write(s)"
  [[ "${count}" -eq "$1" ]]
}

# log_lines <regular expression> <count>: the log of the last build holds this
# count of lines that match the expression.
log_lines() {
  local count
  count="$(grep -c -E "$1" "${work}/refused/build.log" || true)"
  echo "the build log holds ${count} line(s) that match"
  [[ "${count}" -eq "$2" ]]
}

docker build --quiet --file "${root}/images/Dockerfile" --target runtime --tag "${runtime}" "${root}" >/dev/null
docker build --quiet --file "${root}/images/Dockerfile" --target base-catalog --tag "${builder}" "${root}" >/dev/null

docker tag "${builder}" inflexa-base-catalog:base-catalog
echo "== the window on the host"
expect "host-run.sh gives the shell on the host the PATH of the host" 0 "/usr/sbin:/usr/bin:/sbin:/bin" \
  "${here}/host-run.sh" sh -c 'case "${PATH}" in *:/opt/env/bin:* | /opt/env/bin:*) exit 1 ;; esac; printf "%s\n" "${PATH}"'
# abort_in_window: with BASE_CATALOG_TEST_ABORT, this script stops in the
# window after its first write. The host must hold no /opt/env after that.
abort_in_window() {
  local rc=0
  BASE_CATALOG_TEST_ABORT=1 bash "${here}/test.sh" >/dev/null 2>&1 || rc=$?
  echo "the aborted script exited ${rc}"
  if [[ -e /opt/env ]]; then
    echo "/opt/env is on the host after the abort: $(find /opt/env -mindepth 1 | tr '\n' ' ')"
    return 1
  fi
  echo "/opt/env is not on the host after the abort"
}
if [[ -z "${BASE_CATALOG_TEST_ABORT:-}" ]]; then
  expect "an abort in the window leaves no /opt/env on the host" 0 "not on the host after the abort" abort_in_window
  remove_opt_env
fi
# The lookup after `nsenter` of host-run.sh runs on the host, and check.sh
# refuses a PATH that resolves one of its tools inside /opt/env. Both cases
# need the real directory.
# The flag comes before the first write: an abort after it leaves the removal
# to the trap. `mkdir` without `-p` refuses a directory that appeared after the
# start of the script.
made_opt_env=/opt/env
mkdir -m 0755 /opt/env /opt/env/bin
# The case of the abort stops this script here (BASE_CATALOG_TEST_ABORT).
[[ -z "${BASE_CATALOG_TEST_ABORT:-}" ]] || exit 1
printf '#!/bin/sh\necho "a program of /opt/env/bin of the host ran" >&2\nexit 1\n' >/opt/env/bin/env
printf '#!/bin/sh\necho "a program of /opt/env/bin of the host ran" >&2\nexit 0\n' >/opt/env/bin/find
chmod 0755 /opt/env/bin/env /opt/env/bin/find
expect "test.sh refuses to run when /opt/env is on the host" 2 "refuses to run" bash "${here}/test.sh"
expect "host-run.sh looks up no program of the host on the PATH of the image" 0 "/usr/bin/env" \
  "${here}/host-run.sh" sh -c 'command -v env'
expect "check.sh refuses a PATH that resolves a tool of the check inside /opt/env" 1 "find resolves inside /opt/env" \
  env "PATH=/opt/env/bin:${PATH}" bash "${here}/check.sh" --image "$(image a)" --builder "${builder}" \
  --runtime "${runtime}" --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"
remove_opt_env

echo "== the usage of each script"
expect "build.sh without arguments prints its usage" 2 "usage:" "${here}/build.sh"
expect "check.sh without arguments prints its usage" 2 "usage:" "${here}/check.sh"
expect "publish.sh without arguments prints its usage" 2 "usage:" "${here}/publish.sh"
expect "sha256-file.sh without arguments prints its usage" 2 "usage:" "${here}/sha256-file.sh"
expect "host-run.sh without a command prints its usage" 2 "usage:" "${here}/host-run.sh"

echo "== determinism"
build "${work}/a" "${fixture}"
build "${work}/b" "${fixture}"
expect "two builds of one lockfile give the same bytes" 0 "" cmp "$(image a)" "$(image b)"
build "${work}/other" "${fixture}" other
expect "another version gives other bytes" 1 "differ" cmp "$(image a)" "${work}/other/base-catalog-other-${arch}.sqfs"
expect "another version names the other version in manifest.json" 0 "all base catalog checks passed" \
  check "${work}/other/base-catalog-other-${arch}.sqfs" other

echo "== the build refuses what it cannot build"
mkdir -p "${work}/stale" "${work}/digest" "${work}/refused"
sed 's/^python = "3.12.*"$/python = "3.13.*"/' "${fixture}/pixi.toml" >"${work}/stale/pixi.toml"
cp "${fixture}/pixi.lock" "${work}/stale/pixi.lock"
expect "a lockfile that is not fresh for the manifest fails the build" 1 "lock file" \
  build "${work}/refused" "${work}/stale"
expect "a manifest and a lockfile in two directories fail the build" 2 "must be in one directory" \
  "${here}/build.sh" --builder "${builder}" --manifest "${work}/stale/pixi.toml" --lock "${fixture}/pixi.lock" \
  --arch "${arch}" --version "${version}" --out "${work}/refused"
cp "${fixture}/pixi.toml" "${work}/digest/"
sed 's/^  sha256: 4721f391ed90541fddacab5acf947aa0d3dc7d27b2e1e8eda2be8970586c3274$/  sha256: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/' \
  "${fixture}/pixi.lock" >"${work}/digest/pixi.lock"
expect "a wheel whose sha256 is not the one of the lockfile fails the build" 1 \
  "sha256 of six-1.17.0-py2.py3-none-any does not match the lockfile" build "${work}/refused" "${work}/digest"
mkdir -p "${work}/hash"
cp "${fixture}/pixi.toml" "${work}/hash/"
awk '!done && /^  sha256: [0-9a-f][0-9a-f]*$/ { sub(/: [0-9a-f]/, ": z"); done = 1 } { print }' \
  "${fixture}/pixi.lock" >"${work}/hash/pixi.lock"
expect "a lockfile with a sha256 that is not hex fails the build before pixi" 1 "no sha256 for" \
  build "${work}/refused" "${work}/hash"
for d in sdist component http dotdot archive refusals malformed nopath; do
  install -D "${fixture}/pixi.toml" "${work}/${d}/pixi.toml"
done
sed 's#six-1.17.0-py2.py3-none-any.whl#six-1.17.0.tar.gz#' "${fixture}/pixi.lock" >"${work}/sdist/pixi.lock"
expect "a lockfile with a pypi record that is not a wheel fails the build before pixi" 1 "is not a wheel" \
  build "${work}/refused" "${work}/sdist"
sed 's#six-1.17.0-py2.py3-none-any.whl#six%2F1.17.0-py2.py3-none-any.whl#' "${fixture}/pixi.lock" \
  >"${work}/component/pixi.lock"
expect "a lockfile with a percent escape in the name of a package fails the build before pixi" 1 \
  "one path component" build "${work}/refused" "${work}/component"
sed 's#six-1.17.0-py2.py3-none-any.whl#/..#' "${fixture}/pixi.lock" >"${work}/dotdot/pixi.lock"
expect "a lockfile with a record whose file name is .. fails the build before pixi" 1 "one path component" \
  build "${work}/refused" "${work}/dotdot"
sed 's#bzip2-1.0.8-hda65f42_10.conda#bzip2-1.0.8-hda65f42_10.tar.gz#' "${fixture}/pixi.lock" \
  >"${work}/archive/pixi.lock"
expect "a lockfile with a conda record that is not an archive fails the build before pixi" 1 \
  "is not a .conda or a .tar.bz2 archive" build "${work}/refused" "${work}/archive"
sed 's#six-1.17.0-py2.py3-none-any.whl#six-1.17.0.tar.gz#; s#bzip2-1.0.8-h4777abc_10.conda#bzip2-1.0.8-h4777abc_10.tar.gz#' \
  "${fixture}/pixi.lock" |
  awk '!done && /^  sha256: [0-9a-f][0-9a-f]*$/ { sub(/: [0-9a-f]/, ": z"); done = 1 } { print }' >"${work}/refusals/pixi.lock"
expect "a lockfile with three refused records names the wheel" 1 "six-1.17.0.tar.gz" \
  build "${work}/refused" "${work}/refusals"
expect "a lockfile with three refused records names the conda record" 1 "bzip2-1.0.8-h4777abc_10.tar.gz" \
  build "${work}/refused" "${work}/refusals"
expect "a lockfile with three refused records names the record without a sha256" 1 "no sha256 for" \
  build "${work}/refused" "${work}/refusals"
expect "a lockfile with three refused records names each in one run" 0 "holds 3 line(s)" \
  log_lines '^(the (file name|pypi record|conda record) |no sha256 for )' 3
sed 's#bzip2-1.0.8-hda65f42_10.conda#foo-1.0.conda#' "${fixture}/pixi.lock" >"${work}/malformed/pixi.lock"
expect "a conda archive that is not name-version-build stops the build with an error that names the record" 1 \
  "conda-forge/linux-64/foo-1.0.conda" build "${work}/refused" "${work}/malformed"
expect "a malformed lockfile prints no record list" 0 "holds 0 line(s)" log_lines '^(conda|pypi)	' 0
sed 's#https://conda.anaconda.org/conda-forge/linux-64/bzip2-1.0.8-hda65f42_10.conda#bzip2-1.0.8-hda65f42_10.conda#' \
  "${fixture}/pixi.lock" >"${work}/nopath/pixi.lock"
expect "a record whose URL names no file stops the build with an error that names the record" 1 \
  "does not name a file: bzip2-1.0.8-hda65f42_10.conda" build "${work}/refused" "${work}/nopath"
expect "a record whose URL names no file prints no record list" 0 "holds 0 line(s)" log_lines '^(conda|pypi)	' 0
sed 's#https://files.pythonhosted.org/packages/b7/#http://files.pythonhosted.org/packages/b7/#' "${fixture}/pixi.lock" \
  >"${work}/http/pixi.lock"
expect "a wheel whose URL is not HTTPS fails the build before unzip" 1 \
  "cannot download six-1.17.0-py2.py3-none-any over HTTPS" build "${work}/refused" "${work}/http"
expect "an unknown architecture fails the build" 2 "unknown arch" \
  "${here}/build.sh" --builder "${builder}" --manifest "${fixture}/pixi.toml" --lock "${fixture}/pixi.lock" \
  --arch riscv64 --version "${version}" --out "${work}/refused"
expect "a version with another character fails the build" 2 "version must be" \
  "${here}/build.sh" --builder "${builder}" --manifest "${fixture}/pixi.toml" --lock "${fixture}/pixi.lock" \
  --arch "${arch}" --version "bad/version" --out "${work}/refused"
expect "an absent builder image fails the build" 2 "builder image not found" \
  "${here}/build.sh" --builder inflexa-base-catalog:absent --manifest "${fixture}/pixi.toml" --lock "${fixture}/pixi.lock" \
  --arch "${arch}" --version "${version}" --out "${work}/refused"
expect "a builder image of another architecture fails the build" 2 "is for" \
  "${here}/build.sh" --builder "${builder}" --manifest "${fixture}/pixi.toml" --lock "${fixture}/pixi.lock" \
  --arch "${other_arch}" --version "${version}" --out "${work}/refused"

echo "== a program of the catalog does not win over the stage"
# A builder image with a program named like a tool of the stage in /opt/env/bin,
# the first directory of the PATH of the runtime image.
shadow="inflexa-base-catalog:shadow-test"
printf 'FROM %s\nRUN mkdir -p /opt/env/bin && printf "#!/bin/sh\\necho curl of the catalog >&2\\nexit 1\\n" >/opt/env/bin/curl && chmod 0755 /opt/env/bin/curl && printf "#!/bin/sh\\necho inflexa-pkg of the catalog >&2\\nexit 1\\n" >/opt/env/bin/inflexa-pkg && chmod 0755 /opt/env/bin/inflexa-pkg\n' \
  "${builder}" | docker build --quiet --tag "${shadow}" - >/dev/null
expect "programs with the names of the tools of the stage in /opt/env/bin do not run in the build" 0 "image:" \
  "${here}/build.sh" --builder "${shadow}" --manifest "${fixture}/pixi.toml" --lock "${fixture}/pixi.lock" \
  --arch "${arch}" --version "${version}" --out "${work}/shadow"

echo "== the check"
expect "the image passes each check" 0 "all base catalog checks passed" check "$(image a)"
repack true
expect "an image that was unpacked and packed again passes each check" 0 "all base catalog checks passed" \
  check "$(image mutant)"
mkdir -p "${work}/copy"
cp "$(image a)" "$(image a).sha256" "${work}/copy/"
expect "a copy of the image under its name passes each check" 0 "all base catalog checks passed" \
  check "$(image copy)"
# One byte of the copy changes: the next value.
byte="$(od -An -tu1 -j4096 -N1 "${work}/copy/base-catalog-${version}-${arch}.sqfs" | tr -d ' ')"
printf '%b' "\\$(printf '%03o' "$(((byte + 1) % 256))")" |
  dd of="${work}/copy/base-catalog-${version}-${arch}.sqfs" bs=1 seek=4096 conv=notrunc status=none
expect "a changed byte of the image fails the checksum check" 1 "SHA-256 file beside the image" \
  check "$(image copy)"
cp "$(image a)" "${work}/copy/"
printf '%s  /dev/null\n' "$(sha256sum /dev/null | cut -d ' ' -f 1)" >"${work}/copy/base-catalog-${version}-${arch}.sqfs.sha256"
expect "a SHA-256 file that names another file fails before the mount" 1 "SHA-256 file beside the image" \
  check "$(image copy)"
cp "$(image a).sha256" "${work}/copy/"
printf '\n' >>"${work}/copy/base-catalog-${version}-${arch}.sqfs.sha256"
expect "a SHA-256 file with a second line fails before the mount" 1 "SHA-256 file beside the image" \
  check "$(image copy)"
rm "${work}/copy/base-catalog-${version}-${arch}.sqfs.sha256"
expect "an image without its SHA-256 file fails before the mount" 2 "checksum file not found" check "$(image copy)"
expect "an unknown architecture fails the check" 2 "unknown arch" \
  "${here}/check.sh" --image "$(image a)" --builder "${builder}" --runtime "${runtime}" --arch riscv64 \
  --version "${version}" --lock "${fixture}/pixi.lock"
expect "a container of the check that does not start gives a named failure" 1 \
  "FAIL: no file is setuid or setgid, and no entry is a device, a FIFO, or a socket: the container exited 125" \
  "${here}/check.sh" --image "$(image a)" --builder "${builder}" --runtime "${runtime}-absent" \
  --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"
expect "a tool of the check that is not on the PATH stops the check" 1 "is not on the PATH: find" \
  env PATH=/nonexistent "$(command -v bash)" "${here}/check.sh" --image "$(image a)" --builder "${builder}" \
  --runtime "${runtime}" --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"
mkdir -p "${work}/badmount" "${work}/othername"
head -c 4096 /dev/urandom >"${work}/badmount/base-catalog-${version}-${arch}.sqfs"
(cd "${work}/badmount" && sha256sum "base-catalog-${version}-${arch}.sqfs" >"base-catalog-${version}-${arch}.sqfs.sha256")
expect "a file that is not a SquashFS image fails the loop mount" 1 "the read-only loop mount" \
  check "$(image badmount)"
cp "$(image a)" "${work}/othername/other-name.sqfs"
cp "$(image a).sha256" "${work}/othername/other-name.sqfs.sha256"
expect "an image without its contract name fails before the mount" 2 "must be named" check "${work}/othername/other-name.sqfs"

echo "== one defect per check"
repack 'rm -f base-env/lib/libX11.so.6*'
expect "a prefix without a library fails load-check" 1 "load-check exited 1" check "$(image mutant)"
repack true
printf '\0' >>"$(image mutant).sha256"
expect "a SHA-256 file with a NUL byte fails before the mount" 1 "names another file or another sha256" \
  check "$(image mutant)"
repack 'rm -rf pkg-cache/yaml-*'
expect "a pkg-cache directory that the lockfile names fails the check of the directories" 1 \
  "has no directory for" check "$(image mutant)"
repack 'mv pkg-cache/yaml-* pkg-cache/not-a-package-0-0'
expect "a pkg-cache directory with a name that the lockfile does not name fails the check" 1 \
  "does not name" check "$(image mutant)"
repack 'touch pkg-cache/stray'
expect "a file beside the package directories fails the check" 1 "a file beside the package directories" \
  check "$(image mutant)"
repack \
  "sed -i 's/\"version\": \"${version}\"/\"version\": \"other\"/' manifest.json"
expect "a manifest.json with another version fails the manifest check" 1 \
  "manifest.json version is 'other', expected '${version}'" check "$(image mutant)"

# mut-json.py <file> <statements on `value`>: the mutation of manifest.json or
# of sbom.cdx.json. A changed sbom.cdx.json keeps its sha256 in manifest.json
# right, so that the check reports the defect and not the digest.
cat >"${work}/mut-json.py" <<'MUTATION'
import hashlib, json, pathlib, sys
path = pathlib.Path(sys.argv[1])
value = json.loads(path.read_text())
exec(sys.argv[2], {}, {"value": value})
path.write_text(json.dumps(value, indent=1, sort_keys=True))
if path.name == "sbom.cdx.json":
    manifest_path = pathlib.Path("manifest.json")
    manifest = json.loads(manifest_path.read_text())
    manifest["sbom"]["sha256"] = hashlib.sha256(path.read_bytes()).hexdigest()
    manifest_path.write_text(json.dumps(manifest, indent=1, sort_keys=True))
MUTATION
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"built_at\"] = \"2026-01-01T00:00:00Z\""'
expect "a manifest.json with a key that the build does not write fails the check" 1 \
  "manifest.json built_at is a key that the build does not write" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"pkg_cache\"][\"built_at\"] = \"2026-01-01T00:00:00Z\""'
expect "a manifest.json with a nested key that the build does not write fails the check" 1 \
  "manifest.json pkg_cache.built_at is a key that the build does not write" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "del value[\"pkg_cache\"][\"wheels\"]"'
expect "a manifest.json without a nested key that the build writes fails the check" 1 \
  "manifest.json has no pkg_cache.wheels" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "del value[\"warm_cache\"]"'
expect "a manifest.json without a key that the build writes fails the check" 1 "has no warm_cache" \
  check "$(image mutant)"
# The shape of manifest.json is one literal at each level. walk.py prints the
# dotted path of each key of the manifest of the good image, at any depth.
cat >"${work}/walk.py" <<'WALK'
import json, sys

def walk(node, prefix):
    for key, value in node.items():
        print(f"{prefix}{key}")
        if isinstance(value, dict):
            walk(value, f"{prefix}{key}.")

walk(json.load(sys.stdin), "")
WALK
manifest_keys() {
  docker run --rm --network none --mount "type=bind,source=${work},target=/w,readonly" "${builder}" \
    bash -c 'unsquashfs -cat "$1" manifest.json | /usr/bin/python3 /w/walk.py' bash "/w/a/$(basename "$(image a)")"
}
# manifest_key <dotted path> <missing|renamed>: one key goes, or gets another
# name, at any depth.
manifest_key() {
  local path="$1" how="$2" reach="value" part key program parts
  IFS=. read -r -a parts <<<"${path}"
  key="${parts[${#parts[@]} - 1]}"
  for part in "${parts[@]:0:$(( ${#parts[@]} - 1 ))}"; do
    reach="${reach}[\"${part}\"]"
  done
  case "${how}" in
    missing) program="del ${reach}[\"${key}\"]" ;;
    renamed) program="${reach}[\"${key}-renamed\"] = ${reach}.pop(\"${key}\")" ;;
  esac
  repack "/usr/bin/python3 /w/mut-json.py manifest.json $(printf '%q' "${program}")"
}
# listed <exit status of the enumeration>: it exited 0 and wrote at least one
# key. `for path in $(...)` drops the exit status of the enumeration, thus a
# failed one runs no case of the shape and the suite stays green.
listed() {
  [[ "$1" -eq 0 && -s "${work}/manifest-keys" ]]
}
keys_rc=0
manifest_keys >"${work}/manifest-keys" || keys_rc=$?
expect "the keys of the manifest of the good image are listed" 0 "" listed "${keys_rc}"
mapfile -t manifest_path_list <"${work}/manifest-keys"
for path in "${manifest_path_list[@]}"; do
  manifest_key "${path}" missing
  expect "manifest.json without ${path} fails the check" 1 "manifest.json has no ${path}" check "$(image mutant)"
  manifest_key "${path}" renamed
  expect "manifest.json with ${path} renamed fails the check" 1 \
    "${path}-renamed is a key that the build does not write" check "$(image mutant)"
done
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"schema\"] = True"'
expect "a manifest.json whose schema is a Boolean fails the check" 1 "manifest.json schema is True, expected 1" \
  check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"warm_cache\"][\"note\"] = {\"built_at\": \"2026-01-01T00:00:00Z\"}"'
expect "a manifest.json whose note is an object fails the check" 1 \
  "manifest.json warm_cache.note is not a scalar" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"warm_cache\"][\"note\"] = \"other text\""'
expect "a manifest.json whose note is another text fails the check" 1 \
  "manifest.json warm_cache.note is 'other text'" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"environments\"][\"default\"] = \"text\""'
expect "a manifest.json whose environment is not an object fails the check" 1 \
  "manifest.json environments.default is not an object" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py manifest.json "value[\"pkg_cache\"][\"conda_packages\"] += 1"'
expect "a manifest.json with a count that the image does not hold fails the check" 1 "the image holds" \
  check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py sbom.cdx.json "value[\"components\"] = []"'
expect "an sbom.cdx.json without the packages of the lockfile fails the check" 1 \
  "has no component for" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py sbom.cdx.json "value[\"components\"].append({\"name\": \"other-package\", \"purl\": \"pkg:pypi/other-package@1.0\"})"'
expect "an sbom.cdx.json with a component that the lockfile does not name fails the check" 1 \
  "a component that the lockfile does not name" check "$(image mutant)"
repack '/usr/bin/python3 /w/mut-json.py sbom.cdx.json "value[\"serialNumber\"] = \"urn:uuid:00000000-0000-0000-0000-000000000000\""'
expect "an sbom.cdx.json with a serial number fails the check" 1 "serialNumber" check "$(image mutant)"
repack 'rm base-env/conda-meta/tzdata-*.json && /usr/bin/python3 /w/mut-json.py manifest.json "value[\"environments\"][\"default\"][\"conda_packages\"] -= 1"'
expect "a prefix without a package of its environment in the lockfile fails the check" 1 \
  "has no package: conda tzdata" check "$(image mutant)"
repack 'rm -rf warm-cache'
expect "an image without warm-cache/ fails the layout check" 1 "missing: warm-cache/" \
  check "$(image mutant)"
repack "sed -i 's#/opt/env#/other/env#g' base-env/bin/python3-config"
expect "a prefix placeholder that names another path fails the layout check" 1 "names no /opt/env" \
  check "$(image mutant)"
# A link of the image that names a file of the host: only a container that
# mounts the image reads the image, and that container does not see the host.
printf '/opt/env\n' >"${work}/host-file"
repack "ln -sfn ${work}/host-file base-env/bin/python3-config"
expect "a link of the image that names a file of the host fails the layout check" 1 \
  "is not a file of the prefix" check "$(image mutant)"
# The write probe of the read-only mount follows no link of the image to the
# host: the probe runs in a container, and an entry of the image at the path
# of the probe fails the check. probe_leaves_nothing <image>: the check names
# the entry, and the host holds no file at the target of the link.
probe_leaves_nothing() {
  local rc=0 out
  out="$(check "$1" 2>&1)" || rc=$?
  echo "the check exited ${rc}: $(grep 'the loop mount is read-only' <<<"${out}" | tr '\n' ' ')"
  [[ "${rc}" -eq 1 && ! -e "${work}/probe-target" ]] &&
    grep -q '^FAIL: the loop mount is read-only: the probe exited 3: the image holds an entry at the path of the write probe' <<<"${out}"
}
repack "ln -sfn ${work}/probe-target .write-probe"
expect "a link at the path of the write probe fails the check and leaves no file on the host" 0 \
  "the image holds an entry at the path of the write probe" probe_leaves_nothing "$(image mutant)"
repack 'touch .write-probe'
expect "a file at the path of the write probe fails the check" 1 "an entry at the path of the write probe" \
  check "$(image mutant)"
# The probe passes only on the refusal of a read-only mount: without `touch`,
# the probe fails in another way, and the check fails.
printf 'FROM %s\nUSER root\nRUN rm /usr/bin/touch\nUSER 1000\n' "${runtime}" | docker build --quiet --tag "${runtime}-notouch" - >/dev/null
expect "a runtime image without touch fails the read-only check" 1 \
  "FAIL: the loop mount is read-only: the probe exited 127" \
  "${here}/check.sh" --image "$(image a)" --builder "${builder}" --runtime "${runtime}-notouch" \
  --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"
# A prefix that is a link would give a container of the check a directory of
# the host: the check refuses it before its first container. `timeout` bounds
# a hang of the check, and is no measure of its duration. stops_at <image>
# <text>: the check ends with one failure that holds the text and with the one
# `ok:` line of the SHA-256 file, the only check before the mount, thus no
# check after the failure ran. A FIFO in place of a file that a check opens
# blocks that check without end otherwise.
stops_at() {
  local rc=0 out
  out="$(timeout 120 "${here}/check.sh" --image "$1" --builder "${builder}" --runtime "${runtime}" \
    --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock" 2>&1)" || rc=$?
  echo "the check exited ${rc} with $(grep -c '^ok:' <<<"${out}" || true) passed and $(grep -c '^FAIL:' <<<"${out}" || true) failed check(s): $(grep '^FAIL:' <<<"${out}" | tr '\n' ' ')"
  [[ "${rc}" -eq 1 && "$(grep -c '^FAIL:' <<<"${out}" || true)" -eq 1 && "$(grep -c '^ok:' <<<"${out}" || true)" -eq 1 ]] &&
    grep -q "^FAIL: .*$2" <<<"${out}"
}
repack 'rm -rf base-env && ln -s / base-env'
expect "a prefix that is a link fails the check before its mounts" 0 "1 failed check(s)" \
  stops_at "$(image mutant)" "base-env is a link"
repack 'rm -f base.lock && mkfifo base.lock'
expect "a FIFO in place of base.lock fails the check first and stops the check" 0 "1 failed check(s)" \
  stops_at "$(image mutant)" "device, FIFO, or socket: /base/base.lock"
repack 'printf "\\n" >>base.lock'
expect "a base.lock that differs from the lockfile fails" 1 "base.lock is the lockfile" \
  check "$(image mutant)"
repack 'ln -sfn /nonexistent base-env/bin/python'
expect "a symlink of a prefix to a path outside its prefix fails" 1 "is outside /opt/env" \
  check "$(image mutant)"
repack 'ln -sfn /opt/env/../../etc/passwd base-env/bin/escape'
expect "an absolute symlink with .. that resolves outside the prefix fails" 1 "resolves outside the prefix" \
  check "$(image mutant)"
# The tools of the check come from the stage, never from the image under test.
repack '
  for tool in bash readlink realpath find; do
    printf "#!/bin/sh\nexit 0\n" >"base-env/bin/${tool}"
    chmod 0755 "base-env/bin/${tool}"
  done
  ln -sfn /opt/env/../../etc/passwd base-env/bin/escape
'
expect "a program of the prefix with the name of a tool of the check does not hide a link that leaves the prefix" 1 \
  "resolves outside the prefix" check "$(image mutant)"
repack 'ln -sfn /opt/env/lib/absent.so base-env/lib/other.so'
expect "an absolute symlink to a path of the prefix that is absent fails" 1 "does not resolve" \
  check "$(image mutant)"
repack 'ln -sfn "../../pkg-cache/$(ls pkg-cache | grep "^yaml-")/lib/libyaml-0.so.2" base-env/lib/escape.so'
expect "a relative symlink of a prefix that resolves outside the prefix fails" 1 "resolves outside the prefix" \
  check "$(image mutant)"
repack 'ln -sfn missing-file base-env/bin/python'
expect "a dangling symlink of a prefix fails" 1 "does not resolve" \
  check "$(image mutant)"
repack 'file="$(find base-env/lib -mindepth 2 -maxdepth 2 -type f -print -quit)"; ln -sfn "/opt/env/${file#base-env/}" base-env/lib/alias-file'
expect "an absolute symlink to a file of the prefix passes each check" 0 "all base catalog checks passed" \
  check "$(image mutant)"
repack '
  file="$(find base-env/lib -mindepth 2 -maxdepth 2 -type f -print -quit)"
  dir="$(dirname "${file#base-env/}")"
  ln -sfn "/opt/env/${dir}" base-env/alias-dir &&
    ln -sfn "/opt/env/alias-dir/$(basename "${file}")" base-env/lib/alias-file
'
expect "an absolute symlink through an absolute symlink of the prefix passes each check" 0 \
  "all base catalog checks passed" check "$(image mutant)"
repack \
  'find base-env -type f -links +1 -print0 | while IFS= read -r -d "" f; do cp -p "$f" "$f.copy" && mv -f "$f.copy" "$f"; done'
expect "a prefix whose packages are copies fails" 1 "not a hardlink into pkg-cache/" \
  check "$(image mutant)"
repack \
  'find base-env/share/zoneinfo -type f -links +1 -print0 | while IFS= read -r -d "" f; do cp -p "$f" "$f.copy" && mv -f "$f.copy" "$f"; done'
expect "a prefix with one package as copies fails" 1 "share/zoneinfo/" \
  check "$(image mutant)"
repack 'rm base-env/share/zoneinfo/Africa/Abidjan'
expect "a prefix without a file that a record lists fails the check" 1 "is absent" check "$(image mutant)"
repack 'find base-env/share -type f -print -quit | xargs chmod 0600'
expect "a file that uid 1000 cannot read fails" 1 "cannot read " \
  check "$(image mutant)"
repack 'chmod u+s base-env/bin/python3.12'
expect "a setuid file of the image fails" 1 "setuid or setgid" \
  check "$(image mutant)"
repack 'mkfifo base-env/fifo'
expect "a FIFO of the image fails" 1 "device, FIFO, or socket" check "$(image mutant)"

echo "== the snapshot assertion of the builder stage"
mkdir -p "${work}/dockerfile"
sed "s#http://snapshot.debian.org/archive/debian/\${APT_SNAPSHOT}#http://deb.debian.org/debian#" \
  "${root}/images/Dockerfile" >"${work}/dockerfile/Dockerfile"
cp "${root}/images/Dockerfile.dockerignore" "${work}/dockerfile/Dockerfile.dockerignore"
# The header of the step and its error line hold the text of each command of
# the step, thus the last command that ran shows that the stage stopped at
# the assertion.
expect "a builder stage on an apt source that is not the snapshot stops at its assertion" 1 \
  "+ grep -q ^URIs: http://snapshot.debian.org/archive/debian/ /etc/apt" \
  bash -o pipefail -c 'docker build --progress=plain --file "$1" --target base-catalog "$2" 2>&1 |
    grep -E "^#[0-9]+ [0-9.]+ \\+ " | tail -n 1' bash "${work}/dockerfile/Dockerfile" "${root}"

echo "== the publication"
mkdir -p "${work}/bucket/base-catalog" "${work}/pairs" "${work}/large" "${work}/absentdir"
cp "$(image a)" "${work}/pairs/base-catalog-${version}-${arch}.sqfs"
cp "$(image a).sha256" "${work}/pairs/"
cp "$(image a)" "${work}/pairs/base-catalog-${version}-${other_arch}.sqfs"
printf '%s  other-name.sqfs\n' "$(cut -d ' ' -f 1 "$(image a).sha256")" \
  >"${work}/pairs/base-catalog-${version}-${other_arch}.sqfs.sha256"
expect "a SHA-256 file that names another file fails the publication before the first write" 1 "SHA-256 file" \
  publish ok "${work}/pairs" "${version}" "${arch}" "${other_arch}"
expect "the refused publication writes nothing" 0 "the bucket got 0" writes 0
rm "${work}/pairs/base-catalog-${version}-${other_arch}.sqfs.sha256"
expect "an image without its SHA-256 file fails the publication before the first write" 1 "SHA-256 file" \
  publish ok "${work}/pairs" "${version}" "${arch}" "${other_arch}"
expect "the refused publication writes nothing" 0 "the bucket got 0" writes 0
truncate -s 5368709121 "${work}/large/base-catalog-large-${arch}.sqfs"
expect "an image over the limit of put-object fails the publication before the first write" 1 "5368709120" \
  publish ok "${work}/large" large "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 0" writes 0
expect "the first publication writes each object" 0 "| published |" publish ok "${work}/a" "${version}" "${arch}"
expect "the first publication writes two objects" 0 "the bucket got 2" writes 2
expect "the second publication writes nothing" 0 "| already published |" publish ok "${work}/a" "${version}" "${arch}"
expect "the second publication leaves the two objects" 0 "the bucket got 2" writes 2
expect "an image with other bytes than the sha256 that build exported fails the publication before the first write" 1 \
  "is not the image that build checked" \
  env FAKE_S3_DIR="${work}/bucket" "${here}/publish.sh" --bucket ok --directory "${work}/a" --version "${version}" \
  --sha256 "${arch}=0000000000000000000000000000000000000000000000000000000000000000" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
expect "a publication without the sha256 of an architecture fails before the first write" 2 "no --sha256 for ${arch}" \
  env FAKE_S3_DIR="${work}/bucket" "${here}/publish.sh" --bucket ok --directory "${work}/a" --version "${version}" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
expect "a version with an absent file fails the publication" 1 "is not there" publish ok "${work}/a" absent "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
expect "a bucket that denies a read fails the publication" 1 "cannot read" publish forbidden "${work}/a" "${version}" "${arch}"
expect "the denied publication writes nothing" 0 "the bucket got 2" writes 2
object="${work}/bucket/base-catalog/base-catalog-${version}-${arch}.sqfs"
rm -f "${object}.sha256.stored"
expect "an object without a stored SHA-256 fails the publication" 1 "without a stored SHA-256" \
  publish ok "${work}/a" "${version}" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
# The bucket holds another object under the name of the version, with its own
# SHA-256, as a write of another publisher left it.
printf 'other bytes' | tee "${object}" | openssl dgst -sha256 -binary | base64 >"${object}.stored"
expect "an object of a version with other bytes fails the publication" 1 "other bytes" publish ok "${work}/a" "${version}" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
cp "$(image a)" "${work}/absentdir/base-catalog-absent-${arch}.sqfs"
printf '%s  base-catalog-absent-%s.sqfs\n' "$(cut -d ' ' -f 1 "$(image a).sha256")" "${arch}" \
  >"${work}/absentdir/base-catalog-absent-${arch}.sqfs.sha256"
expect "a bucket that denies a write fails the publication" 1 "cannot write" \
  publish nowrite "${work}/absentdir" absent "${arch}"
expect "the refused write stops the publication before the SHA-256 file" 0 "the bucket got 2" writes 2
# A publication that stopped after the image leaves the pair incomplete: the
# next publication completes it.
mkdir -p "${work}/halfdir"
cp "$(image a)" "${work}/halfdir/base-catalog-half-${arch}.sqfs"
printf '%s  base-catalog-half-%s.sqfs\n' "$(cut -d ' ' -f 1 "$(image a).sha256")" "${arch}" \
  >"${work}/halfdir/base-catalog-half-${arch}.sqfs.sha256"
cp "${work}/halfdir/base-catalog-half-${arch}.sqfs" "${work}/bucket/base-catalog/"
openssl dgst -sha256 -binary "$(image a)" | base64 >"${work}/bucket/base-catalog/base-catalog-half-${arch}.sqfs.stored"
expect "the publication after a refused write of the SHA-256 file completes the pair" 0 "| published |" \
  publish ok "${work}/halfdir" half "${arch}"
expect "the publication writes the SHA-256 file only" 0 "the bucket got 3" writes 3
# publish.sh reads and verifies each object of the version before the first
# write: an object that fails after an absent one, in the order of the
# architectures, stops the publication with nothing written.
mkdir -p "${work}/phases"
for other in "${arch}" "${other_arch}"; do
  cp "$(image a)" "${work}/phases/base-catalog-phases-${other}.sqfs"
  printf '%s  base-catalog-phases-%s.sqfs\n' "$(cut -d ' ' -f 1 "$(image a).sha256")" "${other}" \
    >"${work}/phases/base-catalog-phases-${other}.sqfs.sha256"
done
printf 'other bytes' | tee "${work}/bucket/base-catalog/base-catalog-phases-${other_arch}.sqfs" |
  openssl dgst -sha256 -binary | base64 >"${work}/bucket/base-catalog/base-catalog-phases-${other_arch}.sqfs.stored"
expect "a version with an absent object and an object of other bytes fails the publication before the first write" 1 \
  "other bytes" publish ok "${work}/phases" phases "${arch}" "${other_arch}"
expect "the refused publication writes nothing" 0 "the bucket got 3" writes 3
rm "${work}/bucket/base-catalog/base-catalog-phases-${other_arch}.sqfs.stored"
expect "a version with an absent object and an object without a stored checksum fails the publication before the first write" \
  1 "without a stored SHA-256" publish ok "${work}/phases" phases "${arch}" "${other_arch}"
expect "the refused publication writes nothing" 0 "the bucket got 3" writes 3

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} base catalog test(s) failed" >&2
  exit 1
fi
echo "all base catalog tests passed (${arch})"
