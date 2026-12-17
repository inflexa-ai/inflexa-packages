# Proposal

## Why

`images/Dockerfile` pins `inflexa-pkg-v0.1.0`. The release `inflexa-pkg-v0.2.0` (#57) ships the changes of #30, #33, #35, #43, and #51, and the `runtime` and `provisioner` images must carry it (#50). The `runtime` check asserts the literal version `0.1.0`, and it does not run `load-check --pkg-cache` or `solve --json`, the two results that #50 asks to see in the published image. `scripts/base-catalog/build.sh` runs `inflexa-pkg sbom` online, because the v0.1.0 binary of the builder image has no `--pkg-cache` flag: the PyPI license metadata is the one network input of the image that the lockfile does not hash (scope addition of #51).

## What Changes

- Pin the `linux-amd64` and `linux-arm64` binaries of `inflexa-pkg-v0.2.0` in `images/Dockerfile`, with the digests of the published `SHA256SUMS`.
- `images/check-runtime.sh` reads the expected version from the release tag that `images/Dockerfile` pins, not from a literal.
- `images/check-runtime.sh` runs `materialize` in symlink mode from a read-only `pkg-cache/` on another mount, then `load-check --pkg-cache`, offline.
- `images/check-runtime.sh` runs `solve --json` in the `runtime` image on a project that adds a package, and reads the JSON result.
- `scripts/base-catalog/build.sh` passes `--pkg-cache /pkg-cache` to `inflexa-pkg sbom`.
- `scripts/base-catalog/test.sh` makes sure that `sbom.cdx.json` of the image is the offline SBOM of its `base.lock` and `pkg-cache/`.

## Capabilities

### New Capabilities

### Modified Capabilities

- `container-images`: the `runtime` image runs `load-check --pkg-cache` on a symlink-mode prefix and `solve --json`, and prints the pinned release version.
- `squashfs-base-catalog`: `sbom.cdx.json` comes from the unpacked wheels of `pkg-cache/`, with no network request for license metadata.

## Impact

- `images/Dockerfile`, `images/check-runtime.sh`, `scripts/base-catalog/build.sh`, `scripts/base-catalog/test.sh`.
- The SBOM metadata names the tool version, thus the next base catalog `sbom.cdx.json` names `inflexa-pkg` 0.2.0.
- Out of scope: `crates/`, `scripts/dag-ci/` (#7), the `unzip` step of `build.sh` (C294), `check.sh`, and `publish.sh`.
- No new dependency.
