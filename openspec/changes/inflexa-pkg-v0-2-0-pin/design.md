# Design

## Pins

The two `ADD --checksum` lines of `images/Dockerfile` name `inflexa-pkg-v0.2.0` and the digests of `inflexa-pkg-linux-amd64` and `inflexa-pkg-linux-arm64` in the `SHA256SUMS` asset of the release. The digests come from the published asset, never from a local build: the published binary is the one that the images download.

## One owner of the version

The Dockerfile pin is the one stored fact of the image version. `check-runtime.sh` reads the tag `inflexa-pkg-v<version>` of the pin and requires `inflexa-pkg --version` to print `inflexa-pkg <version>`. A check against `crates/inflexa-pkg/Cargo.toml` is rejected: the release workflow builds from a version bump on `main`, thus each bump comes before its pin, and that check would fail the image checks of each bump until the pin follows.

## Runtime checks

- Symlink mode: the fixture volume is mounted read-only at a second path, and a tmpfs holds the prefix. The cache and the prefix are on different devices, thus `materialize` links in symlink mode. `load-check --pkg-cache` on that prefix must exit `0`. Without `--pkg-cache`, `load-check` must exit `1` and name a symlink that escapes the prefix: that run shows that the flag, not a loose check, admits the symlinks.
- `solve --json`: one run with network, on the fixture lockfile and a project that adds `lz4-c`, which the fixture lockfile does not hold. stdout must be one JSON document with `outcome` `solved`, and the solved lockfile must hold `lz4-c`.
- One setup function fills the fixture `pkg-cache/` before the offline checks. No check depends on the result of another check.

## Offline SBOM of the base catalog

`build.sh` passes `--pkg-cache /pkg-cache`. The wheels are in `/pkg-cache/wheels/<wheel>/` after their sha256 check, which is the layout that `inflexa-pkg sbom --pkg-cache` reads. The test compares `sbom.cdx.json` of the image with the output of `inflexa-pkg sbom --pkg-cache` on the `base.lock` and `pkg-cache/` of the image, with no network. Online and offline metadata can give the same bytes on the fixture, thus the case proves the contract (the image SBOM is reproducible from the image alone), not the absence of a request. `inflexa-pkg` tests prove that offline mode makes no request.
