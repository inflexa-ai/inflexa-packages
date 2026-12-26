#!/usr/bin/env bash
# Temporary, #130. one.sh <name> <provisioner> <requests>...: one install, with its times and its memory.
set -euo pipefail
name="$1" image="$2"
shift 2
work="${RUNNER_TEMP}/work" out="${RUNNER_TEMP}/out"
mkdir -p "${work}/${name}" "${out}/${name}"
python3 .github/tmp-130/sample.py "${out}/${name}/memory.json" &
sampler=$! rc=0
(while sleep 1; do awk '/MemAvailable/ {print $2}' /proc/meminfo; done >"${out}/${name}/available") &
free=$!
STEP_LOG="${out}/${name}" TMPDIR="${work}" PATH="${PWD}/.github/tmp-130:${PATH}" env -u RUNNER_TEMP -u GH_TOKEN \
  scripts/project-install.sh --json --project "${work}/${name}" --base /mnt/base --cache "${work}/cache" --config "${work}/channels.toml" \
  --provisioner-image "${image}" --runtime-image tmp-130-runtime "$@" >"${out}/${name}/result.json" 2>"${out}/${name}/log" || rc=$?
kill "${sampler}" "${free}"
{
  awk -v n="${name}" '{printf "%s: %s %.0f s, exit %s\n", n, $1, $3 - $2, $4}' "${out}/${name}/times"
  sort -n "${out}/${name}/available" | awk -v n="${name}" -v rc="${rc}" 'NR == 1 {low = $1} END {printf "%s: exit %s, free memory from %.1f to %.1f GiB\n", n, rc, $1 / 1048576, low / 1048576}'
  python3 -c 'import json,sys; m=json.load(open(sys.argv[1])); print({k: m[k] for k in m if k!="top"}, *m["top"][:12], sep="\n  ")' "${out}/${name}/memory.json"
  [[ "${rc}" == 0 ]] || tail -n 60 "${out}/${name}/log"
} | tee -a "${out}/summary.txt"
