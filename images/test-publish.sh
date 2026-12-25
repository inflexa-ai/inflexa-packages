#!/usr/bin/env bash
# Tests of images/publish.sh and of the commands `key`, `push`, and `exists` of
# images/source-bundle.sh, on two registries on localhost.
#   images/test-publish.sh
set -euo pipefail
export LC_ALL=C

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
readonly staging_port=5971 public_port=5972 stall_port=5973
readonly staging="test-staging-$$" public="test-public-$$"
readonly from="localhost:${staging_port}" to="localhost:${public_port}"
readonly key="0123abcd"
work="$(mktemp -d)"
cleanup() {
  [[ -z "${proxy}" ]] || kill "${proxy}" 2>/dev/null || true
  docker rm --force --volumes "${staging}" "${public}" "test-sources-$$" >/dev/null 2>&1 || true
  docker image rm --force "${from}"/runtime:{amd64,arm64,new} "${from}"/{runtime,provisioner}:sources-{"${key}",new} \
    ${list:+"$(bundle_of "${list}")"} >/dev/null 2>&1 || true
  rm -rf "${work}"
}
proxy=""
trap cleanup EXIT
failures=0
list=""

check() {
  local name="$1"
  shift
  if "$@"; then
    echo "ok: ${name}"
  else
    echo "FAIL: ${name}" >&2
    failures=$((failures + 1))
  fi
}

digest_of() {
  docker buildx imagetools inspect "$1" --format '{{json .Manifest}}' 2>/dev/null | jq -r .digest
}

bundle_of() { echo "${to}/runtime:sha256-${1#sha256:}-source"; }
quiet() { "$@" >"${work}/out" 2>&1 || { cat "${work}/out" >&2; return 1; }; }
fails() { ! "$@" >"${work}/out" 2>&1; }
fails_with() { local text="$1"; shift; fails "$@" && grep -qF -- "${text}" "${work}/out"; }
same_digest() { [[ -n "$(digest_of "$1")" && "$(digest_of "$1")" == "$(digest_of "$2")" ]]; }
equal() { [[ "$1" == "$2" ]]; }
differs() { [[ -n "$2" && "$1" != "$2" ]]; }

# The key.
mkdir -p "${work}"/in/{amd64,arm64}/conda/a-1-0
echo a=1 | tee "${work}/in/amd64/debian.txt" > "${work}/in/arm64/debian.txt"
echo recipe | tee "${work}/in/amd64/conda/a-1-0/meta.yaml" > "${work}/in/arm64/conda/a-1-0/meta.yaml"
first="$("${here}/source-bundle.sh" key "${work}/in")"
cp -R "${work}/in" "${work}/copy"
touch -t 200001010000 "${work}/copy/arm64/debian.txt"
check "key: the time of a file does not change it" equal "${first}" "$("${here}/source-bundle.sh" key "${work}/copy")"
echo a=2 > "${work}/copy/arm64/debian.txt"
check "key: another Debian version changes it" differs "${first}" "$("${here}/source-bundle.sh" key "${work}/copy")"
cp "${work}/in/arm64/debian.txt" "${work}/copy/arm64/debian.txt"
mv "${work}/copy/arm64/conda/a-1-0" "${work}/copy/arm64/conda/a-1-1"
check "key: another conda build changes it" differs "${first}" "$("${here}/source-bundle.sh" key "${work}/copy")"
rm "${work}/copy/arm64/debian.txt"
check "key: absent inputs of one platform are an error" \
  fails_with "has no inputs of arm64" "${here}/source-bundle.sh" key "${work}/copy"
mkdir -p "${work}/tree/crates/inflexa-catalog"
cp -R "${here}" "${work}/tree/images"
cp -R "${here}/../crates/inflexa-catalog/src" "${work}/tree/crates/inflexa-catalog/src"
check "key: another folder of the repository does not change it" \
  equal "${first}" "$("${work}/tree/images/source-bundle.sh" key "${work}/in")"
