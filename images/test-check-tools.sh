#!/usr/bin/env bash
# Tests of images/check-pins.sh, images/conda-info.sh, and images/layer-sizes.py,
# one case for each condition that changes their result.
#   images/test-check-tools.sh
set -euo pipefail
export LC_ALL=C

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
failures=0
digest="sha256:$(printf '0%.0s' {1..64})"
readonly digest
readonly base="FROM debian@${digest} AS base"

# expect <name> <exit status> <text> <command...>: the command exits with the
# status, and a line of its output contains the text.
expect() {
  local name="$1" want_rc="$2" want_text="$3" rc=0 out
  shift 3
  out="$("$@" 2>&1)" || rc=$?
  if [[ "${rc}" -eq "${want_rc}" ]] && grep -qF -- "${want_text}" <<<"${out}"; then
    echo "ok: ${name}"
  else
    echo "FAIL: ${name}: exit ${rc}, expected ${want_rc} and '${want_text}': ${out}" >&2
    failures=$((failures + 1))
  fi
}

pins() {
  printf '%s\n' "$@" > "${work}/Dockerfile"
  "${here}/check-pins.sh" "${work}/Dockerfile"
}

expect "pins: a FROM without a digest fails" 1 "unpinned image debian:trixie-slim" \
  pins 'FROM debian:trixie-slim AS base'
expect "pins: a FROM --platform of an image without a digest fails" 1 "unpinned image debian:trixie-slim" \
  pins 'FROM --platform=linux/amd64 debian:trixie-slim AS base'
expect "pins: a FROM of a stage and of a per-arch stage passes" 0 "is pinned" \
  pins "${base}" 'FROM base AS a-amd64' 'FROM base AS a-arm64' "FROM a-\${TARGETARCH} AS a" 'FROM a AS b'
expect "pins: a FROM of a per-arch stage with one architecture fails" 1 "unpinned image a-\${TARGETARCH}" \
  pins "${base}" 'FROM base AS a-amd64' "FROM a-\${TARGETARCH} AS a"
expect "pins: a FROM scratch passes" 0 "is pinned" \
  pins "${base}" 'FROM scratch AS files' 'COPY --from=base /x /y'
expect "pins: COPY --from of an image fails" 1 "unpinned image alpine:3" \
  pins "${base}" 'COPY --from=alpine:3 /x /y'
expect "pins: COPY --from of a stage passes" 0 "is pinned" \
  pins "${base}" 'FROM base AS b' 'COPY --from=base /x /y'
expect "pins: RUN --mount from= of an image on a continued line fails" 1 "unpinned image busybox:1" \
  pins "${base}" 'RUN --mount=type=cache,target=/c \' '    --mount=type=bind,from=busybox:1,target=/b true'
expect "pins: RUN --mount FROM= in upper case of an image fails" 1 "unpinned image alpine:3" \
  pins "${base}" 'RUN --mount=type=bind,FROM=alpine:3,target=/b true'
expect "pins: ADD of a URL without a checksum fails" 1 "ADD without a --checksum=sha256: flag" \
  pins "${base}" 'ADD \' '    https://example.org/x /x'
expect "pins: ADD of a source from an ARG without a checksum fails" 1 "ADD without a --checksum=sha256: flag" \
  pins 'ARG U=https://example.org/x' "${base}" 'ADD ${U} /x'
expect "pins: ADD with the checksum text in its URL fails" 1 "ADD without a --checksum=sha256: flag" \
  pins "${base}" "ADD https://example.org/x?--checksum=${digest} /x"
expect "pins: ADD with the checksum after its source fails" 1 "ADD without a --checksum=sha256: flag" \
  pins "${base}" "ADD https://example.org/x --checksum=${digest} /x"
expect "pins: ADD of a URL with a checksum on a continued line passes" 0 "is pinned" \
  pins "${base}" "ADD --checksum=${digest} \\" '    https://example.org/x /x'
expect "pins: a space after the continuation backslash does not split the instruction" 1 \
  "ADD without a --checksum=sha256: flag" \
  pins "${base}" 'ADD \ ' '    https://example.org/x /x'
expect "pins: an empty line inside a continued instruction does not split it" 1 "unpinned image alpine:3" \
  pins "${base}" 'RUN --mount=type=cache,target=/c \' '' '    --mount=type=bind,from=alpine:3,target=/b true'
