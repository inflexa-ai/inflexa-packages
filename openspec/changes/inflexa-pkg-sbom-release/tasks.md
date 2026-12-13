# Tasks

## 1. Dependencies, Shared Helpers, and CLI Wiring

- [x] 1.1 Add `cyclonedx-bom`, `purl`, `spdx`, `serde_json`, and `futures-util` dependencies for `crates/inflexa-pkg`, set explicit `version = "0.1.0"` in `crates/inflexa-pkg/Cargo.toml`, and verify `cargo tree --target all -i openssl-sys` stays empty.
- [x] 1.2 Extract `pub fn read_lockfile(path: &Path) -> Result<LockFile>` and `pub(crate) fn strip_url_credentials` in `crates/inflexa-pkg/src/solve/mod.rs`, add `PkgError::MissingLicense` and `PkgError::Sbom` in `crates/inflexa-pkg/src/error.rs`, and wire `Commands::Sbom(SbomArgs)` in `crates/inflexa-pkg/src/cli.rs` and `crates/inflexa-pkg/src/lib.rs` (updating only the `sbom` case in `crates/inflexa-pkg/tests/cli_and_config.rs`).

## 2. `inflexa-pkg sbom` Implementation and Tests

- [x] 2.1 Implement `crates/inflexa-pkg/src/sbom/` (`mod.rs`, `license.rs`, `pypi.rs`) reading solved lockfiles, resolving Conda licenses and PyPI licenses (PEP 658 `<wheel_url>.metadata` parsed via `uv_pypi_types::Metadata23`, falling back to PyPI JSON API only on HTTP 404 or non-wheel artifacts, bounded concurrency 16), failing with all offending package names when any license is missing/placeholder, validating the CycloneDX 1.6 BOM via `cyclonedx-bom`, and writing deterministic JSON atomically.
- [x] 2.2 Write unit and integration tests (`crates/inflexa-pkg/tests/sbom.rs`) covering deterministic byte-identical output across runs, no `serialNumber` or `metadata.timestamp`, `--platform` and `--environment` filtering, deduplication, and unique `bom-ref` generation even for same-filename/same-digest artifacts at distinct URLs, Conda + PyPI PEP 658 + sdist JSON API + multiline/classifier license resolution, failure naming every missing/placeholder license (including HTTP 200 `.metadata` without license headers, exit code `2`, zero output file written, control characters escaped), and non-404 HTTP error handling (exit code `4`).

## 3. Static Release Binary Verification and Workflows

- [x] 3.1 Add `scripts/verify-release-binary.sh` verifying Linux static `musl` linking (`file`, `readelf -l`, `--version`) and macOS system-library-only linking (`otool -L`, `--version`), and verify it against local `darwin-arm64`, `linux-arm64` (`musl` in Docker), and `linux-amd64` (`musl` in Docker) release builds.
- [x] 3.2 Add `.github/workflows/release.yml`, `.github/workflows/version-guard.yml`, and `.github/workflows/release-bump.yml` with SHA-pinned actions, verify them with `actionlint`, and update `README.md` with `inflexa-pkg sbom` and release usage.

## 4. Verification and OpenSpec Validation

- [x] 4.1 Run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo tree --target all -i openssl-sys`, `inflexa-catalog` checks, and `openspec validate inflexa-pkg-sbom-release --strict`.
