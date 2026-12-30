#!/usr/bin/env bash
# The end of the build of a package with `--data`. The code of the caller writes the data of the package
# into the home folder of the prefix. `install/log.rs` of inflexa-pkg reads the lines of `stop`.
set -euo pipefail

readonly home="${PREFIX}/share/inflexa/home"
readonly max_seconds=1800 max_bytes=1073741824

stop() {
  echo "inflexa-data: $1" >&2
  exit 1
}

# A package of the host environment can have data too.
files() {
  find "${home}" ! -type d -print0 | LC_ALL=C sort -z
}

mkdir -p -- "${home}"
lists="$(mktemp -d)"
readonly lists
files >"${lists}/before"

# The caches of R packages and of their libraries, in the order in which they come before HOME.
unset "${!XDG_@}" "${!R_USER_@}"
for code in "${RECIPE_DIR}"/inflexa-data/*.R; do
  left=$((max_seconds - SECONDS))
  [[ "${left}" -gt 0 ]] || stop "time"
  rc=0
  HOME="${home}" timeout --kill-after=10 "${left}" Rscript --vanilla "${code}" || rc=$?
  [[ "${SECONDS}" -lt "${max_seconds}" ]] || stop "time"
  [[ "${rc}" -eq 0 ]] || stop "error"
done

files | LC_ALL=C comm -z -13 "${lists}/before" - >"${lists}/new"
[[ -s "${lists}/new" ]] || stop "no file"
bytes="$(du --apparent-size --count-links --block-size=1 --total --files0-from="${lists}/new" | tail -n 1 | cut -f 1)"
[[ "${bytes}" -le "${max_bytes}" ]] || stop "size"
rm -r -- "${lists}"
