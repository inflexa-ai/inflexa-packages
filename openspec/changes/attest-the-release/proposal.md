# Change: Each binary of a release has a build attestation

## Why

`SHA256SUMS` shows that a download is complete. It does not show which workflow and which commit made the binary, because the job that publishes the binaries also writes the checksums. The images have a signed proof for each digest, but they take `inflexa-pkg` from the release. Thus their proof stops at a binary without one (issue #126).

## What Changes

- `release.yml` gets the job `attest`. It signs one build provenance attestation for each binary, and it is the only job that can sign.
- `publish` starts only after `attest`. It examines the attestation of each binary before it makes the draft of the release.
- `README.md` gives the command for a person who downloads a binary. `CONTRIBUTING.md` asks for its output in a pull request that changes the pin in `images/Dockerfile`.

## Out of Scope

- The releases up to 0.5.0, the conda packages of the channel, and a new CI check for the pin.
- `SHA256SUMS` keeps its form. `inflexa-pkg-licenses.txt` is not a binary and gets no attestation.

## Impact

- Affected files: `.github/workflows/release.yml`, `README.md`, `CONTRIBUTING.md`, `crates/inflexa-catalog/tests/catalog_integration.rs`.
- Affected spec: `pkg-release`.
- No secret, no variable, and no change of an environment.
