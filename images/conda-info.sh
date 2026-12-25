#!/usr/bin/env bash
# Copies the license texts and the recipe of each conda package of a prefix.
#   images/conda-info.sh <prefix> <package cache> <new directory>
# Writes licenses/<package>/ and recipes/<package>/. Runs in the stage
# `toolchain` of images/Dockerfile, which has the texts of Debian.
set -euo pipefail
export LC_ALL=C

readonly prefix="$1" cache="$2" out="$3"
readonly gnu=/usr/share/common-licenses doc=/usr/share/doc
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly here

mkdir -p "${out}/licenses" "${out}/recipes"
for record in "${prefix}"/conda-meta/*.json; do
  package="$(basename "${record}" .json)"
  info="${cache}/${package}/info"
  texts="${out}/licenses/${package}"
  cp -R "${info}/recipe" "${out}/recipes/${package}"
  mkdir "${texts}"
  if [[ -d "${info}/licenses" ]]; then
    cp -R "${info}/licenses/." "${texts}/"
  fi

  license="$(sed -nE 's/^  "license": "(.*)",?$/\1/p' "${record}")"
  links=()
  while read -r id; do
    # GPL-2.0-or-later is the file GPL-2, and LGPL-2.1-only is LGPL-2.1.
    links+=("${gnu}/$(sed -E 's/(-only|-or-later|\+)$//; s/\.0$//' <<<"${id}")")
  done < <(grep -oE '[A-Za-z]*GPL[^ ()]*' <<<"${license}" | sort -u)
  if [[ "${license}" == *GCC-exception* ]]; then
    links+=("${doc}/gcc-14-base/copyright")
  fi
  case "${package}" in
    # GMP, MPFR, and MPC (LGPL-3) and isl are in the compilers (images/source-pins.txt).
    gcc_impl_* | gxx_impl_* | gfortran_impl_*)
      links+=("${gnu}/LGPL-3")
      cp "${here}/isl-LICENSE" "${texts}/"
      ;;
    # The files of glibc name LGPL-2.1, and the terms of the package do not.
    sysroot_*) links+=("${gnu}/LGPL-2.1") ;;
    # Its own text only names a file of the source.
    pcre2-*) links+=("${doc}/libpcre2-8-0/copyright") ;;
  esac
  for link in ${links[@]+"${links[@]}"}; do
    if [[ ! -s "${link}" ]]; then
      echo "${package}: no license text ${link} for the terms: ${license}" >&2
      exit 1
    fi
    ln -s "${link}" "${texts}/"
  done
  # A shorter file only points to a text.
  if [[ -z "$(find -L "${texts}" -type f -size +200c -print -quit)" ]]; then
    echo "${package} holds no license text, and its terms are not known here: ${license}" >&2
    exit 1
  fi
done
