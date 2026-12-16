#!/usr/bin/env bash
# Tells whether the SHA-256 file beside an image matches the image (openspec
# spec `squashfs-base-catalog`). The file `<image>.sha256` must hold one line,
# `<sha256 of the image>  <file name of the image>`, the form that build.sh
# writes. A file that names another file, another bytes, or that has a second
# line fails. `check.sh` and `publish.sh` read a SHA-256 file through this
# script only.
#   scripts/base-catalog/sha256-file.sh <image>
set -euo pipefail
export LC_ALL=C

if [[ $# -ne 1 || ! -f "$1" ]]; then
  echo "usage: $0 <image>" >&2
  exit 2
fi
readonly image="$1" sidecar="$1.sha256"
name="$(basename "$1")"
readonly name

if [[ ! -f "${sidecar}" ]]; then
  echo "the SHA-256 file is not beside the image: ${sidecar}" >&2
  exit 1
fi
digest="$(sha256sum "${image}")"
digest="${digest%% *}"
# The comparison is byte for byte: a command substitution drops a NUL byte.
expected="$(mktemp)"
trap 'rm -f "${expected}"' EXIT
printf '%s  %s\n' "${digest}" "${name}" >"${expected}"
if ! cmp -s "${sidecar}" "${expected}"; then
  echo "the SHA-256 file names another file or another sha256 than ${name}: ${sidecar}" >&2
  exit 1
fi
