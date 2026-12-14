# Design

## Context

- `inflexa-pkg` v0.1.0 is a static release binary (42.5 MB on `linux-arm64`). The release assets have SHA-256 digests on the GitHub release `inflexa-pkg-v0.1.0`.
- `materialize` reads a filled `pkg-cache/` (`<name>-<version>-<build>/` directories, and unpacked wheel directories). No tool of this repository fills it. The `pkgs/` directory of the pixi cache has this layout, and `materialize` v0.1.0 accepts it (probe: pixi 0.86.0).
- `pixi.lock` `default` already holds `gcc_impl`, `gxx_impl`, `gfortran_impl` 16.2.0, `binutils_impl`, `make`, and `sysroot` 2.28, as run dependencies of `conda-forge` `r-base`.
- `inflexa-r-recipes` runs the `git` command for `[[git]]` sources (`crates/inflexa-r-recipes/src/fetch.rs`), thus the `provisioner` needs `git`.
- `inflexa-pkg` and `inflexa-r-recipes` use `reqwest` 0.13 with `rustls` and do not disable the environment proxy. A probe shows that `inflexa-pkg solve`, `uv pip compile`, and `git ls-remote` work through `HTTPS_PROXY` from an `--internal` Docker network, as uid `1000` with all capabilities dropped, and that `solve` fails without the proxy.
- `debian:trixie-slim` is about 84 MB (`amd64`) to 100 MB (`arm64`) without compression, and about 30 MB compressed.

## Goals / Non-Goals

**Goals:**

- One Dockerfile that builds `runtime` and `provisioner` for `linux/amd64` and `linux/arm64`.
- CI that builds and checks both images on each pull request, natively on each architecture.
- Publication of the checked images from `main` only, with a manifest list, a CycloneDX SBOM, and a Sigstore provenance attestation.

**Non-Goals:**

