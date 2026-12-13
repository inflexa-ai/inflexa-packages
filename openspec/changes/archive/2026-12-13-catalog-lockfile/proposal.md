# Proposal

## Why

The legacy Inflexa package system locked Python packages only, wrote lock updates back from CI after publication, resolved R packages live at build time, and allowed unpinned GitHub R entries to float on `HEAD`. Establishing the Rust workspace layout, direct `pixi.toml` manifest, pinned `r-sources.toml` input file, and pull-request-checked multi-arch lockfile in `inflexa-ai/inflexa-packages` gives every subsequent build, image, and orchestrator issue a single verified source of truth without an unnecessary wrapper DSL.

## What Changes

- Initialize OpenSpec (`openspec/`) and the Rust workspace layout (`Cargo.toml`, `Cargo.lock`) with crates for:
  - `crates/inflexa-catalog`: R source pin validator (`check-r-sources`) and `rattler_lock`-backed `tools` R-package ban check (`check-lock`).
  - `crates/inflexa-pkg`: minimal placeholder binary crate reserved for the static `rattler` orchestrator (#4).
  - `crates/inflexa-r-recipes`: minimal placeholder library and binary crate reserved for the R-to-conda recipe generator (#6).
- Author `pixi.toml` directly as the human-edited package manifest (with TOML comments recording rationale) and commit the multi-arch `pixi.lock` (`rattler_lock` V7) for `linux-64` and `linux-aarch64` with isolated environments:
  - `default` (channel `conda-forge` only): `r-base` 4.6.2, `python` 3.12, native C, C++, and Fortran shared libraries (omitting abandoned `libv8` and excluding Chromium from `/opt/env`), and PyPI Python packages with per-architecture splits (`liana[extras]` and `snapatac2>=2.7` on `linux-64`; `liana` on `linux-aarch64`).
  - `tools` (channels `conda-forge` and `bioconda`, `no-default-feature = true`): `bioconda` CLI tools (`samtools`, `bcftools`, `bedtools`, `vcftools`, `tabix`, `mageck`, `cellsnp-lite`, `plink2` across both Linux architectures, and `eagle2` on `linux-64`), materialized separately at `/opt/tools`.
- Define `r-sources.toml` for the upstream R build inputs consumed by #6: `bioconductor = "3.24"`, CRAN packages (including `WGCNA`), Bioconductor packages (including `GENIE3`), exact-pinned `[[github]]` entries (mandatory 40-character commit SHA and optional `refs/tags/` tag label), and exact-pinned `[[git]]` entries (`DEP` at `RELEASE_3_22`, `cosmosR` at `RELEASE_3_24`). R `.conda` entries join `pixi.toml` and `pixi.lock` in #7 once `https://packages.inflexa.ai` exists.
- Add GitHub Actions CI (`.github/workflows/ci.yml`) that enforces Rust formatting, Clippy, tests, `inflexa-catalog check-r-sources`, `pixi lock --check`, and `inflexa-catalog check-lock` on every pull request with zero post-publish bot commits.
- Commit `ARCHITECTURE.md` capturing public architecture decisions, shared contracts (including the `/opt/tools` invariants, sandbox-owned Debian Chromium for `kaleido`, and static `libv8` recipe guidance for #6), and critical traps, excluding all private cloud/repository internals.
- Extend `.gitignore`, `.github/dependabot.yml`, and `README.md` without replacing existing root files.

## Capabilities

### New Capabilities

- `catalog-manifest`: Direct `pixi.toml` manifest with migrated baseline packages and `r-sources.toml` upstream R inputs with mandatory exact commit or tag pins validated by `inflexa-catalog check-r-sources`.
- `catalog-lockfile`: PR-checked multi-arch `pixi.lock` (`linux-64` and `linux-aarch64`) with `default`/`tools` isolation declared in `pixi.toml`, freshness checked by `pixi lock --check`, and the `tools` R-package ban checked by `inflexa-catalog check-lock` in CI.
- `workspace-layout`: Rust workspace layout giving `#4` (`inflexa-pkg`) and `#6` (`inflexa-r-recipes`) their crate homes beside `inflexa-catalog`, plus public architecture documentation (`ARCHITECTURE.md`).

### Modified Capabilities

## Impact

- New repository files: `Cargo.toml`, `Cargo.lock`, `crates/inflexa-catalog/`, `crates/inflexa-pkg/`, `crates/inflexa-r-recipes/`, `pixi.toml`, `pixi.lock`, `r-sources.toml`, `ARCHITECTURE.md`, `.github/workflows/ci.yml`, `openspec/`.
- Updated repository files: `.gitignore`, `.github/dependabot.yml`, `README.md`.
- Rust dependencies added to `inflexa-catalog`: `rattler_lock`, `serde`, `toml`, and `tempfile` (dev-dependency).
- Out of scope: `inflexa-pkg` implementation (#4), container images (#5), R recipe generator (#6), R2 channel publication (#7), warm cache scripts (#8), and SquashFS assembly (#9).