expect "pins: a comment line that ends with a backslash does not hide the next instruction" 1 \
  "unpinned image ubuntu:latest" \
  pins "${base}" '# a comment \' 'COPY --from=ubuntu:latest /x /y'
expect "pins: a vertical tab after the backslash does not continue the line" 1 "unpinned image alpine:3" \
  pins "${base}" $'RUN true \\\v' 'COPY --from=alpine:3 /x /y'
expect "pins: a continued last line is read" 1 "unpinned image alpine:3" \
  pins "${base}" 'COPY --from=alpine:3 /x /y \'
expect "pins: an indented instruction is read" 0 "is pinned" \
  pins "${base}" '  COPY --from=base /x /y'
expect "pins: a heredoc fails" 1 "a heredoc" \
  pins "${base}" 'RUN <<EOF' "FROM alpine@${digest} AS alpine" 'EOF' 'COPY --from=alpine /x /y'
expect "pins: a word that is not an instruction fails" 1 "not an instruction" \
  pins "${base}" 'ONBUILD COPY --from=alpine:3 /x /y'
expect "pins: a syntax directive without a digest fails" 1 "unpinned image docker/dockerfile:1" \
  pins '# syntax=docker/dockerfile:1' "${base}"
expect "pins: an indented syntax directive without a digest fails" 1 "unpinned image docker/dockerfile:1" \
  pins '  # syntax=docker/dockerfile:1' "${base}"
expect "pins: a syntax directive with a digest passes" 0 "is pinned" \
  pins "# syntax = docker/dockerfile:1@${digest}" "${base}"
expect "pins: apt-get install without a snapshot source fails" 1 "apt without snapshot.debian.org" \
  pins "${base}" 'RUN apt-get update && apt-get install -y ca-certificates'
expect "pins: apt in upper case without a snapshot source fails" 1 "apt without snapshot.debian.org" \
  pins "${base}" 'RUN APT-GET install -y ca-certificates'
expect "pins: apt on a continued line without a snapshot source fails" 1 "apt without snapshot.debian.org" \
  pins "${base}" 'RUN set -eux; \' '    apt install -y ca-certificates'
expect "pins: apt called by its path without a snapshot source fails" 1 "apt without snapshot.debian.org" \
  pins "${base}" 'RUN /usr/bin/apt-get update'
expect "pins: a live Debian mirror in an ENV instruction fails" 1 "live Debian mirror deb.debian.org" \
  pins "${base}" 'ENV MIRROR=http://deb.debian.org/debian'
expect "pins: a live Debian mirror in upper case fails" 1 "live Debian mirror deb.debian.org" \
  pins "${base}" 'ENV MIRROR=http://Deb.Debian.ORG/debian'
expect "pins: a live Debian mirror fails" 1 "live Debian mirror deb.debian.org" \
  pins "${base}" 'RUN echo "URIs: http://deb.debian.org/debian" > /etc/apt/sources.list.d/debian.sources'
expect "pins: a live Debian mirror next to a snapshot source fails" 1 "live Debian mirror security.debian.org" \
  pins "${base}" 'RUN echo http://snapshot.debian.org/archive/debian/x http://security.debian.org/debian-security; apt-get update'
expect "pins: apt in a RUN with a snapshot source passes" 0 "is pinned" \
  pins "${base}" 'ARG T=1' 'RUN echo "URIs: http://snapshot.debian.org/archive/debian/${T}" > /etc/apt/sources.list.d/debian.sources; apt-get update'
expect "pins: a RUN without apt and without a mirror passes" 0 "is pinned" \
  pins "${base}" 'RUN echo adapt-get'

