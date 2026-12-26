#!/usr/bin/env bash
# Temporary, #130. Serve the packages of a dry run, mount the base, and make the images.
set -euo pipefail
tmp="${RUNNER_TEMP}"
mkdir -p "${tmp}/chan/noarch" "${tmp}/chan/linux-64" "${tmp}/work" "${tmp}/out" "${tmp}/binary"
get() { gh run download "$1" --repo "${GITHUB_REPOSITORY}" --name "$2" --dir "$3"; }
get 51957875341 tmp-114-channel "${tmp}/art" & channel=$!
get 51959898516 tmp-114-base "${tmp}/base" & base=$!
source scripts/project-install/images.sh
docker pull -q "${PROJECT_PROVISIONER_IMAGE}"
bash scripts/dag-ci/install-publish-tools.sh "${tmp}/tools"
wait "${channel}"; wait "${base}"
for name in packages-noarch packages-linux-64; do
  find "${tmp}/art/${name}" -name '*.conda' -exec mv -t "${tmp}/chan/${name#packages-}" {} +
done
source scripts/dag-ci/common.sh
run_index_channel_fs "${tmp}/tools/.pixi/envs/default/bin/rattler-index" "${tmp}/chan"
docker run -d --name channel -p 8010:80 -v "${tmp}/chan:/usr/share/nginx/html:ro" \
  nginx@sha256:25a0ee122bb000ec1286aa01f6dd34c8e01fb1a2c730e723398c513093cdc2c8
printf '%s\n' '[default]' 'r2_channel = "http://172.17.0.1:8010"' 'conda_channels = ["https://conda.anaconda.org/conda-forge"]' \
  '[tools]' 'conda_channels = ["https://conda.anaconda.org/conda-forge", "https://conda.anaconda.org/bioconda"]' >"${tmp}/work/channels.toml"
sudo mkdir -p /mnt/base
sudo mount -t squashfs -o loop,ro "${tmp}"/base/*.sqfs /mnt/base
[[ -x "${tmp}/binary/inflexa-pkg" ]] || get 51991397046 tmp-114-speed-binary "${tmp}/binary"
[[ -z "${AFTER:-}" ]] || printf 'FROM %s\nCOPY --chmod=0755 inflexa-pkg /usr/local/bin/inflexa-pkg\n' "${PROJECT_PROVISIONER_IMAGE}" |
  docker build --quiet --tag tmp-130-after --file - "$(dirname "${AFTER}")"
for kind in PROVISIONER RUNTIME; do
  image="PROJECT_${kind}_IMAGE"
  printf 'FROM %s\nCOPY --chmod=0755 inflexa-pkg /usr/local/bin/inflexa-pkg\n' "${!image}" |
    docker build --quiet --tag "tmp-130-${kind,,}" --file - "${tmp}/binary"
done
lscpu | grep 'Model name' | tee "${tmp}/out/summary.txt"
nproc; free -g; df -h /
