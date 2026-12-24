# container-images Specification

## Purpose
Defines the barebone `ghcr.io/inflexa-ai/runtime` image, the `ghcr.io/inflexa-ai/provisioner` image built from it, the checks that CI runs on each image for `linux/amd64` and `linux/arm64`, and their digest-pinned publication with SBOMs and attestations.

## Requirements

### Requirement: Barebone runtime image without compilers
The `runtime` image SHALL start from a digest-pinned `debian:trixie-slim` and add only `ca-certificates`, the user `sandbox` (uid and gid `1000`), the empty mount points `/opt/env` and `/opt/tools`, and the `inflexa-pkg` release binary pinned by its SHA-256 digest. It SHALL contain no compiler, and its compressed size SHALL be under 100,000,000 bytes on each architecture.

#### Scenario: runtime image is under 100 MB
- **WHEN** CI sums the gzip-compressed sizes of the layers of the `runtime` platform image of each architecture, before the push and again from the pushed platform manifest
- **THEN** the sum is under 100,000,000 bytes, and the job summary gives that size and the size without compression

#### Scenario: inflexa-pkg binary is at most 60 MB
- **WHEN** CI reads the size of `/usr/local/bin/inflexa-pkg` in the `runtime` image of each architecture
- **THEN** the size is at most 60,000,000 bytes

#### Scenario: runtime contains zero compilers
- **WHEN** CI searches the `runtime` image for an executable named `gcc`, `g++`, `gfortran`, `cc`, `c++`, `cpp`, `c89`, `c99`, `make`, or `gmake`, also with a target prefix or a version suffix, on `PATH` and in the full file system
- **THEN** the search finds none

#### Scenario: runtime has empty mount points
- **WHEN** CI lists `/opt/env` and `/opt/tools` in the `runtime` image
- **THEN** both are directories without entries

### Requirement: Runtime user and environment contract
The `runtime` image SHALL run as `1000:1000` with `HOME=/home/sandbox` (mode `1777`, owner `1000`). Its environment SHALL be exactly the `runtime` contract of `ARCHITECTURE.md`: `PATH=/opt/env/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin`, `R_LIBS_SITE=/opt/env/lib/R/library`, `HOME`, `RGL_USE_NULL=TRUE`, and `NUMBA_CPU_NAME=generic` on `arm64` only, without `LD_LIBRARY_PATH` or `PYTHONPATH`.

#### Scenario: runtime runs as uid 1000 with HOME mode 1777
- **WHEN** CI runs `id` and a `stat` of `HOME` in the `runtime` image with no `--user` option
- **THEN** the uid and the gid are `1000`, and `HOME` is `/home/sandbox` with mode `1777` and owner `1000`

#### Scenario: runtime environment equals the contract
- **WHEN** CI reads the environment of the `runtime` image config on each architecture
- **THEN** it holds exactly `PATH`, `R_LIBS_SITE`, `HOME`, and `RGL_USE_NULL` of the contract, plus `NUMBA_CPU_NAME=generic` on `arm64` only

### Requirement: Runtime materializes and checks a prefix offline
The `runtime` image SHALL run `inflexa-pkg materialize` and `inflexa-pkg load-check` with no network, all Linux capabilities dropped, and uid `1000`, when the lockfile, the filled `pkg-cache/`, and the prefix are on one mount, and also when `pkg-cache/` is on another read-only mount and `materialize` links the prefix in symlink mode. `inflexa-pkg --version` SHALL print the version of the release tag that `images/Dockerfile` pins.

#### Scenario: runtime runs inflexa-pkg materialize and load-check offline
- **WHEN** CI runs the `runtime` image with a literal `docker run --network none` and `--cap-drop ALL` on the fixture lockfile of `images/smoke/` and its filled `pkg-cache/`, mounted at `/opt`
- **THEN** `inflexa-pkg --version` prints the version of the pinned release tag, `inflexa-pkg materialize --prefix /opt/env` exits `0`, `inflexa-pkg load-check --prefix /opt/env` exits `0`, and after CI removes `libonig.so.5` from the prefix, `load-check` exits `1` and names `libonig.so.5`

