#!/usr/bin/env bash
# Publishes the SquashFS base catalog images and their SHA-256 files of a
# directory to the artifact bucket (openspec spec `squashfs-base-catalog`).
#   scripts/base-catalog/publish.sh --role <arn> --bucket <name> --directory <dir> \
#     --version <version> --sha256 <arch>=<sha256>... <arch>...
# Needs the AWS CLI with its region, python3, curl, and a GitHub job with
# `id-token: write` that the role trusts.
#
# The log is public, thus the script prints no text of the AWS CLI and takes the
# role itself (ARCHITECTURE.md, "Public logs").
#
# A version is published one time. Each file goes to `base-catalog/<file name>`
# with its checksum as the stored checksum. The write fails when the object is
# there. An object that is there has the checksum of the file ("already
# published") or the script fails: the consumer that pinned the checksum keeps
# a valid object.
#
# An image goes up with a multipart upload in parts of 134217728 bytes, because
# put-object takes at most 5368709120 bytes. S3 stores no SHA-256 of the full
# object for a multipart upload, only the composite SHA-256: the SHA-256 of
# the concatenated SHA-256 of each part, then `-<count of parts>`. Thus the
# part size is part of the stored checksum of each image, and never changes.
# A SHA-256 file goes up with put-object and its plain SHA-256.
#
# The pair of each architecture is verified before the first write
# (`sha256-file.sh`): the bucket is write-once, thus a pair that disagrees
# blocks its version. A failed read or write stops the script, and aborts the
# upload that is open. Each image must also have the sha256 that `build`
# exported (`--sha256 <arch>=<sha256>`, one for each architecture): the
# sidecar binds the image to itself, and that sha256 binds it to the build
# that checked it.
# The script has two phases. Phase 1 computes the checksum of each file, and
# reads and verifies the stored checksum of each object of the version: a
# failure there writes nothing. Phase 2 writes each absent object with the
# checksums of phase 1, and reads its stored checksum.
# The script prints one markdown table row for each object.
set -euo pipefail
export LC_ALL=C

usage() {
  echo "usage: $0 --role <arn> --bucket <name> --directory <dir> --version <version> --sha256 <arch>=<sha256>... <arch>..." >&2
  exit 2
}

role="" bucket="" directory="" version="" expected=()
while [[ $# -ne 0 ]]; do
  case "$1" in
    --role) role="$2"; shift 2 ;;
    --bucket) bucket="$2"; shift 2 ;;
    --directory) directory="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    --sha256) expected+=("$2"); shift 2 ;;
    -h | --help) usage ;;
    --*) echo "unknown argument: $1" >&2; usage ;;
    *) break ;;
  esac
