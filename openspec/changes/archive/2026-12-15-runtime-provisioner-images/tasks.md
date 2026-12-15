# Tasks

## 1. The `build` environment

- [x] 1.1 Add `[feature.build.dependencies]` and the `build` environment in the solve group `default` to `pixi.toml`, and run `pixi lock`. Verify that `pixi lock --check` passes, that the diff of `pixi.lock` only adds lines, and that `cargo run --locked -p inflexa-catalog -- check-lock --path pixi.lock` passes.

## 2. The `runtime` image

- [x] 2.1 Write `images/Dockerfile` (stages `fetch-amd64`, `fetch-arm64`, `runtime-amd64`, `runtime-arm64`, target `runtime`) and `images/Dockerfile.dockerignore`. Verify that `docker build --target runtime` passes on `arm64`.
- [x] 2.2 Write `images/smoke/pixi.toml` and `images/smoke/pixi.lock` (both platforms).
- [x] 2.3 Write `images/check-runtime.sh` with one named check for each scenario of `runtime` in the spec. Verify that it passes on the local image, and that each check fails on an image with the defect (a `make` binary, a root user, a changed variable, a removed library).

## 3. The `provisioner` image

- [x] 3.1 Add the stages `toolchain`, `r-recipes`, and target `provisioner` to `images/Dockerfile`. Verify that `docker build --target provisioner` passes on `arm64`.
- [x] 3.2 Write `images/check-provisioner.sh` with one named check for each scenario of `provisioner` in the spec. Verify that it passes on the local image, and that the proxy check fails when the proxy is absent.

## 4. CI and publication

- [x] 4.1 Write `.github/workflows/images.yml` (jobs `build`, `push`, `attest`, and `manifest`). Verify with `actionlint`, and on the pull request run: both legs of `build` pass and `publish` is skipped.

## 5. Documents

- [x] 5.1 Document the images, the `/opt/build` prefix, the `provisioner` `PATH`, and the local check commands in `README.md` and `ARCHITECTURE.md`, in STE. Verify that `openspec validate runtime-provisioner-images --strict` passes.
