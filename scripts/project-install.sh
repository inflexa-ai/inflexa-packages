#!/usr/bin/env bash
# Install packages into one project (openspec spec `pkg-install`). Each step runs in a container of
# its own, because `build` and `check` run code of strangers with the user id of the caller.
#   scripts/project-install.sh --project <dir> --base <dir> [options] <request>...
set -euo pipefail
export LC_ALL=C

# shellcheck source=scripts/dag-ci/common.sh
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/dag-ci/common.sh"
# shellcheck source=scripts/project-install/images.sh
source "${DAG_CI_REPO_ROOT}/scripts/project-install/images.sh"

usage() {
  cat >&2 <<'EOF'
usage: scripts/project-install.sh --project <dir> --base <dir> [options] <request>...

  --project <dir>            the folder of the project, with its generations gen-<N>
  --base <dir>               the mounted base image, with base.lock and pkg-cache/. With base-env/,
                             base-tools/, and manifest.json too, the check makes only the new packages
  --cache <dir>              keep the package indexes there for the next install
  --config <file>            the TOML configuration of the channels
  --attestations <file>      the claims of a person about licenses that are not clear. When an install adds
                             such a package, it stops before a build with exit code 6, and its --json
                             result has the text of each license. Only a person can make a claim, and
                             never an agent: ask the person, and do not write a claim for that person
  --provisioner-image <image>
  --runtime-image <image>
  --json                     print the JSON result of the last step

Requests, at least one, each one can repeat:
  --conda <spec>             a conda package, such as 'numpy >=2.5'
  --pypi <requirement>       a PyPI package, such as 'polars>=1'
  --tool <spec>              a command-line tool for /opt/tools
  --cran <name>              an R package of CRAN
  --bioc <name>              an R package of Bioconductor
  --github <owner/repo[/subdir][@ref]>  an R package of GitHub
  --remove <name>            take the request for this package out of the project. When more than one
                             section has it: conda:<name>, pypi:<name>, or tool:<name>
  --env <name>               put --conda and --pypi into this named environment, and take --remove
                             out of it
  --build                    build each new R package, also when a channel has it
  --repair <repair>          change the recipe of an R package that this install builds. The result of a
                             failed build has the possible ones: r-<name>=library:<library>,
                             r-<name>=package:r-<name>, or r-<name>=script
  --data r-<name>=<R code>   run this code one time at the end of the build of the package, with the
                             network. The files that it writes below ~ become a part of the package. A
                             session has no network, thus a package that gets data at its first use needs it

Set GITHUB_TOKEN for more than a few requests to GitHub. Only the first step gets it.
A build uses the cores and the memory of the machine. Set CPU_COUNT to give it a number of jobs.
When a build fails with one clear repair, the install plans and builds again with it, at most two times.
EOF
  exit 2
}

refuse() {
  echo "project-install: $*" >&2
  exit 2
}

project=""
base=""
cache=""
config=""
attestations=""
provisioner_image="${PROJECT_PROVISIONER_IMAGE}"
runtime_image="${PROJECT_RUNTIME_IMAGE}"
json="false"
requests=()
repairs=()
data=()
has_request="false"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --json) json="true"; shift; continue ;;
    --build) requests+=("$1"); shift; continue ;;
    -h | --help) usage ;;
  esac
  [[ $# -ge 2 ]] || usage
  case "$1" in
    --project) project="$2" ;;
    --base) base="$2" ;;
    --cache) cache="$2" ;;
    --config) config="$2" ;;
    --attestations) attestations="$2" ;;
    --provisioner-image) provisioner_image="$2" ;;
    --runtime-image) runtime_image="$2" ;;
    --env) requests+=("$1=$2") ;;
    --repair)
      # The result of `build` never has code, thus each round takes it from here.
      if [[ "$2" == *=data:* ]]; then data+=("$1=$2"); else repairs+=("$1=$2"); fi
      ;;
    --data)
      [[ "$2" == r-?*=?* ]] || refuse "\`--data ${2}\` is not \`r-<name>=<R code>\`"
      data+=("--repair=${2%%=*}=data:${2#*=}")
      ;;
    --conda | --pypi | --tool | --cran | --bioc | --github | --remove) requests+=("$1=$2"); has_request="true" ;;
    *) usage ;;
  esac
  shift 2
done
[[ -n "${project}" && -n "${base}" && "${has_request}" == true ]] || usage
[[ "$(id -u)" -ne 0 ]] || refuse "the packages must not run as root: start the script as the owner of the project"
[[ -d "${project}" ]] || refuse "\`--project ${project}\` is not a folder"
[[ -f "${base}/base.lock" && -d "${base}/pkg-cache" ]] ||
  refuse "\`--base ${base}\` has no \`base.lock\` and \`pkg-cache/\`"
