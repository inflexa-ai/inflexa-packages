#!/usr/bin/env bash
# Tests of build.sh, check.sh, and publish.sh of the SquashFS base catalog on
# the fixture of scripts/base-catalog/smoke (openspec spec
# `squashfs-base-catalog`). Each scenario of the spec has one case, and each
# check of check.sh has one case that shows the defect that the check reports.
#   scripts/base-catalog/test.sh [all | pool | rest]
# `pool` runs the defect cases that pack an image of their own, and `rest` all the others. Each one looks at its
# own base tree at the end.
# Needs root (check.sh mounts the image) and docker, on Linux with overlayfs
# support on $TMPDIR (for example ext4 or tmpfs, not overlayfs), python3, and
# 2.5 GB in its temporary directory. Without sudo, run it through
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

readonly part="${1:-all}"
case "$#:${part}" in
  0:all | 1:all | 1:pool | 1:rest) ;;
  *) echo "usage: $0 [all | pool | rest]" >&2; exit 2 ;;
esac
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

work="$(mktemp -d)"
# The directory of the host that holds the programs of the window, when this
# script made it.
made_opt_env=""
# remove_opt_env: what the window made in /opt/env of the host, then the two
# directories when no case left another file there.
remove_opt_env() {
  if [[ -e /opt/env ]]; then
    rm -f /opt/env/bin/env /opt/env/bin/find /opt/env/bin/python3
    rmdir /opt/env/bin /opt/env 2>/dev/null ||
      echo "left on the host: /opt/env holds a file that no case made" >&2
  fi
  made_opt_env=""
}
runner_pid=""
assert_no_mounts_under() {
  python3 -B -I "${here}/run-defect-cases.py" --assert-no-mounts-under "$1"
}

cleanup() {
  local exit_rc=$? mnt_rc=0 mnt_out="" leftover_cases=""
  trap '' INT TERM
  if [[ -n "${runner_pid}" ]]; then
    kill -TERM "${runner_pid}" 2>/dev/null || true
    wait "${runner_pid}" 2>/dev/null || true
    runner_pid=""
  fi
  [[ -z "${made_opt_env}" ]] || remove_opt_env
  if [[ -d "${work}" ]]; then
    mnt_out="$(assert_no_mounts_under "${work}" 2>/dev/null)" || mnt_rc=$?
    if [[ -d "${work}/cases" ]]; then
      leftover_cases="$(find "${work}/cases" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null || echo error)"
    fi
    if [[ "${mnt_rc}" -eq 0 && "${mnt_out}" == "no mounts" && -z "${leftover_cases}" ]]; then
      rm -rf "${work}"
    else
      echo "FAIL: mount(s) or preserved cases remain under ${work} (rc=${mnt_rc}); skipping rm -rf" >&2
      if [[ "${exit_rc}" -eq 0 ]]; then
        exit 1
      fi
    fi
  fi
}
on_signal() {
  local code="$1"
  trap '' INT TERM
  if [[ -n "${runner_pid}" ]]; then
    kill -TERM "${runner_pid}" 2>/dev/null || true
    wait "${runner_pid}" 2>/dev/null || true
    runner_pid=""
  fi
  exit "${code}"
}
trap 'on_signal 130' INT
trap 'on_signal 143' TERM
trap cleanup EXIT
failures=0

_assert_output() {
  local name="$1" rc="$2" buf="$3" want_rc="$4" want_text="$5"
  if [[ "${rc}" -eq "${want_rc}" ]] && grep -qF -- "${want_text}" <<<"${buf}"; then
    echo "ok: ${name}"
  else
    echo "FAIL: ${name}: exit ${rc}, expected ${want_rc} and '${want_text}':" >&2
    echo "${buf}" | tail -n 20 >&2
    failures=$((failures + 1))
  fi
}

# run_once <command...> / expect_out <name> <exit status> <text>: runs a
# command once and asserts multiple independent output lines from that run.
once_rc=0 once_buf=""
run_once() {
  once_rc=0
  once_buf="$("$@" 2>&1)" || once_rc=$?
}
expect_out() {
  _assert_output "$1" "${once_rc}" "${once_buf}" "$2" "$3"
}

# expect <name> <exit status> <text> <command...>: the command exits with the
# status, and a line of its output contains the text.
expect() {
  local name="$1" want_rc="$2" want_text="$3" rc=0 out
  shift 3
  out="$("$@" 2>&1)" || rc=$?
  _assert_output "${name}" "${rc}" "${out}" "${want_rc}" "${want_text}"
}

# build <directory> <directory of the manifest and the lockfile> [version] [option...]
build() {
  local out="$1" source="$2" build_version="${3:-${version}}"
  shift $(($# < 3 ? $# : 3))
  mkdir -p "${out}"
  "${here}/build.sh" --builder "${builder}" --manifest "${source}/pixi.toml" --lock "${source}/pixi.lock" \
    --arch "${arch}" --version "${build_version}" --out "${out}" "$@" >"${out}/build.log" 2>&1 || {
    cat "${out}/build.log"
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

# unpack_base: unpacks the image of the first build once into ${work}/base-tree
# so each defect case shares it read-only as an overlayfs lowerdir.
# One processor: one run lost a hardlink of the extracted tree, and the probe
# did not show it again. One processor takes the scheduling of the extraction
# out of the fixture.
unpack_base() {
  docker run --rm --network none --mount "type=bind,source=${work},target=/w" \
    "${builder}" unsquashfs -quiet -no-progress -no-xattrs -processors 1 -dest /w/base-tree \
    "/w/a/base-catalog-${version}-${arch}.sqfs" >/dev/null
}

base_tree_fingerprint() {
  python3 -B -I "${here}/run-defect-cases.py" --fingerprint "${work}/base-tree"
}

run_defect_batch() {
  local cases_file="$1" rc=0
  python3 -B -I "${here}/run-defect-cases.py" \
    --cases "${cases_file}" \
    --work "${work}" \
    --base-tree "${work}/base-tree" \
    --helpers "${work}/helpers" \
    --check-script "${here}/check.sh" \
    --builder "${builder}" \
    --runtime "${runtime}" \
    --arch "${arch}" \
    --version "${version}" \
    --lock "${fixture}/pixi.lock" &
  runner_pid=$!
  wait "${runner_pid}" || rc=$?
  runner_pid=""
  if [[ "${rc}" -eq 130 || "${rc}" -eq 143 ]]; then
    exit "${rc}"
  fi
  return "${rc}"
}

# stage_pair <dir> <version> <arch>: copies the good image into <dir> under
# <version>/<arch> with a matching .sha256 file.
stage_pair() {
  local dir="$1" ver="$2" target_arch="$3"
  mkdir -p "${dir}"
  cp "$(image a)" "${dir}/base-catalog-${ver}-${target_arch}.sqfs"
  printf '%s  base-catalog-%s-%s.sqfs\n' "$(cut -d ' ' -f 1 "$(image a).sha256")" "${ver}" "${target_arch}" \
    >"${dir}/base-catalog-${ver}-${target_arch}.sqfs.sha256"
}

# The defect cases of publish.sh run against a fake of the AWS CLI that keeps
# the bucket in a directory: `<key>` is the object, `<key>.stored` its stored
# SHA-256, `.puts` the log of the requests that can make an object, and
# `.uploads/<id>/` each open multipart upload. The fake refuses each request
# that S3 refuses, and some that S3 takes (C280: a fake is stricter than the
# service). The names of the bucket, the account, the role, and the region are in
# its errors, as in the ones of S3, and publish.sh must not print them. It knows
# only the credentials of the role, and the rights of the role are the ones on
# `base-catalog/`. A bucket with "forbidden" in its name denies each request,
# "unreachable" gives no answer,
# "nowrite" the start of the upload of each image, "nopart" each part,
# "noabort" each abort, and "nosidecar" each put-object. With "nolist" the role
# has no s3:ListBucket, and "invalid" is no name that the AWS CLI sends. With "race" another
# writer makes the key of an image when its upload starts, with "latesidecar" the
# key of a SHA-256 file before its write, and with "corrupt"
# each write stores another checksum. With "noisy" each call prints a warning
# on its standard error, as the AWS CLI can on a success. FAKE_CREATE_HOOK is a bash command that
# runs when an upload starts, for example to change the image. FAKE_TOKEN is the
# answer of the token service: "refused", or a body.
# publish.sh runs with bash, thus it gets the functions from the environment.
publish_role="arn:aws:iam::111122223333:role/internal-role"
export AWS_REGION="internal-region-1" GITHUB_RUN_ID=1 ACTIONS_ID_TOKEN_REQUEST_URL="https://token.invalid/?api-version=2"
export ACTIONS_ID_TOKEN_REQUEST_TOKEN="internal-request-token"
curl() {
  local output=""
  if [[ "${*: -1}" != "${ACTIONS_ID_TOKEN_REQUEST_URL}&audience=sts.amazonaws.com" ||
    " $* " != *" --header Authorization: bearer ${ACTIONS_ID_TOKEN_REQUEST_TOKEN} "* ]]; then
    echo "fake curl: not a request for the token of the job" >&2
    return 2
  fi
  if [[ "${FAKE_TOKEN:-}" == refused ]]; then
    [[ " $* " == *" --silent "* && " $* " != *" --show-error "* ]] ||
      echo "curl: (22) The requested URL returned error: 403" >&2
    return 22
  fi
  while [[ $# -ne 0 ]]; do
    [[ "$1" != --output ]] || output="$2"
    shift
  done
  # The first try stops in the middle of the body. A retry of curl truncates the
  # file of --output, but not what its standard output got.
  local body="${FAKE_TOKEN:-{\"count\": 1, \"value\": \"internal-token\"\}}"
  if [[ -n "${output}" ]]; then
    printf '%s\n' "${body}" >"${output}"
  else
    printf '%s%s\n' "${body:0:15}" "${body}"
  fi
}
# aws_values <operation> <--query> <--output>: the fake prints one form of each
# answer, thus it takes only the arguments that ask for this form.
aws_values() {
  local query=""
  case "$1" in
    assume-role-with-web-identity) query="Credentials.[AccessKeyId,SecretAccessKey,SessionToken]" ;;
    head-object) query=ChecksumSHA256 ;;
    create-multipart-upload) query=UploadId ;;
    upload-part) query=ETag ;;
    # publish.sh aborts in its EXIT trap, where a `return` without a value gives the status before the trap.
    abort-multipart-upload) [[ -n "$2$3" ]] || return 0 ;;
  esac
  if [[ "$2" != "${query}" || "$3" != text ]]; then
    echo "fake aws: $1 with --query '$2' --output '$3'" >&2
    return 252
  fi
}
aws_sts() {
  local role="" session="" token="" query="" output=""
  while [[ $# -ne 0 ]]; do
    case "$1" in
      --role-arn) role="$2" ;;
      --role-session-name) session="$2" ;;
      --web-identity-token) token="$2" ;;
      --query) query="$2" ;;
      --output) output="$2" ;;
      *) echo "fake aws: unknown argument $1" >&2; return 252 ;;
    esac
    shift 2
  done
  aws_values assume-role-with-web-identity "${query}" "${output}" || return
  # The full answer has the unique id of the role. Here a success also names it.
  echo "AssumedRoleId: AROAINTERNALROLEID:${session}" >&2
  if [[ ! "${session}" =~ ^[A-Za-z0-9_+=,.@-]{2,64}$ ]]; then
    echo "An error occurred (ValidationError) when calling the AssumeRoleWithWebIdentity operation: roleSessionName" >&2
    return 254
  fi
  if [[ "${role}" != arn:aws:iam::111122223333:role/internal-role || "$(cat "${token#file://}")" != internal-token ]]; then
    echo "An error occurred (AccessDenied) when calling the AssumeRoleWithWebIdentity operation: Not authorized to perform sts:AssumeRoleWithWebIdentity on ${role}" >&2
    echo "An error occurred (SecondError) when calling the AssumeRoleWithWebIdentity operation: the first code is the cause" >&2
    return 254
  fi
  printf 'internal-key-id\tinternal-secret-key\tinternal-session-token\n'
}
# aws_denied <operation> <action> <bucket> <key>
aws_denied() {
  if [[ "$1" == HeadObject ]]; then
    echo "An error occurred (403) when calling the HeadObject operation: Forbidden" >&2
  else
    echo "An error occurred (AccessDenied) when calling the $1 operation: User: arn:aws:sts::111122223333:assumed-role/internal-role/base-catalog-publish-1 is not authorized to perform: $2 on resource: \"arn:aws:s3:::$3/$4\" because no identity-based policy allows the $2 action" >&2
  fi
  return 254
}
aws() {
  local operation bucket="" key="" body="" if_none_match="" checksum_mode="" algorithm="" type=""
  local sha256="" upload_id="" part_number="" parts="" size="" object upload digest count name action
  local query="" output=""
  if [[ "${1:-} ${2:-}" == "sts assume-role-with-web-identity" ]]; then
    aws_sts "${@:3}"
    return
  fi
  [[ "${1:-}" == s3api ]] || { echo "fake aws: unknown command ${1:-}" >&2; return 252; }
  operation="$2"
  shift 2
  while [[ $# -ne 0 ]]; do
    case "$1" in
      --bucket) bucket="$2"; shift 2 ;;
      --key) key="$2"; shift 2 ;;
      --body) body="$2"; shift 2 ;;
      --if-none-match) if_none_match="$2"; shift 2 ;;
      --checksum-mode) checksum_mode="$2"; shift 2 ;;
      --checksum-algorithm) algorithm="$2"; shift 2 ;;
      --checksum-type) type="$2"; shift 2 ;;
      --checksum-sha256) sha256="$2"; shift 2 ;;
      --upload-id) upload_id="$2"; shift 2 ;;
      --part-number) part_number="$2"; shift 2 ;;
      --multipart-upload) parts="$2"; shift 2 ;;
      --mpu-object-size) size="$2"; shift 2 ;;
      --query) query="$2"; shift 2 ;;
      --output) output="$2"; shift 2 ;;
      *) echo "fake aws: unknown argument $1" >&2; return 252 ;;
    esac
  done
  [[ "${bucket}" != *noisy* ]] || echo "warning: a notice of the AWS CLI on its standard error" >&2
  case "${operation}" in
    head-object) name=HeadObject action=s3:GetObject ;;
    put-object) name=PutObject action=s3:PutObject ;;
    create-multipart-upload) name=CreateMultipartUpload action=s3:PutObject ;;
    upload-part) name=UploadPart action=s3:PutObject ;;
    complete-multipart-upload) name=CompleteMultipartUpload action=s3:PutObject ;;
    abort-multipart-upload) name=AbortMultipartUpload action=s3:AbortMultipartUpload ;;
    *) echo "fake aws: unknown operation ${operation}" >&2; return 252 ;;
  esac
  aws_values "${operation}" "${query}" "${output}" || return
  if [[ "${bucket}" == *invalid* ]]; then
    echo "aws: [ERROR]: An error occurred (ParamValidation): Parameter validation failed: Invalid bucket name \"${bucket}\"" >&2
    return 252
  fi
  if [[ "${bucket}" == *unreachable* ]]; then
    echo "Could not connect to the endpoint URL: \"https://${bucket}.s3.${AWS_REGION}.amazonaws.com/${key}\"" >&2
    return 255
  fi
  if [[ "${AWS_ACCESS_KEY_ID:-} ${AWS_SECRET_ACCESS_KEY:-} ${AWS_SESSION_TOKEN:-}" != "internal-key-id internal-secret-key internal-session-token" ]]; then
    echo "An error occurred (InvalidAccessKeyId) when calling the ${name} operation: ${AWS_ACCESS_KEY_ID:-none}" >&2
    return 254
  fi
  if [[ "${bucket}" == *forbidden* || "${key}" != base-catalog/?* ]]; then
    aws_denied "${name}" "${action}" "${bucket}" "${key}"
    return
  fi
  object="${FAKE_S3_DIR:?}/${key}"
  upload="${FAKE_S3_DIR}/.uploads/${upload_id}"
  case "${operation}" in
    head-object)
      if [[ ! -f "${object}" ]]; then
        # S3 says that an object is absent only to a role with s3:ListBucket.
        if [[ "${bucket}" == *nolist* ]]; then
          aws_denied "${name}" s3:ListBucket "${bucket}" "${key}"
          return
        fi
        echo "An error occurred (404) when calling the HeadObject operation: Not Found" >&2
        return 254
      fi
      # S3 gives a checksum only to a request with the checksum mode enabled.
      if [[ "${checksum_mode}" == "ENABLED" && -f "${object}.stored" ]]; then cat "${object}.stored"; else echo "None"; fi
      ;;
    put-object)
      # The script writes an image with a multipart upload only: put-object
      # takes at most 5368709120 bytes.
      if [[ "${key}" == *.sqfs ]]; then
        echo "fake aws: put-object of an image: ${key}" >&2
        return 254
      fi
      echo "put ${key}" >>"${FAKE_S3_DIR}/.puts"
      if [[ "${bucket}" == *nosidecar* ]]; then
        aws_denied "${name}" "${action}" "${bucket}" "${key}"
        return
      fi
      digest="$(openssl dgst -sha256 -binary "${body}" | base64 | tr -d '\n')"
      if [[ "${sha256}" != "${digest}" ]]; then
        echo "An error occurred (BadDigest) when calling the PutObject operation: the SHA-256 is not the one of the body" >&2
        return 254
      fi
      if [[ "${if_none_match}" != "*" ]]; then
        echo "fake aws: put-object without --if-none-match '*'" >&2
        return 254
      fi
      if [[ "${bucket}" == *latesidecar* ]]; then
        printf 'another writer' | tee "${object}" | openssl dgst -sha256 -binary | base64 >"${object}.stored"
      fi
      if [[ -e "${object}" ]]; then
        echo "An error occurred (PreconditionFailed) when calling the PutObject operation: At least one of the pre-conditions you specified did not hold" >&2
        return 254
      fi
      mkdir -p "$(dirname "${object}")"
      cp "${body}" "${object}"
      printf '%s\n' "${digest}" >"${object}.stored"
      [[ "${bucket}" != *corrupt* ]] || echo AAAA >"${object}.stored"
      echo "\"ETag\""
      ;;
    create-multipart-upload)
      if [[ "${bucket}" == *nowrite* ]]; then
        aws_denied "${name}" "${action}" "${bucket}" "${key}"
        return
      fi
      # SHA-256 has the composite type only.
      if [[ "${algorithm}" != SHA256 || "${type}" != COMPOSITE ]]; then
        echo "fake aws: create-multipart-upload without --checksum-algorithm SHA256 --checksum-type COMPOSITE" >&2
        return 254
      fi
      upload_id="upload-$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')"
      mkdir -p "${FAKE_S3_DIR}/.uploads/${upload_id}"
      printf '%s\n' "${key}" >"${FAKE_S3_DIR}/.uploads/${upload_id}/key"
      if [[ "${bucket}" == *race* ]]; then
        mkdir -p "$(dirname "${object}")"
        printf 'another writer' | tee "${object}" | openssl dgst -sha256 -binary | base64 >"${object}.stored"
      fi
      [[ -z "${FAKE_CREATE_HOOK:-}" ]] || bash -c "${FAKE_CREATE_HOOK}"
      echo "${upload_id}"
      ;;
    upload-part)
      if [[ ! -d "${upload}" || "$(cat "${upload}/key")" != "${key}" ]]; then
        echo "An error occurred (NoSuchUpload) when calling the UploadPart operation: the upload does not exist" >&2
        return 254
      fi
      if [[ ! "${part_number}" =~ ^[1-9][0-9]*$ || "${part_number}" -gt 10000 ]]; then
        echo "An error occurred (InvalidArgument) when calling the UploadPart operation: part number ${part_number}" >&2
        return 254
      fi
      if [[ "${bucket}" == *nopart* ]]; then
        aws_denied "${name}" "${action}" "${bucket}" "${key}"
        return
      fi
      digest="$(openssl dgst -sha256 -binary "${body}" | base64 | tr -d '\n')"
      # A composite upload needs the checksum of each part.
      if [[ "${sha256}" != "${digest}" ]]; then
        echo "An error occurred (BadDigest) when calling the UploadPart operation: the SHA-256 is not the one of the part" >&2
        return 254
      fi
      cp "${body}" "${upload}/${part_number}"
      printf '%s\n' "${digest}" >"${upload}/${part_number}.sha256"
      echo "\"etag-${part_number}-${digest:0:8}\"" | tee "${upload}/${part_number}.etag"
      ;;
    complete-multipart-upload)
      if [[ ! -d "${upload}" || "$(cat "${upload}/key")" != "${key}" ]]; then
        echo "An error occurred (NoSuchUpload) when calling the CompleteMultipartUpload operation: the upload does not exist" >&2
        return 254
      fi
      echo "put ${key}" >>"${FAKE_S3_DIR}/.puts"
      # The parts: consecutive from 1, each the uploaded part with its ETag and
      # its checksum, each but the last at least 5 MiB, all of the size that
      # the request names.
      if ! count="$(python3 -I - "${parts#file://}" "${upload}" "${size}" 2>&1 <<'EOF'
import json, os, sys
parts = json.load(open(sys.argv[1]))["Parts"]
upload = sys.argv[2]
if not sys.argv[3].isdigit():
    sys.exit("InvalidRequest: complete-multipart-upload without --mpu-object-size")
for number, part in enumerate(parts, 1):
    if set(part) != {"PartNumber", "ETag", "ChecksumSHA256"} or part["PartNumber"] != number:
        sys.exit(f"InvalidPartOrder: part {number}: {part}")
    path = os.path.join(upload, str(number))
    if not os.path.exists(path):
        sys.exit(f"InvalidPart: part {number} is not uploaded")
    if part["ETag"] != open(path + ".etag").read().strip() or part["ChecksumSHA256"] != open(path + ".sha256").read().strip():
        sys.exit(f"InvalidPart: part {number} has another ETag or checksum")
    if number < len(parts) and os.path.getsize(path) < 5 * 1024 * 1024:
        sys.exit(f"EntityTooSmall: part {number}")
if not parts:
    sys.exit("MalformedXML: no part")
if sum(os.path.getsize(os.path.join(upload, str(n))) for n in range(1, len(parts) + 1)) != int(sys.argv[3]):
    sys.exit("InvalidRequest: the parts have another size than x-amz-mp-object-size")
print(len(parts))
EOF
      )"; then
        echo "An error occurred (${count%%:*}) when calling the CompleteMultipartUpload operation: ${count#*: }" >&2
        return 254
      fi
      if [[ "${if_none_match}" != "*" ]]; then
        echo "fake aws: complete-multipart-upload without --if-none-match '*'" >&2
        return 254
      fi
      # Like S3, a refused completion leaves the upload open.
      if [[ -e "${object}" ]]; then
        echo "An error occurred (PreconditionFailed) when calling the CompleteMultipartUpload operation: At least one of the pre-conditions you specified did not hold" >&2
        return 254
      fi
      mkdir -p "$(dirname "${object}")"
      : >"${object}"
      for ((part_number = 1; part_number <= count; part_number++)); do
        cat "${upload}/${part_number}" >>"${object}"
        base64 -d "${upload}/${part_number}.sha256"
      done | openssl dgst -sha256 -binary | base64 | tr -d '\n' >"${object}.stored"
      echo "-${count}" >>"${object}.stored"
      [[ "${bucket}" != *corrupt* ]] || echo "AAAA-${count}" >"${object}.stored"
      rm -rf "${upload}"
      echo "\"ETag-${count}\""
      ;;
    abort-multipart-upload)
      if [[ "${bucket}" == *noabort* ]]; then
        aws_denied "${name}" "${action}" "${bucket}" "${key}"
        return
      fi
      if [[ ! -d "${upload}" || "$(cat "${upload}/key")" != "${key}" ]]; then
        echo "An error occurred (NoSuchUpload) when calling the AbortMultipartUpload operation: the upload does not exist" >&2
        return 254
      fi
      rm -rf "${upload}"
      ;;
  esac
}
export -f curl aws aws_sts aws_denied aws_values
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
  publish_with "${bucket}" "${directory}" "${version_of}" "${arguments[@]}" "$@"
}

