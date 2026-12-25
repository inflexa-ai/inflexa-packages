#!/usr/bin/env bash
# Starts an empty registry on localhost, and waits for it.
#   images/local-registry.sh <container name> <port>
set -euo pipefail

docker run --detach --rm --name "$1" --publish "127.0.0.1:$2:5000" \
  registry:2.8.3@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373 >/dev/null
curl --silent --fail --retry 20 --retry-delay 1 --retry-all-errors --output /dev/null "http://localhost:$2/v2/"
