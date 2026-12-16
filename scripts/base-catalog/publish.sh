#!/usr/bin/env bash
# Publishes the SquashFS base catalog images and their SHA-256 files of a
# directory to the artifact bucket (openspec spec `squashfs-base-catalog`).
#   scripts/base-catalog/publish.sh --bucket <name> --directory <dir> --version <version> \
#     --sha256 <arch>=<sha256>... <arch>...
# Needs the AWS CLI and credentials that can write `base-catalog/` in the bucket.
#
# A version is published one time. Each file goes to `base-catalog/<file name>`
# with its SHA-256 as the stored checksum. The write fails when the object is
# there. An object that is there has the SHA-256 of the file ("already
# published") or the script fails: the consumer that pinned the checksum keeps
# a valid object.
#
# The pair of each architecture is verified before the first write
# (`sha256-file.sh`): the bucket is write-once, thus a pair that disagrees
# blocks its version. A failed read or write stops the script. `put-object`
# takes at most 5368709120 bytes: a larger image fails before the first
# write. Each image must also have the sha256 that `build` exported
# (`--sha256 <arch>=<sha256>`, one for each architecture): the sidecar binds
# the image to itself, and that sha256 binds it to the build that checked it.
# The script has two phases. Phase 1 reads and verifies the stored checksum
# of each object of the version: a failure there writes nothing. Phase 2 writes
# each absent object and reads its stored checksum.
# The script prints one markdown table row for each object.
set -euo pipefail
export LC_ALL=C

usage() {
  echo "usage: $0 --bucket <name> --directory <dir> --version <version> --sha256 <arch>=<sha256>... <arch>..." >&2
  exit 2
}

bucket="" directory="" version="" expected=()
while [[ $# -ne 0 ]]; do
  case "$1" in
    --bucket) bucket="$2"; shift 2 ;;
    --directory) directory="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    --sha256) expected+=("$2"); shift 2 ;;
    -h | --help) usage ;;
    --*) echo "unknown argument: $1" >&2; usage ;;
    *) break ;;
  esac
done
[[ -n "${bucket}" && -n "${directory}" && -n "${version}" && $# -ne 0 ]] || usage

# expected_of <arch>: the sha256 that `build` exported for the architecture.
expected_of() {
  local item
  for item in ${expected[@]+"${expected[@]}"}; do
    [[ "${item}" == "$1="* ]] && printf '%s\n' "${item#"$1="}"
  done
}
for arch in "$@"; do
  if [[ -z "$(expected_of "${arch}")" ]]; then
    echo "no --sha256 for ${arch}: build exports the sha256 of each image" >&2
    usage
  fi
done

# exported_sha256 <arch> <image>: exits 0 when the sha256 of the image is the
# one that `build` exported, else exits 1 with the message of the problem.
exported_sha256() {
  local exported digest
  exported="$(expected_of "$1")"
  digest="$(sha256sum "$2" | cut -d ' ' -f 1)"
  if [[ ! "${exported}" =~ ^[0-9a-f]{64}$ ]]; then
    echo "the sha256 that build exported for $1 is not 64 hexadecimal digits: ${exported}"
    return 1
  elif [[ "${digest}" != "${exported}" ]]; then
    echo "$2 is not the image that build checked: its sha256 is ${digest}, build exported ${exported}"
    return 1
  fi
}

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here limit=5368709120

# Each pair of an architecture: the image is there, it is under the limit of
# put-object, and its SHA-256 file names it.
problems=0
for arch in "$@"; do
  file="${directory}/base-catalog-${version}-${arch}.sqfs"
  if [[ ! -f "${file}" ]]; then
    echo "::error::${file} is not there: build publishes nothing" >&2
    problems=$((problems + 1))
  elif [[ "$(wc -c <"${file}")" -gt "${limit}" ]]; then
    echo "::error::${file} is over the limit of put-object: ${limit} bytes" >&2
    problems=$((problems + 1))
  elif ! out="$("${here}/sha256-file.sh" "${file}" 2>&1)"; then
    echo "::error::${out}" >&2
    problems=$((problems + 1))
  elif ! out="$(exported_sha256 "${arch}" "${file}")"; then
    echo "::error::${out}" >&2
    problems=$((problems + 1))
  fi
done
if [[ "${problems}" -ne 0 ]]; then
  echo "${problems} publication error(s) before the first write" >&2
  exit 1
fi

digest_of() {
  openssl dgst -sha256 -binary "$1" | base64 | tr -d '\n'
}

# stored_sha256 <key>: the SHA-256 that the bucket stores, or nothing when the
# object is absent. Each other error of the bucket returns 1: the caller then
# stops, and nothing is written on a doubt.
stored_sha256() {
  local out
  # S3 gives a checksum only to a request with the checksum mode enabled.
  if out="$(aws s3api head-object --bucket "${bucket}" --key "$1" --checksum-mode ENABLED \
    --query ChecksumSHA256 --output text 2>&1)"; then
    printf '%s\n' "${out}"
  elif grep -q -E '(\(404\)|NotFound|Not Found)' <<<"${out}"; then
    return 0
  else
    echo "::error::cannot read s3://${bucket}/$1: $(tr '\n' ' ' <<<"${out}")" >&2
    return 1
  fi
}

# Phase 1: read and verify the stored checksum of each object of the version.
# A failure stops the script here, and nothing is written.
declare -A object_digest object_state
problems=0
for arch in "$@"; do
  for suffix in "" .sha256; do
    name="base-catalog-${version}-${arch}.sqfs${suffix}"
    file="${directory}/${name}"
    key="base-catalog/${name}"
    object_digest["${name}"]="$(digest_of "${file}")"
    stored="$(stored_sha256 "${key}")" || exit 1
    if [[ -z "${stored}" ]]; then
      object_state["${name}"]="to publish"
    elif [[ "${stored}" == "None" ]]; then
      echo "::error::s3://${bucket}/${key} is there without a stored SHA-256" >&2
      problems=$((problems + 1))
    elif [[ "${stored}" != "${object_digest["${name}"]}" ]]; then
      echo "::error::s3://${bucket}/${key} is there with other bytes than ${file}: a version is published one time" >&2
      problems=$((problems + 1))
    else
      object_state["${name}"]="already published"
    fi
  done
done
if [[ "${problems}" -ne 0 ]]; then
  echo "::error::${problems} object(s) of the version fail before the first write" >&2
  exit 1
fi

# Phase 2: write each absent object, then read its stored checksum.
echo "| Object | Bytes | State |"
echo "| --- | --- | --- |"
for arch in "$@"; do
  for suffix in "" .sha256; do
    name="base-catalog-${version}-${arch}.sqfs${suffix}"
    file="${directory}/${name}"
    key="base-catalog/${name}"
    if [[ "${object_state["${name}"]}" == "to publish" ]]; then
      if ! out="$(aws s3api put-object --bucket "${bucket}" --key "${key}" --body "${file}" \
        --checksum-algorithm SHA256 --if-none-match '*' --output text 2>&1)"; then
        echo "::error::cannot write s3://${bucket}/${key}: $(tr '\n' ' ' <<<"${out}")" >&2
        exit 1
      fi
      stored="$(stored_sha256 "${key}")" || exit 1
      if [[ "${stored}" != "${object_digest["${name}"]}" ]]; then
        echo "::error::s3://${bucket}/${key} is there with other bytes than ${file} after the write" >&2
        exit 1
      fi
      object_state["${name}"]="published"
    fi
    echo "| \`${key}\` | $(wc -c <"${file}" | tr -d ' ') | ${object_state["${name}"]} |"
  done
done
