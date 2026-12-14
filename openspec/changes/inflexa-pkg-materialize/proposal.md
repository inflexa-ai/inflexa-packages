# Proposal

## Why

`inflexa-pkg` currently implements only the CLI frame and `solve` subcommand (#12), leaving `materialize` as a placeholder that exits with code `5`. Downstream runtime images (#5), SquashFS base catalog builds (#9), and end-to-end acceptance tests (#10) require `inflexa-pkg materialize` to assemble one flat, self-consistent prefix (`/opt/env` or `/opt/tools`) completely offline from a solved lockfile, an immutable `pkg-cache/`, and per-project `custom-pkgs/`.

## What Changes

- Extract a shared lockfile reader (`crates/inflexa-pkg/src/lockfile.rs`) from `solve` so `solve` and `materialize` share bounded `rattler_lock` V7 parsing and record extraction without duplication.
- Add `rattler = "=0.55.13"` (`default-features = false, features = ["rustls"]`) and `rattler_package_streaming = "=0.29.2"` (`default-features = false, features = ["rustls"]`), plus workspace dependencies already locked in `Cargo.lock` (`astral-ini = "=0.0.1"`, `filetime`, `fs-err`, `reflink-copy`, `uv-extract = "=0.0.107"`, `uv-install-wheel = "=0.0.107"`, `zip` with `deflate` for custom `.whl` preflight inspection and test fixtures), keeping `cargo tree --target all -i openssl-sys` empty and `libdbus-sys` absent on Linux `musl`.
- Implement `inflexa-pkg materialize` in `crates/inflexa-pkg/src/materialize/` and wire the `Materialize(MaterializeArgs)` subcommand in `cli.rs` and `lib.rs`:
  - Read `project.lock` (or `base.lock` / `envs/<name>.lock`) via the shared `rattler_lock` reader and materialize one selected environment (`default` defaulting to `/opt/env`, `tools` defaulting to `/opt/tools`, or a Tier 3 named environment with explicit `--prefix`).
  - Run strictly offline with no HTTP client constructed: verify every locked package exists in `pkg-cache/` (or `custom-pkgs/`) before mutating the prefix, failing with a clear error naming the absent package.
  - Link cached conda packages from `pkg-cache/<name>-<version>-<build>/` using `rattler` install primitives (`InstallDriver`, `Transaction`, `PythonInfo`, `link_package`, `link_file`, `unlink_package`, `python_entry_point_template`, `PrefixRecord`) without writing to or locking `pkg-cache/`:
    - Use reflinks or hardlinks on a single filesystem.
    - Detect cross-filesystem or read-only mounts (where hardlinks fail with `EXDEV` or `EROFS`) and create symlinks into the canonical `pkg-cache/` path for unpatched files while copying/patching `prefix_placeholder` files, preserving intra-package softlinks, and generating `noarch: python` entry points.
  - Link cached PyPI wheels from `pkg-cache/` using `uv-install-wheel` (`LinkMode::Clone` on one filesystem, `LinkMode::Symlink` across filesystems).
  - Unpack `custom-pkgs/*.conda` (via `rattler_package_streaming`) and `custom-pkgs/*.whl` (via `uv-extract` and `uv-install-wheel`) through a prefix-local staging directory so installed files stay owned inside the prefix with zero dangling symlinks.
  - Place all Python packages and `.pth` files directly in the prefix's native `site-packages` (`lib/python<major>.<minor>/site-packages/`) so Python executes `.pth` files natively through `site.addsitedir` without setting `PYTHONPATH` or `LD_LIBRARY_PATH` and without requiring a Python interpreter at materialize time.
- Update `PkgError` with a `Materialize(String)` variant mapping to exit code `1` (general/IO error) while keeping all existing exit codes unchanged.
- Update `README.md` with `inflexa-pkg materialize` usage.

## Capabilities

### New Capabilities

- `pkg-materialize`: Offline prefix assembly via `inflexa-pkg materialize` from a solved lockfile, immutable `pkg-cache/`, and optional `custom-pkgs/`, supporting single-filesystem reflink/hardlink mode, cross-filesystem read-only symlink mode without `EXDEV`, conda and PyPI wheel linking/unpacking, native `site-packages` `.pth` registration through `site.addsitedir` with zero runtime interpreter dependency, and absent-cache failure reporting.

### Modified Capabilities

- `pkg-cli-frame`: Move `materialize` from the reserved placeholder subcommand list to the implemented subcommand list in `Requirement: Subcommand frame and version reporting`.
- `workspace-layout`: Update the placeholder crate scenario in `Requirement: Rust workspace layout for catalog tooling, orchestrator, and recipe generator` so `crates/inflexa-pkg` reflects implemented `solve` (#12) and `materialize` (#13) subcommands alongside the remaining reserved subcommands.

## Impact

- Affected crates: `crates/inflexa-pkg` (new `src/lockfile.rs`, `src/materialize/`, small arm updates in `src/cli.rs`, `src/lib.rs`, `src/error.rs`, `src/solve/mod.rs`, updated reserved-subcommand test in `tests/cli_and_config.rs`, and new integration tests for `materialize`).
- Affected root files: `Cargo.toml`, `Cargo.lock`, `README.md`.
- Dependencies added: `rattler = "=0.55.13"` (`rustls`), `rattler_package_streaming = "=0.29.2"` (`rustls`), plus direct declarations of crates already present in `Cargo.lock` (`astral-ini = "=0.0.1"` for `entry_points.txt` preflight parity with `uv-install-wheel`, `filetime`, `fs-err`, `reflink-copy`, `uv-extract = "=0.0.107"`, `uv-install-wheel = "=0.0.107"`, and `zip` with `deflate` for custom `.whl` preflight inspection and wheel test fixtures). Zero `openssl-sys` and zero `libdbus-sys` on Linux `musl`.
- Out of scope: `solve` behavior changes beyond extracting the shared lock reader, `load-check` and `elf-audit` (#14), `sbom` and release binaries (#15), and SquashFS image assembly (#9).
