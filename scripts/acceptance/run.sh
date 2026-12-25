#!/usr/bin/env bash
# Prove the published packages and images as a user gets them (openspec spec `acceptance-suite`).
# Needs Linux, docker, and jq.
#   scripts/acceptance/run.sh --channel <url> --out <dir> [--base <dir>]
# `--base` is the mounted base catalog image. Without it, `base.sh` makes one from the channel.
# `<dir>` must be empty. `<dir>/summary.md` has the result of each part, also when a part fails.
set -euo pipefail
export LC_ALL=C

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here
root="$(cd "${here}/../.." && pwd)"
readonly root
# shellcheck source=scripts/dag-ci/common.sh
source "${root}/scripts/dag-ci/common.sh"
# shellcheck source=scripts/project-install/images.sh
source "${root}/scripts/project-install/images.sh"

readonly CASES=(packages seedmatchr numpy scanpy drop)
# The issue asks for this time. A slow solve is not a failure of a package, thus it fails no run. A
# case without an answer at the limit does.
readonly TARGETS='{"refused": 2}'
readonly CASE_LIMIT=2700

channel=""
base=""
out=""
while [[ $# -ge 2 ]]; do
  case "$1" in
    --channel) channel="$2" ;;
    --base) base="$2" ;;
    --out) out="$2" ;;
    *) break ;;
  esac
  shift 2
