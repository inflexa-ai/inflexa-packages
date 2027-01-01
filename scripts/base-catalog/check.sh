#!/usr/bin/env bash
# Checks a SquashFS base catalog image against the lockfile that built it
# (openspec spec `squashfs-base-catalog`).
#   scripts/base-catalog/check.sh --image <base-catalog-<version>-<arch>.sqfs> \
#     --builder <image> --runtime <image> --arch amd64|arm64 --version <version> --lock <pixi.lock>
# Needs root on Linux, because the check mounts the image read-only with a loop
# device, and needs docker. `--builder` is the `base-catalog` stage and
# `--runtime` the `runtime-base` stage of images/Dockerfile. The image has its
# contract name, and its SHA-256 file `<image>.sha256` sits beside it
# (`sha256-file.sh` reads it).
#
# The check trusts the stage and not the image under test. The PATH of the
# `runtime` image has /opt/env/bin first, where the image under test puts its
# programs. Thus `check.sh` stops at its start when one of its tools resolves
# inside /opt/env on the host, and each container of the check has the PATH of
# the stage. `load-check` runs in the `runtime` image on purpose: that image is
# the trust root. A check that runs a program of the prefix is an exception, and
# the program must print its result: only the Python of the prefix can load an
# entry of the warm caches, only it knows if a source compiles for it, only the
# R of the prefix knows which Python it finds, and only they show that `rpy2` ends
# and that a tool finds its modules.
#
# The host touches no path of the image: no read, no write, no bind mount of
# a path of the image without the lstat of its source before it, no blocking
# open. The host reads the image file itself (`sha256-file.sh`, the loop
# mount). Each operation on a path of the image runs in a container that
# mounts the image read-only, with the tools and the PATH of the stage. A
# bind source that comes from the image is a directory and not a link (lstat
# on the host) before the first container. The special files come first and
# stop the check: no check opens a file of the image before the image holds
# no device, FIFO, or socket, and no link below warm-cache/.
set -euo pipefail
export LC_ALL=C

usage() {
  echo "usage: $0 --image <sqfs> --builder <image> --runtime <image> --arch amd64|arm64 --version <version> --lock <pixi.lock>" >&2
  exit 2
}

image="" builder="" runtime="" arch="" version="" lock=""
while [[ $# -ne 0 ]]; do
  case "$1" in
    --image) image="$2"; shift 2 ;;
    --builder) builder="$2"; shift 2 ;;
    --runtime) runtime="$2"; shift 2 ;;
    --arch) arch="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    --lock) lock="$2"; shift 2 ;;
    -h | --help) usage ;;
    *) echo "unknown argument: $1" >&2; usage ;;
  esac
done
[[ -n "${image}" && -n "${builder}" && -n "${runtime}" && -n "${arch}" && -n "${version}" && -n "${lock}" ]] || usage
if [[ "${EUID}" -ne 0 ]]; then
  echo "must run as root: the check mounts the image with a loop device" >&2
  exit 2
