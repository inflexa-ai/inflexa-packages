# Proposal

## Why

The repository already builds barebone `runtime` and `provisioner` images (`#5`), generates `rattler-build` recipes for upstream CRAN, Bioconductor `3.24`, GitHub, and git R packages (`#6`), indexes the public Cloudflare R2 channel (`#16`), and provides `inflexa-pkg` (`materialize`, `elf-audit`, `load-check`, `solve`, `sbom`). What is missing is the incremental DAG CI pipeline of `#7` that computes only absent or changed packages against live R2 repodata, builds `noarch` once and compiled packages per Linux architecture in parallel topological order with a persistent builder cache, gates every package and the full real `pixi.lock` catalog inside `ghcr.io/inflexa-ai/runtime` (`--network none`, `--user 1000:1000`, `--cap-drop ALL`), and publishes verified `.conda` archives to Cloudflare R2 (`https://packages.inflexa.dev`) with conditional ETag checks.

The five scope-addition comments on `#7` also require:
- running `inflexa-pkg materialize`, `elf-audit`, and `load-check` on the real `pixi.lock` catalog on `linux-64` and `linux-aarch64` as a publication gate;
- comparing `elf-audit` against `ldd` on every shared library of the catalog, reporting system-directory glibc-floor differences without failing on them and failing on other divergences;
- updating `inflexa-pkg load-check` CLI checks to skip non-executable `bin/*` files and fail only on dynamic-loader failures (`error while loading shared libraries` or `symbol lookup error`), signals, timeouts, or spawn errors;
- measuring the share of prefix bytes copied strictly by the `#33` symlink-mode executable/script copy rule (excluding prefix-placeholder copies) and failing the real-catalog gate when that share exceeds `10%`.

## What Changes

- Add the `inflexa-pkg extract` subcommand as a thin CLI shell over the crate's existing archive extraction (`rattler_package_streaming`, `zip`, and the `sha256` checks of `materialize/conda.rs`) plus `pixi.lock` SHA-256 checks, obeying `pkg-json-results` (`--json`, `--json-schema`) with zero new Cargo dependencies (`C293` Rule 1).
- Extend `crates/inflexa-catalog` (CI and repository tools, never shipped) to own all package-system format parsing, DAG planning, R2 repodata diffing, channel readiness probing, verified archive pre-caching, `.conda`/wheel build validation (delegating `.conda` and `.whl` checks to `inflexa-pkg::materialize::{conda,pypi}`), reproducibility reconciliation, and publish-manifest verification on pinned workspace crates (`inflexa-pkg`, `rattler*`, `yaml_serde`, `reqwest`, `serde_json`, `url`), eliminating PyYAML and all package-format parsing from Python (`C294` Rule 5, `C305`).
- Drop persistent build-output caches (`built-wheels/` and `built-conda/`) unconditionally (`C295`): builder caches hold only SHA-256-verified downloaded archives and the builder image; PyPI sdists rebuild fresh in throwaway `provisioner` containers per run; the published channel is the only output cache, and a rebuild producing a different `sha256` for an already-published `(name, version, file name)` never overwrites it, reports a reproducibility finding, and uses the published artifact.
- Add thin bash process glue and stdlib-only Python OS/tool utilities under `scripts/dag-ci/` (`build.sh`, `gate.sh`, `publish.sh`, `smoke-install.sh`, `check-links.py`, `compare-ldd.py`, `strict_s3_proxy.py`, `test.sh`), `.github/workflows/packages.yml`, and the `C294` CI check (`scripts/check-python-imports.py` wired into `.github/workflows/ci.yml`) rejecting `yaml` and `ctypes` imports across `.py` files (except `scripts/base-catalog/lock-packages.py`):
  - GitHub-hosted PR and `main` `test` job (zero secrets, never touching self-hosted builders or R2) proving DAG planning, parallel topological `rattler-build`, offline `runtime` gates (positive and negative SONAME, load-error, `ldd` comparison, and `> 10%` copied-share fixtures), two-phase verified S3 publication with ETag preconditions against a strict local S3 server, and anonymous `pixi` installation.
  - `workflow_dispatch` pipeline (`plan`, `build-amd64`, `build-arm64`, `catalog-gate`, `publish`, `smoke-live`) with explicit `publish_mode` (`dry-run` default, `test-prefix`, `production`) and `test_prefix` input so the first real publication targets a test prefix and production publication requires explicit operator dispatch on `main`.