# Docker makes a folder on the host for a mount that is absent.
[[ -z "${config}" || -f "${config}" ]] || refuse "\`--config ${config}\` is not a file"
[[ -z "${attestations}" || -f "${attestations}" ]] || refuse "\`--attestations ${attestations}\` is not a file"
project="$(real_dir "${project}")"
base="$(real_dir "${base}")"

work="$(mktemp_dir)"
# Two hosts can share the project, thus the random part of the name makes the id its own.
id="$(date -u +%Y%m%d%H%M%S)-${work##*.}"
install="${project}/.install-${id}"
# delete <folder>...
delete() {
  # Code of a package can make its folders unreadable. Not `gen/`: it has the inodes of the active
  # generation.
  local dir
  for dir in "${work}" "${install}/build/out"; do
    [[ ! -d "${dir}" ]] || chmod -R u+rwX "${dir}" || :
  done
  rm -rf -- "$@"
}
trap 'delete "${work}" "${install}"' EXIT
# Docker catches Ctrl-C and exits with 130, thus without this line the next command starts.
trap 'exit 130' INT
mkdir -- "${work}/env" "${work}/tools" "${work}/cache"
if [[ -n "${cache}" ]]; then
  mkdir -p -- "${cache}"
  cache="$(real_dir "${cache}")"
else
  cache="${work}/cache"
fi
config_mount=()
config_flag=()
if [[ -n "${config}" ]]; then
  config_mount=(-v "$(real_dir "$(dirname "${config}")")/$(basename "${config}"):/channels.toml:ro")
  config_flag=(--config /channels.toml)
fi

attestations_mount=()
attestations_flag=()
if [[ -n "${attestations}" ]]; then
  attestations_mount=(-v "$(real_dir "$(dirname "${attestations}")")/$(basename "${attestations}"):/attestations.json:ro")
  attestations_flag=(--attestations /attestations.json)
fi

# The limit of processes is for a build that starts them without an end.
readonly locked=(docker run --rm --init --user "$(caller_uid_gid)" --cap-drop ALL
  --security-opt no-new-privileges --read-only --pids-limit 4096 -e HOME=/tmp)
readonly proxy=(-e HTTP_PROXY -e HTTPS_PROXY -e NO_PROXY -e http_proxy -e https_proxy -e no_proxy)
readonly at=(--project /project --id "${id}")
# With its path, because a package can bring a program with the same name to the front of `PATH`.
readonly pkg=/usr/local/bin/inflexa-pkg

# With this exit code, the result of `build` has one repair that `plan` can take.
readonly repairable=7
# A build script can forge the result of `build`, thus this script has its own limit for the rounds.
readonly max_rounds=3
round=1

# step <name> <docker arguments>... -- <arguments of the step>...: exits when the step fails or is the
# last one. It gives back `repairable` when another round of `plan` and `build` can come.
step() {
  local name="$1" docker_args=() rc=0
  shift
  while [[ "$1" != -- ]]; do
    docker_args+=("$1")
    shift
  done
  shift
  echo "project-install: ${name}" >&2
  "${docker_args[@]}" "${pkg}" install "${name}" --json "$@" >"${work}/${name}.json" || rc=$?
  if [[ "${name}" == build && "${rc}" -eq "${repairable}" ]]; then
    [[ "${round}" -eq "${max_rounds}" ]] || return "${repairable}"
    rc=1
  fi
  if [[ "${rc}" -ne 0 || "${name}" == activate ]]; then
    [[ "${json}" == false ]] || cat -- "${work}/${name}.json"
    exit "${rc}"
  fi
}

