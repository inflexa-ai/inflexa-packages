#!/usr/bin/env bash
# Install `src/` with R 4.6 in folders as rattler-build has them, and keep the files that
# `check-build-paths` reads or must not read.
set -euo pipefail
export LC_ALL=C.UTF-8 R_LIBS_USER=
cd "$(dirname "${BASH_SOURCE[0]}")"
readonly build=/tmp/bld/rattler-build_r-fixture_0
readonly library="${build}/host_env/lib/R/library"
[[ ! -e "${build}" ]] || { echo "error: ${build} exists" >&2; exit 1; }
mkdir -p -- "${library}"
cp -R src "${build}/work"
export R_LIBS="${library}"
# `sysdata.rda` with xz, as a package makes it with `usethis::use_data(internal = TRUE)`.
Rscript --vanilla -e 'args <- commandArgs(TRUE)
  installed <- file.path(args[[1]], "widgets")
  save(installed, file = args[[2]], compress = "xz")' "${library}" "${build}/work/computed/R/sysdata.rda"
for package in widgets computed delayed; do
  R CMD INSTALL --library="${library}" "${build}/work/${package}"
done
for package in computed delayed; do
  for file in "R/${package}" R/sysdata data/Rdata "help/${package}"; do
    for extension in rdb rdx; do
      [[ -e "${library}/${package}/${file}.${extension}" ]] || continue
      install -d -- "${package}/$(dirname "${file}")"
      install -m 0644 -- "${library}/${package}/${file}.${extension}" "${package}/${file}.${extension}"
    done
  done
done
