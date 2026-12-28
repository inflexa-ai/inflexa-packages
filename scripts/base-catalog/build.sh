#!/usr/bin/env bash
# Builds the SquashFS base catalog image from a lockfile in `pixi.lock` format
# (openspec spec `squashfs-base-catalog`; the layout is in `ARCHITECTURE.md`).
#   scripts/base-catalog/build.sh --builder <image> --manifest <pixi.toml> --lock <pixi.lock> \
#     --arch amd64|arm64 --version <version> --out <directory> [--warm-cache-from <image.sqfs>]
# The manifest and the lockfile are in one directory. Needs docker on Linux or
# macOS. `--builder` is the `base-catalog` stage of images/Dockerfile.
#
# One run of the builder image does each step at a fixed path in its own root
# filesystem, thus two builds of the same lockfile with the same warm caches
# give the same bytes:
#   1. `pixi install --skip` each PyPI package gives the unpacked conda
#      packages of `/pkg-cache`. Each wheel is downloaded over HTTPS, checked
#      against the sha256 of the lockfile, and unpacked into
#      `/pkg-cache/wheels/<wheel>/`. A wheel and a `noarch` conda package bring no
#      `.pyc` files, thus `compile-pyc.py` makes them beside the sources.
#   2. `inflexa-pkg materialize` runs at the contract paths `/opt/env` and
#      `/opt/tools`, because conda packages embed the prefix path. The cache
#      and the prefixes are on one filesystem, thus `materialize` links with
#      hardlinks, and `mksquashfs` stores a hardlinked file one time. (A hard
#      link cannot cross a mount point, thus no docker volume is used here.)
#   3. `warm-cache.py prepare` runs the workloads of `warm/` beside the lockfile
#      on /opt/env and makes `/warm-cache`. Numba writes memory addresses into
#      its entries, thus two runs give other bytes: `--warm-cache-from` takes
#      `/warm-cache` of another image instead.
#   4. `pyc-times.py` lets each Python source with a `.pyc` file keep the time
#      of its archive, and each other entry gets the time 0. `mksquashfs` packs
#      the tree with these times, root ownership, and zstd.
#
# The network inputs are the conda archives and the wheels of the lockfile,
# both checked against its sha256. `inflexa-pkg sbom --pkg-cache` reads the
# license of each PyPI wheel from its unpacked wheel, with no network request.
set -euo pipefail
export LC_ALL=C

usage() {
  echo "usage: $0 --builder <image> --manifest <pixi.toml> --lock <pixi.lock> --arch amd64|arm64 --version <version> --out <directory> [--warm-cache-from <image.sqfs>]" >&2
  echo "the manifest and the lockfile are in one directory" >&2
  exit 2
}

builder="" manifest="" lock="" arch="" version="" out="" warm_from=""
while [[ $# -ne 0 ]]; do
  case "$1" in
    --builder) builder="$2"; shift 2 ;;
    --manifest) manifest="$2"; shift 2 ;;
    --lock) lock="$2"; shift 2 ;;
    --arch) arch="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --warm-cache-from) warm_from="$2"; shift 2 ;;
    -h | --help) usage ;;
    *) echo "unknown argument: $1" >&2; usage ;;
  esac
done
[[ -n "${builder}" && -n "${manifest}" && -n "${lock}" && -n "${arch}" && -n "${version}" && -n "${out}" ]] || usage

case "${arch}" in
  amd64) platform="linux-64" ;;
  arm64) platform="linux-aarch64" ;;
  *)
    echo "unknown arch: ${arch} (amd64 or arm64)" >&2
    exit 2
    ;;
esac
if [[ ! "${version}" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]]; then
  echo "version must be letters, digits, dot, underscore, or hyphen: ${version}" >&2
  exit 2
fi
if [[ "$(cd "$(dirname "${manifest}")" && pwd)" != "$(cd "$(dirname "${lock}")" && pwd)" ]]; then
  echo "the manifest and the lockfile must be in one directory: ${manifest}, ${lock}" >&2
  exit 2
fi
warm_mount=()
if [[ -n "${warm_from}" ]]; then
  if [[ ! -f "${warm_from}" ]]; then
    echo "the image of --warm-cache-from is not a file: ${warm_from}" >&2
    exit 2
  fi
  warm_mount=(--mount "type=bind,source=$(cd "$(dirname "${warm_from}")" && pwd)/$(basename "${warm_from}"),target=/warm-from.sqfs,readonly")
