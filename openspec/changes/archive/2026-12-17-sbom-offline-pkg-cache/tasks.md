## 1. CLI and SBOM Request Plumbing
- [x] 1.1 Add optional `--pkg-cache <dir>` to `SbomArgs` in `crates/inflexa-pkg/src/cli.rs` and assert it in `crates/inflexa-pkg/tests/cli_and_config.rs`
- [x] 1.2 Thread `pkg_cache: Option<PathBuf>` through `execute_sbom` (`crates/inflexa-pkg/src/lib.rs`), `SbomRequest`, and `render_sbom_json` (`crates/inflexa-pkg/src/sbom/mod.rs`)

## 2. Offline Wheel Metadata Reader
- [x] 2.1 Refactor `verify_metadata_identity` in `crates/inflexa-pkg/src/sbom/pypi.rs` so online mode returns `PkgError::Network` and offline mode returns `PkgError::Lock`
- [x] 2.2 Implement `read_pypi_licenses_from_pkg_cache` in `crates/inflexa-pkg/src/sbom/pypi.rs` with `error::canonical_dir` validation, shared `lockfile::wheel_cache_dir_name` lookup (aligned with `materialize/pypi.rs`), shared-folder `sha256` conflict check, single regular `*.dist-info` + regular `METADATA` check, bounded read via `error::read_bytes_bounded`, `Metadata23::parse`, and identity verification
- [x] 2.3 Dispatch `render_sbom_json` to `read_pypi_licenses_from_pkg_cache` when `pkg_cache` is `Some`, guaranteeing zero network requests

## 3. Integration Tests
- [x] 3.1 Add offline integration tests in `crates/inflexa-pkg/tests/sbom.rs` (plus unit tests in `lockfile.rs` and alignment test in `tests/materialize.rs`) covering:
  - deterministic CycloneDX 1.6 SBOM from conda + selected unpacked PyPI wheels (`wheels/<stem>` and `<stem>`, plain, build tag, local version, second index, PEP 639 `License-Expression`, `License`, `Classifier`) with unselected platform/environment wheels absent from `--pkg-cache` and a request-counting local server proving zero HTTP requests
  - absent and placeholder licenses in local `METADATA` failing with exit code `2` (`EXIT_USAGE`), naming all offending packages, and writing no output
  - invalid `--pkg-cache` (missing, unreadable, regular file, including on a Conda-only lockfile), missing wheel, non-wheel sdist, conflicting/unproven shared-folder hashes, missing/multiple/non-directory `.dist-info`, missing/symlinked/directory `METADATA`, corrupt/oversize `METADATA`, and `Name`/`Version` mismatch failing closed (`PkgError::Lock` exit `2` for lock/cache mismatch, `PkgError::Io` exit `1` for I/O errors) with zero HTTP requests