#### Scenario: runtime checks a symlink-mode prefix with --pkg-cache offline
- **WHEN** CI runs the `runtime` image with `--network none` and `--cap-drop ALL`, with the filled `pkg-cache/` of the fixture on a read-only mount and `/opt/env` on another mount
- **THEN** `inflexa-pkg materialize --prefix /opt/env` exits `0` in symlink mode, `inflexa-pkg load-check --prefix /opt/env --pkg-cache <cache>` exits `0`, and `inflexa-pkg load-check --prefix /opt/env` without `--pkg-cache` exits `1` and names a symlink that escapes the prefix

### Requirement: Provisioner image built from runtime with a pinned toolchain
The `provisioner` image SHALL be built from the `runtime` image of the same commit. It SHALL add the `build` environment of `pixi.lock` at `/opt/build`, `inflexa-r-recipes`, and `r-lock.json` of the same commit at `/usr/local/share/inflexa/r-lock.json`. It SHALL run as `1000:1000` with `PATH=/opt/env/bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin` and the other `runtime` variables.

#### Scenario: provisioner is built from runtime
- **WHEN** CI compares the layer lists of the `provisioner` and `runtime` images of one build
- **THEN** the `provisioner` list starts with the full `runtime` list

#### Scenario: provisioner toolchain is pinned to base.lock
- **WHEN** CI reads the `conda-meta` records of `/opt/build` in the `provisioner` image
- **THEN** each record equals a package of the `build` environment of `pixi.lock` for the platform of the image, each package that `default` also locks has the same file name in `default`, and `/opt/build/bin` holds no `python` and no `R`

#### Scenario: provisioner compiles C, C++, and Fortran without capabilities
- **WHEN** CI runs the `provisioner` image as uid `1000` with `--network none` and `--cap-drop ALL`
- **THEN** `gcc`, `g++`, and `gfortran` compile a program that runs, and `cmake`, `make`, `git`, `uv`, `rattler-build`, and `inflexa-r-recipes` print their version

### Requirement: Provisioner works through an HTTP proxy without capabilities
The `provisioner` image SHALL reach package sources only through the standard `HTTP_PROXY` and `HTTPS_PROXY` variables, as uid `1000` with all Linux capabilities dropped, with no `CAP_NET_ADMIN` and no `nftables`.

#### Scenario: provisioner works under HTTP_PROXY with all capabilities dropped
- **WHEN** CI runs the `provisioner` image with `--cap-drop ALL` on a Docker network without egress, where only a forward proxy reaches the internet, with `HTTP_PROXY` and `HTTPS_PROXY` set to the proxy
- **THEN** the effective capability set is empty, and `inflexa-pkg solve`, `inflexa-r-recipes generate --cran`, `uv pip compile`, `git ls-remote`, and `rattler-build generate-recipe pypi` succeed

#### Scenario: provisioner without the proxy has no egress
- **WHEN** CI runs `inflexa-pkg solve` in the same `provisioner` container setup without `HTTP_PROXY` and `HTTPS_PROXY`
- **THEN** `inflexa-pkg solve` fails with a network error

### Requirement: CI checks both images on each architecture
GitHub Actions SHALL build the `runtime` and `provisioner` images natively on `linux/amd64` and `linux/arm64` GitHub-hosted runners and run each scenario of the `runtime` and `provisioner` requirements of this capability on each pull request, on each push to `main`, and on `workflow_dispatch`, with read-only repository permissions.

#### Scenario: A pull request builds and checks both images without publication
- **WHEN** a pull request targets `main`
- **THEN** CI builds and checks both images on both architectures, and no job of the run has a write permission to packages or attestations or pushes an image

### Requirement: Digest-pinned multi-arch publication with SBOMs and attestations
On a push to `main` and on `workflow_dispatch` from `main` only, CI SHALL push the checked images to `ghcr.io/inflexa-ai/runtime` and `ghcr.io/inflexa-ai/provisioner`, make a `linux/amd64` and `linux/arm64` manifest list for each, and give each platform digest a CycloneDX SBOM attestation and a Sigstore build provenance attestation, and each manifest list a provenance attestation.

#### Scenario: A push to main publishes the checked images
- **WHEN** a commit lands on `main`, or a maintainer dispatches the workflow on `main`
- **THEN** CI pushes the images with the image IDs that the checks used as `:<commit sha>-<arch>`, tags each manifest list `:<commit sha>`, moves `:latest` to it only when the commit is still the head of `main`, writes each digest into the job summary, and writes the SBOM and the provenance attestations to the attestation store of GitHub

