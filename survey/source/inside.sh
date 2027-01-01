#!/bin/bash
# inside.sh build|install|load: one step of `trial.py`, in a container. ${SPEC} is the package, and /work its folder.
set -euo pipefail
export HOME=/work/home PIP_DISABLE_PIP_VERSION_CHECK=1 PIP_NO_INPUT=1 PIP_CACHE_DIR=/work/cache
mkdir -p "${HOME}"
venv=/work/venv/bin/python
# The base has no pip. pip and not uv, because only pip takes the packages of our base as installed.
if [ "$1" != load ]; then
  [ -d /work/pip ] || uv pip install --quiet --no-cache --python /opt/env/bin/python --target /work/pip pip==26.3.1
  export PYTHONPATH=/work/pip
fi
case "$1" in
build)
  name="${SPEC%%==*}"
  # Only this package comes from its source. Its build gets what it asks for from PyPI, in an environment of its own.
  /opt/env/bin/python -m pip wheel -v --no-deps --no-binary "${name}" --wheel-dir /work/dist "${SPEC}"
  ls /work/dist ;;
install)
  # `$2` is `base` or `free`: with each version of our base, or with permission to move them.
  rm -rf /work/venv
  /opt/env/bin/python -m venv --system-site-packages --without-pip /work/venv
  /opt/env/bin/python -m pip list --format=freeze >/work/base.txt
  # A local version, for example `2.15.0+cpu`, is no constraint that pip takes.
  sed -E '/ @ /d; s/\+[^ ]*$//' /work/base.txt >/work/constraints.txt
  what=("${SPEC}")
  [ ! -d /work/dist ] || what=(/work/dist/*.whl)
  limit=()
  [ "$2" = free ] || limit=(-c /work/constraints.txt)
  "${venv}" -m pip install --prefer-binary --report /work/report.json "${limit[@]}" "${what[@]}"
  mkdir -p /work/uses
  "${venv}" /survey/modules.py "${SPEC%%[=[]*}" /work/uses ;;
load)
  "${venv}" -I /survey/source/load.py ;;
esac
