# Proposal

## Why

The old runtime image was 3.07 GB, carried compilers from `rocker/r-ver`, and had 65 SONAME mismatches against the old provisioner (#5). The package system now has a static `inflexa-pkg` release (v0.1.0) and the R recipe generator, so it can ship its own barebone `runtime` image and a `provisioner` image that shares its base, and the downstream `sandbox` image (inflexa-ai/inflexa#1025) and the cloud provisioner Jobs can pin them by digest.

## What Changes

- Add `images/Dockerfile` with two targets:
  - `runtime`: digest-pinned `debian:trixie-slim`, `ca-certificates`, non-root user `sandbox` (uid and gid `1000`, `HOME=/home/sandbox` mode `1777`), empty `/opt/env` and `/opt/tools` mount points, the `inflexa-pkg` v0.1.0 release binary pinned by its SHA-256 digest, and the `ARCHITECTURE.md` environment contract (`PATH`, `R_LIBS_SITE`, `HOME`, `RGL_USE_NULL`, and `NUMBA_CPU_NAME=generic` on `arm64` only).
  - `provisioner`: `FROM` the `runtime` stage, plus the `build` environment of `pixi.lock` at `/opt/build` (conda GCC, G++, `gfortran`, `cmake`, `make`, `git`, `rattler-build`, and `uv`), assembled by `inflexa-pkg materialize`, and `inflexa-r-recipes` built from the same commit.
- Add a `build` environment to `pixi.toml` in the solve group of `default`, so that its compilers and their runtime libraries have the versions of `default` in `pixi.lock` (the base lock).
- Add `.github/workflows/images.yml`:
  - On each pull request, push to `main`, and `workflow_dispatch`: build both images natively on `linux/amd64` and `linux/arm64` GitHub-hosted runners and run the image checks.
  - On push to `main` and `workflow_dispatch` from `main` only: push the tested images, merge them into multi-arch manifest lists, attach a CycloneDX SBOM and a build provenance attestation (Sigstore) to each platform digest, and attach a build provenance attestation to each manifest list.
- Add the image checks (`images/check-runtime.sh`, `images/check-provisioner.sh`) and an offline fixture lockfile (`images/smoke/pixi.toml`, `images/smoke/pixi.lock`).
- Document the images and the `/opt/build` prefix in `README.md` and `ARCHITECTURE.md`.

## Capabilities

### New Capabilities

- `container-images`: the `runtime` and `provisioner` images, their contents and environment contract, the checks that CI runs on each image, and their multi-arch publication with SBOMs and attestations.

### Modified Capabilities

- `catalog-manifest`: `pixi.toml` adds the `build` environment in the solve group of `default`.

## Impact

- New files: `images/`, `.github/workflows/images.yml`.
- `pixi.toml` and `pixi.lock`: a new `build` environment. The `default` and `tools` environments do not change.
- New GitHub Container Registry packages `ghcr.io/inflexa-ai/runtime` and `ghcr.io/inflexa-ai/provisioner`. A maintainer must make each package public after the first publication.
- New pinned dependencies: `debian:trixie-slim` and `rust:slim-trixie` by index digest, the `pixi` release binary by SHA-256, `actions/attest` and `anchore/sbom-action` by commit SHA.
- Out of scope: #7 (CI DAG builder, R2 publication, the real-catalog gate), #8, #9, #10.