#### Scenario: A published provisioner that diverges from the published runtime fails the publication
- **WHEN** the layer digests of the pushed `provisioner` platform manifest do not start with the full layer digest list of the pushed `runtime` platform manifest of the same architecture
- **THEN** the publication fails before it makes the manifest lists

#### Scenario: A dispatch from another branch publishes nothing
- **WHEN** a maintainer dispatches the workflow on a branch other than `main`
- **THEN** CI builds and checks the images and pushes no image

### Requirement: Runtime apt source pinned to a snapshot
The `runtime` image SHALL install `ca-certificates` from one timestamp of `snapshot.debian.org`, set once in the Dockerfile (`ARG APT_SNAPSHOT`), with `Check-Valid-Until: no` in each apt source. `images/check-pins.sh` SHALL fail when an instruction of the Dockerfile names a live Debian mirror, or when a `RUN` that calls `apt` or `apt-get` does not name `snapshot.debian.org`. CI SHALL check the apt source file of each built `runtime` image.

#### Scenario: runtime apt source is one snapshot
- **WHEN** CI reads each apt source file (`/etc/apt/sources.list` and `/etc/apt/sources.list.d/*`) in the `runtime` image of each architecture
- **THEN** no one-line `deb` or `deb-src` entry exists, each `URIs:` line is a `http://snapshot.debian.org/archive/` URI with the same timestamp, and each source has `Check-Valid-Until: no`, the `Signed-By` keyring of the base image, and no `Trusted:` line

#### Scenario: a live Debian mirror fails the pin check
- **WHEN** an instruction of the Dockerfile names a host of `debian.org` other than `snapshot.debian.org`
- **THEN** `images/check-pins.sh` exits `1` and names the host

#### Scenario: apt without a snapshot source fails the pin check
- **WHEN** a `RUN` of the Dockerfile calls `apt` or `apt-get` and does not name `snapshot.debian.org`
- **THEN** `images/check-pins.sh` exits `1`

### Requirement: Builder stage of the base catalog image
`images/Dockerfile` SHALL define the `base-catalog` stage from the `runtime` stage of the same build, with the `pixi` binary of the `fetch` stage and `squashfs-tools`, `curl`, `unzip`, `python3`, and `python3-yaml` from the apt source of the `runtime` image (one snapshot of `snapshot.debian.org`). The stage SHALL assert that the apt source is the snapshot before it installs. `.github/workflows/images.yml` SHALL publish the `runtime` and `provisioner` images and never the `base-catalog` stage.

#### Scenario: The builder stage passes the pin check and builds
- **WHEN** `images/check-pins.sh images/Dockerfile` runs and `docker build --file images/Dockerfile --target base-catalog .` runs
- **THEN** the check exits `0`, and the stage has `mksquashfs`, `pixi`, `curl`, `unzip`, `python3` with `yaml`, and the `inflexa-pkg` of the `runtime` stage

#### Scenario: An apt source that is not the snapshot stops the builder stage
- **WHEN** the apt source of the `runtime` stage does not name `snapshot.debian.org`
- **THEN** `docker build --target base-catalog` fails at the assertion of the stage

### Requirement: Runtime solves a project with a JSON result
The `runtime` image SHALL run `inflexa-pkg solve --json` and print one JSON document with the result on stdout.

#### Scenario: runtime solves the fixture project with --json
- **WHEN** CI runs `inflexa-pkg solve --json` in the `runtime` image with network, as uid `1000` with `--cap-drop ALL`, on the fixture lockfile of `images/smoke/` and a project that adds `lz4-c`, which the fixture lockfile does not hold
- **THEN** `solve` exits `0`, stdout is one JSON document with `outcome` `solved`, and the solved lockfile holds `lz4-c`

### Requirement: Runtime holds the accepted failures of the checks
The `runtime` image SHALL hold `check-exceptions.toml` of the same commit at `/usr/local/share/inflexa/check-exceptions.toml`, readable for each user. `inflexa-pkg install check` SHALL read it there when `--exceptions` is absent.

#### Scenario: The files of the images are the ones of the commit
- **WHEN** CI compares the two files of the images with the repository
- **THEN** `check-exceptions.toml` of `runtime` and `r-lock.json` of `provisioner` have the same bytes as in the repository
