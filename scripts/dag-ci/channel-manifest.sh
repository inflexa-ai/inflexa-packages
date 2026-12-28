#!/usr/bin/env bash
# channel-manifest.sh <channel-url>: print the line `<sha256>  <subdir>/<file name>` for each package of the index of a
# channel that is not marked as defective, sorted by the path. The sha256 of this text names the complete set of the packages.
set -euo pipefail

export LC_ALL=C

[[ $# -eq 1 && -n "$1" ]] || { echo "usage: channel-manifest.sh <channel-url>" >&2; exit 2; }

manifest="$(
  for subdir in noarch linux-64 linux-aarch64; do
    # The limit is the one of `smoke-install.sh` for an index.
    curl -q --globoff --fail --silent --show-error --connect-timeout 30 --speed-limit 1000 --speed-time 60 \
      --max-filesize 67108864 --retry 5 --retry-all-errors "$1/${subdir}/repodata.json" |
      jq -r --arg subdir "${subdir}" '(.removed // []) as $marked | (.packages + .["packages.conda"]) | del(.[$marked[]]) | to_entries[] | "\(.value.sha256)  \($subdir)/\(.key)"' ||
      exit 1
  done | sort -k 2
)"
# A path of the index becomes a path of the machine.
if grep -Evn '^[0-9a-f]{64}  (noarch|linux-64|linux-aarch64)/[A-Za-z0-9_][A-Za-z0-9._+-]*[.]conda$' <<<"${manifest}" >&2; then
  echo "error: the index of $1 has these entries, which are no packages" >&2
  exit 1
fi
printf '%s\n' "${manifest}"
