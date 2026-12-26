#!/bin/bash
set -euo pipefail
mkdir -p "${PREFIX}/share/order"
make -f "${RECIPE_DIR}/Makefile"