# publish_with <bucket> <directory> <version> <argument>...: publish.sh with
# these arguments. The log of each publication goes also to one file.
publish_with() {
  mkdir -p "${work}/publish-tmp"
  TMPDIR="${work}/publish-tmp" FAKE_S3_DIR="${work}/bucket" "${here}/publish.sh" --role "${publish_role}" --bucket "internal-bucket-$1" \
    --directory "$2" --version "$3" "${@:4}" 2>&1 | tee -a "${work}/publish.log"
}

# one_line <command>...: the command, and exit code 99 when it does not print
# exactly one line.
one_line() {
  local rc=0 out
  out="$("$@")" || rc=$?
  printf '%s\n' "${out}"
  [[ "$(wc -l <<<"${out}")" -eq 1 ]] || return 99
  return "${rc}"
}

# no_work_left: each publication deleted its work directory.
no_work_left() {
  [[ -d "${work}/publish-tmp" && -z "$(ls -A "${work}/publish-tmp")" ]] && echo "no work directory is left"
}

# no_name_in_log: the logs of all publications hold no name and no credential.
# Each of them has `internal`, in any case, or the number of the account in it.
no_name_in_log() {
  [[ -s "${work}/publish.log" ]] || return 1
  if grep -i -E 'internal|111122223333' "${work}/publish.log"; then
    return 1
  fi
  echo "no name in $(wc -l <"${work}/publish.log") line(s)"
}

# writes <count>: the bucket got this count of writes.
writes() {
  local count=0
  [[ ! -f "${work}/bucket/.puts" ]] || count="$(wc -l <"${work}/bucket/.puts")"
  echo "the bucket got ${count} write(s)"
  [[ "${count}" -eq "$1" ]]
}

# open_uploads <count>: the bucket holds this count of open multipart uploads.
open_uploads() {
  local count=0
  [[ ! -d "${work}/bucket/.uploads" ]] || count="$(find "${work}/bucket/.uploads" -mindepth 1 -maxdepth 1 | wc -l)"
  echo "the bucket holds ${count} open upload(s)"
  [[ "${count}" -eq "$1" ]]
}

# composite <file>: the composite SHA-256 that S3 stores for a multipart upload
# of the file in parts of 134217728 bytes, computed apart from publish.sh.
composite() {
  python3 -I - "$1" <<'EOF'
import base64, hashlib, sys
digests = []
with open(sys.argv[1], "rb") as f:
    while part := f.read(134217728):
        digests.append(hashlib.sha256(part).digest())
print(base64.b64encode(hashlib.sha256(b"".join(digests)).digest()).decode() + f"-{len(digests)}")
EOF
}

# stored <key> <value>: the bucket stores this checksum for the key.
stored() {
  local value
  value="$(cat "${work}/bucket/$1.stored")"
  echo "s3://$1 stores ${value}"
  [[ "${value}" == "$2" ]]
}

# pair <directory> <version>: an image of the version in the directory, with the
# bytes of stdin, and its SHA-256 file.
pair() {
  local name="base-catalog-$2-${arch}.sqfs"
  mkdir -p "$1"
  cat >"$1/${name}"
  (cd "$1" && sha256sum "${name}" >"${name}.sha256")
}

# log_lines <regular expression> <count>: the log of the last build holds this
# count of lines that match the expression.
log_lines() {
  local count
  count="$(grep -c -E "$1" "${work}/refused/build.log" || true)"
  echo "the build log holds ${count} line(s) that match"
  [[ "${count}" -eq "$2" ]]
}

case "$(docker info --format '{{.Architecture}}')" in
  aarch64 | arm64) arch="arm64" other_arch="amd64" platform="linux-aarch64" ;;
  x86_64 | amd64) arch="amd64" other_arch="arm64" platform="linux-64" ;;
  *)
    echo "unknown architecture of the docker daemon" >&2
    exit 2
    ;;
esac
readonly arch other_arch platform

docker build --quiet --file "${root}/images/Dockerfile" --target runtime-base --tag "${runtime}" "${root}" >/dev/null
docker build --quiet --file "${root}/images/Dockerfile" --target base-catalog --tag "${builder}" "${root}" >/dev/null

docker tag "${builder}" inflexa-base-catalog:base-catalog
if [[ "${part}" != pool ]]; then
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
rm -f /opt/env/bin/find
printf '#!/bin/sh\necho "a program of /opt/env/bin of the host ran" >&2\nexit 0\n' >/opt/env/bin/python3
chmod 0755 /opt/env/bin/python3
expect "check.sh refuses a PATH that resolves python3 inside /opt/env" 1 "python3 resolves inside /opt/env" \
  env "PATH=/opt/env/bin:${PATH}" bash "${here}/check.sh" --image "$(image a)" --builder "${builder}" \
  --runtime "${runtime}" --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"
remove_opt_env

echo "== the usage of each script"
expect "test.sh with an unknown part prints its usage" 2 "usage:" "${here}/test.sh" other
expect "test.sh with two parts prints its usage" 2 "usage:" "${here}/test.sh" pool rest
expect "build.sh without arguments prints its usage" 2 "usage:" "${here}/build.sh"
expect "check.sh without arguments prints its usage" 2 "usage:" "${here}/check.sh"
expect "publish.sh without arguments prints its usage" 2 "usage:" "${here}/publish.sh"
expect "sha256-file.sh without arguments prints its usage" 2 "usage:" "${here}/sha256-file.sh"
expect "host-run.sh without a command prints its usage" 2 "usage:" "${here}/host-run.sh"
expect "check-links.py without arguments prints its usage" 2 "usage:" python3 -I "${here}/check-links.py"
expect "pyc-times.py without arguments prints its usage" 2 "usage:" python3 -I "${here}/pyc-times.py"
expect "compile-pyc.py without arguments prints its usage" 2 "usage:" python3 -I "${here}/compile-pyc.py"
expect "run-defect-cases.py without arguments prints its usage" 2 "usage:" python3 -B -I "${here}/run-defect-cases.py"

echo "== check-links.py unit tests (plain temp tree, no docker)"
expect "check-links.py unit tests pass on a plain temp tree" 0 "all check-links.py unit tests passed" \
  python3 -I - "${here}/check-links.py" <<'UNIT'
import os, pathlib, shutil, subprocess, sys, tempfile

script_src = sys.argv[1]

