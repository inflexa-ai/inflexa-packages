# Tasks

- [x] 1. Pin `inflexa-pkg-v0.2.0` in `images/Dockerfile` with the digests of the published `SHA256SUMS`.
- [x] 2. `images/check-runtime.sh`: read the expected version from the pin of `images/Dockerfile`.
- [x] 3. `images/check-runtime.sh`: add the symlink-mode `materialize` and `load-check --pkg-cache` run.
- [x] 4. `images/check-runtime.sh`: add the `solve --json` run.
- [x] 5. `scripts/base-catalog/build.sh`: pass `--pkg-cache /pkg-cache` to `inflexa-pkg sbom`, and update the comment of the network inputs.
- [x] 6. `scripts/base-catalog/test.sh`: add the case of the offline SBOM.
- [x] 7. Run `images/check-pins.sh`, the image checks, and the base catalog tests in CI.
