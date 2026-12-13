#!/usr/bin/env bash
set -euo pipefail

export LC_ALL=C

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <linux|darwin> <binary-path> <expected-version>" >&2
  exit 2
fi

readonly platform="$1"
readonly raw_binary="$2"
readonly expected_version="$3"

if [[ "${raw_binary}" == /* || "${raw_binary}" == ./* || "${raw_binary}" == ../* ]]; then
  readonly binary="${raw_binary}"
else
  readonly binary="./${raw_binary}"
fi

if [[ ! -f "${binary}" || ! -x "${binary}" ]]; then
  echo "error: binary is missing, not a regular file, or not executable: ${binary}" >&2
  exit 1
fi

case "${platform}" in
  linux)
    if ! command -v readelf >/dev/null 2>&1; then
      echo "error: readelf is required to verify Linux ELF headers" >&2
      exit 1
    fi
    file_out="$(file -b -- "${binary}")"
    echo "${file_out}"
    if [[ "${file_out}" != *"statically linked"* && "${file_out}" != *"static-pie linked"* ]]; then
      echo "error: Linux release binary is not statically linked: ${file_out}" >&2
      exit 1
    fi
    if [[ "${file_out}" == *"dynamically linked"* || "${file_out}" == *"interpreter"* ]]; then
      echo "error: Linux release binary references a dynamic loader: ${file_out}" >&2
      exit 1
    fi
    readelf_out="$(readelf -lW -- "${binary}")"
    if grep -Eq '^[[:space:]]*INTERP[[:space:]]' <<<"${readelf_out}"; then
      echo "error: Linux release binary contains an ELF INTERP program header" >&2
      echo "${readelf_out}" >&2
      exit 1
    fi
    ;;
  darwin)
    # Apple otool rejects `--`; `binary` is guaranteed to begin with `/`, `./`, or `../`.
    otool_out="$(otool -L "${binary}")"
    echo "${otool_out}"
    readonly otool_re='^(.+) \(compatibility version .*\)$'
    lib_count=0
    line_no=0
    while IFS= read -r line; do
      line_no=$((line_no + 1))
      if [[ "${line_no}" -eq 1 ]]; then
        continue
      fi
      trimmed="${line#"${line%%[![:space:]]*}"}"
      [[ -z "${trimmed}" ]] && continue
      if [[ ! "${trimmed}" =~ ${otool_re} ]]; then
        echo "error: unexpected otool -L output line: ${trimmed}" >&2
        exit 1
      fi
      lib_path="${BASH_REMATCH[1]}"
      lib_count=$((lib_count + 1))
      if [[ "${lib_path}" == *"/../"* || "${lib_path}" == *"/.." ]]; then
        echo "error: macOS release binary library path contains '..': ${lib_path}" >&2
        exit 1
      fi
      case "${lib_path}" in
        /usr/lib/* | /System/Library/Frameworks/*) ;;
        *)
          echo "error: macOS release binary links non-system library: ${lib_path}" >&2
          exit 1
          ;;
      esac
    done <<<"${otool_out}"
    if [[ "${lib_count}" -eq 0 ]]; then
      echo "error: otool -L reported zero linked libraries for ${binary}" >&2
      exit 1
    fi
    ;;
  *)
    echo "error: unsupported platform '${platform}' (expected linux or darwin)" >&2
    exit 2
    ;;
esac

version_out="$("${binary}" --version)"
echo "${version_out}"
expected_out="inflexa-pkg ${expected_version}"
if [[ "${version_out}" != "${expected_out}" ]]; then
  echo "error: expected --version output '${expected_out}', got '${version_out}'" >&2
  exit 1
fi
