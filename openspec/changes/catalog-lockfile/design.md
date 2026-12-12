# Design

## Context

`inflexa-ai/inflexa-packages` is a new public repository containing root governance files only (`3418446`). See `proposal.md` for motivation and scope boundaries.

Live probes against `conda-forge`, `bioconda`, CRAN, Bioconductor `3.24`, GitHub, Debian `trixie`, and `pixi 0.86.0` established key constraints that shape this design:

1. `https://packages.inflexa.ai` does not exist until #7; R build inputs live in `r-sources.toml` in #3 and compiled `r-*` packages join `pixi.toml` and `pixi.lock` in #7.
2. `bioconda::cellsnp-lite` (`linux-aarch64`, `htslib <1.23` → `libdeflate 1.22`) and `bioconda::eagle2` (`linux-64`, `boost-cpp >=1.85` → `icu <78`) are mathematically incompatible with `conda-forge::r-base 4.6.2` (`libdeflate >=1.25`, `icu >=78.3`) in one conda solve. All `bioconda` CLI tools solve cleanly together in a separate `tools` environment.
3. `bioconda::plink2` now ships `2.0.0b1.post4` for both `linux-64` and `linux-aarch64`.
4. `conda-forge` ships no Chromium package; Debian `trixie` ships official signed `chromium-headless-shell` (556 MB installed) for both `amd64` and `arm64`, which belongs in `ghcr.io/inflexa-ai/sandbox` (`inflexa#1025`), not `/opt/env` or `runtime`.
5. `conda-forge::libv8` is abandoned at `8.9.83` (`icu 73`) and conflicts with `r-base 4.6.2`; `r-v8` builds with `DOWNLOAD_STATIC_LIBV8=1` and a pinned archive SHA-256 in #6.
6. `WGCNA` lives on CRAN (not Bioconductor `3.24`). `cosmosR` is absent from Bioconductor `3.24` Linux `PACKAGES` due to an upstream build failure and is pinned to its `RELEASE_3_24` git commit (`208168d0e76b3e31f108ae38e08775f32cfececb`).

## Goals / Non-Goals

