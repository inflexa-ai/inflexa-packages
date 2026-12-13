#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || -z "$1" ]]; then
  echo "usage: $0 <dest-dir>" >&2
  exit 2
fi

dest_dir="$1"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
lock_dir="${repo_root}/scripts/channel-index"

mkdir -p -- "${dest_dir}"
cp -- "${lock_dir}/pixi.toml" "${lock_dir}/pixi.lock" "${dest_dir}/"

pixi install \
  --locked \
  --no-config \
  --pypi-keyring-provider disabled \
  --no-progress \
  --manifest-path="${dest_dir}/pixi.toml"

bin_path="${dest_dir}/.pixi/envs/default/bin/rattler-index"
if [[ ! -f "${bin_path}" || ! -x "${bin_path}" ]]; then
  echo "error: locked rattler-index binary not found after install" >&2
  exit 1
fi

"${bin_path}" --version