done
[[ -n "${role}" && -n "${bucket}" && -n "${directory}" && -n "${version}" && $# -ne 0 ]] || usage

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

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here part_size=134217728 max_parts=10000

# Each pair of an architecture: the image is there, it fits a multipart upload,
# and its SHA-256 file names it. Phase 1 compares the image with the sha256
# that build exported.
problems=0
for arch in "$@"; do
  file="${directory}/base-catalog-${version}-${arch}.sqfs"
  if [[ ! -f "${file}" ]]; then
    echo "::error::${file} is not there: build publishes nothing" >&2
    problems=$((problems + 1))
  elif [[ "$(wc -c <"${file}")" -eq 0 ]]; then
    echo "::error::${file} is empty: S3 has no multipart upload without a part" >&2
    problems=$((problems + 1))
  elif [[ "$(wc -c <"${file}")" -gt $((part_size * max_parts)) ]]; then
    echo "::error::${file} is over the limit of a multipart upload: $((part_size * max_parts)) bytes (${max_parts} parts of ${part_size} bytes)" >&2
    problems=$((problems + 1))
  elif ! out="$("${here}/sha256-file.sh" "${file}" 2>&1)"; then
    echo "::error::${out}" >&2
    problems=$((problems + 1))
  elif [[ ! "$(expected_of "${arch}")" =~ ^[0-9a-f]{64}$ ]]; then
    echo "::error::the sha256 that build exported for ${arch} is not 64 hexadecimal digits: $(expected_of "${arch}")" >&2
    problems=$((problems + 1))
  fi
done
if [[ "${problems}" -ne 0 ]]; then
  echo "${problems} publication error(s) before the first write" >&2
  exit 1
fi

work="$(mktemp -d)"
# aws_out <arguments>: runs the AWS CLI with its standard error in a file, thus
# a warning of a call that succeeds does not change the value that it prints.
aws_out() {
  local status=0
  aws "$@" 2>"${work}/stderr" || status=$?
  echo "${status}" >"${work}/status"
  return "${status}"
}
# aws_code: the first error code in that file, or nothing.
aws_code() {
  sed -n -E '/An error occurred \([A-Za-z0-9]+\)/{s/.*An error occurred \(([A-Za-z0-9]+)\).*/\1/p;q;}' "${work}/stderr"
}
# aws_error <operation>: what the public log gets of a failure.
aws_error() {
  local code
  code="$(aws_code)"
  printf '%s: %s' "$1" "${code:-no error code, the AWS CLI exited $(cat "${work}/status")}"
}

# The key and the id of the multipart upload that is open: the EXIT trap
# aborts it, because S3 keeps the parts of an open upload.
open_key="" open_id=""
abort_open_upload() {
  local key="${open_key}" id="${open_id}"
  open_key="" open_id=""
  if ! aws_out s3api abort-multipart-upload --bucket "${bucket}" --key "${key}" --upload-id "${id}" >/dev/null; then
    echo "::error::cannot abort the upload ${id} of ${key}: $(aws_error AbortMultipartUpload)" >&2
  fi
}
cleanup() {
  [[ -z "${open_id}" ]] || abort_open_upload
  rm -rf "${work}"
}
trap cleanup EXIT

declare -A object_digest object_size object_state

digest_of() {
  openssl dgst -sha256 -binary "$1" | base64 | tr -d '\n'
}

# composite_of <name> <image>: reads the image one time. It writes the SHA-256
# of each part to <work>/<name>.parts, one base64 line for each part, and
# prints the sha256 of the image, its byte count, and its composite SHA-256.
# The values come from the same bytes, thus the parts that phase 2 sends are
# the image that build checked.
composite_of() {
  python3 -I - "$2" "${part_size}" "${work}/$1.parts" <<'EOF'
import base64, hashlib, sys
image, part_size, parts = sys.argv[1], int(sys.argv[2]), sys.argv[3]
whole, digests, size = hashlib.sha256(), [], 0
with open(image, "rb") as source:
    while part := source.read(part_size):
        size += len(part)
        whole.update(part)
        digests.append(hashlib.sha256(part).digest())
with open(parts, "w") as out:
    out.writelines(base64.b64encode(d).decode() + "\n" for d in digests)
composite = base64.b64encode(hashlib.sha256(b"".join(digests)).digest()).decode()
print(whole.hexdigest(), size, f"{composite}-{len(digests)}")
EOF
}

# upload_image <key> <name> <image>: writes the image with a multipart upload,
# with the part checksums of phase 1. A key that is there refuses the
# completion (If-None-Match), and a size that differs refuses it too. A failure
# stops the script, and the EXIT trap aborts the upload.
upload_image() {
  local key="$1" image="$3" id out part etag sums
  mapfile -t sums <"${work}/$2.parts"
  if ! id="$(aws_out s3api create-multipart-upload --bucket "${bucket}" --key "${key}" \
    --checksum-algorithm SHA256 --checksum-type COMPOSITE --query UploadId --output text)"; then
    echo "::error::cannot write ${key}: $(aws_error CreateMultipartUpload)" >&2
    exit 1
  fi
  open_key="${key}" open_id="${id}"
  printf '{"Parts": [' >"${work}/complete.json"
  for ((part = 1; part <= ${#sums[@]}; part++)); do
    dd if="${image}" of="${work}/part" bs=1M skip=$(((part - 1) * part_size / 1048576)) \
      count=$((part_size / 1048576)) iflag=fullblock status=none
    if ! etag="$(aws_out s3api upload-part --bucket "${bucket}" --key "${key}" --upload-id "${id}" \
      --part-number "${part}" --body "${work}/part" --checksum-sha256 "${sums[part - 1]}" \
      --query ETag --output text)"; then
      echo "::error::cannot write ${key}: part ${part}: $(aws_error UploadPart)" >&2
      exit 1
    fi
    [[ "${part}" -eq 1 ]] || printf ', ' >>"${work}/complete.json"
    # The ETag of S3 has its double quotes: JSON escapes them.
    printf '{"PartNumber": %d, "ETag": "%s", "ChecksumSHA256": "%s"}' \
      "${part}" "${etag//\"/\\\"}" "${sums[part - 1]}" >>"${work}/complete.json"
  done
  printf ']}\n' >>"${work}/complete.json"
  if ! out="$(aws_out s3api complete-multipart-upload --bucket "${bucket}" --key "${key}" --upload-id "${id}" \
    --multipart-upload "file://${work}/complete.json" --mpu-object-size "${object_size["$2"]}" \
    --if-none-match '*' --output text)"; then
    echo "::error::cannot write ${key}: $(aws_error CompleteMultipartUpload)" >&2
    exit 1
  fi
  open_key="" open_id=""
}

# stored_sha256 <key>: the SHA-256 that the bucket stores, or nothing when the
# object is absent. Each other error of the bucket returns 1: the caller then
# stops, and nothing is written on a doubt.
stored_sha256() {
  local out hint=""
  # S3 gives a checksum only to a request with the checksum mode enabled.
  if out="$(aws_out s3api head-object --bucket "${bucket}" --key "$1" --checksum-mode ENABLED \
    --query ChecksumSHA256 --output text)"; then
    printf '%s\n' "${out}"
  elif [[ "$(aws_code)" =~ ^(404|NotFound|NoSuchKey)$ ]]; then
    return 0
  else
    # S3 also gives 403 for an absent object to a role without s3:ListBucket.
    [[ "$(aws_code)" != 403 ]] || hint=" (the role needs s3:GetObject, and s3:ListBucket for an absent object)"
    echo "::error::cannot read $1: $(aws_error HeadObject)${hint}" >&2
    return 1
  fi
}

# assume_role: the credentials of the role for this process only.
assume_role() {
  local out status=0
  if [[ -z "${ACTIONS_ID_TOKEN_REQUEST_URL:-}" || -z "${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-}" ]]; then
    echo "::error::the job has no \`id-token: write\`, thus no role trusts it" >&2
    exit 1
  fi
  # --output, not a pipe or a redirect: a retry truncates the file of --output,
  # and the other two keep the part of the body that a failed try gave.
  curl --fail --silent --retry 5 --retry-all-errors --max-time 30 --output "${work}/answer" \
    --header "Authorization: bearer ${ACTIONS_ID_TOKEN_REQUEST_TOKEN}" \
    "${ACTIONS_ID_TOKEN_REQUEST_URL}&audience=sts.amazonaws.com" || status=$?
  if [[ "${status}" -ne 0 ]]; then
    echo "::error::cannot get the OIDC token of the job: curl exited ${status}" >&2
    exit 1
  fi
  if ! python3 -I -c 'import json, sys; sys.stdout.write(json.load(sys.stdin)["value"])' \
    <"${work}/answer" >"${work}/token" 2>/dev/null; then
    echo "::error::cannot get the OIDC token of the job: the answer has no token" >&2
    exit 1
  fi
  if ! out="$(aws_out sts assume-role-with-web-identity --role-arn "${role}" \
    --role-session-name "base-catalog-publish-${GITHUB_RUN_ID}" --web-identity-token "file://${work}/token" \
    --query 'Credentials.[AccessKeyId,SecretAccessKey,SessionToken]' --output text)"; then
    echo "::error::cannot assume the publish role: $(aws_error AssumeRoleWithWebIdentity)" >&2
    exit 1
  fi
  read -r AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN <<<"${out}"
  export AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN
}
assume_role

# Phase 1: compute the checksum of each file, then read and verify the stored
# checksum of each object of the version. A failure stops the script here, and
# nothing is written.
problems=0
for arch in "$@"; do
  for suffix in "" .sha256; do
    name="base-catalog-${version}-${arch}.sqfs${suffix}"
    file="${directory}/${name}"
    key="base-catalog/${name}"
    if [[ -z "${suffix}" ]]; then
      out="$(composite_of "${name}" "${file}")"
      read -r sha256 object_size["${name}"] object_digest["${name}"] <<<"${out}"
      if [[ "${sha256}" != "$(expected_of "${arch}")" ]]; then
        echo "::error::${file} is not the image that build checked: its sha256 is ${sha256}, build exported $(expected_of "${arch}")" >&2
        problems=$((problems + 1))
        continue 2
      fi
    else
      # The bytes of the SHA-256 file follow from the image of this read:
      # sha256-file.sh passed on them, and phase 2 writes them from here, not
      # from a later read of the file.
      printf '%s  %s\n' "$(expected_of "${arch}")" "${name%.sha256}" >"${work}/${name}"
      object_digest["${name}"]="$(digest_of "${work}/${name}")"
    fi
    stored="$(stored_sha256 "${key}")" || exit 1
    if [[ -z "${stored}" ]]; then
      object_state["${name}"]="to publish"
    elif [[ "${stored}" == "None" ]]; then
      echo "::error::${key} is there without a stored SHA-256" >&2
      problems=$((problems + 1))
    elif [[ "${stored}" != "${object_digest["${name}"]}" ]]; then
      echo "::error::${key} is there with other bytes than ${file}: a version is published one time. To finish a publication that stopped, run the failed publish job of the first run again within one day, or publish a new commit" >&2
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
      if [[ -z "${suffix}" ]]; then
        upload_image "${key}" "${name}" "${file}"
      elif ! aws_out s3api put-object --bucket "${bucket}" --key "${key}" --body "${work}/${name}" \
        --checksum-sha256 "${object_digest["${name}"]}" --if-none-match '*' --output text >/dev/null; then
        echo "::error::cannot write ${key}: $(aws_error PutObject)" >&2
        exit 1
      fi
      stored="$(stored_sha256 "${key}")" || exit 1
      if [[ "${stored}" != "${object_digest["${name}"]}" ]]; then
        echo "::error::${key} is there with other bytes than ${file} after the write" >&2
        exit 1
      fi
      object_state["${name}"]="published"
    fi
    echo "| \`${key}\` | $(wc -c <"${file}" | tr -d ' ') | ${object_state["${name}"]} |"
  done
done