fi
builder_arch="$(docker image inspect --format '{{.Architecture}}' "${builder}" 2>/dev/null)" || {
  echo "builder image not found: ${builder}" >&2
  exit 2
}
if [[ "${builder_arch}" != "${arch}" ]]; then
  echo "the builder image ${builder} is for ${builder_arch}, not for ${arch}" >&2
  exit 2
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
manifest_dir="$(cd "$(dirname "${manifest}")" && pwd)"
readonly manifest_dir
mkdir -p "${out}"
out="$(cd "${out}" && pwd)"
readonly out name="base-catalog-${version}-${arch}.sqfs"

docker run --rm \
  --mount "type=bind,source=${here},target=/catalog,readonly" \
  --mount "type=bind,source=${manifest_dir},target=/src,readonly" \
  --mount "type=bind,source=${out},target=/out" ${warm_mount[@]+"${warm_mount[@]}"} \
  --env "PLATFORM=${platform}" --env "MANIFEST=$(basename "${manifest}")" --env "LOCK=$(basename "${lock}")" \
  --env "VERSION=${version}" --env "NAME=${name}" \
  "${builder}" bash -euo pipefail -c '
    # The PATH of the image has /opt/env/bin first, where materialize puts the
    # programs of the catalog: a program with the name of a tool must not win.
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    export PIXI_CACHE_DIR=/work/pixi
    install -d -m 0755 /work/stage
    install -d -m 0755 /work/src
    cp "/src/${MANIFEST}" /work/src/pixi.toml
    cp "/src/${LOCK}" /work/src/pixi.lock
    lock=/work/src/pixi.lock
    packages=(--lock "${lock}" --environment default --environment tools --platform "${PLATFORM}")

    skip_names="$(python3 -I /catalog/lock-packages.py "${packages[@]}" --pypi-skip)"
    read -ra skip_names <<<"${skip_names}"
    skip=()
    for name in "${skip_names[@]}"; do
      skip+=(--skip "${name}")
    done
    pixi install --locked --manifest-path /work/src/pixi.toml \
      --environment default --environment tools "${skip[@]}"
    rm -rf /work/src/.pixi
    rm -rf /pkg-cache
    mv /work/pixi/pkgs /pkg-cache
    find /pkg-cache -maxdepth 1 -name "*.lock" -delete

    install -d -m 0755 /pkg-cache/wheels
    python3 -I /catalog/lock-packages.py "${packages[@]}" |
      awk -F"\t" "\$1 == \"pypi\" { print \$4, \$5, \$6 }" >/work/wheels.list

    # One line of the list is one argument of xargs: its rules for quotes and
    # backslashes do not touch a URL.
    fetch_wheel() {
      local line="$1" sha256 url directory wheel
      read -r sha256 url directory <<<"${line}"
      wheel="/work/${directory}.whl"
      curl --proto "=https" --fail --silent --show-error --location --retry 3 --retry-all-errors --output "${wheel}" "${url}" ||
        { echo "cannot download ${directory} over HTTPS: ${url}" >&2; return 1; }
      if ! echo "${sha256}  ${wheel}" | sha256sum --check --quiet; then
        echo "sha256 of ${directory} does not match the lockfile" >&2
        return 1
      fi
      unzip -q -o "${wheel}" -d "/pkg-cache/wheels/${directory}"
      rm -f "${wheel}"
    }
    export -f fetch_wheel
    xargs -r -P 8 -d "\n" -n 1 bash -euo pipefail -c "fetch_wheel \"\$0\"" </work/wheels.list
    # `unzip` keeps the modes of a wheel, and in some wheels only the owner can read the files.
    chmod -R a+rX /pkg-cache/wheels

    # The unpacked Python runs before a prefix exists. `-B`: it writes no .pyc file of its own library.
    # A process gets the same packages in the same order in each build, also with another count of CPUs.
    python="$(python3 -I /catalog/lock-packages.py --lock "${lock}" --environment default --platform "${PLATFORM}" |
      awk -F"\t" "\$1 == \"conda\" && \$2 == \"python\" { print \$6 }")"
    find /pkg-cache /pkg-cache/wheels -mindepth 1 -maxdepth 1 -type d ! -path /pkg-cache/wheels -print0 | LC_ALL=C sort -z |
      xargs -0 -P "$(nproc)" -n 8 "/pkg-cache/${python}/bin/python3" -I -S -B /catalog/compile-pyc.py make

    cp "${lock}" /work/stage/base.lock
    inflexa-pkg sbom --lockfile "${lock}" --platform "${PLATFORM}" \
      --environment default --environment tools --pkg-cache /pkg-cache --output /work/stage/sbom.cdx.json

    # The mount points of the runtime image are directories of an image layer, which
    # `mv` cannot rename: it copies them and loses the hardlinks.
    rm -rf /opt/env /opt/tools
    install -d -m 0755 /opt/env /opt/tools
    inflexa-pkg materialize --lock "${lock}" --env default \
      --pkg-cache /pkg-cache --prefix /opt/env --platform "${PLATFORM}"
    inflexa-pkg materialize --lock "${lock}" --env tools \
      --pkg-cache /pkg-cache --prefix /opt/tools --platform "${PLATFORM}"

    # The workloads run as the user of a sandbox, which cannot write to /opt/env.
    if [[ -f /warm-from.sqfs ]]; then
      unsquashfs -quiet -no-progress -no-xattrs -dest /work/warm-from /warm-from.sqfs warm-cache
      mv /work/warm-from/warm-cache /work/stage/warm-cache
    else
      install -d -m 0755 -o 1000 -g 1000 /work/stage/warm-cache
      setpriv --reuid 1000 --regid 1000 --clear-groups \
        /opt/env/bin/python3 -I /catalog/warm-cache.py prepare --scripts /src/warm --cache /work/stage/warm-cache
    fi
    mv /opt/env /work/stage/base-env
    mv /opt/tools /work/stage/base-tools
    mv /pkg-cache /work/stage/pkg-cache
    chmod 0644 /work/stage/base.lock /work/stage/sbom.cdx.json

    maker="$(inflexa-pkg --version)"
    python3 -I - "${PLATFORM}" "${VERSION}" "${NAME}" "${maker#inflexa-pkg }" <<'"'"'PY'"'"' > /work/stage/manifest.json