after_mount=()
# TODO(#213): `GITHUB_TOKEN` goes away with the images of the next release. The generator in the pinned image
# still asks the API of GitHub.
while :; do
  step plan "${locked[@]}" --tmpfs /tmp "${proxy[@]}" -e GITHUB_TOKEN \
    -v "${project}:/project" -v "${base}:/base:ro" -v "${cache}:/cache" \
    ${config_mount[@]+"${config_mount[@]}"} ${after_mount[@]+"${after_mount[@]}"} \
    ${attestations_mount[@]+"${attestations_mount[@]}"} "${provisioner_image}" -- \
    "${at[@]}" ${config_flag[@]+"${config_flag[@]}"} ${attestations_flag[@]+"${attestations_flag[@]}"} "${requests[@]}" ${repairs[@]+"${repairs[@]}"} ${data[@]+"${data[@]}"}

  # `/tmp` holds R and the compilers, thus it is a volume on the disk and not a tmpfs.
  if step build "${locked[@]}" "${COMPILER_DOCKER_ARGS[@]}" -v /tmp "${proxy[@]}" -e CPU_COUNT \
    -v "${install}/build/in:/in:ro" -v "${install}/build/out:/out" "${provisioner_image}" -- \
    --in /in --out /out; then
    break
  fi
  round=$((round + 1))
  mv -- "${work}/build.json" "${work}/after.json"
  delete "${install}"
  after_mount=(-v "${work}/after.json:/after.json:ro")
  # The result has the repairs of the caller too, but not the code of `--data`: a build script can forge it.
  repairs=(--after /after.json)
done

step lock "${locked[@]}" --tmpfs /tmp "${proxy[@]}" \
  -v "${project}:/project" -v "${base}:/base:ro" -v "${cache}:/cache" \
  ${config_mount[@]+"${config_mount[@]}"} "${provisioner_image}" -- \
  "${at[@]}" ${config_flag[@]+"${config_flag[@]}"}

# `/var/tmp` gets a copy of the data of `--data`, thus it is a volume on the disk.
# shellcheck disable=SC2054 # The commas are in the options of the tmpfs.
readonly offline=("${locked[@]}" --tmpfs /tmp:rw,nosuid,nodev,size=2g -v /var/tmp --network none
  -v "${project}:/project:ro" -v "${base}:/base:ro")

# not_on_ready <step> <exit code> <file with its messages>. From 125, the message is the one of Docker or
# of a signal. Below that, the complete check gives a failure of a package, thus it must not come two times.
not_on_ready() {
  [[ "$2" -lt 125 ]] || cat -- "$3" >&2
  echo "project-install: $1 exits $2, thus the check makes the complete environment" >&2
}

# The check on the ready environments of the base, with only the new packages as a layer on top. The
# Docker daemon mounts the two, thus no container gets a right for it. This check can only pass:
# after each other result the complete check decides, thus no list of reasons is necessary here.
check_on_ready() {
  local layers="${work}/layers" mounts=() ready=() place name folder rc=0
  echo "project-install: check on the ready base" >&2
  mkdir -- "${layers}" "${layers}/env" "${layers}/tools" || return 1
  "${offline[@]}" -v "${layers}/env:/opt/env" -v "${layers}/tools:/opt/tools" "${runtime_image}" \
    "${pkg}" install layer "${at[@]}" >"${work}/layer.txt" 2>"${work}/layer.log" || rc=$?
  if [[ "${rc}" -ne 0 ]]; then
    not_on_ready "\`layer\`" "${rc}" "${work}/layer.log"
    return 1
  fi
  for place in default:env tools:tools; do
    name="${place%:*}"
    folder="${place#*:}"
    if [[ -n "$(ls -A -- "${layers}/${folder}")" ]]; then
      ready+=(--ready "${name}")
      # `readonly` is an error for a volume without a name. An overlay with no upper layer is read-only.
      mounts+=(--mount "type=volume,target=/opt/${folder},volume-driver=local,volume-opt=type=overlay,volume-opt=device=overlay,volume-opt=o=lowerdir=${layers}/${folder}:${base}/base-${folder}")
    else
      mounts+=(-v "${layers}/${folder}:/opt/${folder}")
    fi
  done
  if [[ ${#ready[@]} -eq 0 ]]; then
    # Without a line, no environment has something to load, and the complete check makes none.
    [[ ! -s "${work}/layer.txt" ]] || echo "project-install: $(head -n 1 "${work}/layer.txt"), thus the check makes the complete environment" >&2
    return 1
  fi
  "${offline[@]}" "${mounts[@]}" "${runtime_image}" \
    "${pkg}" install check --json "${at[@]}" "${ready[@]}" >"${work}/check.json" 2>"${work}/check.log" || rc=$?
  if [[ "${rc}" -ne 0 ]]; then
    not_on_ready "\`check\` on the ready base" "${rc}" "${work}/check.log"
    return 1
  fi
  cat -- "${work}/check.log" >&2
}

if ! check_on_ready; then
  step check "${offline[@]}" -v "${work}/env:/opt/env" -v "${work}/tools:/opt/tools" "${runtime_image}" -- \
    "${at[@]}"
fi

step activate "${locked[@]}" --network none \
  -v "${project}:/project" -v "${work}/check.json:/check.json:ro" "${runtime_image}" -- \
  "${at[@]}" --check /check.json
