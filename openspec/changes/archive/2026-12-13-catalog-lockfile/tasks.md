# Tasks

## 1. Rust Workspace Layout and Repo Hygiene

- [x] 1.1 Create root `Cargo.toml` workspace with members `crates/inflexa-catalog`, `crates/inflexa-pkg`, and `crates/inflexa-r-recipes`, plus minimal placeholder targets for `inflexa-pkg` (binary) and `inflexa-r-recipes` (library and binary); verify `cargo check --workspace` passes.
- [x] 1.2 Extend `.gitignore` (add `/target/` and `/.pixi/`) and `.github/dependabot.yml` (add `cargo` ecosystem) without replacing existing entries; verify `git diff` touches only the expected lines.

## 2. Direct `pixi.toml`, `r-sources.toml`, and `pixi.lock`

- [x] 2.1 Write `pixi.toml` directly as the human-edited catalog manifest with TOML comments migrating all `conda-forge`, `bioconda` CLI tool (`[feature.tools]` with `plink2` on both Linux arches and `eagle2` on `linux-64`), and PyPI entries (`linux-64`/`linux-aarch64` splits) from `inflexa@236c97f41`, omitting abandoned `libv8`, Chromium, and `node`.
- [x] 2.2 Write `r-sources.toml` with `bioconductor = "3.24"`, migrated CRAN packages (including `WGCNA`), Bioconductor packages (including `GENIE3`), exact-pinned `[[github]]` entries (40-character `commit` SHA and optional `tag`), and exact-pinned `[[git]]` entries for `DEP` (`RELEASE_3_22`, `251eef42dac5d6e648742ab8b79b8322d6218533`) and `cosmosR` (`RELEASE_3_24`, `208168d0e76b3e31f108ae38e08775f32cfececb`).
- [x] 2.3 Generate and commit multi-arch `pixi.lock` (`linux-64` and `linux-aarch64`) using `pixi 0.86.0` and verify `pixi lock --check` passes on `linux/amd64` and fails when `pixi.toml` drifts from `pixi.lock`.

## 3. Minimal `inflexa-catalog` Checker (`check-r-sources` and `check-lock`)

- [x] 3.1 Implement `inflexa-catalog check-r-sources` validating `r-sources.toml` structure, `bioconductor` format, valid/unique R names, and exact `[[github]]`/`[[git]]` pins, with integration tests covering valid and invalid inputs.
- [x] 3.2 Implement `inflexa-catalog check-lock` using `rattler_lock` to verify that the `tools` environment contains no `r`, `r-*`, `_r-*`, or `bioconductor-*` conda packages on any platform, with integration tests covering valid and broken lockfiles.

## 4. CI Workflow and Public Documentation

- [x] 4.1 Add `.github/workflows/ci.yml` enforcing Rust format, Clippy, workspace tests, `inflexa-catalog check-r-sources`, `pixi lock --check` (pinned `prefix-dev/setup-pixi` SHA), and `inflexa-catalog check-lock` on every pull request and push to `main` with no bot commits.
- [x] 4.2 Write `ARCHITECTURE.md` in Simplified Technical English capturing public architecture decisions, shared contracts (`/opt/tools` invariants, sandbox-owned Debian Chromium for `kaleido`, static `libv8` recipe guidance for #6), and critical traps while excluding all private cloud/repo internals; extend `README.md` with direct `pixi` and `r-sources.toml` workflows.
- [x] 4.3 Run full local checks (`cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `inflexa-catalog` CLI checks, `pixi lock --check`, and `openspec validate catalog-lockfile --strict`).
