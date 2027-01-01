#!/usr/bin/env bash
# The two images of the base with the inflexa-pkg of this checkout and not the one of the release.
set -euo pipefail
cargo build --locked --release -p inflexa-pkg
mkdir -p context && cp target/release/inflexa-pkg context/
for image in runtime:runtime-base base-catalog:base-catalog; do
  docker build --quiet --file images/Dockerfile --target "${image#*:}" --tag "released:${image%%:*}" .
  printf 'FROM released:%s\nCOPY --chmod=0755 inflexa-pkg /usr/local/bin/\n' "${image%%:*}" |
    docker build --quiet --tag "inflexa-${image%%:*}:base-catalog" --file - context
  docker run --rm --entrypoint sha256sum "inflexa-${image%%:*}:base-catalog" /usr/local/bin/inflexa-pkg
done
sha256sum context/inflexa-pkg
