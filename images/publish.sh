#!/usr/bin/env bash
# Publishes a platform image or a manifest list, and its source bundle first.
#   images/publish.sh <repository> <key> <tag>[,<tag>] <name>@sha256:<hex>
# The bundle is the tag sources-<key> of the repository. It gets the tag
# sha256-<hex>-source. The source image is in another registry or in the same
# one, and its copy has the same digest.
set -euo pipefail
export LC_ALL=C

if [[ $# -ne 4 || ! "$4" =~ @sha256:([0-9a-f]{64})$ ]]; then
  echo "usage: $0 <repository> <key> <tag>[,<tag>] <name>@sha256:<hex>" >&2
  exit 2
fi
readonly repository="$1" key="$2" source="$4" hex="${BASH_REMATCH[1]}"
IFS=, read -r -a tags <<<"$3"
# Without the option, buildx puts a copy of one image into a new list.
readonly create=(docker buildx imagetools create --prefer-index=false)

# The dry run prints the manifest and one newline, which $(...) removes.
manifest="$("${create[@]}" --dry-run "${source}")"
copy="$(printf '%s' "${manifest}" | sha256sum | cut -d ' ' -f 1)"
if [[ "${copy}" != "${hex}" ]]; then
  echo "a copy of ${source} has the digest sha256:${copy}" >&2
  exit 1
fi
"${create[@]}" --tag "${repository}:sha256-${hex}-source" "${repository}:sources-${key}"
"${create[@]}" "${tags[@]/#/--tag=${repository}:}" "${source}"
