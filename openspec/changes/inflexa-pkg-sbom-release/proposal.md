# Proposal

## Why

The SquashFS base catalog image (`ARCHITECTURE.md`) ships `/sbom.cdx.json` alongside `/base.lock`, and downstream consumers (`ghcr.io/inflexa-ai/runtime` in #5 and local CLIs) need standalone static `inflexa-pkg` binaries for `linux-amd64`, `linux-arm64`, `darwin-arm64`, and `darwin-x64` without glibc mismatches or interpreter dependencies. Right now `inflexa-pkg sbom` is still a placeholder exiting with code `5`, and no release workflow builds or publishes static `inflexa-pkg` binaries.

## What Changes

- Implement `inflexa-pkg sbom` in a dedicated `crates/inflexa-pkg/src/sbom/` module:
  - Read solved `pixi.lock`-format lockfiles through a shared `rattler_lock` reader extracted from `solve/mod.rs`.
  - Resolve licenses for every Conda binary package from `rattler_lock`'s `PackageRecord.license` field and for every PyPI distribution from PEP 658 wheel Core Metadata (`<wheel_url>.metadata`, parsed with `uv_pypi_types::Metadata23`), falling back to the PyPI JSON API (`<index-origin>/pypi/<name>/<version>/json`) only when `.metadata` is absent (HTTP 404, including source distributions).
  - Fail before writing output if any package has no resolved license (or carries only a placeholder such as `UNKNOWN` or bare `License :: OSI Approved`), naming every affected package in deterministic sorted order.
  - Emit deterministic CycloneDX 1.6 JSON using `cyclonedx-bom 0.9.0` (`SpecVersion::V1_6`), with components, hashes, external references, licenses, and properties deterministically sorted and with `serialNumber` and `metadata.timestamp` omitted so repeated runs on the same lockfile produce byte-identical output.
  - Support optional `--platform` and `--environment` filters and write output atomically with `write_atomic`.
- Enable standalone static release builds and release automation for `inflexa-pkg`:
  - Move `crates/inflexa-pkg/Cargo.toml` to an explicit `version = "0.1.0"` field as the release trigger source.
  - Add `scripts/verify-release-binary.sh` to enforce `file` + `readelf` static-link verification on Linux `musl` binaries, `otool -L` system-library-only verification on macOS binaries, and `<binary> --version` execution on each target.
  - Add `.github/workflows/release.yml`, `.github/workflows/version-guard.yml`, and `.github/workflows/release-bump.yml` following the `inflexa-ai/inflexa` release pattern scoped to the single `inflexa-pkg` binary (`inflexa-pkg-v<version>` tags, draft-first GitHub release with binaries and `SHA256SUMS`, `release` and `release-app` environments, SHA-pinned actions, and zero fork-PR build execution).

## Capabilities

### New Capabilities

- `pkg-sbom`: `inflexa-pkg sbom` subcommand generating deterministic CycloneDX 1.6 JSON SBOMs from solved lockfiles with mandatory Conda and PyPI license resolution.
- `pkg-release`: Static release binary builds for `linux-amd64`, `linux-arm64`, `darwin-arm64`, and `darwin-x64` with verification and release workflows (`release.yml`, `version-guard.yml`, `release-bump.yml`).

### Modified Capabilities

- `pkg-cli-frame`: Move `sbom` from the reserved placeholder list to an implemented subcommand while keeping `materialize`, `load-check`, and `elf-audit` as placeholders.
- `workspace-layout`: Reflect that `crates/inflexa-pkg` implements `sbom` alongside `solve` while remaining #4 subcommands stay placeholders.

## Impact

- Affected crates: `crates/inflexa-pkg` (`Cargo.toml`, `src/lib.rs`, `src/cli.rs`, `src/error.rs`, `src/solve/mod.rs`, new `src/sbom/` module, `tests/cli_and_config.rs`, new `tests/sbom.rs`).
- Affected root files: `Cargo.toml`, `Cargo.lock`, `README.md`.
- Added scripts and workflows: `scripts/verify-release-binary.sh`, `.github/workflows/release.yml`, `.github/workflows/version-guard.yml`, `.github/workflows/release-bump.yml`.
- Dependencies added: `cyclonedx-bom`, `purl`, `spdx`, `serde_json` (promoted to normal dependency in `crates/inflexa-pkg`), `futures-util` (already in `Cargo.lock`). Zero `openssl-sys` or C crates added.
- Out of scope: container images and Sigstore attestations (#5), `solve` logic (#12), `materialize` (#13), `load-check` and `elf-audit` (#14), and SquashFS assembly (#9).