for maker in images/{source-bundle.sh,source-pins.txt,sources.Dockerfile} \
  crates/inflexa-catalog/src/{dag_common,image_sources}.rs; do
  cp "${work}/tree/${maker}" "${work}/maker"
  echo >> "${work}/tree/${maker}"
  check "key: another ${maker} changes it" \
    differs "${first}" "$("${work}/tree/images/source-bundle.sh" key "${work}/in")"
  cp "${work}/maker" "${work}/tree/${maker}"
done
cp -R "${work}/in" "${work}/linked"
ln -s meta.yaml "${work}/linked/amd64/conda/a-1-0/link"
check "key: a symbolic link in the inputs is an error" \
  fails_with "a file that is not regular" "${here}/source-bundle.sh" key "${work}/linked"

# The publication.
"${here}/local-registry.sh" "${staging}" "${staging_port}"
"${here}/local-registry.sh" "${public}" "${public_port}"
for arch in amd64 arm64; do
  mkdir "${work}/${arch}"
  echo "${arch}" > "${work}/${arch}/file"
  printf 'FROM scratch\nCOPY file /\n' > "${work}/${arch}/Dockerfile"
  docker build --quiet --provenance=false --platform "linux/${arch}" --tag "${from}/runtime:${arch}" "${work}/${arch}" >/dev/null
  docker push --quiet "${from}/runtime:${arch}" >/dev/null
done
amd64="$(digest_of "${from}/runtime:amd64")"
arm64="$(digest_of "${from}/runtime:arm64")"
docker buildx imagetools create --tag "${from}/runtime:list" "${from}/runtime@${amd64}" "${from}/runtime@${arm64}" 2>/dev/null
list="$(digest_of "${from}/runtime:list")"
publish=("${here}/publish.sh" "${to}/runtime" "${key}")

check "bundle: it does not exist before the push" equal false "$("${here}/source-bundle.sh" exists "${to}" "${key}")"
check "bundle: a registry that gives no answer is an error" \
  fails_with "localhost:1" "${here}/source-bundle.sh" exists localhost:1 "${key}"
absent="runtime:sources-${key}: not found"
check "publish: an image without a bundle is an error" \
  fails_with "${absent}" "${publish[@]}" amd64 "${from}/runtime@${amd64}"
check "publish: a list without a bundle is an error" \
  fails_with "${absent}" "${publish[@]}" list "${from}/runtime@${list}"
for tag in amd64 list; do
  check "publish: the image ${tag} is not public" \
    fails_with "runtime:${tag}: not found" docker buildx imagetools inspect "${to}/runtime:${tag}"
done

mkdir -p "${work}/bundle/sources/debian"
echo source > "${work}/bundle/sources/debian/a_1.dsc"
for part in debian conda; do
  tar -C "${work}/bundle" -cf "${work}/bundle/${part}.tar" sources
done
"${here}/source-bundle.sh" push "${work}/bundle" "${from}" "${to}" "${key}" >/dev/null
check "bundle: it exists after the push" equal true "$("${here}/source-bundle.sh" exists "${to}" "${key}")"

for arch in amd64 arm64; do
  check "publish: ${arch}" quiet "${publish[@]}" "commit-${arch}" "${from}/runtime@${!arch}"
  check "publish: ${arch} is public with its digest" equal "${!arch}" "$(digest_of "${to}/runtime:commit-${arch}")"
  check "publish: ${arch} has its bundle" same_digest "$(bundle_of "${!arch}")" "${to}/runtime:sources-${key}"
done
# As in the job `manifest`, the list has the platform images that are public.
docker buildx imagetools create --tag "${from}/runtime:list" "${to}/runtime@${amd64}" "${to}/runtime@${arm64}" 2>/dev/null
check "publish: the list of the public images is the same one" equal "${list}" "$(digest_of "${from}/runtime:list")"
check "publish: the list" quiet "${publish[@]}" commit,latest "${from}/runtime@${list}"
check "publish: the list is public with its digest" equal "${list}" "$(digest_of "${to}/runtime:commit")"
check "publish: the list has two platforms" equal "amd64 arm64" \
  "$(docker buildx imagetools inspect --raw "${to}/runtime:commit" | jq -r '[.manifests[].platform.architecture] | join(" ")')"
