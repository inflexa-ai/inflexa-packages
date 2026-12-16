#!/usr/bin/env bash
# Runs a command of the repository as root in the mount namespace of the docker
# host, from a privileged container that shares the PID of the host. This is
# for a runner whose user has docker and no sudo (the self-hosted builders):
# `check.sh` mounts the image with a loop device, and the docker daemon sees a
# mount only in the namespace of the host. The path of the repository must be
# the same in the host (a Linux host, not a Docker Desktop share).
#   scripts/base-catalog/host-run.sh <command> [args...]
# The harness image is the `base-catalog` stage of images/Dockerfile under the
# tag of the workflow; it needs bash and `nsenter`. The shell on the host gets
# the PATH and the HOME of root there: the PATH of the image has /opt/env/bin
# first, where the catalog puts its programs.
set -euo pipefail
export LC_ALL=C

if [[ $# -eq 0 ]]; then
  echo "usage: $0 <command> [args...]" >&2
  exit 2
fi
readonly image="inflexa-base-catalog:base-catalog"
workspace="$(pwd)"
readonly workspace

# The inner shell runs on the host: `$1` is the repository, the rest is the
# command. The clean environment comes before `nsenter`: after it, the next
# program would be looked up on the PATH of the image, and `/opt/env/bin` of
# the host is first there.
docker run --rm --privileged --pid=host \
  --env "OUTER=cd \"\$1\" && shift && exec \"\$@\"" \
  "${image}" bash -euo pipefail -c '
    env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C \
      nsenter --mount=/proc/1/ns/mnt -- bash -euo pipefail -c "${OUTER}" harness "$@"
  ' bash "$workspace" "$@"