- The real catalog in an image, the R2 channel, and the real-catalog gate (#7). The SquashFS image (#9). The `sandbox` image (inflexa-ai/inflexa#1025).
- A change to `inflexa-pkg`. The images use the v0.1.0 release as it is.
- Compiler activation (`CC`, `CXX`, `FC`, `CONDA_PREFIX`) for a build. The caller of a build sets them for its target prefix (the `Makeconf` trap of `ARCHITECTURE.md`).

## Decisions

### 1. One Dockerfile, two targets

`images/Dockerfile` has the targets `runtime` and `provisioner`. The `provisioner` stage starts `FROM runtime`, the stage of the same build. Thus the `provisioner` layers start with the exact layers of the `runtime` image of the same commit, and the check `provisioner is built from runtime` compares the two layer lists.

Alternative: a second Dockerfile with `FROM ghcr.io/inflexa-ai/runtime@sha256:<digest>`. The digest is known only after a push, and a pull request does not push. Thus that design needs a different `FROM` on a pull request, or a local registry, and a pull request cannot check the image that `main` publishes. The issue asks for `FROM runtime`, and the layer check proves it.

### 2. Pins

- The base images are pinned by the digest of their manifest list: `debian:trixie-slim` and `rust:slim-trixie`.
- The release binaries are pinned with `ADD --checksum=sha256:<digest>`, in one stage for each architecture (`fetch-amd64`, `fetch-arm64`). BuildKit refuses a download with a different digest. The binaries are `inflexa-pkg` v0.1.0 and `pixi` v0.86.0 (the version of `ci.yml`). The checks take `pixi` from the `fetch` stage too, thus the workflow has no second, unverified `pixi`.
- `NUMBA_CPU_NAME=generic` is set only in the `runtime-arm64` stage. `FROM runtime-${TARGETARCH}` selects the stage.
- `ca-certificates` comes from the Debian archive at build time, without a version pin. Its version is in the SBOM of each image.

### 3. The `build` environment in `pixi.toml`

`[feature.build]` adds `gcc`, `gxx`, `gfortran`, `cmake`, `make`, `git`, `rattler-build`, and `uv` from `conda-forge`. The environment is `build = { features = ["build"], no-default-feature = true, solve-group = "default" }`, and `default` joins the solve group `default`. pixi solves the group together, thus each package that `build` shares with `default` (the compiler packages, `libgcc`, `libstdcxx`, `libgfortran`, `sysroot`) has the same build in both environments. A probe shows that `pixi lock` adds only the lines of `build`, and `default` and `tools` do not change.

`inflexa-catalog check-lock` already applies the `conda-forge`-only URL allowlist to each environment that is not `tools`, thus `build` needs no change of the checker.

Alternative: download the tools as release binaries. The compilers then do not come from `pixi.lock`, and the issue asks for compilers pinned to the base lock.

### 4. The `provisioner` toolchain at `/opt/build`

A builder stage `FROM runtime` (as root) runs `pixi install --frozen -e build` to fill a pixi cache, then `inflexa-pkg materialize --lock pixi.lock --env build --prefix /opt/build --pkg-cache <pixi cache>/pkgs`. The final stage copies `/opt/build`. The toolchain is thus assembled by the same tool and the same lock as each other prefix of the system.

`inflexa-r-recipes` is built in a `rust:slim-trixie` stage with `cargo build --locked --release -p inflexa-r-recipes`. The binary links glibc 2.41 of trixie, the same glibc as `runtime`.

`PATH` of `provisioner` is `/opt/env/bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin`. `/opt/env/bin` stays first, so the Python and R of the contract win. `/opt/build/bin` is before the system directories, so the pinned `make` and `git` win. `/opt/build` holds no `python` and no `R`, and a check makes sure of it.

### 5. The checks

The checks are shell scripts that the workflow runs on each architecture and that a developer can run on a local Docker:

- `images/check-runtime.sh <runtime image>`: size, compilers, user, environment, mount points, and the offline `materialize` and `load-check` run.
- `images/check-provisioner.sh <provisioner image> <runtime image>`: the layer check, the user and `PATH`, the toolchain pin and the compile runs, and the proxy run.

The compressed size is the sum of the sizes of the layers of the platform image after gzip compression. The check reads the layers from `docker save`, which gives plain or gzip layers by the image store of the daemon, and compresses each plain layer with zlib gzip at the default level. `docker push` compresses with Go `compress/gzip`, thus the sum of the check estimates the pushed size, and W8 checks the exact pushed size. The size without compression is the sum of the plain layer sizes. The limit is 100,000,000 bytes. After the push, `publish` reads the layer sizes of the pushed `runtime` platform manifest and applies the same limit to them.

The offline run puts the fixture lock, the filled `pkg-cache/`, and the empty prefix on one mount at `/opt`, and materializes into `/opt/env`, the path of the contract. The fixture (`images/smoke/pixi.toml`) holds `python` 3.12, `pyyaml` (a C extension), `jq` (a CLI that links `libonig`), and `less` and `xorg-libx11`, which `zstdless` and `wish` of the Python dependencies run or link. Then a negative run removes `libonig.so.5` from the prefix and makes sure that `load-check` exits `1` and names the SONAME.

The proxy run starts `tinyproxy` in a container of the `runtime` image as root, on the default network and on an `--internal` network. The proxy admits only the clients of the subnet that Docker gives the internal network. The `provisioner` container is on the `--internal` network only, with `--cap-drop ALL`, `--security-opt no-new-privileges`, and uid `1000`. It runs `inflexa-pkg solve`, `inflexa-r-recipes generate --cran`, `uv pip compile`, `git ls-remote`, and `rattler-build generate-recipe pypi` through the proxy. A control run of `inflexa-pkg solve` without the proxy must fail.

### 6. The workflow

`.github/workflows/images.yml` has the jobs `build`, `push`, `sbom`, `attest`, and `manifest`:

- `build` (matrix `amd64` on `ubuntu-24.04`, `arm64` on `ubuntu-24.04-arm`, `permissions: contents: read`): test the check tools, build both targets with `docker build` (`--iidfile` writes each image ID), run both checks, compare the tagged image IDs with the built IDs, and save both images with `docker save`. Only a publication event uploads the save as one artifact.
- `publish` (the jobs `push`, `sbom`, `attest`, and `manifest`, `needs: build`, only on `push` to `main` and on `workflow_dispatch` from `refs/heads/main`, `permissions`: `packages: write` for `push` and `manifest`, `packages: read` for `sbom`, and `id-token: write` and `attestations: write` for `attest` and `manifest`): load the tested images, push one tag for each architecture (`<sha>-amd64`, `<sha>-arm64`), make a CycloneDX SBOM of each pushed digest with `anchore/sbom-action` (syft pinned) in `sbom`, which gives the SBOM to `attest` as an artifact, attest the SBOM and the build provenance of each digest with `actions/attest` (the attestations stay in the attestation store of GitHub: GHCR has no referrers API, and a push to the registry adds a `sha256-<digest>` tag for each subject), then make the manifest list `:<sha>` with `docker buildx imagetools create`, and move `:latest` to it only when the commit is still the head of `main` (`git ls-remote`), attest the provenance of the manifest list, and write each digest into the job summary.

The images that `publish` pushes are the images that `build` checked: the same image ID, from the artifact. A pull request runs `build` without the upload and never runs `publish`, and the `build` job has no write permission.

Alternative: build and push in one job with a step condition. Then the code of a pull request runs in a job that holds `packages: write`. The split makes "never on `pull_request`" a property of the job.

## Risks / Trade-offs

- [`load-check` refuses a symlink-mode prefix] → The offline check uses the hardlink mode (one mount). Finding F1 of the lane report goes to a follow-up issue.
- [`load-check` gives CLI findings for a clean `r-base` environment] → The fixture has no `r-base`. Finding F2 of the lane report goes to a follow-up issue, because the real-catalog gate (#7) meets it.
- [The `provisioner` image is large: `/opt/build` is about 1.4 GB without compression] → No limit applies to `provisioner`. The compilers are the content that the issue asks for.
- [`apt-get install ca-certificates` is not reproducible] → The SBOM of each digest records the version. A rebuild can give a different digest, and consumers pin a digest.
- [The packages of GHCR are private after the first push] → A maintainer makes them public once. The PR notes say so.
- [Publication on each push to `main`] → Each publication has new digests. Consumers pin a digest, thus a new digest changes nothing for them until they move the pin.
- [The solve group couples all of `build` to `default`, not only the compilers] → Each shared record (also `openssl`, `libcurl`, `krb5`, `perl`, `icu`) follows the joint solve. A later update of `default` can wait for a release of `git`, `cmake`, `uv`, or `rattler-build`. This is accepted: one solve is the price of the equal compiler runtime libraries.
- [`:latest` can stay on an older commit] → `manifest` reads the head of `main`, then moves `:latest` a few seconds later. A push to `main` in that window leaves `:latest` on the older commit until the newer run publishes. Only `:latest` is affected, and it is for persons only.
- [A failed W6 or W8 leaves `:<sha>-<arch>`] → The checks of the pushed manifests run after the push. A failure stops the run before the manifest lists, thus no `:<sha>` and no `:latest` name the image.
- [The size check of `push` reads the classic image store of the runners] → The hosted runners have the classic store today: `docker push` then sends gzip layers, and the pushed manifest gives their sizes. A containerd store can push other layer media types. Then W8 fails, and the publication stops before the manifest lists.
- [Publication depends on external services] → The checks use the Debian archive (`tinyproxy`), `conda.anaconda.org`, CRAN, PyPI, and GitHub. An outage stops a publication from `main`. A dispatch from `main` runs it again.

## Responsibility map

Each row is one rule that the change keeps, the code that enforces it, and the test that shows it. Line numbers are those of the first commit of the change. A review finding names the rule that it breaks.

### Rules of `runtime`

| Rule | Code | Test | Findings |
| --- | --- | --- | --- |
| R1. Each image that the Dockerfile reads (`# syntax=`, `FROM`, `COPY --from=`, `RUN --mount=...,from=`) and that is not a stage is pinned by a digest, and each `ADD` has a whole `--checksum=sha256:<64 hex>` flag before its first source. A local file goes in with `COPY`. The check finds mistakes in our reviewed Dockerfile. It reads the plain instruction forms that the Dockerfile uses and refuses a heredoc and a line whose first word is not an instruction. It does not resist a hostile Dockerfile (user, 2026-12-14: our own build input is not attacker input). A download inside `RUN` is out of reach of the check. The `RUN` downloads of the Dockerfile are `apt-get` (version not pinned, Risks), `pixi install --frozen` (`pixi.lock`), and `cargo build --locked` (`Cargo.lock`). | `images/Dockerfile:9`, `:12-21`, `:60` | `images/check-pins.sh`, step `Pins of the Dockerfile` of `images.yml`, `images/test-check-tools.sh` | S1, K14, K23, K31, S6, S7, K36, K37, K38, K39, K41, K42, S9, S10, S11, K46, K47, K48 (rejected), K51, S13 |
| R2. The compressed size of each `runtime` platform image (the sum of its gzip layer sizes, decision 5) is under 100,000,000 bytes. The check also prints the size without compression, and the workflow writes both sizes into the job summary. | `images/Dockerfile:24-40`, `images/layer-sizes.py` | `check-runtime.sh` `runtime image is under 100 MB`, `images/test-check-tools.sh` | C250 Q1, K20 (a zstd layer is an error), K31, K34, K40, K50, K52 |
| R9. The `inflexa-pkg` binary in `runtime` is at most 60,000,000 bytes. | `images/Dockerfile:11-21` (the pinned release) | `check-runtime.sh` `inflexa-pkg binary is at most 60 MB` | C250 Q1 |
| R3. `runtime` has no compiler: no executable named `gcc`, `g++`, `gfortran`, `cc`, `c++`, `cpp`, `c89`, `c99`, `make`, or `gmake`, also with a target prefix or a version suffix, anywhere in the image, and none on `PATH`. | `images/Dockerfile:24-34` (only `ca-certificates` from apt) | `check-runtime.sh` `runtime contains zero compilers` | |
| R4. The image user is `1000:1000`. `HOME=/home/sandbox` is a directory with mode `1777` and owner `1000`. | `images/Dockerfile:30-32`, `:40` | `check-runtime.sh` `runtime runs as uid 1000 with HOME mode 1777` | |
| R5. The environment of the image config is exactly the contract of `ARCHITECTURE.md`: `PATH`, `R_LIBS_SITE`, `HOME`, `RGL_USE_NULL`, and `NUMBA_CPU_NAME=generic` on `arm64` only. No `LD_LIBRARY_PATH` and no `PYTHONPATH`. | `images/Dockerfile:35-38`, `:44-45`, `:47` | `check-runtime.sh` `runtime environment equals the contract` | |
| R6. `/opt/env` and `/opt/tools` exist and are empty. | `images/Dockerfile:33` | `check-runtime.sh` `runtime has empty mount points` | |
| R7. `inflexa-pkg` on `PATH` is v0.1.0. | `images/Dockerfile:12`, `:18`, `:34` | `check-runtime.sh` `runtime runs inflexa-pkg materialize and load-check offline` (prints the version first) | |
| R8. With a literal `docker run --network none`, all capabilities dropped, and uid `1000`, `materialize` assembles the fixture into `/opt/env` and `load-check` passes. When a library is absent, `load-check` exits `1` and names its SONAME. | `images/smoke/pixi.toml`, `images/check-runtime.sh:132` | `check-runtime.sh` `runtime runs inflexa-pkg materialize and load-check offline` | |

### Rules of `provisioner`

| Rule | Code | Test | Findings |
| --- | --- | --- | --- |
| P1. The `provisioner` layers start with the exact layer list of `runtime` of the same build. | `images/Dockerfile:52`, `:66` | `check-provisioner.sh` `provisioner is built from runtime` | |
| P2. The image user is `1000:1000`, and `PATH` is the `provisioner` `PATH` of decision 4. The other variables of R5 are the same as in `runtime`. | `images/Dockerfile:66-69` | `check-provisioner.sh` `provisioner environment and user` | |
| P3. Each conda package of `/opt/build` that `default` also locks has the same file name in `pixi.lock` `default` for the platform of the image. `/opt/build` holds the `build` environment of `pixi.lock`, and no `python` or `R`. | `pixi.toml` `[feature.build.dependencies]` and `[environments]`, `images/Dockerfile:52-58`, `:67` | `check-provisioner.sh` `provisioner toolchain is pinned to base.lock` | K3 |
| P4. As uid `1000`, with all capabilities dropped and no network, `gcc`, `g++`, and `gfortran` compile and run a program, and `cmake`, `make`, `git`, `uv`, `rattler-build`, and `inflexa-r-recipes` run. | `images/Dockerfile:58`, `:60-68` | `check-provisioner.sh` `provisioner compiles C, C++, and Fortran without capabilities` | K4, K30, K44 |
| P5. On an `--internal` network with only `HTTP_PROXY` and `HTTPS_PROXY` for egress, as uid `1000` with all capabilities dropped (`CapEff` is 0), `inflexa-pkg solve`, `inflexa-r-recipes generate`, `uv pip compile`, `git ls-remote`, and `rattler-build generate-recipe pypi` succeed. Without the proxy, `inflexa-pkg solve` fails. | `images/Dockerfile:69` (no proxy setting of its own) | `check-provisioner.sh` `provisioner works under HTTP_PROXY with all capabilities dropped` | K9, K22, K24, S5 |

### Rules of publication

| Rule | Code | Test | Findings |
| --- | --- | --- | --- |
| W1. Only `publish` holds `packages: write`, `id-token: write`, and `attestations: write`. `publish` runs only for `push` to `main` and `workflow_dispatch` from `refs/heads/main`. | `images.yml` `env.PUBLISH`, job `push` `if`, jobs `sbom`, `attest`, and `manifest` through `needs: push` | The `pull_request` run of the PR shows `publish` as skipped. Review of `images.yml`. | |
| W2. `publish` pushes the images that `build` checked: `docker build --iidfile` writes each image ID, `Save the checked images` fails when a tag has another ID, and `push` fails when a loaded image has another ID. | `images.yml` steps `Build the ... image`, `Save the checked images`, `Push, then check ...` | The ID comparisons in `build` (on each event) and in `push`. | K19, K28, K29 |
| W3. Each published platform digest has a CycloneDX SBOM attestation and a provenance attestation. Each manifest list has a provenance attestation. The attestations are in the attestation store of GitHub, not in the registry. | `images.yml` jobs `sbom`, `attest`, `manifest` (`actions/attest`) | After the first run on `main`: `gh attestation verify oci://ghcr.io/inflexa-ai/<image>@<digest> --repo inflexa-ai/inflexa-packages` for each digest. | K1, K2, K7, K8 |
| W4. The manifest list `:<sha>` holds `linux/amd64` and `linux/arm64`, and the job summary gives its digest. | `images.yml` job `manifest` | After the first run on `main`: `docker buildx imagetools inspect`. | |
| W5. Each action is pinned by a commit SHA, and syft by a version. One action makes each attestation: `actions/attest`. | `images.yml` | Review of `images.yml`. | K7 |
| W6. For each architecture, after the push, the layer digests of the published `provisioner` platform manifest start with the full layer digest list of the published `runtime` platform manifest (`docker buildx imagetools inspect --raw`). A divergence fails `publish` before the manifest lists. | `images.yml` job `push` | The `publish` log prints both lists. | C250 Q2 |
| W8. The compressed size of each pushed `runtime` platform manifest (the sum of its layer sizes) is under 100,000,000 bytes, and each layer has a numeric size, else `publish` fails before the manifest lists. The job summary gives it. | `images.yml` job `push` | The `publish` log and summary print the sum. | Codex C1, S2, K13, K27, K35, K43, K49 |
| W9. `publish` moves `:latest` only when its commit is the head of `main`. A push in the window between the read and the write is an accepted risk (Risks). | `images.yml` job `manifest` | The `publish` log prints the decision. | Codex W1, S3 |
| W7. The tags are `:<sha>` and `:latest` on each manifest list, and `:<sha>-<arch>` on each platform image. No other tag: the attestations stay out of the registry. A `:<sha>-<arch>` whose W6 or W8 failed stays, with no manifest list (Risks). Consumers pin the digest of `:<sha>`. `:latest` is for persons only. | `images.yml` jobs `push`, `manifest` | Review of `images.yml`. The PR text says it. | C250 Q3, K2, K12 |

### Access

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| A pull request (also from a fork) | Build and check both images | The runner of GitHub | `contents: read` only. No push, no secret. |
| A push to `main`, or `workflow_dispatch` from `main` | Push to `ghcr.io/inflexa-ai/*`, write attestations | The `inflexa-ai` organization | `GITHUB_TOKEN` with `packages: write`, `id-token: write`, `attestations: write`, in `publish` only. |
| The test proxy of the proxy check | Forward a connection | The check | Only clients of the subnet that Docker gives the internal network of the check. A client on the default network gets `403`. |
| A cloud Job or the `sandbox` build | Pull an image by digest | The `inflexa-ai` organization | Public read, after a maintainer makes each package public. |
| The `provisioner` user (uid `1000`) | Write `HOME` and the build output | The Job | `HOME` is mode `1777`. `/opt/build` and `/usr/local/bin` are read-only for uid `1000`. |
| The `sbom` job (`anchore/sbom-action` and the `syft` binary that it downloads) | Pull the pushed image for the SBOM | The `inflexa-ai` organization | `contents: read` and `packages: read` only. No third-party binary runs in a job that holds `id-token: write` or `attestations: write` (S12, K53). |
| The `attest` job | Sign and store the attestations | The `inflexa-ai` organization | `contents: read`, `id-token: write`, and `attestations: write`. It runs only `actions/download-artifact`, a `jq` step, and `actions/attest`, and it reads the SBOM artifact of `sbom`. |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The image artifact between `build` and `publish` | The run ID and the architecture | `build` | The artifact expires after 1 day | One workflow run |
| The tags `:<sha>` and `:latest` | The commit SHA | `publish` | `:latest` moves with each publication from `main` | Until the next publication |
| `/opt/build` in `provisioner` | The `build` environment of `pixi.lock` | The Docker build | A new build | Equal to the `pixi.lock` of the commit |
| The `inflexa-pkg` binary in `runtime` | The release digest in the Dockerfile | The Docker build | A change of the pin | Equal to the pin |

### Concurrency

| Pair | Result |
| --- | --- |
| Two pull-request runs of one branch | The later run cancels the earlier run. |
| Two publications from `main` | The workflow concurrency group of `refs/heads/main` runs one at a time. A newer run that joins the group replaces a run that still waits, thus a commit between two fast pushes can skip publication. A run moves `:latest` only when its commit is the head of `main`. |
| The `amd64` and `arm64` legs of `build` | Independent runners, no shared state. `publish` starts after both pass. |

### Answers of the user (C250, 2026-12-15)

1. The size limit is the compressed size of each `runtime` platform image, not of the manifest list. CI also writes the size without compression into the job summary. A budget check keeps the `inflexa-pkg` binary at most 60 MB (R2, R9).
2. One Dockerfile with two targets counts as `FROM runtime`. `publish` compares the layer digests of the published platform manifests and fails on a divergence (P1, W6).
3. The tags are `:<sha>`, `:latest`, and `:<sha>-<arch>` (W7).
4. F1 is issue #30. F2 is a comment on #7. #5 fixes neither. The check of a symlink-mode prefix from a read-only cache follows #30, and the PR names it as the next step.
5. The offline proof uses a literal `docker run --network none` (R8).