check "publish: the list has its tags" same_digest "${to}/runtime:commit" "${to}/runtime:latest"
check "publish: the list has its bundle" same_digest "$(bundle_of "${list}")" "${to}/runtime:sources-${key}"

# The registry writes one line for each request.
order="$(docker logs "${public}" 2>&1 | grep -oE '"PUT /v2/runtime/manifests/[^ ]+' | sed 's|.*/||')"
before() { [[ "$(grep -nxF -m1 -- "$1" <<<"${order}" | cut -d: -f1)" -lt "$(grep -nxF -m1 -- "$2" <<<"${order}" | cut -d: -f1)" ]]; }
check "order: the bundle of a platform image is first" before "sha256-${amd64#sha256:}-source" commit-amd64
check "order: the bundle of the list is first" before "sha256-${list#sha256:}-source" commit

# A buildx that changes the bytes of the image.
mkdir "${work}/bin"
printf '#!/usr/bin/env bash\n"%s" "$@"\nif [[ " $* " == *" --dry-run "* ]]; then echo other; fi\n' "$(command -v docker)" > "${work}/bin/docker"
chmod +x "${work}/bin/docker"
check "publish: a copy with another digest is an error" \
  fails_with "a copy of ${from}/runtime@${amd64} has the digest" \
  env "PATH=${work}/bin:${PATH}" "${publish[@]}" other "${from}/runtime@${amd64}"
check "publish: this copy is not public" \
  fails_with "runtime:other: not found" docker buildx imagetools inspect "${to}/runtime:other"
check "publish: a source without a digest is an error" \
  fails_with "usage:" "${publish[@]}" other "${from}/runtime:amd64"

