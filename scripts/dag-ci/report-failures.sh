#!/usr/bin/env bash
# Write the failed and skipped recipes of `build.sh --keep-going` to the job summary, then fail.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: report-failures.sh <platform> <build-failures.json>" >&2
  exit 2
fi
platform="$1"
failures="$2"

{
  echo "### Failed and skipped recipes (${platform})"
  echo
  echo "| Recipe | Subdir | Status | Needs |"
  echo "| --- | --- | --- | --- |"
  jq -r '.[] | "| \(.name) | \(.subdir) | \(.status) | \(.because | join(", ")) |"' "${failures}"
} >> "${GITHUB_STEP_SUMMARY:-/dev/stdout}"
echo "::error::$(jq 'length' "${failures}") recipe(s) failed or were skipped on ${platform}"
exit 1
