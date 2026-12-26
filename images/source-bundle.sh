#!/usr/bin/env bash
# The source bundle of the images (openspec spec `container-images`).
#   images/source-bundle.sh inputs <provisioner image> <inputs>
#       write <inputs>/<arch>/: the Debian sources and the conda recipes of the image
#   images/source-bundle.sh key <inputs>
#       print the key of the bundle: the inputs of the two platforms and the files that make it
#   images/source-bundle.sh exists <registry> <key>
#       print true or false. A registry that gives no answer is an error
#   images/source-bundle.sh make <inputs> <inflexa-catalog> <new directory>
#       get each source, and write debian.tar and conda.tar
#   images/source-bundle.sh push <directory of make> <registry on localhost> <registry> <key>
set -euo pipefail
export LC_ALL=C

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly root
readonly makers=(
  images/source-bundle.sh
  images/source-pins.txt
  images/sources.Dockerfile
  crates/inflexa-catalog/src/dag_common.rs
  crates/inflexa-catalog/src/image_sources.rs
)

check_inputs() {
  local arch special
  for arch in amd64 arm64; do
    if [[ ! -s "$1/${arch}/debian.txt" || ! -d "$1/${arch}/conda" ]]; then
      echo "$1 has no inputs of ${arch}" >&2
      exit 1
    fi
  done
  special="$(find "$1" ! -type f ! -type d)"
  if [[ -n "${special}" ]]; then
    echo "the key cannot hold a file that is not regular: ${special}" >&2
    exit 1
  fi
}

inputs() {
  local image="$1" arch out
  arch="$(docker image inspect --format '{{.Architecture}}' "${image}")"
  out="$2/${arch}"
  mkdir -p "$2"
  mkdir "${out}"
  # A field that sed cannot read stays in the list, and then apt refuses it.
  docker run --rm --network none "${image}" sh -ec '
    dpkg-query -W -f "\${source:Package}=\${source:Version}\n"
    dpkg-query -W -f "\${Built-Using}\n" | tr "," "\n" |
      sed -E "s/^ *([^ ]+) \(= ([^)]+)\) *$/\1=\2/; /^ *$/d"
  ' | sort -u > "${out}/debian.txt"
  docker build --quiet --file "${root}/images/Dockerfile" --target conda-recipes --platform "linux/${arch}" \
    --output "type=local,dest=${out}/conda" "${root}" >/dev/null
  diff <(docker run --rm --network none "${image}" sh -ec 'cd /opt/build/conda-meta; ls -- *.json' | sed 's/\.json$//') \
    <(ls "${out}/conda") >&2
}

key() {
  check_inputs "$1"
  {
    (cd "$1" && find . -type f -print0 | sort -z | xargs -0 sha256sum)
    (cd "${root}" && sha256sum "${makers[@]}")
  } | sha256sum | cut -d ' ' -f 1
}

exists() {
  local image error
  for image in runtime provisioner; do
    if ! error="$(docker buildx imagetools inspect "$1/${image}:sources-$2" 2>&1 >/dev/null)"; then
      if [[ "${error}" == *": not found"* ]]; then
        echo false
        return
      fi
      echo "${error}" >&2
      exit 1
    fi
  done
  echo true
}

make() {
  local inputs="$1" catalog="$2" out="$3" tools part
  check_inputs "${inputs}"
  mkdir "${out}"
  out="$(cd "${out}" && pwd)"
  mkdir -p "${out}/debian/sources/debian" "${out}/conda/sources/conda"
  sort -u "${inputs}"/*/debian.txt > "${out}/debian.txt"
  docker build --quiet --file "${root}/images/Dockerfile" --target runtime-base --iidfile "${out}/tools.id" "${root}" >/dev/null
  tools="$(cat "${out}/tools.id")"

  docker run --rm --user 0:0 -v "${out}/debian/sources/debian:/out" -v "${out}/debian.txt:/debian.txt:ro" "${tools}" sh -ec '
    sed -i "s/^Types: deb$/Types: deb-src/" /etc/apt/sources.list.d/debian.sources
    echo "Acquire::Retries \"3\";" > /etc/apt/apt.conf.d/retries
    apt-get update -qq
    cd /out
    xargs apt-get source --download-only --only-source -qq < /debian.txt
  ' >&2
  # The file name of a version has no epoch.
  diff <(sed -E 's/=([0-9]+:)?/_/; s/$/.dsc/' "${out}/debian.txt" | sort -u) \
    <(cd "${out}/debian/sources/debian" && ls -- *.dsc) >&2

  for part in amd64 arm64; do
    cp -R "${inputs}/${part}/conda" "${out}/conda/sources/conda/${part}"
  done
  "${catalog}" fetch-recipe-sources --recipes-dir "${inputs}/amd64/conda" --recipes-dir "${inputs}/arm64/conda" \
    --pins "${root}/images/source-pins.txt" --out-dir "${out}/conda/sources/archives" >&2

  for part in debian conda; do
    docker run --rm --network none --user 0:0 -v "${out}/${part}:/part:ro" "${tools}" \
      tar -C /part --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=u=rwX,go=rX -cf - sources \
      > "${out}/${part}.tar"
  done
}

push() {
  local image
  for image in runtime provisioner; do
    docker build --quiet --provenance=false --file "${root}/images/sources.Dockerfile" --target "${image}" \
      --tag "$2/${image}:sources-$4" "$1" >/dev/null
    docker push --quiet "$2/${image}:sources-$4" >/dev/null
    "${root}/images/upload.sh" "$2/${image}:sources-$4" "$3/${image}:sources-$4"
  done
}

case "${1:-} $#" in
  "inputs 3" | "key 2" | "exists 3" | "make 4" | "push 5") "$@" ;;
  *)
    sed -n '2,/^set/p' "${BASH_SOURCE[0]}" >&2
    exit 2
    ;;
esac
