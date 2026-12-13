# Tasks

## 1. PR #11 Review Feedback (`inflexa-catalog` and `r-sources.toml`)

- [x] 1.1 Drop `remotes`, `BiocManager`, `devtools`, and `pak` from `r-sources.toml`, add an assertion in `crates/inflexa-catalog/tests/catalog_integration.rs` verifying their absence, and verify `inflexa-catalog check-r-sources --path r-sources.toml` passes.
- [x] 1.2 Add the bounded HTTPS URL host and channel path allowlist (using `rattler_lock` data and keeping `pub const R2_CHANNEL_URL = "https://packages.inflexa.dev"` inactive for #7) in `crates/inflexa-catalog/src/lock.rs`, add tests for an edited conda host in `default`, an edited conda host in `tools`, `bioconda` in `default`, an `http://` URL, and an edited PyPI host (each asserting the error text), update `ARCHITECTURE.md` to replace the known-gap note, and verify `cargo test -p inflexa-catalog` and `inflexa-catalog check-lock --path pixi.lock` pass.

## 2. `crates/inflexa-pkg` Binary Frame, Config, and `rustls` Dependencies

- [x] 2.1 Configure workspace and `crates/inflexa-pkg/Cargo.toml` dependencies (`rattler_conda_types 0.60.0`, `rattler_lock 0.35.0`, `rattler_solve 15.0.0`, `rattler_repodata_gateway 0.39.1`, `rattler_networking 0.34.13`, `clap`, `tokio`, `url`, `thiserror`, plus exact-pinned `uv-*` `=0.0.107` crates) with `rustls` only and OpenSSL/`native-tls` disabled; verify `cargo tree --target all -i openssl-sys` prints nothing.
- [x] 2.2 Implement `crates/inflexa-pkg/src/{lib.rs,main.rs,cli.rs,error.rs}` with subcommand routing (`solve` and placeholders for `materialize`, `load-check`, `elf-audit`, `sbom`), unified `PkgError`, documented exit codes (`0`..`5`), and control-character escaping; verify CLI `--version`, `--help`, reserved subcommand exit code `5`, invalid usage exit code `2`, and escaped-diagnostic tests pass.
- [x] 2.3 Implement `crates/inflexa-pkg/src/{config.rs,project.rs}` for channel configuration (`default`/`tools` isolation, `bioconda` rejection in `default`, optional `r2_channel`) and `project.toml` parsing (`dependencies`, `pypi-dependencies`, `tools.dependencies`, validated `[envs.<name>]`); verify unit and CLI validation tests cover valid configs, unknown fields, `bioconda` in `default`, and unsafe/reserved `[envs.<name>]` names.

## 3. Conda Solver and Optional R2 Channel Handling (`inflexa-pkg solve`)

- [x] 3.1 Implement `crates/inflexa-pkg/src/solve/conda.rs` using `rattler_repodata_gateway` and `rattler_solve` with optional R2 channel handling (omitted/empty skips R2; HTTP 404 or missing `file://` `repodata.json` on any subdir including `noarch` yields an empty subdir; non-404 network errors fail with exit code `4`) and the Tier 1 / Tier 2 (surgical unused-catalog drop with reported names) / Tier 4 (Resolvo conflict chain before download) ladder.
- [x] 3.2 Add deterministic integration tests using local `file://` conda channels and an in-process HTTP test server verifying absent R2, empty/404 R2 (including `noarch`), non-404 R2 failure (exit code `4`), separate `default`/`tools` isolation, Tier 1 soft-prefer, Tier 2 inclusion-minimal drop reporting (including an overlapping-conflict case), Tier 3 `envs/<name>.lock`, and Tier 4 conflict chain (exit code `3` with zero files written even when a later named environment fails).

## 4. PyPI Resolver Integration (`uv-resolver =0.0.107`)

- [x] 4.1 Implement `crates/inflexa-pkg/src/solve/pypi.rs` using exact-pinned `uv-resolver =0.0.107` with `NoBuildContext`, `DependencyMetadata` from `base.lock` sdists, synthetic target platform `MarkerEnvironment`/`Tags`, `Preferences` for Tier 1, `NoSolutionError::packages()` + binary-split fallback for Tier 2, and PubGrub conflict chain before download for Tier 4.
- [x] 4.2 Add integration tests against an in-process PEP 503 test index and live `conda-forge`/`bioconda`/PyPI channels covering Tier 1 to Tier 4 (including `polars` with a newer `numpy` dropping a conflicting unused catalog package and Tier 4 printing the PubGrub conflict chain before download).

## 5. End-to-End Orchestration, Docs, and Verification

- [x] 5.1 Wire `crates/inflexa-pkg/src/solve/mod.rs` to read `pixi.lock` via `rattler_lock`, solve `default`, `tools`, and Tier 3 `[envs.<name>]` separately, write `project.lock` and `envs/<name>.lock` atomically in `rattler_lock` V7 format, and update `README.md` with `inflexa-pkg` usage; verify CLI end-to-end tests pass.
- [x] 5.2 Run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo tree --target all -i openssl-sys`, `inflexa-catalog` checks, and `openspec validate inflexa-pkg-solve --strict`.