fi
for tool in find bash realpath python3; do
  tool_path="$(command -v "${tool}")" || {
    echo "a tool of the check is not on the PATH: ${tool}" >&2
    exit 1
  }
  case "${tool_path}" in
    /opt/env/*)
      echo "${tool} resolves inside /opt/env (${tool_path}): the check trusts the stage, not the image under test" >&2
      exit 1
      ;;
  esac
done
readonly stage_path=/usr/bin:/bin

case "${arch}" in
  amd64) platform="linux-64" ;;
  arm64) platform="linux-aarch64" ;;
  *)
    echo "unknown arch: ${arch} (amd64 or arm64)" >&2
    exit 2
    ;;
esac
readonly platform image_name="base-catalog-${version}-${arch}.sqfs"
if [[ ! -f "${image}" || ! -f "${image}.sha256" ]]; then
  echo "image or checksum file not found: ${image}" >&2
  exit 2
fi
image="$(cd "$(dirname "${image}")" && pwd)/$(basename "${image}")"
if [[ "$(basename "${image}")" != "${image_name}" ]]; then
  echo "the image must be named ${image_name}: ${image}" >&2
  exit 2
fi
lock_dir="$(cd "$(dirname "${lock}")" && pwd)"
lock_name="$(basename "${lock}")"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly lock_dir lock_name here

failures=()
mountpoint="$(mktemp -d)"
cleanup() {
  umount "${mountpoint}" >/dev/null 2>&1 || true
  rmdir "${mountpoint}" >/dev/null 2>&1 || true
}
trap cleanup EXIT

fail() {
  echo "FAIL: $1: $2" >&2
  failures+=("$1")
}

pass() {
  echo "ok: $1"
}

stop() {
  echo "${#failures[@]} base catalog check(s) failed: ${failures[*]}" >&2
  exit 1
}

check_checksum() {
  local name="the SHA-256 file beside the image matches the image" out
  if out="$("${here}/sha256-file.sh" "${image}" 2>&1)"; then
    pass "${name}"
  else
    fail "${name}" "$(tr '\n' ' ' <<<"${out}")"
  fi
}

check_layout() {
  local name="the image holds the layout of the contract" out rc=0
  # `python3-config` is read at the contract path of the prefix, the view of a
  # consumer: an absolute link of the prefix names that path and does not
  # resolve under /base.
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base,readonly" \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    "${runtime}" bash -ec '
    missing=""
    for entry in base-env base-tools pkg-cache warm-cache; do
      [[ -d "/base/${entry}" ]] || missing="${missing} ${entry}/"
    done
    for entry in base.lock manifest.json sbom.cdx.json; do
      [[ -f "/base/${entry}" ]] || missing="${missing} ${entry}"
    done
    [[ "$(LC_ALL=C ls -A /base/warm-cache)" == $'"'"'matplotlib_config\nnumba-cache\nrecord.json'"'"' ]] ||
      missing="${missing} warm-cache (does not hold the two caches and their record only)"
    # A file with a prefix placeholder names the prefix that `materialize` got.
    # Only a regular file is read: `grep` on a device or a FIFO does not end.
    config=/opt/env/bin/python3-config
    if [[ ! -f "${config}" ]]; then
      missing="${missing} base-env/bin/python3-config (is not a file of the prefix)"
    elif ! grep -q /opt/env "${config}"; then
      missing="${missing} base-env/bin/python3-config (names no /opt/env)"
    fi
    [[ -z "${missing}" ]] || echo "missing:${missing}"
  ' 2>&1)" || rc=$?
  if [[ "${rc}" -ne 0 ]]; then
    fail "${name}" "the container exited ${rc}: $(tr '\n' ' ' <<<"${out}")"
  elif [[ -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "${out}"
  fi
}

check_read_only() {
  local name="the loop mount is read-only" out rc=0
  # The bind is not `readonly`: the container sees the mount as the host has
  # it. The probe passes only on the refusal of a read-only mount: `touch`
  # fails with `Read-only file system`. An entry of the image at the path of
  # the probe makes the probe inconclusive, thus it fails the check: through a
  # link, `touch` makes the target in the container and exits 0. A probe that
  # exits 0, that fails in another way, or whose container does not start
  # fails the check.
  out="$(docker run --rm --env "PATH=${stage_path}" --env "LC_ALL=C" --network none --cap-drop ALL \
    --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base" "${runtime}" bash -ec '
    if [[ -e /base/.write-probe || -L /base/.write-probe ]]; then
      echo "the image holds an entry at the path of the write probe"
      exit 3
    fi
    touch /base/.write-probe
  ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 1 && "${out}" == touch:\ *"/base/.write-probe': Read-only file system" ]]; then
    pass "${name}"
  else
    fail "${name}" "the probe exited ${rc}: $(tr '\n' ' ' <<<"${out}")"
  fi
}

check_base_lock() {
  local name="base.lock is the lockfile" out rc=0
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base,readonly" \
    --mount "type=bind,source=${lock_dir},target=/lock,readonly" \
    "${runtime}" cmp /base/base.lock "/lock/${lock_name}" 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 && -z "${out}" ]]; then
    pass "${name}"
  elif [[ "${rc}" -eq 1 ]]; then
    fail "${name}" "$(tr '\n' ' ' <<<"${out}")"
  else
    fail "${name}" "the container exited ${rc}: $(tr '\n' ' ' <<<"${out}")"
  fi
}

# manifest.json, sbom.cdx.json, pkg-cache/, and the prefixes of the image
# against the lockfile.
check_manifest() {
  local name="manifest.json, sbom.cdx.json, pkg-cache/, and the prefixes agree with the lockfile" out rc=0
  out="$(docker run --rm --env "PATH=${stage_path}" -i --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base,readonly" \
    --mount "type=bind,source=${lock_dir},target=/lock,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" \
    --env "PLATFORM=${platform}" --env "ARCH=${arch}" --env "VERSION=${version}" --env "NAME=${image_name}" \
    --env "LOCK=${lock_name}" \
    "${builder}" /usr/bin/python3 -I - <<'PY' 2>&1
import hashlib, json, os, pathlib, re, stat, subprocess, sys

base = pathlib.Path("/base")
platform, arch, version, name, lock = (os.environ[k] for k in ("PLATFORM", "ARCH", "VERSION", "NAME", "LOCK"))
LIMIT = 8

def digest(path):
    with open(path, "rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()

def norm(text):
    return text.lower().replace("_", "-")

def show(label, items):
    items = sorted(items)
    more = f" and {len(items) - LIMIT} more" if len(items) > LIMIT else ""
    return f"{label}: " + ", ".join(items[:LIMIT]) + more

problems = []
manifest = json.loads((base / "manifest.json").read_text())

# The keys of manifest.json are those that build.sh writes, at each level: no
# other key, thus no time. The shape is one literal; a leaf is None, is a
# scalar, and has the type and the value of the build. In Python a Boolean is
# an int and a float compares equal to an int: `True` and `1.0` compare equal
# to the schema number 1.
def same(got, wanted):
    return type(got) is type(wanted) and got == wanted

shape = {
    "schema": None, "version": None, "arch": None, "platform": None, "image": None,
    "inflexa_pkg_version": None,
    "pkg_cache": {"directory": None, "conda_packages": None, "wheels": None},
    "environments": {
        "default": {"directory": None, "prefix": None, "conda_packages": None},
        "tools": {"directory": None, "prefix": None, "conda_packages": None},
    },
    "warm_cache": {"directory": None, "record": None, "sha256": None},
    "base_lock": {"file": None, "sha256": None},
    "sbom": {"file": None, "sha256": None},
}
def compare_shape(path, value, wanted):
    if not isinstance(value, dict):
        where = f"{path[:-1]} " if path else ""
        problems.append(f"manifest.json {where}is not an object")
        return
    for key in sorted(set(value) - set(wanted)):
        problems.append(f"manifest.json {path}{key} is a key that the build does not write")
    for key, sub in wanted.items():
        if key not in value:
            problems.append(f"manifest.json has no {path}{key}")
        elif sub is None:
            if isinstance(value[key], (dict, list)):
                problems.append(f"manifest.json {path}{key} is not a scalar")
        else:
            compare_shape(f"{path}{key}.", value[key], sub)
compare_shape("", manifest, shape)

maker = subprocess.run(["/usr/local/bin/inflexa-pkg", "--version"], check=True, capture_output=True, text=True)
expected = {"schema": 1, "version": version, "arch": arch, "platform": platform, "image": name,
            "inflexa_pkg_version": maker.stdout.strip().removeprefix("inflexa-pkg "),
            "pkg_cache.directory": "pkg-cache", "warm_cache.directory": "warm-cache",
            "warm_cache.record": "warm-cache/record.json",
            "base_lock.file": "base.lock", "sbom.file": "sbom.cdx.json"}
def get(path):
    value = manifest
    for part in path.split("."):
        if not isinstance(value, dict) or part not in value:
            return None
        value = value[part]
    return value
for path, value in expected.items():
    if not same(get(path), value):
        problems.append(f"manifest.json {path} is {get(path)!r}, expected {value!r}")
for environment, directory, prefix in (("default", "base-env", "/opt/env"), ("tools", "base-tools", "/opt/tools")):
    entry = get(f"environments.{environment}")
    if isinstance(entry, dict) and (entry.get("directory") != directory or entry.get("prefix") != prefix):
        problems.append(f"manifest.json environments.{environment} is {entry!r}, expected {directory} at {prefix}")

lock_sha256 = digest(pathlib.Path("/lock", lock))
if get("base_lock.sha256") != lock_sha256:
    problems.append("manifest.json base_lock.sha256 is not the sha256 of the lockfile")
if get("sbom.sha256") != digest(base / "sbom.cdx.json"):
    problems.append("manifest.json sbom.sha256 is not the sha256 of sbom.cdx.json")

if get("warm_cache.sha256") != digest(base / "warm-cache/record.json"):
    problems.append("manifest.json warm_cache.sha256 is not the sha256 of warm-cache/record.json")

prefixes = (("default", "base-env"), ("tools", "base-tools"))
packages = {}
for environment, _directory in prefixes:
    listed = subprocess.run(
        ["/usr/bin/python3", "-I", "/catalog/lock-packages.py", "--lock", f"/lock/{lock}",
         "--environment", environment, "--platform", platform],
        capture_output=True, text=True, check=True,
    ).stdout.splitlines()
    packages[environment] = [line.split("\t") for line in listed]
wanted = {"conda": set(), "pypi": set()}
components = set()
for records in packages.values():
    for kind, package, package_version, _sha256, _url, directory in records:
        wanted[kind].add(directory)
        components.add((kind, norm(package), package_version))
pkg_cache = base / "pkg-cache"
found = {
    "conda": {p.name for p in pkg_cache.iterdir() if p.is_dir() and p.name != "wheels"},
    "pypi": {p.name for p in (pkg_cache / "wheels").iterdir() if p.is_dir()},
}
stray = sorted(str(p.relative_to(base)) for root in (pkg_cache, pkg_cache / "wheels") for p in root.iterdir() if not p.is_dir())
if stray:
    problems.append(show("a file beside the package directories", stray))
for kind, label in (("conda", "pkg-cache/"), ("pypi", "pkg-cache/wheels/")):
    if wanted[kind] - found[kind]:
        problems.append(show(f"{label} has no directory for", wanted[kind] - found[kind]))
    if found[kind] - wanted[kind]:
        problems.append(show(f"{label} holds a directory that the lockfile does not name", found[kind] - wanted[kind]))
    field = "pkg_cache.conda_packages" if kind == "conda" else "pkg_cache.wheels"
    if not same(get(field), len(found[kind])):
        problems.append(f"manifest.json {field} is {get(field)!r}, the image holds {len(found[kind])}")
for environment, directory in (("default", "base-env"), ("tools", "base-tools")):
    records = sum(1 for _ in (base / directory / "conda-meta").glob("*.json"))
    field = f"environments.{environment}.conda_packages"
    if not same(get(field), records):
        problems.append(f"manifest.json {field} is {get(field)!r}, {directory}/conda-meta holds {records}")

sbom = json.loads((base / "sbom.cdx.json").read_text())
if sbom.get("bomFormat") != "CycloneDX" or sbom.get("specVersion") != "1.6":
    problems.append("sbom.cdx.json is not CycloneDX 1.6")
if "serialNumber" in sbom or sbom.get("metadata", {}).get("timestamp"):
    problems.append("sbom.cdx.json has a serialNumber or a timestamp")
sbom_components = set()
for component in sbom.get("components", []):
    match = re.match(r"^pkg:(conda|pypi)/(.+?)@([^?]+)", component.get("purl", ""))
    if match is None:
        problems.append(f"sbom.cdx.json has a component without a conda or pypi purl: {component.get('name')!r}")
    else:
        sbom_components.add((match[1], norm(match[2]), match[3]))
if components - sbom_components:
    problems.append(show("sbom.cdx.json has no component for", {f"{k} {n} {v}" for k, n, v in components - sbom_components}))
if sbom_components - components:
    problems.append(show("sbom.cdx.json has a component that the lockfile does not name",
                         {f"{k} {n} {v}" for k, n, v in sbom_components - components}))

# The packages of each prefix are those of its environment in the lockfile,
# and each file that a record of the prefix lists as a hardlink without a
# prefix placeholder has its inode in pkg-cache/: the prefix is in hardlink
# mode. Only a script of `tools` with the interpreter of its tool is a file of
# its own, and its record has the digest in `sha256_in_prefix`. The files of
# the wheels have no record; materialize picks one mode for a prefix.
cache_inodes = set()
for package in pkg_cache.iterdir():
    if package.is_dir() and package.name != "wheels":
        for root, _dirs, files in os.walk(package):
            for name in files:
                st = os.lstat(os.path.join(root, name))
                if stat.S_ISREG(st.st_mode):
                    cache_inodes.add((st.st_dev, st.st_ino))
for environment, directory in prefixes:
    prefix = base / directory
    wanted = {(kind, norm(name), version) for kind, name, version, _sha256, _url, _dir in packages[environment]}
    found = set()
    copies = []
    changed = []
    absent = []
    conda_paths = set()
    for record_path in (prefix / "conda-meta").glob("*.json"):
        record = json.loads(record_path.read_text())
        found.add(("conda", norm(record["name"]), str(record["version"])))
        for entry in record.get("paths_data", {}).get("paths", []):
            conda_paths.add(entry["_path"])
            if entry.get("path_type") != "hardlink" or entry.get("prefix_placeholder") \
                    or entry.get("no_link") or entry.get("link"):
                continue
            try:
                st = (prefix / entry["_path"]).lstat()
            except FileNotFoundError:
                absent.append(f"{directory}/{entry['_path']}")
                continue
            in_prefix = entry.get("sha256_in_prefix")
            if in_prefix and stat.S_ISREG(st.st_mode):
                if hashlib.sha256((prefix / entry["_path"]).read_bytes()).hexdigest() != in_prefix:
                    changed.append(f"{directory}/{entry['_path']}")
                continue
            if not stat.S_ISREG(st.st_mode) or (st.st_dev, st.st_ino) not in cache_inodes:
                copies.append(f"{directory}/{entry['_path']}")
    # A dist-info that no conda record lists comes from a wheel. A symlink to
    # site-packages (lib/python3.1 here) gives a directory a second path: the
    # real path is compared.
    dist_infos = set()
    for path in prefix.glob("lib/python*/site-packages/*.dist-info"):
        relative = pathlib.Path(os.path.realpath(path)).relative_to(prefix)
        if str(relative / "METADATA") not in conda_paths:
            dist_infos.add(tuple(path.name[:-len(".dist-info")].rsplit("-", 1)))
    found |= {("pypi", norm(name), version) for name, version in dist_infos}
    if wanted - found:
        problems.append(show(f"{directory} has no package", {f"{k} {n} {v}" for k, n, v in wanted - found}))
    if found - wanted:
        problems.append(show(f"{directory} holds a package that the lockfile does not name",
                             {f"{k} {n} {v}" for k, n, v in found - wanted}))
    if absent:
        problems.append(show("a file that a record lists is absent from the prefix", absent))
    if changed:
        problems.append(show("a file does not have the sha256_in_prefix of its record", changed))
    if copies:
        problems.append(show("a file that a record lists as a hardlink is not a hardlink into pkg-cache/", copies))

print("\n".join(problems))
sys.exit(1 if problems else 0)
PY
  )" || rc=$?
  if [[ "${rc}" -eq 0 && -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "$(tr '\n' ';' <<<"${out}")"
  fi
}

# Each symlink of a prefix resolves inside that prefix in the view of a
# consumer, where the prefix is at its contract path: an absolute target is
# below that path, `os.stat` succeeds, and `realpath(strict=True)` stays inside
# that prefix. A consumer mounts `base-env/` alone, thus the prefix container
# does not mount `pkg-cache/`. Each symlink of `pkg-cache/` resolves inside
# `/opt/env`, `/opt/tools`, or `/pkg-cache` in a separate container that mounts
# all three; dangling links (`ENOENT`) whose resolution stays inside those roots
# are permitted. Both containers run `/usr/bin/python3 -I /catalog/check-links.py`
# in `${builder}` as uid 1000:1000 (never `${runtime}`, whose python3 is in
# `/opt/env/bin`).
check_links() {
  local name="each symlink of a prefix resolves inside its prefix, and each symlink of pkg-cache resolves inside /opt/env, /opt/tools, or /pkg-cache"
  local prefix_out="" cache_out="" out="" prefix_rc=0 cache_rc=0
  prefix_out="$(docker run --rm --user 1000:1000 --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${mountpoint}/base-tools,target=/opt/tools,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" \
    "${builder}" /usr/bin/python3 -I /catalog/check-links.py --scan /opt/env --scan /opt/tools 2>&1)" || prefix_rc=$?
  cache_out="$(docker run --rm --user 1000:1000 --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${mountpoint}/base-tools,target=/opt/tools,readonly" \
    --mount "type=bind,source=${mountpoint}/pkg-cache,target=/pkg-cache,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" \
    "${builder}" /usr/bin/python3 -I /catalog/check-links.py --scan /pkg-cache --allow /opt/env --allow /opt/tools --allow /pkg-cache --allow-dangling 2>&1)" || cache_rc=$?
  if [[ "${prefix_rc}" -eq 0 && "${cache_rc}" -eq 0 && -z "${prefix_out}" && -z "${cache_out}" ]]; then
    pass "${name}"
    return
  fi
  if [[ "${prefix_rc}" -ne 0 && -z "${prefix_out}" ]]; then
    prefix_out="prefix container exited ${prefix_rc}"
  fi
  if [[ "${cache_rc}" -ne 0 && -z "${cache_out}" ]]; then
    cache_out="pkg-cache container exited ${cache_rc}"
  fi
  if [[ -n "${prefix_out}" && -n "${cache_out}" ]]; then
    out="${prefix_out}"$'\n'"${cache_out}"
  else
    out="${prefix_out}${cache_out}"
  fi
  fail "${name}" "$(tr '\n' ';' <<<"${out}")"
}

# The image is root-owned on each node: no file gives a setuid or a setgid
# program, and no entry is a device, a FIFO, or a socket.
check_modes() {
  local name="no file is setuid or setgid, and no entry is a device, a FIFO, or a socket" out rc=0
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base,readonly" "${runtime}" bash -ec '
    find /base \( -type f -o -type d \) -perm /6000 -print -quit | sed "s|^|setuid or setgid: |"
    find /base \( -type b -o -type c -o -type p -o -type s \) -print -quit | sed "s|^|device, FIFO, or socket: |"
    find /base/warm-cache -type l -print -quit | sed "s|^|link in the warm caches: |"
  ' 2>&1)" || rc=$?
  if [[ "${rc}" -ne 0 ]]; then
    fail "${name}" "the container exited ${rc}: $(tr '\n' ' ' <<<"${out}")"
  elif [[ -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "$(tr '\n' ';' <<<"${out}")"
  fi
}

check_pyc_times() {
  local name="Python checks each .pyc file against its source, and no source has lost its time" out rc=0
  out="$(docker run --rm --user 1000:1000 --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" \
    "${builder}" /usr/bin/python3 -I /catalog/pyc-times.py check /base 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 && -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "the check exited ${rc}: $(tr '\n' ';' <<<"${out}")"
  fi
}

check_pyc_files() {
  local name="each source of a package that compiles has a .pyc file of its content" out rc=0
  # shellcheck disable=SC2016 # The shell of the container expands it.
  out="$(docker run --rm --user 1000:1000 --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${mountpoint}/base-tools,target=/opt/tools,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" "${runtime}" bash -c '
      for prefix in /opt/env /opt/tools; do
        [[ "${prefix}" == /opt/env || -e "${prefix}/bin/python3" ]] || continue
        rc=0
        result="$("${prefix}/bin/python3" -I -S -B /catalog/compile-pyc.py check "${prefix}" 2>&1)" || rc=$?
        if [[ "${rc}" -ne 0 || ! "${result}" =~ ^compile-pyc:\ [1-9][0-9]*\ sources\ of\ "${prefix}"\ ok$ ]]; then
          echo "the Python of ${prefix} exited ${rc}: ${result}"
          exit 1
        fi
      done
    ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 && -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "the check exited ${rc}: $(tr '\n' ';' <<<"${out}")"
  fi
}

check_readable() {
  local name="uid 1000 can read each regular file and each directory of the image" out rc=0
  # A symlink of `pkg-cache/` can point into a prefix (`_openmp_mutex` does), thus
  # it resolves only in `base-env/`; the check reads regular files and directories.
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --user 1000:1000 --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint},target=/base,readonly" "${runtime}" \
    find /base \( -type f -o -type d \) ! -readable -print -quit 2>&1)" || rc=$?
  if [[ "${rc}" -ne 0 ]]; then
    fail "${name}" "the container exited ${rc}: ${out}"
  elif [[ -z "${out}" ]]; then
    pass "${name}"
  else
    fail "${name}" "cannot read ${out}"
  fi
}

check_load_check() {
  local name="load-check passes in runtime offline with the prefixes at their contract paths" out rc=0
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${mountpoint}/base-tools,target=/opt/tools,readonly" \
    "${runtime}" /usr/local/bin/inflexa-pkg load-check --prefix /opt/env --prefix /opt/tools \
    --exceptions /usr/local/share/inflexa/check-exceptions.toml 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 ]] && grep -q '^load-check ok: /opt/env' <<<"${out}" && grep -q '^load-check ok: /opt/tools' <<<"${out}"; then
    pass "${name}"
  else
    echo "${out}" | tail -n 40
    fail "${name}" "load-check exited ${rc}"
  fi
}

# The workloads of `warm/` beside the lockfile run on the caches of the image,
# with the Python of the prefix: this is the code that a sandbox runs.
check_warm_cache() {
  local name="each entry of the warm caches loads in runtime offline" out rc=0
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${mountpoint}/warm-cache,target=/warm-cache,readonly" \
    --mount "type=bind,source=${lock_dir},target=/lock,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" \
    "${runtime}" /opt/env/bin/python3 -I /catalog/warm-cache.py replay --scripts /lock/warm --cache /warm-cache 2>&1)" || rc=$?
  echo "${out}" | tail -n 40
  if [[ "${rc}" -eq 0 ]] && grep -qx 'warm-cache: replay ok' <<<"${out}"; then
    pass "${name}"
  else
    fail "${name}" "the replay exited ${rc}"
  fi
}

# The small image of the tests has no R, thus the lockfile decides if this check runs.
check_python_of_r() {
  local name="an R package uses the Python of /opt/env offline" out rc=0
  if ! grep -q '/r-reticulate-' "${lock_dir}/${lock_name}"; then
    echo "skipped: ${name}: the lockfile has no r-reticulate"
    return
  fi
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    "${runtime}" /opt/env/bin/Rscript --vanilla -e '
      numpy <- reticulate::import("numpy")
      stopifnot(numpy$sum(c(1, 2)) == 3)
      cat("python of R:", reticulate::import("sys")$prefix, reticulate::py_config()$python, "\n")
    ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 ]] && grep -q '^python of R: /opt/env /usr/local/python/bin/python *$' <<<"${out}"; then
    pass "${name}"
  else
    fail "${name}" "R exited ${rc}: $(tail -n 5 <<<"${out}" | tr '\n' ' ')"
  fi
}

# `rpy2` finds the home of R through the PATH, and the PATH of the stage has no R.
check_end_of_rpy2() {
  local name="a Python process that runs R through rpy2 ends" out rc=0
  if ! grep -q '/r-reticulate-' "${lock_dir}/${lock_name}" || ! grep -q '/rpy2-rinterface-' "${lock_dir}/${lock_name}"; then
    echo "skipped: ${name}: the lockfile has no r-reticulate or no rpy2-rinterface"
    return
  fi
  out="$(docker run --rm --env "PATH=${stage_path}" --env R_HOME=/opt/env/lib/R --network none --cap-drop ALL \
    --security-opt no-new-privileges --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    "${runtime}" timeout -k 5 120 /opt/env/bin/python -c '
import rpy2.robjects
rpy2.robjects.r("reticulate::py_module_available(\"numpy\")")
print("rpy2 has its result", flush=True)
    ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 ]] && grep -q '^rpy2 has its result$' <<<"${out}"; then
    pass "${name}"
  else
    fail "${name}" "Python exited ${rc}: $(tail -n 5 <<<"${out}" | tr '\n' ' ')"
  fi
}

# `--help` of these scripts does not load matplotlib, and no record names `distutils`. Thus
# `load-check` cannot see that one of the two is absent.
check_modules_of_tools() {
  local name="the scripts of /opt/tools find their modules offline" out rc=0
  if ! grep -q '/bcftools-' "${lock_dir}/${lock_name}"; then
    echo "skipped: ${name}: the lockfile has no bcftools"
    return
  fi
  out="$(docker run --rm --env "PATH=${stage_path}" --network none --cap-drop ALL --security-opt no-new-privileges \
    --mount "type=bind,source=${mountpoint}/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${mountpoint}/base-tools,target=/opt/tools,readonly" \
    "${runtime}" timeout -k 5 120 bash -ec '
      export PATH=/opt/env/bin:/usr/bin:/bin:/opt/tools/bin
      cd "$(mktemp -d)"
      {
        printf "##fileformat=VCFv4.2\n##contig=<ID=1,length=1000>\n"
        printf "#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\n"
        for n in $(seq 40); do printf "1\t%s\t.\tA\tG\t%s\tPASS\t.\n" "${n}0" "${n}"; done
      } >a.vcf
      bcftools stats a.vcf >a.stats
      plot-vcfstats -P -p plots a.stats
      compgen -G "plots/*.png" >/dev/null
      /opt/tools/bin/python3 -c "import distutils.version"
      echo "the modules are there"
    ' 2>&1)" || rc=$?
  if [[ "${rc}" -eq 0 ]] && grep -qx 'the modules are there' <<<"${out}"; then
    pass "${name}"
  else
    fail "${name}" "the scripts exited ${rc}: $(tail -n 5 <<<"${out}" | tr '\n' ' ')"
  fi
}

check_checksum
[[ "${#failures[@]}" -eq 0 ]] || stop

if ! out="$(mount -t squashfs -o loop,ro "${image}" "${mountpoint}" 2>&1)"; then
  fail "the read-only loop mount of the image" "$(tr '\n' ' ' <<<"${out}")"
  stop
fi

# The daemon of docker resolves a bind source on the host: a link of the image
# there would give a container a directory of the host. `[[ -L ]]` is lstat.
sources_name="the bind sources of the check are directories of the image and not links"
for source in "${mountpoint}" "${mountpoint}/base-env" "${mountpoint}/base-tools" "${mountpoint}/pkg-cache" "${mountpoint}/warm-cache"; do
  if [[ -L "${source}" ]]; then
    fail "${sources_name}" "${source#"${mountpoint}"/} is a link"
  elif [[ ! -d "${source}" ]]; then
    fail "${sources_name}" "${source#"${mountpoint}"/} is not a directory"
  fi
done
[[ "${#failures[@]}" -eq 0 ]] || stop

# The special files come first and stop the check: no other check opens a
# file of the image before the image holds no device, FIFO, or socket.
check_modes
[[ "${#failures[@]}" -eq 0 ]] || stop

check_layout
check_read_only
check_base_lock
check_manifest
check_links
check_readable
check_pyc_times
check_pyc_files
check_load_check
check_warm_cache
check_python_of_r
check_end_of_rpy2
check_modules_of_tools

[[ "${#failures[@]}" -eq 0 ]] || stop
echo "all base catalog checks passed (${image_name})"
