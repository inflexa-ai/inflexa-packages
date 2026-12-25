#!/usr/bin/env bash
# Copies an image to one or more references, with the same digest. Each upload
# to a public registry runs through this script.
#   images/upload.sh <source> <reference>...
# An upload can stall without an end and without a message, thus each of three
# attempts has a time limit. Do not use `docker push` here: the daemon keeps the
# stalled upload after the limit stops the client, and the next push waits for it.
set -euo pipefail

if [[ $# -lt 2 ]]; then
  echo "usage: $0 <source> <reference>..." >&2
  exit 2
fi
readonly limit=300 source="$1"
shift
for attempt in 1 2 3; do
  [[ "${attempt}" -eq 1 ]] || sleep 10
  rc=0
  # Without --prefer-index=false, buildx puts a copy of one image into a new list.
  timeout -k 10 "${limit}" docker buildx imagetools create --prefer-index=false "${@/#/--tag=}" "${source}" || rc=$?
  case "${rc}" in
    0) exit 0 ;;
    124 | 137) result="stopped at the limit of ${limit} s" ;;
    *) result="failed with ${rc}" ;;
  esac
  echo "upload: attempt ${attempt} of 3 ${result}: ${source} to $*" >&2
done
exit "${rc}"
