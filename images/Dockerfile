# Build context: the repository root.
#   docker build -f images/Dockerfile --target runtime .
#   docker build -f images/Dockerfile --target provisioner .
# The provisioner target starts FROM the runtime stage of the same build, so
# its layers start with the exact layers of the runtime image.

ARG TARGETARCH

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS base

FROM base AS fetch-amd64
ADD --checksum=sha256:bd7869de96ddf640f955cacde9aca24299364d3cfd9029feef222d9ae267220a \
    https://github.com/inflexa-ai/inflexa-packages/releases/download/inflexa-pkg-v0.3.0/inflexa-pkg-linux-amd64 /fetch/inflexa-pkg
ADD --checksum=sha256:7aed9ee27a0570cd53b7d59d213a303fbe0a61b879928393ce394951bae4b1c7 \
    https://github.com/prefix-dev/pixi/releases/download/v0.86.0/pixi-x86_64-unknown-linux-musl /fetch/pixi

FROM base AS fetch-arm64
ADD --checksum=sha256:c68634a2b85fcbdd4377cf9643ee6988e79c74c6801b2cec59039f2cf21e523b \
    https://github.com/inflexa-ai/inflexa-packages/releases/download/inflexa-pkg-v0.3.0/inflexa-pkg-linux-arm64 /fetch/inflexa-pkg
ADD --checksum=sha256:65cd4fd19239ca084d44cf00fbc2c9e49e84ef17dacd2276340bac220789f940 \
    https://github.com/prefix-dev/pixi/releases/download/v0.86.0/pixi-aarch64-unknown-linux-musl /fetch/pixi

FROM fetch-${TARGETARCH} AS fetch

FROM base AS runtime-common
# Plain http: the base image has no CA bundle yet, and apt checks the signature
# of each Release file with the keyring of the base image.
ARG APT_SNAPSHOT=20261123T000000Z
RUN set -eux; \
    printf '%s\n' \
      'Types: deb' \
      "URIs: http://snapshot.debian.org/archive/debian/${APT_SNAPSHOT}" \
      'Suites: trixie trixie-updates' \
      'Components: main' \
      'Check-Valid-Until: no' \
      'Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp' \
      '' \
      'Types: deb' \
      "URIs: http://snapshot.debian.org/archive/debian-security/${APT_SNAPSHOT}" \
      'Suites: trixie-security' \
      'Components: main' \
      'Check-Valid-Until: no' \
      'Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp' \
      > /etc/apt/sources.list.d/debian.sources; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates; \
    rm -rf /var/lib/apt/lists/*; \
    groupadd --gid 1000 sandbox; \
    useradd --uid 1000 --gid 1000 --home-dir /home/sandbox --no-create-home --shell /bin/bash sandbox; \
    install -d -m 1777 -o 1000 -g 1000 /home/sandbox; \
    install -d -m 0755 /opt/env /opt/tools /usr/local/share/inflexa
COPY --from=fetch --chmod=0755 /fetch/inflexa-pkg /usr/local/bin/inflexa-pkg
COPY --chmod=0644 check-exceptions.toml images/SOURCES.txt /usr/local/share/inflexa/
ENV PATH=/opt/env/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin \
    R_LIBS_SITE=/opt/env/lib/R/library \
    HOME=/home/sandbox \
    RGL_USE_NULL=TRUE
WORKDIR /home/sandbox
USER 1000:1000

FROM runtime-common AS runtime-amd64

FROM runtime-common AS runtime-arm64
ENV NUMBA_CPU_NAME=generic

FROM runtime-${TARGETARCH} AS runtime
LABEL org.opencontainers.image.source=https://github.com/inflexa-ai/inflexa-packages \
      org.opencontainers.image.description="Barebone Inflexa runtime: /opt/env contract and inflexa-pkg, no compilers"

FROM runtime AS toolchain
USER 0:0
COPY --from=fetch --chmod=0755 /fetch/pixi /usr/local/bin/pixi
COPY pixi.toml pixi.lock /src/
RUN set -eux; \
    PIXI_CACHE_DIR=/tmp/pixi-cache pixi install --manifest-path /src/pixi.toml --frozen --environment build; \
    inflexa-pkg materialize --lock /src/pixi.lock --env build --prefix /opt/build --pkg-cache /tmp/pixi-cache/pkgs
# Some packages call `ar` and `ranlib` without the triplet. The package `binutils` would also bring
# `ld`, `nm`, `strip`, and other names that a configure script of the catalog can find.
RUN set -eux; \
    cd /opt/build/bin; \
    for tool in ar ranlib; do ln -s "$(ls -- *-conda-linux-gnu-"${tool}")" "${tool}"; done
COPY images/conda-info.sh images/isl-LICENSE /src/
RUN /src/conda-info.sh /opt/build /tmp/pixi-cache/pkgs /opt/conda-info

# The input of images/source-bundle.sh.
FROM scratch AS conda-recipes
COPY --from=toolchain /opt/conda-info/recipes /

FROM rust:slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS r-recipes
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --locked --release -p inflexa-r-recipes

# Builder of the SquashFS base catalog image (scripts/base-catalog/build.sh):
# the runtime image, the pinned `pixi`, and the tools that fill `pkg-cache/`
# and pack the image. The apt source of the runtime image is one snapshot of
# snapshot.debian.org, thus these tools are pinned too.
FROM runtime AS base-catalog
USER 0:0
COPY --from=fetch --chmod=0755 /fetch/pixi /usr/local/bin/pixi
RUN set -eux; \
    grep -q '^URIs: http://snapshot.debian.org/archive/debian/' /etc/apt/sources.list.d/debian.sources; \
    apt-get update; \
    apt-get install -y --no-install-recommends squashfs-tools curl unzip python3 python3-yaml; \
    rm -rf /var/lib/apt/lists/*

FROM runtime AS provisioner
COPY --from=toolchain /opt/build /opt/build
COPY --from=toolchain /opt/conda-info/licenses /usr/local/share/licenses/conda
COPY --from=r-recipes /src/target/release/inflexa-r-recipes /usr/local/bin/inflexa-r-recipes
COPY --chmod=0644 r-lock.json /usr/local/share/inflexa/r-lock.json
ENV PATH=/opt/env/bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin
LABEL org.opencontainers.image.description="Inflexa provisioner: runtime plus the pinned conda build toolchain, rattler-build, uv, and inflexa-r-recipes"
