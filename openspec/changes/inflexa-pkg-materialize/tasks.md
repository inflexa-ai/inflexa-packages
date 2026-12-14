# Tasks

## 1. Dependencies and Shared Lockfile Reader

- [x] 1.1 Add `rattler = "=0.55.13"` (`default-features = false, features = ["rustls"]`), `rattler_package_streaming = "=0.29.2"` (`default-features = false, features = ["rustls"]`), `astral-ini = "=0.0.1"`, `filetime`, `fs-err`, `reflink-copy`, `uv-extract = "=0.0.107"`, `uv-install-wheel = "=0.0.107"`, and `zip` (`features = ["deflate"]`, already locked via `rattler_package_streaming`, for custom `.whl` preflight inspection and wheel fixtures) to root `Cargo.toml` and `crates/inflexa-pkg/Cargo.toml`; verify `cargo tree --target all -i openssl-sys` and `cargo tree --target x86_64-unknown-linux-musl -e normal -i libdbus-sys` are empty.
- [x] 1.2 Extract `crates/inflexa-pkg/src/lockfile.rs` for bounded `rattler_lock` V7 reading and environment/platform record extraction, and update `crates/inflexa-pkg/src/solve/mod.rs` to reuse it without changing `solve` behavior.

## 2. CLI Frame, Error Variant, and Core Materializer

- [x] 2.1 Add `PkgError::Materialize(String)` (exit code `1`, sanitized) in `crates/inflexa-pkg/src/error.rs`, add `MaterializeArgs` and update `Commands::Materialize` in `crates/inflexa-pkg/src/cli.rs` and `crates/inflexa-pkg/src/lib.rs`, and update the reserved-subcommand test in `crates/inflexa-pkg/tests/cli_and_config.rs`.
- [x] 2.2 Implement `crates/inflexa-pkg/src/materialize/` covering offline cache and `custom-pkgs/` resolution (failing before prefix mutation when any package is absent or conflicts), `default`/`tools`/named-env prefix defaults and `tools` isolation checks, single-filesystem reflink/hardlink conda installation via `rattler::install::link_package`, cross-filesystem read-only symlink installation reusing `rattler::install::link_file` and `python_entry_point_template`, prefix-local `custom-pkgs/*.conda` unpacking, and PyPI wheel linking/unpacking via `uv-install-wheel` and `uv-extract`.

## 3. Integration Tests, Docs, and Verification

- [x] 3.1 Add integration tests in `crates/inflexa-pkg/tests/materialize.rs` with library-built real `.conda` and `.whl` fixtures covering: offline materialization of `default` and `tools` into separate prefixes, single-filesystem hardlink/reflink mode (with placeholder patching, intra-package softlinks, and `noarch: python` entry points), cross-device `EXDEV` symlink mode (Linux `/dev/shm` `tmpfs` + non-writable cache) / read-only mount symlink mode (macOS `hdiutil -readonly`) with zero writes to `pkg-cache/`, `custom-pkgs/*.conda` and `*.whl` unpacking (including a locked PyPI sdist satisfied by a prebuilt wheel, ambiguous wheel failure, and version conflict failure), reused-prefix reconciliation removing obsolete conda packages and wheels/scripts, Python `.pth` execution via `site.addsitedir` with `PYTHONPATH` unset (both single-FS and cross-FS symlinks), absent and incomplete (missing payload file) cache package failures naming the package without mutating `--prefix`, and `tools` isolation / missing env / missing `--prefix` errors.
- [x] 3.2 Update `README.md` with `inflexa-pkg materialize` usage (in STE).
- [x] 3.3 Run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace` (through `bell-labs permit --`), `cargo tree --target all -i openssl-sys`, `inflexa-catalog` checks, and `openspec validate inflexa-pkg-materialize --strict`.