done
[[ $# -eq 0 && -n "${channel}" && -n "${out}" ]] || {
  echo "usage: run.sh --channel <url> --out <dir> [--base <dir>]" >&2
  exit 2
}
refuse() {
  echo "run.sh: $*" >&2
  exit 2
}
# The value goes into TOML files and into the summary.
[[ "${channel}" =~ ^https?://[A-Za-z0-9._~/:-]+$ ]] || refuse "\`--channel ${channel}\` is not the URL of a channel"
[[ -z "${base}" || -d "${base}/base-env" ]] || refuse "\`--base ${base}\` has no \`base-env/\`"
mkdir -p -- "${out}"
out="$(real_dir "${out}")"
[[ -z "$(ls -A -- "${out}")" ]] || refuse "\`--out ${out}\` is not empty"
: >"${out}/times.tsv"
: >"${out}/parts.tsv"

# part <name> <command>...
part() {
  local name="$1" rc=0
  shift
  echo "acceptance: ${name}" >&2
  # An interrupted part has a row without a result.
  printf '%s\t' "${name}" >>"${out}/parts.tsv"
  "$@" || rc=$?
  printf '%s\n' "${rc}" >>"${out}/parts.tsv"
  return "${rc}"
}

# from_channel <directory> [--lock-only]
from_channel() {
  "${here}/base.sh" --channel "${channel}" --out "$@" 2>&1 | tee "${out}/channel.log" >&2
}

# in_runtime <command>...: on the base as a sandbox has it, with no network.
in_runtime() {
  docker run --rm --init --network none --user 1000:1000 --cap-drop ALL --security-opt no-new-privileges \
    --pids-limit 4096 --read-only -v /tmp -v /home/sandbox -v "${here}:/acceptance:ro" -v "${base}:/base:ro" \
    -v "${base}/base-env:/opt/env:ro" -v "${base}/base-tools:/opt/tools:ro" "${PROJECT_RUNTIME_IMAGE}" "$@"
}

libraries() {
  in_runtime python /acceptance/run-tests.py --tests /acceptance/tests ${python_waits} >"${out}/libraries.json"
}

load_check() {
  in_runtime inflexa-pkg load-check --json --jobs 4 --prefix /opt/env --prefix /opt/tools --pkg-cache /base/pkg-cache \
    --exceptions /usr/local/share/inflexa/check-exceptions.toml >"${out}/load-check.json"
}

install_case() {
  local rc=0
  timeout "${CASE_LIMIT}" "${root}/scripts/project-install/test.sh" --base "${base}" --channel "${channel}" \
    --times "${out}/times.tsv" "$1" || rc=$?
  [[ "${rc}" -ne 124 ]] || printf '%s\t%s\t%s\n' "$1: no answer" "${CASE_LIMIT}" "${rc}" >>"${out}/times.tsv"
  return "${rc}"
}

summary() {
  local result="passed" waits=0
  if [[ -s "${out}/libraries.json" ]]; then
    waits="$(jq 'map(select(.status == "WAITS")) | length' "${out}/libraries.json")"
  fi
  [[ "${waits}" -eq 0 ]] || result="passed, and ${waits} libraries wait for the base catalog image"
  [[ "${passed}" == true ]] || result="FAILED"
  echo "# Acceptance of ${channel}: ${result}"
  echo
  echo "- Runtime: \`${PROJECT_RUNTIME_IMAGE}\`"
  echo "- Provisioner: \`${PROJECT_PROVISIONER_IMAGE}\`"
  echo "- Architecture: \`$(uname -m)\`"
  echo
  echo "| Part | Result |"
  echo "| --- | --- |"
  awk -F '\t' '{ print "| " $1 " | " ($2 == "" ? "**NOT FINISHED**" : $2 == 0 ? "passed" : "**FAILED** (exit " $2 ")") " |" }' "${out}/parts.tsv"
  if [[ -s "${out}/channel.log" && "$(head -n 1 "${out}/parts.tsv" | cut -f 2)" != 0 ]]; then
    printf '\n## The channel\n\n```text\n%s\n```\n' "$(tail -n 20 "${out}/channel.log" | tr -d '`' | cut -c 1-300)"
  fi
  if [[ -s "${out}/times.tsv" ]]; then
    printf '\n## Installs and solves\n\n| Step | Seconds | Exit code | Target |\n| --- | --- | --- | --- |\n'
    jq -Rr --argjson targets "${TARGETS}" 'split("\t") | . as [$name, $seconds, $code] | $targets[$name] as $target
      | (if $target == null then "" else "\($target) s: " + (if ($seconds | tonumber) <= $target then "reached" else "**missed**" end) end)
      | "| \($name) | \($seconds) | \($code) | \(.) |"' "${out}/times.tsv"
  fi
  if [[ "${passed}" == false && -n "$(find "${base}"/base-env/*-conda-linux-gnu/sysroot/usr/lib64/libc.so -type l 2>/dev/null)" ]]; then
    printf '\n%s\n' 'Known cause of a failure: `inflexa-pkg` of these images links the scripts of `ld` in place of a copy. Thus code that compiles at run time does not link (`Rcpp`, `RcppArmadillo`, `mrgsolve`, `nlmixr2`, `PKPDsim`). The next release has the correction.'
  fi
  if [[ -s "${out}/load-check.json" ]]; then
    jq -r 'select(.outcome != "passed") | "\n## Packages that do not load\n\n```json\n\(.failures // .error | tojson[:4000] | gsub("`"; " "))\n```"' "${out}/load-check.json"
  fi
  if [[ -s "${out}/libraries.json" ]]; then
    # The text of a package goes into a code span, because it can have Markdown.
    jq -r 'def cell: gsub("[|`\n]"; " ")[:300] | if test("[^ ]") then "`\(.)`" else "" end;
      "\n## Libraries\n\n" + (group_by(.status) | map("\(length) \(.[0].status)") | join(", ")),
      "\n`WAITS`: a Python library that comes with the base catalog image. `SKIP`: a library of the other architecture.\n",
      "| Library | Language | Version | Result | Tests | Seconds | Detail |", "| --- | --- | --- | --- | --- | --- | --- |",
      (sort_by(.status | IN("PASS", "WAITS", "SKIP"), .)[]
        | "| \(.name) | \(.language) | \(.version | cell) | \(.status) | \(.passed) | \(.seconds) | \(.detail | cell) |")' "${out}/libraries.json"
  fi
}

# After a signal, the exit code of the last command can be 0. Thus only the last line decides.
passed=false
finish() {
  summary >"${out}/summary.md" || passed=false
  [[ "${passed}" == true ]] || exit 1
}
trap finish EXIT

failed=0
python_waits=""
if [[ -z "${base}" ]]; then
  base="${out}/base"
  python_waits="--python-waits"
  part "each R package of the lock installs from the channel" from_channel "${base}" || exit 1
else
  base="$(real_dir "${base}")"
  part "the channel has each R package of the lock" from_channel "${out}/channel" --lock-only || failed=1
fi

part "library tests" libraries || failed=1
part "load check" load_check || failed=1
for name in "${CASES[@]}"; do
  part "install: ${name}" install_case "${name}" || failed=1
done
[[ "${failed}" -ne 0 ]] || passed=true
