#!/bin/bash
set -euo pipefail
echo "jobs: ${CPU_COUNT}"
mkdir started
targets="$(seq 1 "${CPU_COUNT}" | tr '\n' ' ')"
export targets
make -f "${RECIPE_DIR}/Makefile"
mkdir -p "${PREFIX}/share/jobs"
touch "${PREFIX}/share/jobs/done"