# The faults of an upload. The limit and the pause are short here, and another
# limit or another pause in upload.sh is an error.
real_docker="$(command -v docker)"
mkdir "${work}/fast"
cat > "${work}/fast/timeout" <<EOF
#!/usr/bin/env bash
[[ "\$1 \$2 \$3" == "-k 10 300" ]] || { echo "another limit: \$*" >&2; exit 99; }
shift 3
exec "$(command -v timeout)" -k 1 "\${LIMIT:-10}" "\$@"
EOF
cat > "${work}/fast/sleep" <<EOF
#!/usr/bin/env bash
[[ "\$*" == 10 ]] || { echo "another pause: \$*" >&2; exit 99; }
echo >> "${work}/pauses"
EOF
chmod +x "${work}/fast"/*
fast=(env "PATH=${work}/fast:${PATH}")
unsteady=(env "PATH=${work}/bin:${work}/fast:${PATH}")
bundle_push=("${here}/source-bundle.sh" push "${work}/bundle" "${from}")
logs() { [[ "$(grep -cE -- "$1" "${work}/out")" -eq "$2" ]]; }
exits_with() { local want="$1" rc=0; shift; "$@" >"${work}/out" 2>&1 || rc=$?; [[ "${rc}" -eq "${want}" ]]; }

# A docker whose first copy to each reference fails.
cat > "${work}/bin/docker" <<EOF
#!/usr/bin/env bash
if [[ " \$* " == *" imagetools create "* && " \$* " != *" --dry-run "* ]]; then
  attempted="${work}/attempted-\$(tr -c 'a-zA-Z0-9\n' - <<<"\$*")"
  if [[ ! -e "\${attempted}" ]]; then touch "\${attempted}"; echo "no answer" >&2; exit 1; fi
fi
exec "${real_docker}" "\$@"
EOF
check "bundle: a second attempt after each failed upload" quiet "${unsteady[@]}" "${bundle_push[@]}" "${to}" "${key}"
check "bundle: the log has the cause of each failed attempt" logs "^no answer" 2
check "bundle: the log has the result of each failed attempt" logs "attempt 1 of 3 failed with 1: " 2
check "publish: a second attempt after each failed upload" \
  quiet "${unsteady[@]}" "${publish[@]}" again "${from}/runtime@${amd64}"
check "publish: the log has the result of each failed attempt" logs "attempt 1 of 3 failed with 1: " 2
check "publish: the image is public after the second attempt" equal "${amd64}" "$(digest_of "${to}/runtime:again")"

# A docker whose copies never succeed.
upload=("${here}/upload.sh" "${from}/runtime@${amd64}" "${to}/runtime:never")
printf '#!/usr/bin/env bash\nexit 7\n' > "${work}/bin/docker"
: > "${work}/pauses"
check "upload: the exit code is the one of the last attempt" exits_with 7 "${unsteady[@]}" "${upload[@]}"
check "upload: there are three attempts" logs "attempt [1-3] of 3 failed with 7: " 3
check "upload: there is a pause between two attempts" equal 2 "$(wc -l < "${work}/pauses" | tr -d ' ')"
printf '#!/usr/bin/env bash\ntrap "" TERM\nexec "%s" 20\n' "$(command -v sleep)" > "${work}/bin/docker"
check "upload: a command that ignores the limit is killed" exits_with 137 "${unsteady[@]}" LIMIT=1 "${upload[@]}"
check "upload: the log names the limit for a killed command" logs "attempt [1-3] of 3 stopped at the limit of 300 s: " 3
check "upload: a source without a reference is an error" fails_with "usage:" "${here}/upload.sh" "${from}/runtime@${amd64}"

# A registry whose first upload of a layer stalls. The layers must be new,
# because buildx does not upload a layer that the registry has.
stall() {
  rm -f "${work}/stalled"
  python3 "${here}/stall-proxy.py" "${stall_port}" "${public_port}" "${work}/stalled" &
  proxy=$!
  curl --silent --fail --retry 20 --retry-delay 1 --retry-all-errors --output /dev/null "http://localhost:${stall_port}/v2/"
}
unstall() { kill "${proxy}"; wait "${proxy}" 2>/dev/null || true; proxy=""; }
echo new > "${work}/bundle/sources/debian/b_1.dsc"
for part in debian conda; do
  tar -C "${work}/bundle" -cf "${work}/bundle/${part}.tar" sources
done
stall
check "bundle: the push recovers from an upload that stalls" \
  quiet "${fast[@]}" "${bundle_push[@]}" "localhost:${stall_port}" new
check "bundle: the upload stalled" test -e "${work}/stalled"
check "bundle: the log names the limit" logs "attempt 1 of 3 stopped at the limit of 300 s: " 1
check "bundle: it is public after the stall" equal true "$("${here}/source-bundle.sh" exists "${to}" new)"
unstall
echo new > "${work}/amd64/file"
docker build --quiet --provenance=false --platform linux/amd64 --tag "${from}/runtime:new" "${work}/amd64" >/dev/null
docker push --quiet "${from}/runtime:new" >/dev/null
new="$(digest_of "${from}/runtime:new")"
stall
check "publish: an image recovers from an upload that stalls" \
  quiet "${fast[@]}" "${here}/publish.sh" "localhost:${stall_port}/runtime" new new "${from}/runtime@${new}"
check "publish: the upload of the image stalled" test -e "${work}/stalled"
check "publish: the log names the limit" logs "attempt 1 of 3 stopped at the limit of 300 s: ${from}/runtime@${new} " 1
check "publish: the image is public after the stall" equal "${new}" "$(digest_of "${to}/runtime:new")"
unstall

# The commands of images/SOURCES.txt.
docker create --quiet --pull always --name "test-sources-$$" "$(bundle_of "${list}")" none >/dev/null
docker cp "test-sources-$$:/sources" "${work}/copied" >/dev/null 2>&1
check "bundle: a person gets the files" equal source "$(cat "${work}/copied/debian/a_1.dsc")"

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} test(s) failed" >&2
  exit 1
fi
echo "all publication tests passed"
