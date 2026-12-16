# Proposal

## Why

The base catalog has no form that a Kubernetes node can hydrate. An unpack of its loose files onto a network filesystem takes an hour (#9), and the cloud delivery of the catalog (`ARCHITECTURE.md`, "Cloud base delivery") needs one read-only image that downloads in seconds and mounts in milliseconds. No tool of the repository fills a `pkg-cache/` or packs it.

## What Changes

- `scripts/base-catalog/build.sh` makes one deterministic read-only SquashFS image, `base-catalog-<version>-<arch>.sqfs`, from `pixi.toml` and `pixi.lock`: `pkg-cache/` (unpacked conda packages of `default` and `tools`, unpacked PyPI wheels under `pkg-cache/wheels/`), `base-env/` and `base-tools/` materialized at `/opt/env` and `/opt/tools`, an empty `warm-cache/`, `base.lock`, `manifest.json`, `sbom.cdx.json`, and a SHA-256 file beside the image.
- `scripts/base-catalog/check.sh` mounts the image read-only with a loop device and makes sure that it agrees with the lockfile and that `inflexa-pkg load-check` passes in the `runtime` image with no network.
- `scripts/base-catalog/test.sh` proves each scenario on a small fixture, two builds for the determinism, and one defect for each check.
- `images/Dockerfile` gets the `base-catalog` stage, the builder of the image.
- `scripts/base-catalog/publish.sh` writes each object of a version one time to the artifact bucket.
- `scripts/base-catalog/sha256-file.sh` reads the SHA-256 file of an image for `check.sh` and `publish.sh`.
- `scripts/base-catalog/host-run.sh` runs `check.sh` and `test.sh` as root on a runner without sudo.
- `.github/workflows/base-catalog.yml`: `test` on each pull request and on each push to `main` (GitHub-hosted runners, no secret); `build` of the real catalog on a weekly schedule and on `workflow_dispatch`, on the self-hosted builders; `publish` from a dispatch on `main` through GitHub OIDC.
- `README.md` and `ARCHITECTURE.md` describe the image, its build, and its checks.

## Capabilities

### New Capabilities

- `squashfs-base-catalog`: the build of the image, its layout, its determinism, its check, its tests, and the workflow.

### Modified Capabilities

- `container-images`: the `base-catalog` stage of `images/Dockerfile`.

## Impact

- `images/Dockerfile`, `scripts/base-catalog/{build.sh,check.sh,test.sh,publish.sh,host-run.sh,sha256-file.sh,lock-packages.py}`, `scripts/base-catalog/smoke/{pixi.toml,pixi.lock}`, `.github/workflows/base-catalog.yml`, `README.md`, `ARCHITECTURE.md`.
- No change of the Rust code. No new dependency: the builder uses the pinned `pixi`, the `inflexa-pkg` of the `runtime` image, and `squashfs-tools` 4.6.1 from the apt snapshot of the runtime image.
- Out of scope (Linus, 2026-12-15): #7 (the R2 channel and its gates, and the copied-share bound of symlink mode), #8 (the warm caches: `warm-cache/` is empty), and the infrastructure (the role and the bucket are repository variables). "Attach release checksums" of the issue is not done: the SHA-256 file is published beside the image, and the repository has no release of the catalog.
- In scope since card C273 (user: yes, 2026-12-16): the `test` job on pull requests and the weekly `build`.
