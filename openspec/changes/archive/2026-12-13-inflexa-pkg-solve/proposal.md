# Proposal

## Why

`crates/inflexa-pkg` currently contains only a placeholder entry point that prints "not implemented" and exits with failure, blocking all sub-issues of #4 (`materialize` #13, `load-check` and `elf-audit` #14, and `sbom`/release builds #15). Building the plain `inflexa-pkg` CLI frame and `solve` subcommand first gives downstream issues a shared binary, error/exit-code contract, and lockfile solver while also addressing PR #11 review feedback on `inflexa-catalog check-lock`, `rustls`-only TLS, and `r-sources.toml`.

## What Changes

- Build the `crates/inflexa-pkg` library and binary frame:
  - Subcommand CLI routing with `solve` implemented and placeholder subcommands for `materialize` (#13), `load-check` (#14), `elf-audit` (#14), and `sbom` (#15), plus `--version` and `--help`.
  - One unified error type (`PkgError`) with documented exit codes (`0` success, `1` general error, `2` usage/validation error, `3` dependency conflict, `4` network/channel error, `5` not implemented).
  - TOML channel configuration enforcing `default`/`tools` isolation (`bioconda` forbidden in `default`) and optional Cloudflare R2 channel handling (omitted or empty URL adds no channel; HTTP 404 for a subdir uses an empty subdir; other network errors fail the solve).
  - `rustls`-only TLS across all networking crates (`rattler_repodata_gateway`, `rattler_networking`, and the PyPI resolver), with OpenSSL and `native-tls` disabled (`cargo tree -i openssl-sys` empty).
- Implement `inflexa-pkg solve`:
  - Read the base lockfile in `pixi.lock` format (`base.lock` in `ARCHITECTURE.md` maps to `pixi.lock`) via `rattler_lock`, solving `default` and `tools` environments separately.
  - Read `project.toml` for requested `default` conda/PyPI packages, `tools` conda packages, and Tier 3 named environments (`[envs.<name>]`).
  - Resolve conda packages via `rattler_solve 15.0.0`, `rattler_repodata_gateway 0.39.1`, and `rattler_conda_types 0.60.0` (matching the versions already locked in `Cargo.lock`).
  - Resolve PyPI packages for `default` and Tier 3 named environments by embedding the `uv` resolver crates (`=0.0.107` exact pin, `rustls`-only with zero OpenSSL, zero runtime Python interpreter).
  - Implement Tier 1 through Tier 4 of the conflict resolution ladder:
    - Tier 1: soft-prefer base lockfile versions so compatible additions keep base pins intact.
    - Tier 2: when a requested package conflicts with unused catalog packages, drop only the conflicting unused catalog packages, report their names, and solve an ABI-consistent `project.lock`.
    - Tier 3: solve named per-project environments independently into `envs/<name>.lock`.
    - Tier 4: when a single-process request is unsatisfiable, print the PubGrub/Resolvo conflict chain before download or compile and exit with the conflict exit code.
- Address PR #11 review feedback in `inflexa-catalog` and `r-sources.toml`:
  - Add a bounded URL host allowlist to `inflexa-catalog check-lock` (`crates/inflexa-catalog/src/lock.rs`) using `rattler_lock` data (`https://conda.anaconda.org/conda-forge/` in `default` and `tools`, `https://conda.anaconda.org/bioconda/` in `tools` only, `https://files.pythonhosted.org/` for PyPI; keep `https://packages.inflexa.dev` as a constant for #7 to activate). Update `ARCHITECTURE.md` to replace the "known gap on `pixi.lock` URL hosts" note.
  - Drop `remotes`, `BiocManager`, `devtools`, and `pak` from `r-sources.toml` (no code calls them, sandboxes have no egress, and `#6` pulls any required `Imports` dependency automatically).

## Capabilities

### New Capabilities

- `pkg-cli-frame`: Static `inflexa-pkg` CLI frame covering subcommand dispatch, single error type, documented exit codes, channel configuration with `default`/`tools` isolation and optional R2 behavior, and `rustls`-only networking.
- `pkg-solve`: `inflexa-pkg solve` subcommand implementing `pixi.lock`-based conda and PyPI solving across `default`, `tools`, and Tier 3 named environments with Tier 1 through Tier 4 conflict resolution.

### Modified Capabilities

- `workspace-layout`: Update the placeholder crate requirement so `crates/inflexa-pkg` owns the binary frame and `solve` implementation while `crates/inflexa-r-recipes` remains a placeholder for #6.
- `catalog-lockfile`: Extend `inflexa-catalog check-lock` to enforce the bounded HTTPS URL host and channel path allowlist on conda and PyPI entries from `rattler_lock`.
- `catalog-manifest`: Exclude `remotes`, `BiocManager`, `devtools`, and `pak` from `r-sources.toml` because sandboxes have no egress and `#6` resolves `Imports` automatically.

## Impact

- Affected crates: `crates/inflexa-pkg` (library + binary implementation), `crates/inflexa-catalog` (`src/lock.rs` and integration tests).
- Affected root files: `Cargo.toml`, `Cargo.lock`, `r-sources.toml`, `ARCHITECTURE.md`, `README.md`.
- Dependencies added to workspace / `inflexa-pkg`: `rattler_conda_types`, `rattler_solve`, `rattler_repodata_gateway`, `rattler_networking`, `clap`, `tokio`, `url`, `thiserror`, and embedded `uv-resolver` / `uv-distribution` / `uv-client` / companion `uv-*` crates exact-pinned at `=0.0.107`, all configured with `rustls` and zero `openssl-sys`.
- Out of scope: `materialize` (#13), `load-check` and `elf-audit` (#14), `sbom` and cross-compiled release binaries (#15), Cloudflare R2 bucket/publishing setup (#7).