**Goals:**
- Use `pixi.toml` directly as the human-edited package manifest so contributors run `pixi add`, `pixi update`, and `pixi lock` natively with zero wrapper DSL.
- Isolate upstream R build inputs for #6 in a minimal `r-sources.toml` validated by `inflexa-catalog check-r-sources`.
- Commit a verified multi-arch `pixi.lock` (`rattler_lock` V7) with channel-isolated `default` (`conda-forge` only) and `tools` (`conda-forge` + `bioconda`) environments for `linux-64` and `linux-aarch64`, checked in CI with `pixi lock --check` and `inflexa-catalog check-lock`.
- Establish the Rust workspace layout for `inflexa-catalog`, `inflexa-pkg` (#4), and `inflexa-r-recipes` (#6).
- Document all public contracts and traps in `ARCHITECTURE.md` (in STE).

**Non-Goals:**
- Introducing a custom YAML manifest or schema/renderer DSL over `pixi.toml`.
- Implementing `inflexa-pkg` subcommands (#4), container images (#5), R recipe generation (#6), R2 channel publication (#7), warm scripts (#8), or SquashFS assembly (#9).
- Putting Chromium into `/opt/env` or `ghcr.io/inflexa-ai/runtime`.
- Putting private cloud identifiers or private repository internals into any file.

## Decisions

### 1. Direct `pixi.toml` plus minimal `r-sources.toml` instead of a custom catalog DSL
**Decision:** Edit `pixi.toml` directly for `conda-forge`, `bioconda` CLI tools, and PyPI dependencies, with TOML comments recording rationale. Put only the upstream R recipe inputs (`bioconductor`, `cran`, `bioc`, `[[github]]`, `[[git]]`) in `r-sources.toml`.
**Rationale:** Eliminates a custom PEP 508 parser, conda matchspec parser, JSON schema layer, and YAML-to-TOML renderer that duplicated `pixi`. Native `pixi add`, `pixi update`, and `pixi lock` work directly.
**Alternatives considered:** Maintaining a custom `catalog.yaml` + `catalog.schema.json` + `render-pixi` generator (rejected as an unnecessary abstraction over `pixi.toml`).

### 2. Small Rust checker crate `inflexa-catalog` and `pixi.lock` threat model
**Decision:** Keep `crates/inflexa-catalog` minimal with two subcommands:
- `check-r-sources`: validates human-edited `r-sources.toml` syntax, R package names, duplicate detection, exact 40-character `commit` SHAs, safe optional `tag` labels, and `ALLOWED_GIT_HOSTS` URLs.
- `check-lock`: reads `pixi.lock` with `rattler_lock` (the crate `pixi` uses to write it, version `0.35`, with workspace `rust-version = "1.98"` for `Option::map_or_default`) and verifies the single invariant `pixi.toml` cannot express: on every platform, the solved `tools` environment contains no `r`, `r-*`, `_r-*`, or `bioconductor-*` conda package.

**Threat model:** `pixi` generates `pixi.lock`, `pixi lock --check` keeps `pixi.lock` aligned with `pixi.toml`, and a maintainer approves each pull request. This repository does not validate the artifact integrity of `pixi.lock` (URL hosts, checksums, wheel filenames, or YAML schema overrides). `pixi.toml` already isolates `default` to `conda-forge` (`[workspace] channels = ["conda-forge"]` and `tools = { features = ["tools"], no-default-feature = true }`).

**Why `rattler_lock` instead of `pixi.toml` constraints or a hand-rolled YAML parser:** `pixi v0.86.0` `[feature.tools.constraints]` (`https://pixi.prefix.dev/v0.86.0/reference/pixi_manifest/#constraints`) accepts exact conda package names only (`0-9, a-z, A-Z, -, _, .`) and cannot express wildcard prefix bans (`r-*`, `_r-*`, `bioconductor-*`). Reading `pixi.lock` with `rattler_lock` keeps `lock.rs` to ~50 lines without maintaining a second lockfile parser, and `#4` (`inflexa-pkg`) shares the `rattler_*` crates in the same workspace.

**Dependencies chosen (minimal, audited):**
- `rattler_lock`: official lockfile reader matching `pixi`'s V7 format (shared with `#4`).
- `serde` (`derive`): standard deserialization for `r-sources.toml`.
- `toml`: parses `r-sources.toml` with native duplicate-key rejection.
- `tempfile` (dev-dependency): isolated temporary test fixtures.
- Plain `std::env::args()` for CLI parsing (no `clap`).
**Alternatives considered:** Hand-rolling a YAML lockfile parser and artifact integrity verifier over `serde_yaml_ng` (rejected: bloated to 860+ lines duplicating `rattler_lock` and fighting the generated-lockfile threat model).

### 3. Strict channel isolation via `pixi` feature channels (`default` vs `tools`)
**Decision:** Configure `[workspace] channels = ["conda-forge"]` with `channel-priority = "strict"`, and attach `bioconda` exclusively via `[feature.tools] channels = ["conda-forge", "bioconda"]` with `tools = { features = ["tools"], no-default-feature = true }`. Include `python = { version = "3.12.*", channel = "conda-forge" }` in `tools` so `mageck` selects its `py312` build (`_8`) rather than the `py310` build (`_9`) that drags `bioconductor-depmap` and `texlive-core`.
**Rationale:** Enforces the `default`/`tools` isolation invariants from #3 structurally: `bioconda` cannot enter `default` (`/opt/env`), all `bioconda` CLI tools (including `cellsnp-lite` on `linux-aarch64`, `eagle2` on `linux-64`, and `plink2` on both) solve cleanly without conflicting with `r-base 4.6.2`'s `libdeflate`, `icu`, and `gsl`, and `mageck`'s Python dependencies stay isolated inside `/opt/tools`.
**Alternatives considered:** Putting `bioconda` at workspace level with per-package channels (exposes `default` to `bioconda`); rebuilding `cellsnp-lite` and `eagle2` in #7 (adds recurring C++ maintenance).

### 4. Structured exact pins in `r-sources.toml`
**Decision:** Require `[[github]]` entries to declare `repo` (`owner/repo`) and a mandatory 40-character lowercase hex `commit` SHA, with an optional `tag` label (validated as a safe git tag under `refs/tags/<tag>`, forbidding floating names like `HEAD`, `main`, `master`, `devel`, `dev`, `latest`, `nightly`, `stable`, `release`, `canary`, `edge`, `..`, trailing `.`, `.lock`, and slashes; verified against `commit` in #6), with `deny_unknown_fields` preventing `branch` or generic `ref`. Require `[[git]]` entries to declare `name`, an `https://` `url` on an explicit git host allowlist (`ALLOWED_GIT_HOSTS`, initially `["git.bioconductor.org"]`) with a repository path (forbidding ports, userinfo, queries, fragments, unapproved hosts, traversal, and metacharacters), and a 40-character lowercase hex `commit`.
**Rationale:** Prevents floating `HEAD` or branch ambiguity offline before #6 fetches any upstream repository.

### 5. Reproducible cross-platform `pixi lock` workflow
**Decision:** Pin `pixi` `v0.86.0` in CI (`prefix-dev/setup-pixi` pinned to a commit SHA, `run-install: false`, `cache: false`) running on `ubuntu-latest` (`linux-64`), where `linux-64` is a target platform so `pixi` solves both `linux-64` and `linux-aarch64`. Document running `docker run --rm -v "$PWD:/work" -w /work ghcr.io/prefix-dev/pixi:0.86.0 pixi lock` for macOS contributors.

## Risks / Trade-offs

- **[PyPI sdist resolution on macOS]** Contributors on macOS cannot run native `pixi lock` directly because `osx-arm64` is not in `platforms`. → Document the single-command `docker run ... ghcr.io/prefix-dev/pixi:0.86.0 pixi lock` flow in `README.md`.
- **[`samtools`/`bcftools` version pins in `tools`]** Pinning `samtools ==1.22.1` and `bcftools ==1.22` keeps `samtools` and `bcftools` aligned across `linux-64` and `linux-aarch64` under the `linux-aarch64` `cellsnp-lite` `htslib (<1.23)` cap. → Document the reason directly in `pixi.toml` comments.
- **[Known gap: edited URL host in `pixi.lock`]** Live testing with `pixi 0.86.0` proved that `pixi lock --check` exits 0 (`Lock-file was already up-to-date`) when the host of a conda package URL inside `pixi.lock` is edited without changing package identity. Because `inflexa-catalog check-lock` does not inspect URL hosts in `pixi.lock`, maintainer review of the `pixi.lock` diff on each pull request is the only guard against an edited URL host.
- **[`cosmosR` git pin]** `cosmosR` is pinned to Bioconductor `RELEASE_3_24` commit `208168d0e76b3e31f108ae38e08775f32cfececb` in `r-sources.toml` `[[git]]` because its Linux source tarball failed upstream in Bioc `3.24` `PACKAGES`. → Document the reason in `r-sources.toml` comments so #6 builds it from git.