# conda_info <package> <terms> [<text>]: run conda-info.sh in the Debian image of
# the Dockerfile on one package, and print its license files.
debian="$(sed -nE 's/^FROM (debian:[^ ]+) AS base$/\1/p' "${here}/Dockerfile")"
readonly debian
conda_info() {
  rm -rf "${work}/conda"
  mkdir -p "${work}/conda/prefix/conda-meta" "${work}/conda/cache/$1/info/recipe"
  printf '{\n  "license": "%s",\n  "name": "x"\n}\n' "$2" > "${work}/conda/prefix/conda-meta/$1.json"
  if [[ -n "${3:-}" ]]; then
    mkdir "${work}/conda/cache/$1/info/licenses"
    printf '%s\n' "$3" > "${work}/conda/cache/$1/info/licenses/OWN"
  fi
  docker run --rm --network none -v "${here}:/images:ro" -v "${work}/conda:/conda:ro" "${debian}" bash -ec '
    /images/conda-info.sh /conda/prefix /conda/cache /out
    cd /out/licenses/* && echo "texts:" $(ls)
  '
}
long="$(printf 'text %.0s' {1..60})"
readonly long
expect "licenses: a package with its own text keeps it" 0 "texts: OWN" conda_info a-1-0 MIT "${long}"
expect "licenses: each GNU text of the terms is there" 0 "texts: GPL-2 LGPL-2.1 OWN" \
  conda_info a-1-0 "GPL-2.0-or-later AND LGPL-2.1-or-later" "${long}"
expect "licenses: a package without a text gets the GNU text" 0 "texts: GPL-3" conda_info a-1-0 GPL-3.0-only
expect "licenses: the compilers have the texts of their static libraries" 0 "texts: GPL-3 LGPL-3 copyright isl-LICENSE" \
  conda_info gcc_impl_linux-64-1-0 "GPL-3.0-only WITH GCC-exception-3.1"
expect "licenses: GNU terms without a text of Debian are an error" 1 "a-1-0: no license text /usr/share/common-licenses/GPLv2" \
  conda_info a-1-0 GPLv2 "${long}"
expect "licenses: unknown terms without a text are an error" 1 "a-1-0 holds no license text, and its terms are not known here: Other" \
  conda_info a-1-0 Other
expect "licenses: a text that only points to a file is an error" 1 "a-1-0 holds no license text" \
  conda_info a-1-0 BSD-3-Clause "Please see the file LICENCE in the distribution."

# Archives in the `docker save` layout. Each <kind>.want holds the expected
# output: the gzip size, as `gzip -6` without a name or a time stamp gives it,
# and the plain size. The payload has a gzip size at level 6 that differs from
# the size at each other level, thus a change of the level fails the tests.
python3 -I - "${work}" <<'PY'
import gzip, io, json, random, sys, tarfile
work = sys.argv[1]
rng = random.Random(0)
payload = "".join(rng.choice("ab") for _ in range(60000)).encode()
sizes = [len(gzip.compress(payload, compresslevel=level, mtime=0)) for level in range(1, 10)]
assert sizes.count(sizes[5]) == 1, sizes
gzipped = gzip.compress(payload, compresslevel=6, mtime=0)
layers = {"plain": payload, "gzip": gzipped, "zstd": b"\x28\xb5\x2f\xfd" + payload[:100]}
archives = {
    "plain": (["plain"], f"{len(gzipped)} {len(payload)}"),
    "gzip": (["gzip"], f"{len(gzipped)} {len(payload)}"),
    "two": (["plain", "gzip"], f"{2 * len(gzipped)} {2 * len(payload)}"),
    "zstd": (["zstd"], ""),
}
for kind, (names, want) in archives.items():
    with tarfile.open(f"{work}/{kind}.tar", "w") as archive:
        files = [("manifest.json", json.dumps([{"Layers": names}]).encode())]
        files += [(name, layers[name]) for name in names]
        for name, data in files:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    with open(f"{work}/{kind}.want", "w") as out:
        out.write(want)
PY
for kind in plain gzip two; do
  want="$(cat "${work}/${kind}.want")"
  got="$(python3 -I "${here}/layer-sizes.py" "${work}/${kind}.tar" 2>&1)" || true
  if [[ "${got}" == "${want}" ]]; then
    echo "ok: sizes: the ${kind} archive gives '${want}'"
  else
    echo "FAIL: sizes: the ${kind} archive gives '${got}', expected '${want}'" >&2
    failures=$((failures + 1))
  fi
done
expect "sizes: a zstd layer is an error" 1 "a zstd layer" \
  python3 -I "${here}/layer-sizes.py" "${work}/zstd.tar"

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} test(s) failed" >&2
  exit 1
fi
echo "all check tool tests passed"