- Update `crates/inflexa-pkg/src/elf_audit.rs` with one predicate exemption (never a package list) for inert absent build-host absolute `DT_RPATH`/`DT_RUNPATH` entries whose nearest existing canonical ancestor is root-owned and non-group/world-writable and outside managed prefixes (`/opt/env`, `/opt/tools`, `/opt/build`, other `--prefix` roots).
- Update `crates/inflexa-pkg/src/load_check.rs` CLI checks to skip non-executable `bin/*` regular files inside the allowed roots and fail executed binaries only on spawn failure, timeout, signal termination, or dynamic-loader failures (`error while loading shared libraries` or `symbol lookup error`).
- Add `copied_executable_bytes` and `prefix_bytes` to `MaterializeSummary` in `crates/inflexa-pkg/src/materialize/` (additive fields under JSON `schema: 1`) so `inflexa-pkg materialize` itself is the single owner of the `#33` copied-share measurement.
- Activate `R2_CHANNEL_URL` (`https://packages.inflexa.dev`) in `crates/inflexa-catalog/src/lock.rs` for `default` conda package URLs only (`noarch`, `linux-64`, `linux-aarch64`), keeping `tools` isolated to `conda-forge` and `bioconda` with zero R packages.
- Update `ARCHITECTURE.md` (adding `Language and crate boundaries` next to the workspace lint policy plus builder cache and reproducibility invariants) and `README.md` to document the DAG CI pipeline, R2 publication flow, real-catalog gate checks, and activated R2 lockfile allowlist.

## Capabilities

### New Capabilities
- `dag-ci-r2-publish`: Incremental absent-package DAG planning against live R2 repodata and `pixi.lock`, single-build `noarch` and per-arch parallel topological `rattler-build` with persistent builder cache, offline `runtime` pre-upload and real-catalog gates (`materialize` symlink mode, `#33` `10%` copied-share bound, `elf-audit`, `ldd` comparison, `load-check`), two-phase digest-verified R2 publication (`rattler-build publish --to s3://...` and `rattler-index s3` with conditional ETag preconditions and test-prefix support), anonymous `pixi`/`rattler` smoke installation, and secret-free PR fixture CI on GitHub-hosted runners.

### Modified Capabilities
- `pkg-elf-audit`: Add one predicate exemption (never a package list) for inert absent absolute `DT_RPATH`/`DT_RUNPATH` entries outside the roots that nothing under our control can create.
- `pkg-load-check`: CLI checks skip regular `bin/*` files without an execute bit, count only executed binaries in `cli_binaries_checked`, and fail executed binaries only on spawn failure, timeout, signal termination, or dynamic-loader errors (`error while loading shared libraries` or `symbol lookup error`).
- `pkg-materialize`: Report `copied_executable_bytes` (strictly bytes copied by the `#33` rule in symlink mode, excluding prefix-placeholder copies) and `prefix_bytes` (total logical bytes of unique files in the materialized prefix).
- `pkg-json-results`: Add additive `copied_executable_bytes` and `prefix_bytes` fields to the `materialize` JSON result under `schema: 1`, and add the `extract` subcommand (`--json`, `--json-schema`, outcome `extracted` or `error`).
- `catalog-lockfile`: Activate `https://packages.inflexa.dev` in `inflexa-catalog check-lock` for `default` conda records only (`noarch`, `linux-64`, `linux-aarch64`).

## Impact

- Modified Rust crates: `crates/inflexa-pkg` (`cli.rs`, `lib.rs`, `extract.rs`, `elf_audit.rs`, `load_check.rs`, `materialize/`), `crates/inflexa-catalog` (`main.rs`, `lib.rs`, `lock.rs`, `dag_common.rs`, `repodata.rs`, `dag_plan.rs`, `manifest.rs`, `cache_prep.rs`), and their integration tests.
- New CI scripts and workflow changes: `scripts/dag-ci/`, `scripts/check-python-imports.py`, `.github/workflows/packages.yml`, and `.github/workflows/ci.yml` (`yaml`/`ctypes` import guard).
- Docs: `ARCHITECTURE.md`, `README.md`.
- No changes to `pixi.toml`, `pixi.lock`, `r-sources.toml`, `crates/inflexa-r-recipes`, `images/Dockerfile`, `scripts/index-channel.sh`, or `scripts/smoke-channel.sh`.
- Zero new third-party crates added to `Cargo.lock`: `crates/inflexa-catalog` reuses workspace crates already in `Cargo.lock` (`clap`, `futures-util`, `hex`, `inflexa-pkg`, `rattler_conda_types`, `rattler_digest`, `rattler_lock`, `regex`, `reqwest`, `serde`, `serde_json`, `tempfile`, `tokio`, `toml`, `url`, `walkdir`, `yaml_serde`), and `inflexa-pkg extract` adds zero new Cargo dependencies (`C293` Rule 1, `C294` Rule 5, `C305`).
- Builder machines (`["self-hosted", "inflexa-builder"]`, `["self-hosted", "inflexa-builder-arm64"]`) are registered by the user after the hosted-runner proof passes; cold bootstrap and real-catalog runs execute once builders are online.