import hashlib, json, pathlib, sys

platform, version, name, maker = sys.argv[1:5]
stage = pathlib.Path("/work/stage")

def digest(path):
    with open(path, "rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()

def directories(path, skip=""):
    return sum(1 for p in path.iterdir() if p.is_dir() and p.name != skip)

manifest = {
    "schema": 1,
    "version": version,
    "arch": {"linux-64": "amd64", "linux-aarch64": "arm64"}[platform],
    "platform": platform,
    "image": name,
    "inflexa_pkg_version": maker,
    "pkg_cache": {
        "directory": "pkg-cache",
        "conda_packages": directories(stage / "pkg-cache", "wheels"),
        "wheels": directories(stage / "pkg-cache/wheels"),
    },
    "environments": {
        environment: {
            "directory": directory,
            "prefix": prefix,
            "conda_packages": sum(1 for _ in (stage / directory / "conda-meta").glob("*.json")),
        }
        for environment, directory, prefix in (("default", "base-env", "/opt/env"), ("tools", "base-tools", "/opt/tools"))
    },
    "warm_cache": {
        "directory": "warm-cache",
        "record": "warm-cache/record.json",
        "sha256": digest(stage / "warm-cache/record.json"),
    },
    "base_lock": {"file": "base.lock", "sha256": digest(stage / "base.lock")},
    "sbom": {"file": "sbom.cdx.json", "sha256": digest(stage / "sbom.cdx.json")},
}
print(json.dumps(manifest, indent=1, sort_keys=True))
PY
    chmod 0644 /work/stage/manifest.json

    python3 -I /catalog/pyc-times.py reset /work/stage
    mksquashfs /work/stage "/out/${NAME}" \
      -noappend -no-recovery -no-progress -quiet -exit-on-error \
      -comp zstd -all-root -mkfs-time 0 -no-xattrs
    cd /out
    sha256sum "${NAME}" >"${NAME}.sha256"
    sha256sum --check "${NAME}.sha256"
  '

echo "image: ${out}/${name}"
cat "${out}/${name}.sha256"
echo "bytes: $(wc -c <"${out}/${name}" | tr -d " ")"