with tempfile.TemporaryDirectory() as tmp:
    os.chmod(tmp, 0o755)
    root = pathlib.Path(tmp)
    script = str(root / "check-links.py")
    shutil.copyfile(script_src, script)
    os.chmod(script, 0o644)

    def run(*args, as_uid1000=False):
        kwargs = {"capture_output": True, "text": True}
        if as_uid1000 and os.geteuid() == 0:
            kwargs["user"] = 1000
            kwargs["group"] = 1000
        return subprocess.run([sys.executable, "-I", script, *args], **kwargs)
    env = root / "env"
    tools = root / "tools"
    cache = root / "pkg-cache"
    outside = root / "outside"
    for d in (env, tools, cache, outside):
        d.mkdir(mode=0o755)
        os.chmod(d, 0o755)
    (env / "file").write_text("ok")
    (tools / "tool").write_text("ok")
    (cache / "pkg").mkdir(mode=0o755)
    os.chmod(cache / "pkg", 0o755)
    (cache / "pkg" / "lib.so").write_text("ok")
    (outside / "secret").write_text("secret")

    # 1. Clean positive links (env, tools, cache, exact roots, redundant ./ and //, dangling in cache)
    os.symlink("file", env / "ok-rel")
    os.symlink(str(env / "file"), env / "ok-abs")
    os.symlink(f"{env}/./file", env / "ok-dot")
    os.symlink(f"{env}//file", env / "ok-slash")
    os.symlink(str(env), env / "ok-root")
    os.symlink(str(env / "file"), cache / "pkg" / "ok-env")
    os.symlink(str(tools / "tool"), cache / "pkg" / "ok-tools")
    os.symlink(str(cache), cache / "pkg" / "ok-root-cache")
    os.symlink("lib.so", cache / "pkg" / "ok-cache")
    os.symlink("dangling-inside", cache / "pkg" / "ok-dangling-rel")
    os.symlink(str(env / "dangling-abs"), cache / "pkg" / "ok-dangling-abs")
    r = run("--scan", str(env), "--scan", str(tools))
    assert r.returncode == 0 and r.stdout == "", f"clean prefix failed: {r.returncode} {r.stdout} {r.stderr}"
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 0 and r.stdout == "", f"clean cache failed: {r.returncode} {r.stdout} {r.stderr}"

    # 1b. --allow / accepts absolute links (T6 / K27)
    r = run("--scan", str(cache), "--allow", "/", "--allow-dangling")
    assert r.returncode == 0 and r.stdout == "", f"--allow / failed: {r.returncode} {r.stdout} {r.stderr}"

    # 2. 41-link chain and direct cycle (ELOOP)
    chain_dir = cache / "chain"
    chain_dir.mkdir(mode=0o755)
    os.chmod(chain_dir, 0o755)
    (chain_dir / "t0").write_text("end")
    for i in range(1, 42):
        os.symlink(f"t{i - 1}", chain_dir / f"t{i}")
    os.symlink("cyc-b", chain_dir / "cyc-a")
    os.symlink("cyc-a", chain_dir / "cyc-b")
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 1 and "t41 -> t40 does not resolve (too many levels of symbolic links)" in r.stdout, (
        f"41-link chain failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert "cyc-a -> cyc-b does not resolve (too many levels of symbolic links)" in r.stdout, (
        f"cycle failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    for p in chain_dir.iterdir():
        p.unlink()
    chain_dir.rmdir()

    # 3. link -> file/x (ENOTDIR) in prefix and under --allow-dangling
    os.symlink("file/x", env / "bad-notdir")
    r = run("--scan", str(env))
    assert r.returncode == 1 and "bad-notdir -> file/x does not resolve (not a directory)" in r.stdout, (
        f"ENOTDIR failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (env / "bad-notdir").unlink()

    os.symlink("lib.so/x", cache / "pkg" / "bad-notdir-cache")
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 1 and "bad-notdir-cache -> lib.so/x does not resolve (not a directory)" in r.stdout, (
        f"cache ENOTDIR failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (cache / "pkg" / "bad-notdir-cache").unlink()

    # 4. Dangling link in prefix (ENOENT), dangling escape in cache, and >1000-hop ENOENT RecursionError (T8)
    os.symlink("missing", env / "bad-dangling")
    r = run("--scan", str(env))
    assert r.returncode == 1 and "bad-dangling -> missing does not resolve in the prefix" in r.stdout, (
        f"prefix dangling failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (env / "bad-dangling").unlink()

    os.symlink("../../../nonexistent", cache / "pkg" / "bad-dangling-esc")
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 1 and "bad-dangling-esc -> ../../../nonexistent resolves outside" in r.stdout, (
        f"cache dangling escape failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (cache / "pkg" / "bad-dangling-esc").unlink()

    # 4b. Dangling cycle through a missing component terminates cleanly without hanging (T8)
    os.symlink("missing/../dc1", cache / "pkg" / "dc0")
    os.symlink("missing/../dc0", cache / "pkg" / "dc1")
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 0 and r.stdout == "", (
        f"dangling cycle failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (cache / "pkg" / "dc0").unlink()
    (cache / "pkg" / "dc1").unlink()

    # 5. .. chain across a root and mid-path escape-and-reenter (52-9 / K23)
    os.symlink("../../outside/secret", cache / "pkg" / "bad-dotdot")
    os.symlink(f"{env}/../outside/../env/file", env / "bad-mid-abs")
    os.symlink("../tools/../env/file", env / "bad-mid-sibling")
    os.symlink("../../outside/../pkg-cache/pkg/lib.so", cache / "pkg" / "bad-mid-rel")
    os.symlink(f"{cache}/../missing-outside/../pkg-cache/pkg/lib.so", cache / "pkg" / "bad-mid-dangling")
    r = run("--scan", str(env), "--scan", str(tools))
    assert r.returncode == 1 and f"bad-mid-abs -> {env}/../outside/../env/file resolves outside the prefix" in r.stdout, (
        f"prefix mid-abs failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert "bad-mid-sibling -> ../tools/../env/file resolves outside the prefix" in r.stdout, (
        f"prefix mid-sibling failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 1 and "bad-dotdot -> ../../outside/secret resolves outside" in r.stdout, (
        f"dotdot escape failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert "bad-mid-rel -> ../../outside/../pkg-cache/pkg/lib.so resolves outside" in r.stdout, (
        f"cache mid-rel failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert f"bad-mid-dangling -> {cache}/../missing-outside/../pkg-cache/pkg/lib.so resolves outside" in r.stdout, (
        f"cache mid-dangling failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (env / "bad-mid-abs").unlink()
    (env / "bad-mid-sibling").unlink()
    (cache / "pkg" / "bad-dotdot").unlink()
    (cache / "pkg" / "bad-mid-rel").unlink()
    (cache / "pkg" / "bad-mid-dangling").unlink()

    # 6. Absolute target into another root, parent-of-root, and raw-outside-resolving-inside (K24 / K30)
    os.symlink(str(tools / "tool"), env / "bad-other-root")
    os.symlink(str(root), env / "bad-parent-root")
    os.symlink(f"{outside}/../env/file", env / "bad-raw-abs")
    r = run("--scan", str(env), "--scan", str(tools))
    assert r.returncode == 1 and f"bad-other-root -> {tools / 'tool'} is outside {env}" in r.stdout, (
        f"prefix other-root failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert f"bad-parent-root -> {root} is outside {env}" in r.stdout, (
        f"prefix parent-root failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert f"bad-raw-abs -> {outside}/../env/file is outside {env}" in r.stdout, (
        f"prefix raw-abs failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (env / "bad-other-root").unlink()
    (env / "bad-parent-root").unlink()
    (env / "bad-raw-abs").unlink()

    os.symlink(str(outside / "secret"), cache / "pkg" / "bad-abs-outside")
    os.symlink(f"{outside}/../env/file", cache / "pkg" / "bad-raw-abs-cache")
    r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling")
    assert r.returncode == 1 and f"bad-abs-outside -> {outside / 'secret'} is outside" in r.stdout, (
        f"cache abs outside failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    assert f"bad-raw-abs-cache -> {outside}/../env/file is outside" in r.stdout, (
        f"cache raw-abs failed: {r.returncode} {r.stdout} {r.stderr}"
    )
    (cache / "pkg" / "bad-abs-outside").unlink()
    (cache / "pkg" / "bad-raw-abs-cache").unlink()

    # 7. EACCES escape on os.stat reports target and continues scan (K26)
    secret_dir = outside / "secret_dir"
    secret_dir.mkdir(mode=0o755)
    (secret_dir / "file").write_text("hidden")
    os.chmod(secret_dir, 0o000)
    os.symlink("../../outside/secret_dir/file", cache / "pkg" / "bad-eacces")
    try:
        r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling", as_uid1000=True)
        assert r.returncode == 1 and "bad-eacces -> ../../outside/secret_dir/file resolves outside" in r.stdout, (
            f"EACCES escape failed: {r.returncode} {r.stdout} {r.stderr}"
        )
    finally:
        os.chmod(secret_dir, 0o755)
        (secret_dir / "file").unlink()
        secret_dir.rmdir()
        (cache / "pkg" / "bad-eacces").unlink()

    # 8. Unreadable directory fails closed on locked with exit 1 and preserves earlier streamed findings (T7 / K29 / K36 / 52-14)
    a_dir = cache / "a_first"
    a_dir.mkdir(mode=0o755)
    os.chmod(a_dir, 0o755)
    os.symlink("/etc/passwd", a_dir / "earlier-escape")
    locked = cache / "z_locked"
    locked.mkdir(mode=0o000)
    os.chmod(locked, 0o000)
    try:
        r = run("--scan", str(cache), "--allow", str(env), "--allow", str(tools), "--allow", str(cache), "--allow-dangling", as_uid1000=True)
        assert r.returncode == 1 and "PermissionError" in r.stderr and str(locked) in r.stderr, (
            f"unreadable dir failed: {r.returncode} {r.stdout} {r.stderr}"
        )
        assert "earlier-escape -> /etc/passwd is outside" in r.stdout, (
            f"earlier finding not streamed before PermissionError: {r.stdout} {r.stderr}"
        )
    finally:
        os.chmod(locked, 0o755)
        locked.rmdir()
        (a_dir / "earlier-escape").unlink()
        a_dir.rmdir()

print("all check-links.py unit tests passed")
UNIT

echo "== run-defect-cases.py unit tests (plain temp tree, no docker)"
expect "run-defect-cases.py unit tests pass on a plain temp tree" 0 "all run-defect-cases.py unit tests passed" \
  python3 -B -I - "${here}/run-defect-cases.py" "${here}/test.sh" <<'UNIT'
import importlib.util, json, os, pathlib, re, shlex, shutil, signal, subprocess, sys, tempfile, threading, time

runner_path = pathlib.Path(sys.argv[1])
test_sh_path = pathlib.Path(sys.argv[2])
spec = importlib.util.spec_from_file_location("run_defect_cases", runner_path)
mod = importlib.util.module_from_spec(spec)
sys.modules["run_defect_cases"] = mod
spec.loader.exec_module(mod)


def make_env(tmp_path):
    work = tmp_path / "work"
    base = tmp_path / "base"
    helpers = tmp_path / "helpers"
    lock = tmp_path / "pixi.lock"
    check = tmp_path / "check.sh"
    for d in (work, base, helpers):
        d.mkdir(parents=True, exist_ok=True)
    lock.write_text("lock\n")
    check.write_text("#!/bin/sh\nexit 0\n")
    return work, base, helpers, check, lock


def ok_cp(*_args):
    return subprocess.CompletedProcess([], 0, "", "")


def noop_rm(_name, _tracker=None):
    return (True, "")


def fake_repack_ok(*_args):
    return [sys.executable, "-B", "-I", "-c", "pass"]


def fake_check_cmd(code, stdout="", stderr=""):
    script = f"import sys; sys.stdout.write({stdout!r}); sys.stderr.write({stderr!r}); sys.exit({code})"
    return lambda *_args: [sys.executable, "-B", "-I", "-c", script]


def pid_is_live(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    # Distinguish zombies from live processes via ps.
    ps = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True)
    state = ps.stdout.strip()
    return bool(state) and not state.startswith("Z")


# 1. Failed overlay mount: case fails closed, repack/check do not run, case_dir cleaned up.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    repack_called = [False]

    def fail_mount(*_a):
        return subprocess.CompletedProcess([], 32, "", "mount: overlay failed")

    def boom_repack(*_a):
        repack_called[0] = True
        return fake_repack_ok()

    opts = mod.RunnerOpts(
        mount_overlay=fail_mount, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=boom_repack, check_cmd=fake_check_cmd(0, "ok"), remove_container=noop_rm,
    )
    cases = [{"kind": "defect", "label": "mount-fail", "mutation": "true",
              "checks": [{"name": "mount-fail", "want_rc": 1, "want_text": "x"}]}]
    rc, out, err = mod.run_cases(
        cases, work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=2, opts=opts, install_signals=False,
    )
    assert rc == 1 and not repack_called[0]
    assert "FAIL: mount-fail: overlay mount failed" in err and "FAIL:" not in out
    assert not list((work / "cases").iterdir())

# 2. Failed umount (busy mount), repack-fail + busy umount (F28), and umount rc=0 while still mounted.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    mounted_paths = set()
    umount_calls = [0]

    def track_mount(_l, _u, _w, merged, _t=None):
        mounted_paths.add(merged)
        return ok_cp()

    def busy_umount(_path, _t=None):
        umount_calls[0] += 1
        return subprocess.CompletedProcess([], 32, "", "umount: target is busy")

    opts = mod.RunnerOpts(
        mount_overlay=track_mount, is_mountpoint=lambda p, _t=None: p in mounted_paths, umount=busy_umount,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(1, "expected-err"), remove_container=noop_rm,
    )
    cases = [{"kind": "defect", "label": "busy-umount", "mutation": "true",
              "checks": [{"name": "busy-umount", "want_rc": 1, "want_text": "expected-err"}]}]
    rc, out, err = mod.run_cases(
        cases, work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=2, opts=opts, install_signals=False,
    )
    assert rc == 1 and umount_calls[0] == 1, f"busy umount: rc={rc} calls={umount_calls[0]}"
    assert "left mounted:" in err and "target is busy" in err
    preserved = list((work / "cases").glob("batch-*/1/merged"))
    assert len(preserved) == 1, f"mounted dir not preserved: {preserved}"

    # Repack fails AND umount fails -> both diagnostics present (F28).
    umount_calls[0] = 0
    opts_rfail = mod.RunnerOpts(
        mount_overlay=track_mount, is_mountpoint=lambda p, _t=None: p in mounted_paths, umount=busy_umount,
        repack_cmd=fake_check_cmd(7, "", "repack-err"), check_cmd=fake_check_cmd(0, "ok"), remove_container=noop_rm,
    )
    rc2, _out2, err2 = mod.run_cases(
        [{"kind": "defect", "label": "repack-busy", "mutation": "true",
          "checks": [{"name": "repack-busy", "want_rc": 0, "want_text": "ok"}]}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_rfail, install_signals=False,
    )
    assert rc2 == 1 and "repack exited 7" in err2 and "left mounted:" in err2

    # umount returns 0 while is_mountpoint stays True -> still fails closed.
    opts_ghost = mod.RunnerOpts(
        mount_overlay=track_mount, is_mountpoint=lambda p, _t=None: p in mounted_paths, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(0, "ok"), remove_container=noop_rm,
    )
    rc3, _out3, err3 = mod.run_cases(
        [{"kind": "defect", "label": "still-mounted", "mutation": "true",
          "checks": [{"name": "still-mounted", "want_rc": 0, "want_text": "ok"}]}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_ghost, install_signals=False,
    )
    assert rc3 == 1 and "left mounted:" in err3

# 3a. SIGTERM with 2 concurrent stubborn workers (shared deadline < 2*grace, F46), plus leader-exit
# with DEVNULL stubborn descendant (F27), plus batch-unique container names (F48).
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    ready_files = [pathlib.Path(tmp) / "ready-0", pathlib.Path(tmp) / "ready-1"]
    child_files = [pathlib.Path(tmp) / "child-0.pid", pathlib.Path(tmp) / "child-1.pid"]
    mounted_paths = set()
    unmounted = []
    removed_containers = []

    def track_mount(_l, _u, _w, merged, _t=None):
        mounted_paths.add(merged)
        return ok_cp()

    def track_umount(path, _t=None):
        mounted_paths.discard(path)
        unmounted.append(path)
        return ok_cp()

    def record_rm(name, _t=None):
        removed_containers.append(name)
        return (True, "")

    def make_repack_stubborn(_h, _m, _o, mut, *_rest):
        idx = int(mut)
        rf = str(ready_files[idx])
        cf = str(child_files[idx])
        # Worker 0: leader exits on SIGTERM while DEVNULL descendant ignores SIGTERM (F27).
        # Worker 1: both leader and descendant ignore SIGTERM.
        leader_ign = "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n" if idx == 1 else ""
        child_code = (
            f"import os, pathlib, signal, time; "
            f"signal.signal(signal.SIGTERM, signal.SIG_IGN); "
            f"pathlib.Path({cf!r}).write_text(str(os.getpid())); "
            f"pathlib.Path({rf!r}).write_text('1'); "
            f"time.sleep(60)"
        )
        script = (
            f"import signal, subprocess, sys, time\n"
            f"{leader_ign}"
            f"subprocess.Popen([sys.executable, '-B', '-I', '-c', {child_code!r}], "
            f"stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n"
            f"time.sleep(60)\n"
        )
        return [sys.executable, "-B", "-I", "-c", script]

    opts = mod.RunnerOpts(
        mount_overlay=track_mount, is_mountpoint=lambda p, _t=None: p in mounted_paths, umount=track_umount,
        repack_cmd=make_repack_stubborn, check_cmd=fake_check_cmd(0, "ok"),
        remove_container=record_rm, grace_seconds=1.0,
    )
    cases = [
        {"kind": "defect", "label": f"sig-{i}", "mutation": str(i),
         "checks": [{"name": f"sig-{i}", "want_rc": 0, "want_text": "ok"}]}
        for i in range(2)
    ]

    sig_sent_at = [0.0]

    def send_sigterm():
        for _ in range(200):
            if all(rf.exists() for rf in ready_files):
                sig_sent_at[0] = time.monotonic()
                os.kill(os.getpid(), signal.SIGTERM)
                return
            time.sleep(0.02)

    t = threading.Thread(target=send_sigterm, daemon=True)
    t.start()
    rc, _out, _err = mod.run_cases(
        cases, work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=2, opts=opts, install_signals=True,
    )
    elapsed_since_sig = time.monotonic() - sig_sent_at[0]
    t.join(timeout=2)
    assert sig_sent_at[0] > 0, "SIGTERM was never sent"
    assert rc == 143, f"expected 143 on SIGTERM, got {rc}"
    assert elapsed_since_sig < 1.8, f"shared deadline exceeded (< 2*grace=2.0s): {elapsed_since_sig:.2f}s"
    for cf in child_files:
        cpid = int(cf.read_text())
        assert not pid_is_live(cpid), f"descendant {cpid} survived SIGKILL"
    assert not mounted_paths and len(unmounted) == 2
    assert len(removed_containers) == 2 and all("-batch-" in n for n in removed_containers), removed_containers

# 3b. SIGINT returns 130.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    ready_file = pathlib.Path(tmp) / "int-ready"
    script = f"import pathlib, time; pathlib.Path({str(ready_file)!r}).write_text('1'); time.sleep(60)"
    opts = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=lambda *_a: [sys.executable, "-B", "-I", "-c", script],
        check_cmd=fake_check_cmd(0, "ok"), remove_container=noop_rm, grace_seconds=0.3,
    )

    def send_sigint():
        for _ in range(200):
            if ready_file.exists():
                os.kill(os.getpid(), signal.SIGINT)
                return
            time.sleep(0.02)

    t = threading.Thread(target=send_sigint, daemon=True)
    t.start()
    rc, _out, _err = mod.run_cases(
        [{"kind": "defect", "label": "int-case", "mutation": "true",
          "checks": [{"name": "int-case", "want_rc": 0, "want_text": "ok"}]}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts, install_signals=True,
    )
    t.join(timeout=2)
    assert rc == 130, f"expected 130 on SIGINT, got {rc}"

# 4. Timeout with SIGTERM-ignoring descendant (fast POSIX sh avoids interpreter startup race, 60-45)
# + simulated case_dir/tmp/* loop mount cleanup.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    child_pid_file = pathlib.Path(tmp) / "to_child.pid"
    tmp_mounts = set()
    unmounted_tmp = []

    def fake_timeout_check(_cs, mutant_path, *_rest):
        # Simulate check.sh creating a loop mountpoint under case_dir/tmp/mnt1.
        case_dir = mutant_path.parent.parent
        loop_mnt = case_dir / "tmp" / "mnt1"
        loop_mnt.mkdir(parents=True, exist_ok=True)
        tmp_mounts.add(loop_mnt)
        inner = (
            'trap "" TERM; '
            'printf "%d" "$$" > "$1.tmp" && mv "$1.tmp" "$1"; '
            'while true; do sleep 60; done'
        )
        outer = (
            'trap "" TERM; '
            'sh -c "$2" _ "$1" & '
            'while true; do sleep 60; done'
        )
        return ["sh", "-c", outer, "_", str(child_pid_file), inner]

    def umount_tmp(path, _t=None):
        tmp_mounts.discard(path)
        unmounted_tmp.append(path)
        return ok_cp()

    opts = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda p, _t=None: p in tmp_mounts, umount=umount_tmp,
        repack_cmd=fake_repack_ok, check_cmd=fake_timeout_check, remove_container=noop_rm,
        grace_seconds=0.3,
    )
    cases = [{"kind": "defect", "label": "timeout-case", "mutation": "true", "timeout": 1.0,
              "checks": [{"name": "timeout-case", "want_rc": 0, "want_text": "ok"}]}]
    rc, _out, err = mod.run_cases(
        cases, work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts, install_signals=False,
    )
    assert rc == 1 and "timed out" in err and "FAIL: timeout-case:" in err
    assert child_pid_file.exists(), "timeout child never started"
    assert not pid_is_live(int(child_pid_file.read_text())), "timeout descendant survived"
    assert not tmp_mounts and len(unmounted_tmp) == 1
    assert not list((work / "cases").iterdir())

# 5. Worker crash (exception inside hook): fails closed with label on stderr, separates stdout/stderr.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))

    def crash_repack(*_a):
        raise RuntimeError("boom-hook")

    opts = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=crash_repack, check_cmd=fake_check_cmd(0, "ok"), remove_container=noop_rm,
    )
    cases = [{"kind": "defect", "label": "crash-case", "mutation": "true",
              "checks": [{"name": "crash-case", "want_rc": 0, "want_text": "ok"}]}]
    rc, out, err = mod.run_cases(
        cases, work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=2, opts=opts, install_signals=False,
    )
    assert rc == 1 and "FAIL: crash-case: worker error: RuntimeError: boom-hook" in err and "FAIL:" not in out

# 6. Concurrency cap (peak == 2 across full case lifecycle, F51; deterministic out-of-order check_cmd, F46) + timing env parsing.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    lock_obj = threading.Lock()
    running_cases = set()
    state = {"peak": 0}
    case0_in_check = pathlib.Path(tmp) / "case0.in_check"
    case1_done_file = pathlib.Path(tmp) / "case1.done"

    def tracked_mount(_l, _u, _w, merged, _t=None):
        with lock_obj:
            running_cases.add(merged.parent)
            state["peak"] = max(state["peak"], len(running_cases))
        return ok_cp()

    def tracked_is_mp(path, _t=None):
        if path.name == "merged" and not path.exists():
            with lock_obj:
                running_cases.discard(path.parent)
        return False

    def ordered_check_cmd(_cs, mutant_path, *_rest):
        case_num = mutant_path.parent.parent.name
        if case_num == "1":
            # Case 0 (idx 1) signals entry into check_cmd and waits for case 1 (idx 2) to finish.
            script = (
                f"import pathlib, sys, time; "
                f"pathlib.Path({str(case0_in_check)!r}).write_text('1'); "
                f"p = pathlib.Path({str(case1_done_file)!r}); "
                f"deadline = time.monotonic() + 5.0\n"
                f"while not p.exists() and time.monotonic() < deadline: time.sleep(0.01)\n"
                f"if not p.exists(): sys.exit(99)\n"
                f"sys.stdout.write('PASS')"
            )
            return [sys.executable, "-B", "-I", "-c", script]
        if case_num == "2":
            # Case 1 waits for case 0 to enter check_cmd, holds briefly so an uncapped pool overlaps case 2/3, then finishes first.
            script = (
                f"import pathlib, sys, time; "
                f"c0 = pathlib.Path({str(case0_in_check)!r}); "
                f"deadline = time.monotonic() + 5.0\n"
                f"while not c0.exists() and time.monotonic() < deadline: time.sleep(0.01)\n"
                f"if not c0.exists(): sys.exit(98)\n"
                f"time.sleep(0.05)\n"
                f"sys.stdout.write('PASS'); "
                f"pathlib.Path({str(case1_done_file)!r}).write_text('done')"
            )
            return [sys.executable, "-B", "-I", "-c", script]
        return [sys.executable, "-B", "-I", "-c", "import sys; sys.stdout.write('PASS')"]

    cases = [
        {"kind": "defect", "label": f"c-{i}", "mutation": str(i),
         "checks": [{"name": f"c-{i}", "want_rc": 0, "want_text": "PASS"}]}
        for i in range(4)
    ]
    assert not mod.timing_enabled({})
    assert not mod.timing_enabled({"BASE_CATALOG_TEST_TIMING": "0"})
    assert mod.timing_enabled({"BASE_CATALOG_TEST_TIMING": "1"})

    opts_no_timing = mod.RunnerOpts(
        mount_overlay=tracked_mount, is_mountpoint=tracked_is_mp, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=ordered_check_cmd,
        remove_container=noop_rm, timing=mod.timing_enabled({"BASE_CATALOG_TEST_TIMING": "0"}),
    )
    rc, out, err = mod.run_cases(
        cases, work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=2, opts=opts_no_timing, install_signals=False,
    )
    assert rc == 0 and err == "" and state["peak"] == 2 and not running_cases, (
        f"cap failed: rc={rc} peak={state['peak']} running={running_cases}"
    )
    assert case1_done_file.exists(), "case 1 never finished check_cmd"
    assert out.splitlines() == [f"ok: c-{i}" for i in range(4)], f"order wrong: {out}"
    assert "# timing:" not in out

    opts_timing = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(0, "PASS"),
        remove_container=noop_rm, timing=mod.timing_enabled({"BASE_CATALOG_TEST_TIMING": "1"}),
    )
    rc2, out2, _ = mod.run_cases(
        cases[:1], work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_timing, install_signals=False,
    )
    assert rc2 == 0 and "# timing: c-0 (" in out2

# 7. fingerprint_tree detects directory symlink mutations AND broken hardlinks (with re-baseline, F30).
with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp) / "tree"
    (root / "pkg").mkdir(parents=True)
    (root / "env").mkdir(parents=True)
    f1 = root / "pkg" / "a"
    f2 = root / "env" / "a"
    f1.write_text("data")
    os.link(f1, f2)
    os.symlink("pkg", root / "dir-link")
    fp0 = mod.fingerprint_tree(root)
    assert fp0 == mod.fingerprint_tree(root)
    # Directory symlink mutation.
    (root / "dir-link").unlink()
    os.symlink("env", root / "dir-link")
    assert mod.fingerprint_tree(root) != fp0, "fingerprint missed directory symlink change"
    # Restore and re-baseline BEFORE breaking the hardlink.
    (root / "dir-link").unlink()
    os.symlink("pkg", root / "dir-link")
    fp_restored = mod.fingerprint_tree(root)
    assert fp_restored == mod.fingerprint_tree(root)
    copy_f = root / "env" / "a.copy"
    shutil.copy2(f2, copy_f)
    os.replace(copy_f, f2)
    assert mod.fingerprint_tree(root) != fp_restored, "fingerprint missed broken hardlink"

# 8. CLI fail-closed validation before shutil.which (F44, F45, 60-44, 60-27) + probe/stops_at failures.
with tempfile.TemporaryDirectory() as tmp:
    work, base, helpers, check, lock = make_env(pathlib.Path(tmp))
    good_case = {"kind": "defect", "label": "ok-case", "mutation": "true",
                 "checks": [{"name": "ok-case", "want_rc": 0, "want_text": "ok"}]}
    good_jsonl = pathlib.Path(tmp) / "good.jsonl"
    good_jsonl.write_text(json.dumps(good_case) + "\n")
    no_path_env = dict(os.environ, PATH="/nonexistent")

    def run_cli(cases_file, extra=()):
        return subprocess.run(
            [sys.executable, "-B", "-I", str(runner_path),
             "--cases", str(cases_file), "--work", str(work), "--base-tree", str(base),
             "--helpers", str(helpers), "--check-script", str(check),
             "--builder", "b", "--runtime", "r", "--arch", "amd64", "--version", "t", "--lock", str(lock),
             *extra],
            capture_output=True, text=True, env=no_path_env,
        )

    # CLI bounds run BEFORE shutil.which (even with PATH=/nonexistent and valid JSONL).
    r = run_cli(good_jsonl, ("--max-workers", "5"))
    assert r.returncode == 2 and "invalid --max-workers: 5" in r.stderr, r.stderr
    r = run_cli(good_jsonl, ("--max-workers", "0"))
    assert r.returncode == 2 and "invalid --max-workers: 0" in r.stderr, r.stderr
    for bad_grace in ("-1", "nan", "inf"):
        r = run_cli(good_jsonl, ("--max-workers", "2", "--grace-seconds", bad_grace))
        assert r.returncode == 2 and "invalid --grace-seconds" in r.stderr, (bad_grace, r.stderr)
    # Valid CLI + JSONL proceeds to host tool check.
    r = run_cli(good_jsonl, ("--max-workers", "2"))
    assert r.returncode == 2 and "required host tool not found on PATH: mount" in r.stderr, r.stderr

    # Invalid JSONL batches (all exit 2 with specific diagnostics before shutil.which).
    invalid_batches = [
        ("empty", "", "cases list is empty"),
        ("malformed", "{bad-json\n", "invalid cases file:"),
        ("empty-checks", json.dumps({"kind": "defect", "label": "e", "mutation": "true", "checks": []}) + "\n",
         "empty checks list"),
        ("dup-label", json.dumps(good_case) + "\n" + json.dumps(good_case) + "\n", "duplicate case label"),
        ("bad-kind", json.dumps({"kind": "mystery", "label": "k", "mutation": "true"}) + "\n", "unknown kind"),
        ("timeout-zero", json.dumps({**good_case, "timeout": 0}) + "\n", "out-of-range timeout"),
        ("timeout-neg", json.dumps({**good_case, "timeout": -5}) + "\n", "out-of-range timeout"),
        ("timeout-over", json.dumps({**good_case, "timeout": 301}) + "\n", "out-of-range timeout"),
        ("timeout-bool", json.dumps({**good_case, "timeout": True}) + "\n", "non-numeric timeout"),
        ("timeout-str", json.dumps({**good_case, "timeout": "10"}) + "\n", "non-numeric timeout"),
        ("timeout-inf", '{"kind":"defect","label":"i","mutation":"true","timeout":Infinity,"checks":[{"name":"i","want_rc":0,"want_text":"ok"}]}\n',
         "out-of-range timeout"),
        ("timeout-nan", '{"kind":"defect","label":"n","mutation":"true","timeout":NaN,"checks":[{"name":"n","want_rc":0,"want_text":"ok"}]}\n',
         "out-of-range timeout"),
    ]
    for tag, content, want_err in invalid_batches:
        p = pathlib.Path(tmp) / f"{tag}.jsonl"
        p.write_text(content)
        r = run_cli(p, ("--max-workers", "2"))
        assert r.returncode == 2 and want_err in r.stderr, f"{tag}: rc={r.returncode} stderr={r.stderr!r}"

    r_missing = run_cli(pathlib.Path(tmp) / "missing.jsonl", ("--max-workers", "2"))
    assert r_missing.returncode == 2 and "invalid cases file:" in r_missing.stderr

    # run_cases validates directly as well.
    try:
        mod.run_cases(
            [], work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
            builder="b", runtime="r", arch="amd64", version="t", lock=lock,
            max_workers=1, opts=mod.RunnerOpts(), install_signals=False,
        )
        raise AssertionError("run_cases accepted empty list")
    except ValueError as exc:
        assert "empty" in str(exc)

    # probe failure MUST catch leaked probe_target even when check_cmd matches expected_re exactly (F44).
    probe_target = pathlib.Path(tmp) / "probe-hit"
    probe_target.write_text("leaked")
    exact_probe_line = (
        "FAIL: the loop mount is read-only: the probe exited 3: "
        "the image holds an entry at the path of the write probe\n"
    )
    opts_probe = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(1, exact_probe_line),
        remove_container=noop_rm,
    )
    rc_p, _op, err_p = mod.run_cases(
        [{"kind": "probe", "label": "p-leaked", "mutation": "true", "probe_target": str(probe_target)}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_probe, install_signals=False,
    )
    assert rc_p == 1 and "FAIL: p-leaked:" in err_p and "probe_target_exists=True" in err_p, err_p

    # stops_at failure when more than one ok: line appears.
    opts_stops = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(1, "ok: a\nok: b\nFAIL: x\n"),
        remove_container=noop_rm,
    )
    rc_s, _os, err_s = mod.run_cases(
        [{"kind": "stops_at", "label": "s-fail", "mutation": "true", "want_text": "x"}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_stops, install_signals=False,
    )
    assert rc_s == 1 and "FAIL: s-fail:" in err_s and "ok=2" in err_s, err_s

# 9. has_mounts_under: non-mountpoint dir, sibling prefix, symlinks, octal escapes, fail-closed (60-41, 60-26, F41).
with tempfile.TemporaryDirectory() as tmp:
    tp = pathlib.Path(tmp)
    plain = tp / "work"
    plain.mkdir()
    link = tp / "work-link"
    os.symlink(plain, link)
    special = tp / r"work space\dir"
    special.mkdir()
    real_plain = os.path.realpath(str(plain))
    real_special = os.path.realpath(str(special))
    mi = tp / "mountinfo"

    mi.write_text(
        f"20 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
        f"21 20 0:40 / {real_plain}-other/merged rw - overlay overlay rw\n"
    )
    assert not mod.has_mounts_under(plain, mountinfo_path=mi)
    assert not mod.has_mounts_under(link, mountinfo_path=mi)

    mi.write_text(
        f"20 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
        f"22 20 0:41 / {real_plain}/cases/batch-abc/1/merged rw - overlay overlay rw\n"
    )
    assert mod.has_mounts_under(plain, mountinfo_path=mi)
    assert mod.has_mounts_under(link, mountinfo_path=mi)

    escaped_special = real_special.replace("\\", r"\134").replace(" ", r"\040")
    mi.write_text(
        f"20 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
        f"23 20 0:42 / {escaped_special}/mnt rw - overlay overlay rw\n"
    )
    assert mod.has_mounts_under(special, mountinfo_path=mi)
    assert not mod.has_mounts_under(plain, mountinfo_path=mi)

    # Missing, empty, and malformed mountinfo fail closed.
    for bad_mi, exc_type in (
        (tp / "no-such-mountinfo", OSError),
        (tp / "empty-mi", ValueError),
        (tp / "bad-mi", ValueError),
    ):
        if bad_mi.name == "empty-mi":
            bad_mi.write_text("")
        elif bad_mi.name == "bad-mi":
            bad_mi.write_text("not a mountinfo line\n")
        try:
            mod.has_mounts_under(plain, mountinfo_path=bad_mi)
            raise AssertionError(f"expected {exc_type} for {bad_mi.name}")
        except exc_type:
            pass

    # CLI --assert-no-mounts-under prints "no mounts" and exits 0 only when confirmed clear (F50).
    r_cli = subprocess.run(
        [sys.executable, "-B", "-I", str(runner_path), "--assert-no-mounts-under", str(plain)],
        capture_output=True, text=True,
    )
    if pathlib.Path("/proc/self/mountinfo").exists():
        assert r_cli.returncode == 0 and r_cli.stdout.strip() == "no mounts", (
            f"expected rc=0 'no mounts' for fresh temp dir, got {r_cli.returncode} {r_cli.stdout!r} {r_cli.stderr!r}"
        )
        r_root = subprocess.run(
            [sys.executable, "-B", "-I", str(runner_path), "--assert-no-mounts-under", "/"],
            capture_output=True, text=True,
        )
        assert r_root.returncode == 1 and r_root.stdout == "", (
            f"expected rc=1 for /, got {r_root.returncode} {r_root.stdout!r} {r_root.stderr!r}"
        )
    else:
        assert r_cli.returncode == 2 and "mount check failed:" in r_cli.stderr, r_cli.stderr

    # test.sh cleanup() fails closed on helper crash (exit 1), remaining mounts, and non-empty cases/ (F50, 60-50).
    src = test_sh_path.read_text()
    cl_m = re.search(r"^cleanup\(\)\s*\{.*?^\}", src, re.MULTILINE | re.DOTALL)
    assert cl_m, "cleanup() not found in test.sh"
    for case_name, stub_body, create_leftover, want_rc, want_exists in (
        ("crash-rc1", "exit 1", False, 1, True),
        ("error-rc2", "exit 2", False, 1, True),
        ("leftover-cases", 'echo "no mounts"; exit 0', True, 1, True),
        ("clean", 'echo "no mounts"; exit 0', False, 0, False),
    ):
        w = tp / f"cl-{case_name}"
        (w / "cases").mkdir(parents=True)
        if create_leftover:
            (w / "cases" / "batch-1" / "1").mkdir(parents=True)
        script = (
            f"set -euo pipefail\n"
            f"work={shlex.quote(str(w))}\n"
            f"runner_pid=''\n"
            f"made_opt_env=''\n"
            f"assert_no_mounts_under() {{ {stub_body}; }}\n"
            f"{cl_m.group(0)}\n"
            f"trap cleanup EXIT\n"
        )
        rc_cl = subprocess.run(["bash", "-c", script], capture_output=True, text=True).returncode
        assert rc_cl == want_rc, f"cleanup {case_name}: expected rc={want_rc}, got {rc_cl}"
        assert w.exists() is want_exists, f"cleanup {case_name}: work.exists()={w.exists()}, want {want_exists}"

# 10. on_signal in test.sh: INT (130) kills background & child (SIGINT=SIG_IGN) and waits; TERM exits 143 (F42).
with tempfile.TemporaryDirectory() as tmp:
    src = test_sh_path.read_text()
    fn_m = re.search(r"^on_signal\(\)\s*\{.*?^\}", src, re.MULTILINE | re.DOTALL)
    int_m = re.search(r"^trap .* INT$", src, re.MULTILINE)
    term_m = re.search(r"^trap .* TERM$", src, re.MULTILINE)
    assert fn_m and int_m and term_m, "on_signal or traps not found in test.sh"

    for sig_to_send, want_rc, install_term_handler in (
        (signal.SIGINT, 130, False),
        (signal.SIGINT, 130, True),
        (signal.SIGTERM, 143, True),
    ):
        ready = pathlib.Path(tmp) / f"sig-{sig_to_send}-{install_term_handler}.ready"
        marker = pathlib.Path(tmp) / f"sig-{sig_to_send}-{install_term_handler}.marker"
        pid_f = pathlib.Path(tmp) / f"sig-{sig_to_send}-{install_term_handler}.pid"
        if install_term_handler:
            child_code = (
                f"import os, pathlib, signal, sys, time\n"
                f"def h(_s, _f):\n"
                f"    pathlib.Path({str(marker)!r}).write_text('cleaned')\n"
                f"    sys.exit(143)\n"
                f"signal.signal(signal.SIGTERM, h)\n"
                f"pathlib.Path({str(pid_f)!r}).write_text(str(os.getpid()))\n"
                f"pathlib.Path({str(ready)!r}).write_text('1')\n"
                f"time.sleep(60)\n"
            )
        else:
            # Simulates startup before run_cases installs handlers: SIGINT is SIG_IGN from Bash &.
            child_code = (
                f"import os, pathlib, time\n"
                f"pathlib.Path({str(pid_f)!r}).write_text(str(os.getpid()))\n"
                f"pathlib.Path({str(ready)!r}).write_text('1')\n"
                f"time.sleep(60)\n"
            )
        bash_script = (
            f"set -euo pipefail\n"
            f"runner_pid=''\n"
            f"{fn_m.group(0)}\n"
            f"{int_m.group(0)}\n"
            f"{term_m.group(0)}\n"
            f"{shlex.quote(sys.executable)} -B -I -c {shlex.quote(child_code)} &\n"
            f"runner_pid=$!\n"
            f"wait \"${{runner_pid}}\"\n"
        )
        proc = subprocess.Popen(
            ["bash", "-c", bash_script],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True,
        )
        try:
            for _ in range(150):
                if ready.exists():
                    break
                time.sleep(0.02)
            assert ready.exists(), f"on_signal test child never started (rc={proc.poll()}, err={proc.stderr.read() if proc.poll() is not None else ''})"
            os.kill(proc.pid, sig_to_send)
            rc = proc.wait(timeout=3.0)
            assert rc == want_rc, f"sig={sig_to_send} handler={install_term_handler}: expected {want_rc}, got {rc}"
            assert not pid_is_live(int(pid_f.read_text())), "background child survived on_signal"
            if install_term_handler:
                assert marker.exists(), "on_signal did not wait for child SIGTERM cleanup"
        finally:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass

# 11. default_is_mountpoint (/proc/self/mountinfo + symlink guard, F52/60-46), unmount_tree probe exception,
# _run_host_helper LC_ALL=C & timeout, and shared cancellation deadline for host helpers (60-42, F47).
with tempfile.TemporaryDirectory() as tmp:
    tp = pathlib.Path(tmp)
    real_dir = tp / "realdir"
    real_dir.mkdir()
    other_dir = tp / "otherdir"
    other_dir.mkdir()
    link_dir = tp / "linkdir"
    os.symlink(real_dir, link_dir)
    real_resolved = os.path.realpath(str(real_dir))
    mi = tp / "mountinfo"
    mi.write_text(
        f"20 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n"
        f"24 20 0:45 / {real_resolved} rw - overlay overlay rw\n"
    )
    assert mod.default_is_mountpoint(real_dir, mountinfo_path=mi) is True
    assert mod.default_is_mountpoint(other_dir, mountinfo_path=mi) is False
    assert mod.default_is_mountpoint(link_dir, mountinfo_path=mi) is False
    assert mod.default_is_mountpoint(tp / "missing", mountinfo_path=mi) is False
    for bad_mi, exc_type in ((tp / "no-mi", OSError), (tp / "bad-mi", ValueError)):
        if bad_mi.name == "bad-mi":
            bad_mi.write_text("bad line\n")
        try:
            mod.default_is_mountpoint(real_dir, mountinfo_path=bad_mi)
            raise AssertionError(f"expected {exc_type} for {bad_mi.name}")
        except exc_type:
            pass

    # Verify _run_host_helper enforces LC_ALL=C regardless of ambient locale.
    old_lc = os.environ.get("LC_ALL")
    os.environ["LC_ALL"] = "fr_FR.UTF-8"
    try:
        r_lc = mod._run_host_helper(["sh", "-c", 'printf "%s" "$LC_ALL"'], timeout=5.0)
        assert r_lc.returncode == 0 and r_lc.stdout == "C", (r_lc.returncode, r_lc.stdout)
    finally:
        if old_lc is None:
            os.environ.pop("LC_ALL", None)
        else:
            os.environ["LC_ALL"] = old_lc

    # unmount_tree when is_mountpoint raises -> fails closed and preserves case_dir.
    work, base, helpers, check, lock = make_env(tp / "probe-exc")

    def boom_mp(_p, _t=None):
        raise RuntimeError("probe boom")

    opts_pe = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=boom_mp, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(0, "ok"), remove_container=noop_rm,
    )
    rc_pe, _ope, err_pe = mod.run_cases(
        [{"kind": "defect", "label": "mp-boom", "mutation": "true",
          "checks": [{"name": "mp-boom", "want_rc": 0, "want_text": "ok"}]}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_pe, install_signals=False,
    )
    assert rc_pe == 1 and "mountpoint probe failed: probe boom" in err_pe
    assert list((work / "cases").glob("batch-*/1")), "case_dir deleted despite probe exception"

    # _run_host_helper timeout kills stubborn descendant pgrp.
    h_pid_file = tp / "helper_desc.pid"
    inner = 'trap "" TERM; printf "%d" "$$" > "$1.tmp" && mv "$1.tmp" "$1"; while true; do sleep 60; done'
    outer = 'trap "" TERM; sh -c "$2" _ "$1" & while true; do sleep 60; done'
    tr_to = mod.ProcessTracker(grace_seconds=0.3)
    try:
        try:
            mod._run_host_helper(["sh", "-c", outer, "_", str(h_pid_file), inner], timeout=0.5, tracker=tr_to)
            raise AssertionError("_run_host_helper did not time out")
        except RuntimeError as exc:
            assert "timed out" in str(exc)
        assert h_pid_file.exists() and not pid_is_live(int(h_pid_file.read_text()))
    finally:
        tr_to.close()

    # Shared cancellation deadline bounds hung cleanup helpers (both post-cancel and pre-cancel, 60-42).
    tr_c1 = mod.ProcessTracker(grace_seconds=0.3)
    try:
        tr_c1.notify_signal_lockfree(signal.SIGTERM)
        assert tr_c1.cancelled.wait(timeout=2.0)
        t0 = time.monotonic()
        try:
            tr_c1.run_helper(["sh", "-c", "sleep 30"], timeout=30.0, allow_when_cancelled=True)
            raise AssertionError("post-cancel cleanup helper did not obey shared deadline")
        except RuntimeError as exc:
            assert "timed out" in str(exc) or "deadline" in str(exc)
        assert time.monotonic() - t0 < 2.0, "post-cancel helper waited past shared cleanup deadline"
    finally:
        tr_c1.close()

    tr_c2 = mod.ProcessTracker(grace_seconds=0.3)
    pre_pid = tp / "pre_cancel_helper.pid"
    pre_errors = []

    def run_hung_cleanup():
        try:
            tr_c2.run_helper(["sh", "-c", outer, "_", str(pre_pid), inner], timeout=30.0, allow_when_cancelled=True)
        except RuntimeError as exc:
            pre_errors.append(str(exc))

    try:
        th = threading.Thread(target=run_hung_cleanup, daemon=True)
        th.start()
        for _ in range(150):
            if pre_pid.exists():
                break
            time.sleep(0.02)
        assert pre_pid.exists(), "pre-cancel cleanup helper never started"
        t0 = time.monotonic()
        tr_c2.notify_signal_lockfree(signal.SIGTERM)
        th.join(timeout=3.0)
        assert not th.is_alive(), "pre-cancel cleanup helper waited past shared deadline"
        assert time.monotonic() - t0 < 2.5
        assert pre_errors and ("deadline" in pre_errors[0] or "timed out" in pre_errors[0]), pre_errors
        assert not pid_is_live(int(pre_pid.read_text()))
    finally:
        tr_c2.close()

# 12. remove_container failure/exception preserves case_dir without skipping unmount_tree,
# default_remove_container checks exit status, and pre-start cancel skips remove_container (60-43, F43).
with tempfile.TemporaryDirectory() as tmp:
    tp = pathlib.Path(tmp)
    # 12a & 12b: exception and (False, err) from remove_container still run unmount_tree and preserve case_dir.
    for mode in ("exc", "false"):
        work, base, helpers, check, lock = make_env(tp / f"rm-{mode}")
        mounted = set()
        unmounted = []

        def t_mount(_l, _u, _w, merged, _t=None):
            mounted.add(merged)
            return ok_cp()

        def t_umount(p, _t=None):
            mounted.discard(p)
            unmounted.append(p)
            return ok_cp()

        def bad_rm(_name, _t=None):
            if mode == "exc":
                raise OSError("docker missing")
            return (False, "docker rm -f failed")

        opts_rm = mod.RunnerOpts(
            mount_overlay=t_mount, is_mountpoint=lambda p, _t=None: p in mounted, umount=t_umount,
            repack_cmd=lambda *_a: ["sh", "-c", "sleep 10"], check_cmd=fake_check_cmd(0, "ok"),
            remove_container=bad_rm, grace_seconds=0.2, default_timeout=0.3,
        )
        rc_rm, _o, err_rm = mod.run_cases(
            [{"kind": "defect", "label": f"rm-{mode}", "mutation": "true",
              "checks": [{"name": f"rm-{mode}", "want_rc": 0, "want_text": "ok"}]}],
            work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
            builder="b", runtime="r", arch="amd64", version="t", lock=lock,
            max_workers=1, opts=opts_rm, install_signals=False,
        )
        assert rc_rm == 1 and not mounted and len(unmounted) == 1, f"{mode}: unmount_tree skipped"
        expected_msg = "docker missing" if mode == "exc" else "docker rm -f failed"
        assert expected_msg in err_rm, f"{mode}: missing diagnostic: {err_rm}"
        assert list((work / "cases").glob("batch-*/1")), f"{mode}: case_dir was not preserved"

    # 12c: default_remove_container verifies exit status and handles "No such container".
    stub_dir = tp / "docker-bin"
    stub_dir.mkdir()
    dk_stub = stub_dir / "docker"
    old_path = os.environ.get("PATH", "")
    os.environ["PATH"] = f"{stub_dir}:{old_path}"
    try:
        dk_stub.write_text("#!/bin/sh\nexit 0\n")
        dk_stub.chmod(0o755)
        assert mod.default_remove_container("c1") == (True, "")
        dk_stub.write_text("#!/bin/sh\necho 'Error response from daemon: No such container: c1' >&2\nexit 1\n")
        assert mod.default_remove_container("c1") == (True, "")
        dk_stub.write_text("#!/bin/sh\necho 'daemon unreachable' >&2\nexit 1\n")
        ok_rm, msg_rm = mod.default_remove_container("c1")
        assert ok_rm is False and "daemon unreachable" in msg_rm
    finally:
        os.environ["PATH"] = old_path

    # 12d: cancel before repack Popen launches does NOT call remove_container (F43).
    work, base, helpers, check, lock = make_env(tp / "rm-prestart")
    rm_calls = []

    def cancel_during_mount(_l, _u, _w, _m, tracker=None):
        tracker.cancelled.set()
        return ok_cp()

    def track_rm(name, _t=None):
        rm_calls.append(name)
        return (True, "")

    opts_pre = mod.RunnerOpts(
        mount_overlay=cancel_during_mount, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=fake_repack_ok, check_cmd=fake_check_cmd(0, "ok"), remove_container=track_rm,
    )
    rc_pre, _op, err_pre = mod.run_cases(
        [{"kind": "defect", "label": "pre-cancel", "mutation": "true",
          "checks": [{"name": "pre-cancel", "want_rc": 0, "want_text": "ok"}]}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_pre, install_signals=False,
    )
    assert rc_pre == 1 and "cancelled before start" in err_pre and not rm_calls, (rc_pre, err_pre, rm_calls)

    # 12e: abnormal non-zero repack exit (e.g. killed docker client, -9) triggers remove_container (60-52).
    work, base, helpers, check, lock = make_env(tp / "rm-abn")
    abn_rm_calls = []

    def track_abn_rm(name, _t=None):
        abn_rm_calls.append(name)
        return (True, "")

    opts_abn = mod.RunnerOpts(
        mount_overlay=ok_cp, is_mountpoint=lambda _p, _t=None: False, umount=ok_cp,
        repack_cmd=lambda *_a: ["sh", "-c", "kill -9 $$"], check_cmd=fake_check_cmd(0, "ok"),
        remove_container=track_abn_rm,
    )
    rc_abn, _oa, err_abn = mod.run_cases(
        [{"kind": "defect", "label": "abn-repack", "mutation": "true",
          "checks": [{"name": "abn-repack", "want_rc": 0, "want_text": "ok"}]}],
        work_dir=work, base_tree=base, helpers_dir=helpers, check_script=check,
        builder="b", runtime="r", arch="amd64", version="t", lock=lock,
        max_workers=1, opts=opts_abn, install_signals=False,
    )
    assert rc_abn == 1 and "repack exited -9" in err_abn and len(abn_rm_calls) == 1, (rc_abn, err_abn, abn_rm_calls)

print("all run-defect-cases.py unit tests passed")
UNIT

fi # the rest

echo "== determinism"
build "${work}/a" "${fixture}"
if [[ "${part}" != pool ]]; then
build "${work}/b" "${fixture}" "${version}" --warm-cache-from "$(image a)"
expect "two builds of one lockfile with the same warm caches give the same bytes" 0 "" cmp "$(image a)" "$(image b)"
build "${work}/other" "${fixture}" other --warm-cache-from "$(image a)"
expect "another version gives other bytes" 1 "differ" cmp "$(image a)" "${work}/other/base-catalog-other-${arch}.sqfs"
expect "another version names the other version in manifest.json" 0 "all base catalog checks passed" \
  check "${work}/other/base-catalog-other-${arch}.sqfs" other

# offline_sbom <image>: the SBOM that `inflexa-pkg sbom --pkg-cache` makes with
# no network from base.lock and pkg-cache/ of the image has the bytes of its
# sbom.cdx.json.
offline_sbom() {
  docker run --rm --network none --mount "type=bind,source=$(dirname "$1"),target=/w,readonly" \
    --env "PLATFORM=${platform}" "${builder}" bash -euo pipefail -c '
      export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
      unsquashfs -quiet -no-progress -no-xattrs -dest /tmp/x "/w/$1" base.lock sbom.cdx.json pkg-cache >/dev/null
      inflexa-pkg sbom --lockfile /tmp/x/base.lock --platform "${PLATFORM}" \
        --environment default --environment tools --pkg-cache /tmp/x/pkg-cache --output /tmp/sbom.cdx.json
      cmp /tmp/sbom.cdx.json /tmp/x/sbom.cdx.json
    ' bash "$(basename "$1")"
}
expect "the SBOM of the image is the offline SBOM of its pkg-cache" 0 "" offline_sbom "$(image a)"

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
for d in sdist component http dropped dotdot archive refusals malformed nopath; do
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
run_once build "${work}/refused" "${work}/refusals"
expect_out "a lockfile with three refused records names the wheel" 1 "six-1.17.0.tar.gz"
expect_out "a lockfile with three refused records names the conda record" 1 "bzip2-1.0.8-h4777abc_10.tar.gz"
expect_out "a lockfile with three refused records names the record without a sha256" 1 "no sha256 for"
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
# The server closes each connection before TLS starts, as a mirror under load does.
dropping="$(docker run --detach --rm "${builder}" timeout 600 /usr/bin/python3 -Ic '
import socket
server = socket.create_server(("", 443))
while True:
    server.accept()[0].close()
    print("a connection", flush=True)
')"
address="$(docker inspect --format '{{.NetworkSettings.Networks.bridge.IPAddress}}' "${dropping}")"
sed "s#https://files.pythonhosted.org/packages/b7/#https://${address}/packages/b7/#" "${fixture}/pixi.lock" \
  >"${work}/dropped/pixi.lock"
expect "a server that drops each connection fails the build and names the wheel" 1 \
  "cannot download six-1.17.0-py2.py3-none-any over HTTPS" build "${work}/refused" "${work}/dropped"
connections() {
  echo "the server had $(($(docker logs "${dropping}" | wc -l))) connection(s)"
}
expect "a dropped connection gets three more tries" 0 "had 4 connection(s)" connections
docker rm --force "${dropping}" >/dev/null
expect "a warm cache of an absent image fails the build" 1 "the image of --warm-cache-from is not a file" \
  build "${work}/refused" "${fixture}" "${version}" --warm-cache-from "${work}/absent.sqfs"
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

fi # the rest

echo "== the check"
unpack_base
base_fp_before="$(base_tree_fingerprint)"
if [[ "${part}" != pool ]]; then
expect "the image passes each check" 0 "all base catalog checks passed" check "$(image a)"
stage_pair "${work}/copy" "${version}" "${arch}"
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
mkdir -p "${work}/nopython"
for tool in find bash realpath; do
  ln -sfn "$(command -v "${tool}")" "${work}/nopython/${tool}"
done
expect "python3 not on the PATH stops the check" 1 "is not on the PATH: python3" \
  env "PATH=${work}/nopython" "$(command -v bash)" "${here}/check.sh" --image "$(image a)" --builder "${builder}" \
  --runtime "${runtime}" --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"
mkdir -p "${work}/badmount" "${work}/othername"
head -c 4096 /dev/urandom >"${work}/badmount/base-catalog-${version}-${arch}.sqfs"
(cd "${work}/badmount" && sha256sum "base-catalog-${version}-${arch}.sqfs" >"base-catalog-${version}-${arch}.sqfs.sha256")
expect "a file that is not a SquashFS image fails the loop mount" 1 "the read-only loop mount" \
  check "$(image badmount)"
cp "$(image a)" "${work}/othername/other-name.sqfs"
cp "$(image a).sha256" "${work}/othername/other-name.sqfs.sha256"
expect "an image without its contract name fails before the mount" 2 "must be named" check "${work}/othername/other-name.sqfs"

echo "== the times of the image"
# used_bytecode: the Python of the good image imports modules of its standard library.
used_bytecode() {
  local out stale used
  out="$(docker run --rm --network none --mount "type=bind,source=${work}/base-tree/base-env,target=/opt/env,readonly" \
    "${runtime}" /opt/env/bin/python3 -I -v -c 'import email.mime.text' 2>&1)" || return
  stale="$(grep -c 'bytecode is stale' <<<"${out}")" || true
  used="$(grep -c '^# .*\.pyc matches ' <<<"${out}")" || true
  echo "stale: ${stale}, used: ${used}"
  [[ "${stale}" -eq 0 && "${used}" -gt 0 ]]
}
expect "Python uses the .pyc files of its standard library" 0 "stale: 0," used_bytecode
# from_source: the modules of packages that the Python of the good image compiles, for wheels and a `noarch` package.
from_source() {
  local out module
  out="$(docker run --rm --network none --mount "type=bind,source=${work}/base-tree/base-env,target=/opt/env,readonly" \
    "${runtime}" /opt/env/bin/python3 -I -v -c 'import numpy, rich.console, six, toolz' 2>&1)" || return
  grep "^# code object from '\\?/opt/env/lib/python[0-9.]*/site-packages/.*[.]py'\\?\$" <<<"${out}" && return 1
  for module in numpy/__pycache__/__init__ rich/__pycache__/console __pycache__/six toolz/__pycache__/__init__; do
    grep -q "^# .*/site-packages/${module}[.]cpython-[0-9]*[.]pyc matches " <<<"${out}" || { echo "Python did not read ${module}"; return 1; }
  done
  echo "each module has a .pyc file"
}
expect "Python compiles no source of a wheel or of a noarch package" 0 "each module has a .pyc file" from_source
# made_files: the .pyc files that `make` adds to a wheel, a `noarch: python` package, and a package for one platform,
# the new paths of the record, and the names of the sources that do not compile.
made_files() {
  python3 -I - "${work}/made-files" "${here}/compile-pyc.py" <<'MADE'
import json, pathlib, subprocess, sys

root = pathlib.Path(sys.argv[1])
tag = sys.implementation.cache_tag

def write(path, text="a = 1\n"):
    (root / path).parent.mkdir(parents=True, exist_ok=True)
    (root / path).write_text(text)

def package(name, noarch, *files):
    write(f"{name}/info/index.json", json.dumps({"noarch": noarch}))
    paths = [{"_path": path, "path_type": "hardlink", **more} for path, more in files]
    write(f"{name}/info/paths.json", json.dumps({"paths": paths, "paths_version": 1}))
    for path, _more in files:
        write(f"{name}/{path}")

for path in ("a.py", "info/b.py", "w-1.0.dist-info/c.py", "w-1.0.data/purelib/d.py", "own.py"):
    write(f"wheels/w/{path}")
write("wheels/w/old.py", "print 1\n")
write(f"wheels/w/__pycache__/own.{tag}.pyc", "own")
(root / "wheels/w/link.py").symlink_to("a.py")
package("pure", "python", ("site-packages/e.py", {}), ("python-scripts/f.py", {}),
        ("site-packages/g.py", {"prefix_placeholder": "/placeholder", "file_mode": "text"}),
        ("site-packages/i.py", {"path_type": "softlink"}))
package("native", None, ("site-packages/h.py", {}))
made = subprocess.run([sys.executable, "-I", sys.argv[2], "make", *(str(root / name) for name in ("wheels/w", "pure", "native"))],
                      check=True, capture_output=True, text=True).stdout
files = sorted(str(path.relative_to(root)).replace(f".{tag}", "") for path in root.rglob("*.pyc"))
paths = json.loads((root / "pure/info/paths.json").read_text())["paths"][4:]
print("made:", *files, *(path["_path"].replace(f".{tag}", "") for path in paths), made.replace(str(root), ""))
MADE
}
expect "only a source that has no .pyc file and that materialize does not change gets one" 0 \
  "made: pure/site-packages/__pycache__/e.pyc wheels/w/__pycache__/a.pyc wheels/w/__pycache__/own.pyc wheels/w/info/__pycache__/b.pyc site-packages/__pycache__/e.pyc no .pyc file: /wheels/w/old.py: SyntaxError" made_files
expect "a .pyc file of a package stays as it is" 0 "own" \
  bash -c 'cat "$1"/own.*.pyc' bash "${work}/made-files/wheels/w/__pycache__"
rm "${work}/made-files/pure/info/paths.json"
expect "a noarch package without paths.json stops the build with its name" 1 "made-files/pure has no info/paths.json" \
  python3 -I "${here}/compile-pyc.py" make "${work}/made-files/pure"
# other_times: an entry of the good image with another time than 0 is a source with a .pyc file.
other_times() {
  python3 -I - "${work}/base-tree" <<'TIMES'
import glob, os, sys

count = 0
for folder, folders, files in os.walk(sys.argv[1]):
    for path in (os.path.join(folder, name) for name in [".", *folders, *files]):
        if int(os.lstat(path).st_mtime) == 0:
            continue
        module = glob.escape(os.path.basename(path).removesuffix(".py"))
        if not glob.glob(os.path.join(glob.escape(folder), "__pycache__", f"{module}.cpython-*.pyc")):
            sys.exit(f"{path} has a time")
        count += 1
print("only sources" if count else "no entry has a time")
TIMES
}
expect "each other entry of the image has the time 0" 0 "only sources" other_times
# archive_times: a tree with the forms of a .pyc file and of its source, as an archive can have them.
archive_times() {
  python3 -I - "$1" "${here}/pyc-times.py" <<'ARCHIVE'
import os, pathlib, struct, subprocess, sys

root = pathlib.Path(sys.argv[1])
cache = root / "pkg/__pycache__"
cache.mkdir(parents=True)

def source(name, time, *headers):
    path = root / f"pkg/{name}.py"
    path.write_text("a = 1\n")
    os.utime(path, (time, time))
    for tag, header in headers:
        (cache / f"{name}.{tag}.pyc").write_bytes(header)

def header(flags, time, size=6):
    return struct.pack("<4xIII", flags, time, size)

source("same", 100, ("cpython-312", header(0, 100)))
source("rounded", 101, ("cpython-312", header(0, 100)))
source("newer", 102, ("cpython-312", header(0, 100)))
source("older", 99, ("cpython-312", header(0, 100)))
source("flag", 100, ("cpython-312", header(2, 100)))
source("two_pythons", 101, ("cpython-312", header(0, 100)), ("cpython-314t", header(0, 50)))
source("size", 100, ("cpython-312", header(0, 100, 7)))
source("hash", 100, ("cpython-312", header(3, 100)))
source("short", 100, ("cpython-312", b""))
source("none", 100)
(cache / "none.cpython-312.pyc").symlink_to("same.cpython-312.pyc")
(root / "pkg/link.py").symlink_to("none.py")
(cache / "link.cpython-312.pyc").write_bytes(header(0, 100))
(cache / "gone.cpython-312.pyc").write_bytes(header(0, 100))
# The walk finds the hardlink without a .pyc file after the source.
(root / "z").mkdir()
os.link(root / "pkg/same.py", root / "z/same.py")

subprocess.run([sys.executable, "-I", sys.argv[2], "reset", root], check=True, stdout=subprocess.DEVNULL)
kept = {}
for folder, folders, files in os.walk(root):
    for path in (pathlib.Path(folder, name) for name in [*folders, *files]):
        time = int(os.lstat(path).st_mtime)
        if time:
            kept[str(path.relative_to(root))] = time
print(" ".join(f"{path}={time}" for path, time in sorted(kept.items())))
subprocess.run([sys.executable, "-I", sys.argv[2], "check", root], check=True)
ARCHIVE
}
expect "a source gets the time of a .pyc file only when its archive says that the file is up to date" 0 \
  "pkg/flag.py=100 pkg/newer.py=102 pkg/older.py=99 pkg/rounded.py=100 pkg/same.py=100 pkg/two_pythons.py=100 z/same.py=100" \
  archive_times "${work}/archive-times"
touch --date=@101 "${work}/archive-times/pkg/rounded.py"
expect "a check that finds a source one second after its .pyc file fails" 1 "lost its time: ${work}/archive-times/pkg/rounded.py" \
  python3 -I "${here}/pyc-times.py" check "${work}/archive-times"
mkdir -p "${work}/no-pyc"
# prefix_tree <JSON of the placeholder>: a prefix with one source without a .pyc file, and its record.
prefix_tree() {
  python3 -I - "${work}/prefix-tree" "$1" <<'PREFIX'
import json, pathlib, sys

root = pathlib.Path(sys.argv[1])
source = f"lib/python{sys.version_info.major}.{sys.version_info.minor}/site-packages/config.py"
(root / source).parent.mkdir(parents=True, exist_ok=True)
(root / source).write_text("prefix = '/opt/env'\n")
(root / "conda-meta").mkdir(exist_ok=True)
path = {"_path": source, "path_type": "hardlink", **json.loads(sys.argv[2])}
(root / "conda-meta/config-1.0-0.json").write_text(json.dumps({"paths_data": {"paths": [path]}}))
PREFIX
  python3 -I "${here}/compile-pyc.py" check "${work}/prefix-tree"
}
expect "a source with the prefix needs no .pyc file" 0 "0 sources of ${work}/prefix-tree ok" \
  prefix_tree '{"prefix_placeholder": "/placeholder", "file_mode": "text"}'
expect "a source without the prefix needs a .pyc file" 1 "a source has no .pyc file of its content: ${work}/prefix-tree/lib/" \
  prefix_tree '{}'
expect "a check that finds no .pyc file with a time fails" 1 "no source has a .pyc file with a time" \
  python3 -I "${here}/pyc-times.py" check "${work}/no-pyc"

echo "== the warm caches of the build"
expect "the build prints a workload whose package is not in the catalog" 0 "absent-package: not run" \
  cat "${work}/a/build.log"
expect "the build prints an entry that each run compiles again" 0 "numba: 1 not recorded" cat "${work}/a/build.log"
expect "the record does not hold an entry that each run compiles again" 1 "" \
  grep -q closure_kernel "${work}/base-tree/warm-cache/record.json"
# prepare_warm <directory of the workloads> [docker option...]: the command of
# build.sh on the prefix of the good image.
prepare_warm() {
  local scripts="$1"
  shift
  docker run --rm --network none --user 1000:1000 "$@" \
    --mount "type=bind,source=${work}/base-tree/base-env,target=/opt/env,readonly" \
    --mount "type=bind,source=${scripts},target=/warm,readonly" \
    --mount "type=bind,source=${here},target=/catalog,readonly" \
    "${builder}" bash -ec 'mkdir /tmp/cache && /opt/env/bin/python3 -I /catalog/warm-cache.py prepare --scripts /warm --cache /tmp/cache && cat /tmp/cache/record.json'
}
mkdir -p "${work}/warm-none" "${work}/warm-fails" "${work}/warm-fonts" "${work}/warm-quote" "${work}/warm-empty"
sed 's/^print(.*/with_closure(time.time_ns())(1)/' "${fixture}/warm/numba.py" >"${work}/warm-none/numba.py"
echo 'raise SystemExit("the workload is broken")' >"${work}/warm-fails/six.py"
echo 'import os; open(os.environ["MPLCONFIGDIR"] + "/fontlist.json", "w").close()' >"${work}/warm-fonts/six.py"
# A warning can come between the text of a line of Numba and its end.
cat >"${work}/warm-quote/six.py" <<'QUOTE'
import os
print(f"[cache] data loaded from '{os.environ['NUMBA_CACHE_DIR']}/a.nbc'FutureWarning: The argument 'b' is deprecated")
QUOTE
expect "a warning on the line of an entry does not change the name of the entry" 0 '"numba-cache/a.nbc"' \
  prepare_warm "${work}/warm-quote"
expect "a directory without a workload stops the build" 1 "/warm has no workload of an installed package" \
  prepare_warm "${work}/warm-empty"
expect "a CPU that is not the CPU of the contract stops the build" 1 "NUMBA_CPU_NAME is 'other', not 'generic'" \
  prepare_warm "${fixture}/warm" --env NUMBA_CPU_NAME=other
expect "a workload that loads none of its entries stops the build" 1 \
  "numba compiled 1 entries, and a second run loads none" prepare_warm "${work}/warm-none"
expect "a workload that fails stops the build" 1 "the workload of six exited 1" prepare_warm "${work}/warm-fails"
expect "a cache that no workload loads stops the build" 1 "matplotlib_config holds files, and no workload loads" \
  prepare_warm "${work}/warm-fonts"

echo "== one defect per check"
# Synchronous setup and non-repack cases run before the parallel batch so active
# concurrency never exceeds max_workers and output stays in script order.
stage_pair "${work}/nul" "${version}" "${arch}"
printf '\0' >>"$(image nul).sha256"
expect "a SHA-256 file with a NUL byte fails before the mount" 1 "names another file or another sha256" \
  check "$(image nul)"
rm -rf "${work}/nul"

# The probe passes only on the refusal of a read-only mount: without `touch`,
# the probe fails in another way, and the check fails.
printf 'FROM %s\nUSER root\nRUN rm /usr/bin/touch\nUSER 1000\n' "${runtime}" | docker build --quiet --tag "${runtime}-notouch" - >/dev/null
expect "a runtime image without touch fails the read-only check" 1 \
  "FAIL: the loop mount is read-only: the probe exited 127" \
  "${here}/check.sh" --image "$(image a)" --builder "${builder}" --runtime "${runtime}-notouch" \
  --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"

# The fixture has no R and no bcftools. The comment only starts the three checks, and the other checks see another lockfile.
sed '$a # /r-reticulate- /rpy2-rinterface- /bcftools-' "${fixture}/pixi.lock" >"${work}/reticulate.lock"
run_once "${here}/check.sh" --image "$(image a)" --builder "${builder}" --runtime "${runtime}" \
  --arch "${arch}" --version "${version}" --lock "${work}/reticulate.lock"
expect_out "an image without R fails the check of the Python of R" 1 \
  "FAIL: an R package uses the Python of /opt/env offline: R exited 127"
expect_out "an image without rpy2 fails the check of its end, with the message of Python" 1 "No module named 'rpy2'"
expect_out "an image without bcftools fails the check of the modules of the tools" 1 "bcftools: command not found"

# A row without its failure fails `load-check`. Thus this case shows that the check reads the file.
docker build --quiet --tag "${runtime}-row" - >/dev/null <<EOF
FROM ${runtime}
COPY --chmod=0644 <<ROWS /usr/local/share/inflexa/check-exceptions.toml
[[exception]]
check = "load-check"
platform = "${platform}"
prefix = "/opt/tools"
package = "jq"
file = "bin/jq"
failure = "a failure that jq does not have"
reason = "A test."
ROWS
EOF
expect "the load check reads the exceptions of the runtime image" 1 "the exception for \`jq\` has no failure" \
  "${here}/check.sh" --image "$(image a)" --builder "${builder}" --runtime "${runtime}-row" \
  --arch "${arch}" --version "${version}" --lock "${fixture}/pixi.lock"

expect "the prefix container in check_links does not mount pkg-cache" 0 "prefix container mounts no pkg-cache" \
  bash -ec '
    prefix_block="$(awk "/prefix_out=\"\\$\\(docker run/,/--scan \\/opt\\/env --scan \\/opt\\/tools/" "$1")"
    [[ -n "${prefix_block}" && "${prefix_block}" != *pkg-cache* ]]
    echo "prefix container mounts no pkg-cache"
  ' bash "${here}/check.sh"

fi # the rest

if [[ "${part}" != rest ]]; then
echo "== one defect per check, in an image of its own"
mkdir -p "${work}/helpers"
# mut-json.py <file> <statements on `value`>: the mutation of manifest.json or
# of sbom.cdx.json. A changed sbom.cdx.json keeps its sha256 in manifest.json
# right, so that the check reports the defect and not the digest.
cat >"${work}/helpers/mut-json.py" <<'MUTATION'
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
# The shape of manifest.json is one literal at each level. walk.py prints the
# dotted path of each key of the manifest of the good image, at any depth.
cat >"${work}/helpers/walk.py" <<'WALK'
import json, sys

def walk(node, prefix):
    for key, value in node.items():
        print(f"{prefix}{key}")
        if isinstance(value, dict):
            walk(value, f"{prefix}{key}.")

walk(json.load(sys.stdin), "")
WALK
manifest_keys() {
  python3 -I "${work}/helpers/walk.py" <"${work}/base-tree/manifest.json"
}
# listed <exit status of the enumeration>: it exited 0 and wrote at least one
# key.
listed() {
  [[ "$1" -eq 0 && -s "${work}/manifest-keys" ]]
}
keys_rc=0
manifest_keys >"${work}/manifest-keys" || keys_rc=$?
expect "the keys of the manifest of the good image are listed" 0 "" listed "${keys_rc}"

# A link of the image that names a file of the host: only a container that
# mounts the image reads the image, and that container does not see the host.
printf '/opt/env\n' >"${work}/host-file"

# Build the defect-case batch as JSONL and execute it through the stdlib Python
# parallel runner (scripts/base-catalog/run-defect-cases.py).
python3 -I - "${work}/manifest-keys" "${work}/defect-cases.jsonl" "${version}" "${work}" <<'CASES'
import json, pathlib, shlex, sys

manifest_keys_path, out_path, version, work = sys.argv[1:5]
manifest_keys = [line.strip() for line in pathlib.Path(manifest_keys_path).read_text().splitlines() if line.strip()]

cases = []


def defect(name, mutation, want_rc, want_text):
    cases.append({
        "kind": "defect",
        "label": name,
        "mutation": mutation,
        "checks": [{"name": name, "want_rc": want_rc, "want_text": want_text}],
    })


def multi(label, mutation, checks):
    cases.append({
        "kind": "defect",
        "label": label,
        "mutation": mutation,
        "checks": [{"name": n, "want_rc": rc, "want_text": t} for n, rc, t in checks],
    })


def stops_at_case(name, mutation, want_text):
    cases.append({
        "kind": "stops_at",
        "label": name,
        "mutation": mutation,
        "want_text": want_text,
        "timeout": 120,
    })


def key_changes(paths, how):
    program = []
    for path in paths:
        *parents, key = path.split(".")
        reach = "value" + "".join(f'["{part}"]' for part in parents)
        program.append(
            f'del {reach}["{key}"]' if how == "missing" else f'{reach}["{key}-renamed"] = {reach}.pop("{key}")'
        )
    return f"/usr/bin/python3 /w/mut-json.py manifest.json {shlex.quote('; '.join(program))}"


# Without a defect, the same way to an image passes.
defect("an image that was unpacked and packed again passes each check",
       "true", 0, "all base catalog checks passed")
defect("a prefix without a library fails load-check",
       "rm -f base-env/lib/libX11.so.6*", 1, "load-check exited 1")
defect("a pkg-cache directory that the lockfile names fails the check of the directories",
       "rm -rf pkg-cache/yaml-*", 1, "has no directory for")
defect("a pkg-cache directory with a name that the lockfile does not name fails the check",
       "mv pkg-cache/yaml-* pkg-cache/not-a-package-0-0", 1, "does not name")
defect("a file beside the package directories fails the check",
       "touch pkg-cache/stray", 1, "a file beside the package directories")
# The check names each of these defects apart, thus they are in one image.
multi("manifest.json with defects that do not meet", "/usr/bin/python3 /w/mut-json.py manifest.json " + shlex.quote("""
value["version"] = "other"
value["inflexa_pkg_version"] = "0.0.1"
value["built_at"] = "2026-01-01T00:00:00Z"
value["pkg_cache"]["built_at"] = "2026-01-01T00:00:00Z"
del value["pkg_cache"]["wheels"]
del value["warm_cache"]
value["schema"] = True
value["environments"]["default"] = "text"
value["pkg_cache"]["conda_packages"] += 1
"""), [
    ("a manifest.json with another version fails the manifest check",
     1, f"manifest.json version is 'other', expected '{version}'"),
    ("a manifest.json with another inflexa-pkg fails the check",
     1, "manifest.json inflexa_pkg_version is '0.0.1', expected '"),
    ("a manifest.json with a key that the build does not write fails the check",
     1, "manifest.json built_at is a key that the build does not write"),
    ("a manifest.json with a nested key that the build does not write fails the check",
     1, "manifest.json pkg_cache.built_at is a key that the build does not write"),
    ("a manifest.json without a nested key that the build writes fails the check",
     1, "manifest.json has no pkg_cache.wheels"),
    ("a manifest.json without a key that the build writes fails the check", 1, "manifest.json has no warm_cache"),
    ("a manifest.json whose schema is a Boolean fails the check", 1, "manifest.json schema is True, expected 1"),
    ("a manifest.json whose environment is not an object fails the check",
     1, "manifest.json environments.default is not an object"),
    ("a manifest.json with a count that the image does not hold fails the check",
     1, "manifest.json pkg_cache.conda_packages is "),
])

# The check names each key apart, thus the keys of one level are the defects of one image. A key and the
# keys below it are in two images, because the check does not look below an absent key.
for level in sorted({path.count(".") for path in manifest_keys}):
    paths = [path for path in manifest_keys if path.count(".") == level]
    multi(f"manifest.json without the keys of level {level}", key_changes(paths, "missing"),
          [(f"manifest.json without {path} fails the check", 1, f"manifest.json has no {path};") for path in paths])
    multi(f"manifest.json with the keys of level {level} renamed", key_changes(paths, "renamed"),
          [(f"manifest.json with {path} renamed fails the check", 1,
            f"manifest.json {path}-renamed is a key that the build does not write;") for path in paths])

defect("a manifest.json whose record is an object fails the check",
       '/usr/bin/python3 /w/mut-json.py manifest.json \'value["warm_cache"]["record"] = {"built_at": "2026-01-01T00:00:00Z"}\'',
       1, "manifest.json warm_cache.record is not a scalar")
defect("a manifest.json whose record is another path fails the check",
       '/usr/bin/python3 /w/mut-json.py manifest.json \'value["warm_cache"]["record"] = "other text"\'',
       1, "manifest.json warm_cache.record is 'other text'")
defect("an sbom.cdx.json without the packages of the lockfile fails the check",
       '/usr/bin/python3 /w/mut-json.py sbom.cdx.json \'value["components"] = []\'',
       1, "has no component for")
defect("an sbom.cdx.json with a component that the lockfile does not name fails the check",
       '/usr/bin/python3 /w/mut-json.py sbom.cdx.json \'value["components"].append({"name": "other-package", "purl": "pkg:pypi/other-package@1.0"})\'',
       1, "a component that the lockfile does not name")
defect("an sbom.cdx.json with a serial number fails the check",
       '/usr/bin/python3 /w/mut-json.py sbom.cdx.json \'value["serialNumber"] = "urn:uuid:00000000-0000-0000-0000-000000000000"\'',
       1, "serialNumber")
defect("a prefix without a package of its environment in the lockfile fails the check",
       'rm base-env/conda-meta/tzdata-*.json && /usr/bin/python3 /w/mut-json.py manifest.json \'value["environments"]["default"]["conda_packages"] -= 1\'',
       1, "has no package: conda tzdata")
defect("an image without the warm caches fails the layout check",
       "rm -rf warm-cache/*", 1, "warm-cache (does not hold the two caches and their record only)")
defect("a file beside the warm caches fails the layout check",
       "touch warm-cache/stray", 1, "warm-cache (does not hold the two caches and their record only)")
defect("a record with other bytes than the build fails the check",
       "echo >>warm-cache/record.json", 1, "manifest.json warm_cache.sha256 is not the sha256 of warm-cache/record.json")
defect("a warm cache without a recorded entry fails the check",
       'rm "$(find warm-cache/numba-cache -name "*ufunc*.1.nbc" -print -quit)"', 1, "numba compiled again: numba-cache/")
defect("a warm cache with an index of another version of Numba fails the check",
       "find warm-cache/numba-cache -name '*.nbi' -exec sed -i 's/\\(0\\.[0-9]*\\.\\)[0-9]/\\1x/' {} +",
       1, "2 recorded, 2 compiled again, 0 not loaded")
defect("a recorded entry that no run loads fails the check",
       '/usr/bin/python3 /w/mut-json.py warm-cache/record.json \'value["numba"]["entries"].append("numba-cache/other.nbc")\'',
       1, "numba did not load: numba-cache/other.nbc")
defect("a record without a workload fails the check",
       "echo '{}' >warm-cache/record.json", 1, "the record has no workload numba")
defect("a record with a workload that does not run fails the check",
       '/usr/bin/python3 /w/mut-json.py warm-cache/record.json \'value["other"] = value["numba"]\'',
       1, "the record has the workload other, which does not run here")
defect("a record of another script fails the check",
       '/usr/bin/python3 /w/mut-json.py warm-cache/record.json \'value["numba"]["script_sha256"] = "0" * 64\'',
       1, "the script of numba is not the script of the record")
defect("a Python of the prefix that does nothing does not pass the replay",
       "printf '#!/bin/sh\\nexit 0\\n' >base-env/bin/true-python && chmod 0755 base-env/bin/true-python && ln -sfn true-python base-env/bin/python3",
       1, "the replay exited 0")
defect("a prefix placeholder that names another path fails the layout check",
       "sed -i 's#/opt/env#/other/env#g' base-env/bin/python3-config", 1, "names no /opt/env")
defect("a link of the image that names a file of the host fails the layout check",
       f"ln -sfn {shlex.quote(work + '/host-file')} base-env/bin/python3-config", 1, "is not a file of the prefix")
cases.append({
    "kind": "probe",
    "label": "a link at the path of the write probe fails the check and leaves no file on the host",
    "mutation": f"ln -sfn {shlex.quote(work + '/probe-target')} .write-probe",
    "probe_target": f"{work}/probe-target",
})
defect("a file at the path of the write probe fails the check",
       "touch .write-probe", 1, "an entry at the path of the write probe")
stops_at_case("a prefix that is a link fails the check before its mounts",
              "rm -rf base-env && ln -s / base-env", "base-env is a link")
stops_at_case("a pkg-cache that is a link fails the check before its mounts",
              "rm -rf pkg-cache && ln -s / pkg-cache", "pkg-cache is a link")
stops_at_case("a warm-cache that is a link fails the check before its mounts",
              "rm -rf warm-cache && ln -s / warm-cache", "warm-cache is a link")
stops_at_case("a link below the warm caches fails the check first and stops the check",
              "ln -sfn /dev/zero warm-cache/record.json", "link in the warm caches: /base/warm-cache/record.json")
stops_at_case("a FIFO in place of base.lock fails the check first and stops the check",
              "rm -f base.lock && mkfifo base.lock", "device, FIFO, or socket: /base/base.lock")
defect("a base.lock that differs from the lockfile fails",
       'printf "\\n" >>base.lock', 1, "base.lock is the lockfile")
defect("a symlink of a prefix to a path outside its prefix fails",
       "ln -sfn /nonexistent base-env/bin/python", 1, "is outside /opt/env")
defect("an absolute symlink with .. that resolves outside the prefix fails",
       "ln -sfn /opt/env/../../etc/passwd base-env/bin/escape", 1, "resolves outside the prefix")
multi("shadow tools in prefix do not hide defects", """
  for tool in bash grep ls python3 readlink realpath find; do
    printf "#!/bin/sh\\nexit 0\\n" >"base-env/bin/${tool}"
    chmod 0755 "base-env/bin/${tool}"
  done
  ln -sfn /opt/env/../../etc/passwd base-env/bin/escape
  sed -i "s#/opt/env#/other/env#g" base-env/bin/python3-config
""", [
    ("a program of the prefix with the name of a tool of the check does not hide a link that leaves the prefix", 1, "resolves outside the prefix"),
    ("a program of the prefix with the name of a tool of the check does not hide a layout defect", 1, "names no /opt/env"),
])
defect("an absolute symlink to a path of the prefix that is absent fails",
       "ln -sfn /opt/env/lib/absent.so base-env/lib/other.so", 1, "does not resolve")
defect("a relative symlink of a prefix that resolves outside the prefix fails",
       'ln -sfn "../../pkg-cache/$(ls pkg-cache | grep "^yaml-")/lib/libyaml-0.so.2" base-env/lib/escape.so',
       1, "resolves outside the prefix")
defect("a dangling symlink of a prefix fails",
       "ln -sfn missing-file base-env/bin/python", 1, "does not resolve")
defect("an absolute symlink to a file of the prefix passes each check",
       'file="$(find base-env/lib -mindepth 2 -maxdepth 2 -type f -print -quit)"; ln -sfn "/opt/env/${file#base-env/}" base-env/lib/alias-file',
       0, "all base catalog checks passed")
defect("an absolute symlink through an absolute symlink of the prefix passes each check", """
  file="$(find base-env/lib -mindepth 2 -maxdepth 2 -type f -print -quit)"
  dir="$(dirname "${file#base-env/}")"
  ln -sfn "/opt/env/${dir}" base-env/alias-dir &&
    ln -sfn "/opt/env/alias-dir/$(basename "${file}")" base-env/lib/alias-file
""", 0, "all base catalog checks passed")
multi("pkg-cache symlink escapes", """
  pkg="$(find pkg-cache -mindepth 1 -maxdepth 1 -type d -name "yaml-*" -print -quit)"
  [[ -n "${pkg}" ]]
  ln -sfn /etc "${pkg}/escape-etc"
  ln -sfn /opt/env-other/file "${pkg}/escape-abs"
  ln -sfn ../../../../etc/passwd "${pkg}/escape-rel"
  ln -sfn /opt/env/bin/python3.12/x "${pkg}/bad-notdir-env"
  ln -sfn /opt/tools/bin/jq/x "${pkg}/bad-notdir-tools"
  mkdir -m 0005 "${pkg}/dir-0005"
  ln -sfn /etc "${pkg}/dir-0005/escape-0005"
""", [
    ("a pkg-cache symlink to /etc fails", 1, "escape-etc -> /etc is outside /opt/env, /opt/tools, and /pkg-cache"),
    ("an absolute pkg-cache symlink outside the three roots fails", 1, "escape-abs -> /opt/env-other/file is outside /opt/env, /opt/tools, and /pkg-cache"),
    ("a relative pkg-cache symlink with .. that resolves outside fails", 1, "escape-rel -> ../../../../etc/passwd resolves outside /opt/env, /opt/tools, and /pkg-cache"),
    ("a pkg-cache symlink through a regular /opt/env file fails with ENOTDIR", 1, "bad-notdir-env -> /opt/env/bin/python3.12/x does not resolve (not a directory)"),
    ("a pkg-cache symlink through a regular /opt/tools file fails with ENOTDIR", 1, "bad-notdir-tools -> /opt/tools/bin/jq/x does not resolve (not a directory)"),
    ("a pkg-cache symlink inside a mode 0005 directory fails", 1, "escape-0005 -> /etc is outside /opt/env, /opt/tools, and /pkg-cache"),
])
multi("prefix symlink bounce through pkg-cache", """
  pkg="$(find pkg-cache -mindepth 1 -maxdepth 1 -type d -name "yaml-*" -print -quit)"
  [[ -n "${pkg}" ]]
  ln -sfn /opt/env/bin/python "${pkg}/bounce"
  ln -sfn "../../../pkg-cache/${pkg#pkg-cache/}/bounce" base-env/lib/bounce
""", [
    ("a prefix symlink that bounces through pkg-cache fails", 1, "/opt/env/lib/bounce -> ../../../pkg-cache/"),
    ("a prefix symlink that bounces through pkg-cache reports prefix escape", 1, "/bounce resolves outside the prefix"),
])
defect("pkg-cache symlinks inside /opt/env, /opt/tools, and /pkg-cache pass each check", """
  pkg="$(find pkg-cache -mindepth 1 -maxdepth 1 -type d -name "yaml-*" -print -quit)"
  [[ -n "${pkg}" ]]
  ln -sfn /opt/env/bin/python "${pkg}/ok-env"
  ln -sfn /opt/tools/bin/jq "${pkg}/ok-tools"
  ln -sfn "/pkg-cache/${pkg#pkg-cache/}/lib/libyaml-0.so.2" "${pkg}/ok-cache-abs"
  ln -sfn "lib/libyaml-0.so.2" "${pkg}/ok-cache-rel"
  ln -sfn "dangling-rel-ok" "${pkg}/ok-dangling-rel"
""", 0, "all base catalog checks passed")
defect("a source of a prefix at the time 0 fails the check",
       "touch --date=@0 base-env/lib/python3.12/os.py",
       1, "a source with a .pyc file lost its time: /base/base-env/lib/python3.12/os.py")
defect("a source of a wheel without a .pyc file fails the check",
       "rm base-env/lib/python3.12/site-packages/__pycache__/six.cpython-312.pyc",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/six.py")
defect("a source of a wheel with the .pyc file of another content fails the check",
       "echo '# other' >>base-env/lib/python3.12/site-packages/six.py",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/six.py")
defect("an empty .pyc file fails the check",
       "f=base-env/lib/python3.12/site-packages/__pycache__/six.cpython-312.pyc; rm $f && touch $f",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/six.py")
defect("a source that is a link and has no .pyc file fails the check",
       "ln -s six.py base-env/lib/python3.12/site-packages/linked.py",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/linked.py")
defect("a .pyc file with the size of another content fails the check",
       "f=base-env/lib/python3.12/site-packages/__pycache__/six.cpython-312.pyc; { head -c 4 $f; head -c 12 /dev/zero; } >x && mv x $f",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/six.py")
defect("a .pyc file of another Python fails the check",
       "printf 'x' | dd of=base-env/lib/python3.12/site-packages/__pycache__/six.cpython-312.pyc bs=1 conv=notrunc status=none",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/six.py")
defect("a Python of the tools that prints nothing does not pass the check of the .pyc files",
       "printf '#!/bin/sh\\nexit 0\\n' >base-tools/bin/python3 && chmod 0755 base-tools/bin/python3",
       1, "the Python of /opt/tools exited 0: ")
defect("a .pyc file with a hash that Python does not check fails the check, also for a source with the prefix",
       "printf '\\001' | dd of=\"$(echo base-env/lib/python3.12/__pycache__/_sysconfigdata__linux_*.cpython-312.pyc)\" bs=1 seek=4 conv=notrunc status=none",
       1, "a .pyc file has a hash that Python does not check: /base/base-env/lib/python3.12/__pycache__/_sysconfigdata__linux_")
defect("a source of a noarch package without a .pyc file fails the check",
       "rm base-env/lib/python3.12/site-packages/toolz/__pycache__/recipes.cpython-312.pyc",
       1, "a source has no .pyc file of its content: /opt/env/lib/python3.12/site-packages/toolz/recipes.py")
defect("a source of pkg-cache that no prefix has, at the time 0, fails the check",
       "touch --date=@0 pkg-cache/python-3.12*/lib/python3.12/_sysconfigdata__linux*.py",
       1, "a source with a .pyc file lost its time: /base/pkg-cache/python-3.12")
defect("a prefix whose packages are copies fails",
       'find base-env -type f -links +1 -print0 | while IFS= read -r -d "" f; do cp -p "$f" "$f.copy" && mv -f "$f.copy" "$f"; done',
       1, "not a hardlink into pkg-cache/")
defect("a prefix with one package as copies fails",
       'find base-env/share/zoneinfo -type f -links +1 -print0 | while IFS= read -r -d "" f; do cp -p "$f" "$f.copy" && mv -f "$f.copy" "$f"; done',
       1, "share/zoneinfo/")
defect("a script of the tools that is not the one of its record fails the check",
       """python3 -I -c 'import json, sys
record = json.load(open(sys.argv[1]))
entry, = (of for of in record["paths_data"]["paths"] if of["_path"] == "bin/paftools.js")
entry["sha256_in_prefix"] = "0" * 64
json.dump(record, open(sys.argv[1], "w"))' base-tools/conda-meta/minimap2-*.json""",
       1, "does not have the sha256_in_prefix of its record: base-tools/bin/paftools.js")
defect("a prefix without a file that a record lists fails the check",
       "rm base-env/share/zoneinfo/Africa/Abidjan", 1, "is absent")
defect("a file that uid 1000 cannot read fails",
       "install -m 0600 /dev/null base-env/share/unreadable-probe", 1, "cannot read ")
defect("a setuid file of the image fails",
       "chmod u+s base-env/bin/python3.12", 1, "setuid or setgid")
defect("a FIFO of the image fails",
       "mkfifo base-env/fifo", 1, "device, FIFO, or socket")

pathlib.Path(out_path).write_text("\n".join(json.dumps(c) for c in cases) + "\n")
CASES
run_defect_batch "${work}/defect-cases.jsonl" || failures=$((failures + 1))
rm -f "${work}/defect-cases.jsonl"

expect "no mount under the work directory remains after defect cases" 0 "no mounts" assert_no_mounts_under "${work}"
expect "no case directory remains after defect cases" 0 "empty" \
  bash -ec '[[ -z "$(ls -A "$1")" ]] && echo empty' bash "${work}/cases"
fi # the pool

expect "the shared base tree is unchanged after all defect cases" 0 "${base_fp_before}" base_tree_fingerprint

mnt_rc=0
mnt_out="$(assert_no_mounts_under "${work}" 2>/dev/null)" || mnt_rc=$?
if [[ "${mnt_rc}" -eq 0 && "${mnt_out}" == "no mounts" ]]; then
  rm -rf "${work}/base-tree"
fi

if [[ "${part}" != pool ]]; then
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
mkdir -p "${work}/bucket/base-catalog" "${work}/pairs" "${work}/large"
stage_pair "${work}/pairs" "${version}" "${arch}"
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
# A sparse file: the check of the size reads no byte of it.
truncate -s 1342177280001 "${work}/large/base-catalog-large-${arch}.sqfs"
expect "an image of more than 10000 parts fails the publication before the first write" 1 "1342177280000" \
  publish ok "${work}/large" large "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 0" writes 0
pair "${work}/empty" empty </dev/null
expect "an empty image fails the publication before the first write" 1 "base-catalog-empty-${arch}.sqfs is empty" \
  publish ok "${work}/empty" empty "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 0" writes 0
expect "the first publication writes each object" 0 "| published |" publish ok "${work}/a" "${version}" "${arch}"
expect "the first publication writes two objects" 0 "the bucket got 2" writes 2
expect "the first publication stores the composite SHA-256 of the image" 0 "stores" \
  stored "base-catalog/base-catalog-${version}-${arch}.sqfs" "$(composite "$(image a)")"
expect "the first publication stores the SHA-256 of the SHA-256 file" 0 "stores" \
  stored "base-catalog/base-catalog-${version}-${arch}.sqfs.sha256" "$(openssl dgst -sha256 -binary "$(image a).sha256" | base64)"
expect "the second publication writes nothing" 0 "| already published |" publish ok "${work}/a" "${version}" "${arch}"
expect "the second publication leaves the two objects" 0 "the bucket got 2" writes 2
expect "an image with other bytes than the sha256 that build exported fails the publication before the first write" 1 \
  "is not the image that build checked" \
  publish_with ok "${work}/a" "${version}" \
  --sha256 "${arch}=0000000000000000000000000000000000000000000000000000000000000000" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
expect "a publication without the sha256 of an architecture fails before the first write" 2 "no --sha256 for ${arch}" \
  publish_with ok "${work}/a" "${version}" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
expect "a version with an absent file fails the publication" 1 "is not there" publish ok "${work}/a" absent "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
stage_pair "${work}/empty-bucket" nolist "${arch}"
expect "a bucket that denies a read fails the publication" 1 "cannot read base-catalog/base-catalog-${version}-${arch}.sqfs: HeadObject: 403" publish forbidden "${work}/a" "${version}" "${arch}"
expect "the denied publication writes nothing" 0 "the bucket got 2" writes 2
expect "a bucket that gives no answer fails the publication" 1 "HeadObject: no error code, the AWS CLI exited 255" \
  publish unreachable "${work}/a" "${version}" "${arch}"
expect "a request that the AWS CLI does not send names its error code" 1 "HeadObject: ParamValidation" \
  publish invalid "${work}/a" "${version}" "${arch}"
expect "a role without s3:ListBucket fails the publication of an absent object, and the error names the right" 1 \
  "HeadObject: 403 (the role needs s3:GetObject, and s3:ListBucket for an absent object)" \
  publish nolist "${work}/empty-bucket" nolist "${arch}"
publish_role="${publish_role}-other"
expect "a role that does not trust the job fails the publication" 1 \
  "cannot assume the publish role: AssumeRoleWithWebIdentity: AccessDenied" one_line publish ok "${work}/a" "${version}" "${arch}"
publish_role="${publish_role%-other}"
export -n ACTIONS_ID_TOKEN_REQUEST_TOKEN
expect "a job without the right to a token fails the publication" 1 "no \`id-token: write\`" \
  one_line publish ok "${work}/a" "${version}" "${arch}"
export ACTIONS_ID_TOKEN_REQUEST_TOKEN
export FAKE_TOKEN=refused
expect "a refused request for the token fails the publication" 1 \
  "::error::cannot get the OIDC token of the job: curl exited 22" one_line publish ok "${work}/a" "${version}" "${arch}"
export FAKE_TOKEN='{"message": "internal-text"}'
expect "an answer without a token fails the publication" 1 \
  "::error::cannot get the OIDC token of the job: the answer has no token" one_line publish ok "${work}/a" "${version}" "${arch}"
unset FAKE_TOKEN
expect "the refused publications write nothing" 0 "the bucket got 2" writes 2
object="${work}/bucket/base-catalog/base-catalog-${version}-${arch}.sqfs"
rm -f "${object}.sha256.stored"
expect "an object without a stored SHA-256 fails the publication" 1 "without a stored SHA-256" \
  publish ok "${work}/a" "${version}" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
# The bucket holds another object under the name of the version, with its own
# SHA-256, as a write of another publisher left it.
printf 'other bytes' | tee "${object}" | openssl dgst -sha256 -binary | base64 >"${object}.stored"
expect "an object of a version with other bytes fails the publication and names the way out" 1 \
  "run the failed publish job of the first run again within one day" publish ok "${work}/a" "${version}" "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 2" writes 2
stage_pair "${work}/absentdir" absent "${arch}"
expect "a bucket that denies a write fails the publication" 1 "cannot write" \
  publish nowrite "${work}/absentdir" absent "${arch}"
expect "the refused write stops the publication before the SHA-256 file" 0 "the bucket got 2" writes 2
# A publication that stopped after the image leaves the pair incomplete: the
# next publication completes it.
stage_pair "${work}/halfdir" half "${arch}"
cp "${work}/halfdir/base-catalog-half-${arch}.sqfs" "${work}/bucket/base-catalog/"
composite "$(image a)" >"${work}/bucket/base-catalog/base-catalog-half-${arch}.sqfs.stored"
expect "the publication after a refused write of the SHA-256 file completes the pair" 0 "| published |" \
  publish ok "${work}/halfdir" half "${arch}"
expect "the publication writes the SHA-256 file only" 0 "the bucket got 3" writes 3
# publish.sh reads and verifies each object of the version before the first
# write: an object that fails after an absent one, in the order of the
# architectures, stops the publication with nothing written.
for other in "${arch}" "${other_arch}"; do
  stage_pair "${work}/phases" phases "${other}"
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
# put-object stored the plain SHA-256 of the image: the composite value differs.
cp "$(image a)" "${work}/bucket/base-catalog/base-catalog-plain-${arch}.sqfs"
openssl dgst -sha256 -binary "$(image a)" | base64 >"${work}/bucket/base-catalog/base-catalog-plain-${arch}.sqfs.stored"
mkdir -p "${work}/plain"
pair "${work}/plain" plain <"$(image a)"
expect "an image that put-object stored fails the publication" 1 "base-catalog-plain-${arch}.sqfs is there with other bytes" \
  publish ok "${work}/plain" plain "${arch}"
expect "the refused publication writes nothing" 0 "the bucket got 3" writes 3
# The part size and one byte more: the last part of the second image has 1 byte.
head -c 134217728 /dev/zero | pair "${work}/one" one
expect "an image of the part size goes up in one part" 0 "| published |" publish ok "${work}/one" one "${arch}"
expect "the image of the part size has the composite value of one part" 0 "-1" \
  stored "base-catalog/base-catalog-one-${arch}.sqfs" "$(composite "${work}/one/base-catalog-one-${arch}.sqfs")"
expect "the bucket holds the bytes of the image of one part" 0 "" \
  cmp "${work}/one/base-catalog-one-${arch}.sqfs" "${work}/bucket/base-catalog/base-catalog-one-${arch}.sqfs"
rm -rf "${work}/one" "${work}/bucket/base-catalog/base-catalog-one-${arch}.sqfs"{,.stored}
{ head -c 134217728 /dev/zero; printf x; } | pair "${work}/two" two
expect "an image one byte over the part size goes up in two parts" 0 "| published |" publish ok "${work}/two" two "${arch}"
expect "the image one byte over the part size has the composite value of two parts" 0 "-2" \
  stored "base-catalog/base-catalog-two-${arch}.sqfs" "$(composite "${work}/two/base-catalog-two-${arch}.sqfs")"
expect "the bucket holds the bytes of the image of two parts" 0 "" \
  cmp "${work}/two/base-catalog-two-${arch}.sqfs" "${work}/bucket/base-catalog/base-catalog-two-${arch}.sqfs"
expect "the two publications write four objects" 0 "the bucket got 7" writes 7
# absent_two: the bucket holds no object of the version "two". A script that
# goes on after a failure then writes the SHA-256 file, and the count shows it.
absent_two() {
  rm -f "${work}/bucket/base-catalog/base-catalog-two-${arch}.sqfs"{,.stored,.sha256,.sha256.stored}
}
image_two="${work}/two/base-catalog-two-${arch}.sqfs"
absent_two
expect "a refused part aborts the upload" 1 "part 1: UploadPart: AccessDenied" \
  publish nopart "${work}/two" two "${arch}"
expect "the refused part leaves no open upload" 0 "0 open upload" open_uploads 0
expect "the refused part writes no object" 0 "the bucket got 7" writes 7
expect "a failed abort names the error of the part" 1 "part 1: UploadPart: AccessDenied" \
  publish nopart-noabort "${work}/two" two "${arch}"
rm -rf "${work}/bucket/.uploads"
expect "a failed abort names the open upload" 1 "cannot abort the upload upload-" \
  publish nopart-noabort "${work}/two" two "${arch}"
expect "the failed abort leaves the upload open" 0 "1 open upload" open_uploads 1
rm -rf "${work}/bucket/.uploads"
expect "a key that appears between the two phases refuses the completion" 1 "CompleteMultipartUpload: PreconditionFailed" \
  publish race "${work}/two" two "${arch}"
expect "the refused completion leaves no open upload" 0 "0 open upload" open_uploads 0
expect "the refused completion stops the publication before the SHA-256 file" 0 "the bucket got 8" writes 8
absent_two
# Phase 2 sends the part digests of phase 1: an image that changes after phase
# 1 does not go up.
export FAKE_CREATE_HOOK="printf y | dd of='${image_two}' bs=1 seek=7 conv=notrunc status=none"
expect "an image that changes between the two phases fails its part" 1 "UploadPart: BadDigest" \
  publish ok "${work}/two" two "${arch}"
unset FAKE_CREATE_HOOK
expect "the changed image leaves no open upload" 0 "0 open upload" open_uploads 0
expect "the changed image writes no object" 0 "the bucket got 8" writes 8
{ head -c 134217728 /dev/zero; printf x; } | pair "${work}/two" two
export FAKE_CREATE_HOOK="rm '${image_two}'"
expect "a local failure after the start of an upload aborts it" 1 "No such file or directory" \
  publish ok "${work}/two" two "${arch}"
unset FAKE_CREATE_HOOK
expect "the local failure leaves no open upload" 0 "0 open upload" open_uploads 0
expect "the local failure writes no object" 0 "the bucket got 8" writes 8
{ head -c 134217728 /dev/zero; printf x; } | pair "${work}/two" two
expect "a stored checksum that differs after the write fails the publication" 1 "after the write" \
  publish corrupt "${work}/two" two "${arch}"
expect "the publication stops before the SHA-256 file" 0 "the bucket got 9" writes 9
absent_two
expect "the publication of the image of two parts again" 0 "| published |" publish ok "${work}/two" two "${arch}"
rm -f "${work}/bucket/base-catalog/base-catalog-two-${arch}.sqfs.sha256"{,.stored}
expect "a refused write of the SHA-256 file stops the publication" 1 \
  "cannot write base-catalog/base-catalog-two-${arch}.sqfs.sha256: PutObject: AccessDenied" \
  publish nosidecar "${work}/two" two "${arch}"
expect "the refused write of the SHA-256 file is the last write" 0 "the bucket got 12" writes 12
expect "a key of a SHA-256 file that appears between the two phases refuses the write" 1 \
  "cannot write base-catalog/base-catalog-two-${arch}.sqfs.sha256: PutObject: PreconditionFailed" \
  publish latesidecar "${work}/two" two "${arch}"
rm -f "${work}/bucket/base-catalog/base-catalog-two-${arch}.sqfs.sha256"{,.stored}
expect "a stored checksum of the SHA-256 file that differs after the write fails the publication" 1 \
  "base-catalog-two-${arch}.sqfs.sha256 after the write" publish corrupt "${work}/two" two "${arch}"
# A warning of the AWS CLI on a success changes no value of publish.sh.
absent_two
expect "a warning of the AWS CLI on a success changes no value" 0 "| published |" publish noisy "${work}/two" two "${arch}"
expect "the noisy publication stores the composite SHA-256 of the image" 0 "stores" \
  stored "base-catalog/base-catalog-two-${arch}.sqfs" "$(composite "${image_two}")"
# The SHA-256 file follows from the image that phase 1 read: a SHA-256 file that
# changes after phase 1 does not reach the bucket.
absent_two
cp "${image_two}.sha256" "${work}/two.sha256"
export FAKE_CREATE_HOOK="printf 'other bytes' >'${image_two}.sha256'"
expect "a SHA-256 file that changes between the two phases does not reach the bucket" 0 "| published |" \
  publish ok "${work}/two" two "${arch}"
unset FAKE_CREATE_HOOK
expect "the bucket holds the SHA-256 file of the checked image" 0 "" \
  cmp "${work}/two.sha256" "${work}/bucket/base-catalog/base-catalog-two-${arch}.sqfs.sha256"
rm -rf "${work}/two"
absent_two
expect "no log of a publication names the bucket, the account, the role, or the region, or holds a credential" 0 \
  "no name in" no_name_in_log
expect "no publication leaves its work directory with the token" 0 "no work directory is left" no_work_left

fi # the rest

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} base catalog test(s) failed" >&2
  exit 1
fi
echo "all base catalog tests passed (${arch}, ${part})"
