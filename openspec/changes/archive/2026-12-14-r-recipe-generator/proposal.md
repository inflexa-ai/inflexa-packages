# Proposal

## Why

`r-sources.toml` names the R packages of the catalog, and `ARCHITECTURE.md` settles that each one is compiled once with `rattler-build` against `conda-forge` `r-base 4.6.2` into the public channel. Nothing turns those names into `recipe.yaml` files today: `crates/inflexa-r-recipes` is a placeholder, and the upstream metadata (`PACKAGES`, `DESCRIPTION`) reaches the recipes only through hand edits. Issue #6 asks for the generator, as a library and a command, so that CI and dynamic `provisioner` runs use one code path.

## What Changes

- Implement `crates/inflexa-r-recipes` as a library and a command, `inflexa-r-recipes generate`.
- Read the upstream indexes: CRAN `PACKAGES` and Bioconductor `3.24` `PACKAGES` of `bioc`, `data/annotation`, and `data/experiment`.
- Read `DESCRIPTION` at the pinned commit of each `[[github]]` and `[[git]]` source, and of each source tarball that the closure needs.
- Resolve the closure over `Depends`, `Imports`, and `LinkingTo`. An explicit source (a GitHub or git entry) wins over an index for the same name. A `Remotes:` entry resolves a dependency that no index and no explicit source gives.
- Refuse a package name that two sources give, with the GitHub names that `inflexa-catalog check-r-sources` cannot see.
- Emit `recipe.yaml` with serde types: `noarch: generic` for a package without compiled code, an architecture recipe with compilers and `rpaths` for a package with compiled code. The native libraries of `SystemRequirements` go into `requirements.host`, so the `run_exports` of `conda-forge` bind the run dependencies.
- Map `SystemRequirements` with the case-insensitive `patterns` of the rules of `rstudio/r-system-requirements` that have a `conda-forge` counterpart, plus explicit overrides (`V8`, `arrow`, `systemfonts`).
- Build `r-v8` with the static `libv8` archive of `jeroen/build-v8-static` release `12.4.254.21` as a second pinned source, one archive and sha256 per target platform, with no `libv8` and no `icu` requirement.
- Skip a package whose name and version the configured channel already has (HTTP 404 for a subdir is an empty subdir).
- Accept ad hoc roots next to `r-sources.toml`: CRAN names (with a fallback to the CRAN `Archive` for a root that the index lacks), Bioconductor names, and `owner/repo[/subdir][@ref]` GitHub sources, where `ref` resolves to a commit.
- Tests use recorded `PACKAGES` and `DESCRIPTION` fixtures and a fake fetch layer. A live test exists and is `#[ignore]`.

## Capabilities

### New Capabilities
- `r-recipe-generator`: the `inflexa-r-recipes` library and command that turn CRAN, Bioconductor, GitHub, and git R packages into `rattler-build` recipes for `r-base 4.6.2`.

### Modified Capabilities
- `workspace-layout`: `crates/inflexa-r-recipes` implements the generator and is no longer a placeholder.

## Impact
- Affected crate: `crates/inflexa-r-recipes` (`Cargo.toml`, `src/`, `tests/`, fixtures, vendored rule files). `Cargo.toml` and `Cargo.lock` at the root gain the new dependencies.
- Dependencies added: `inflexa-catalog` (path), `r-description`, `deb822-fast`, `serde-saphyr`, `serde_json`, `regex`, `flate2`, `tar`, `rattler_conda_types`, `rattler_digest`, `reqwest` (rustls), `tokio`, `futures-util`, `async-trait`, `clap`, `thiserror`, `tempfile`, `url`, `serde`, `hex`. No `openssl-sys`, no `serde_yaml`.
- `crates/inflexa-pkg` is not touched. `crates/inflexa-pkg/Cargo.toml` does not change, so this change starts no release.
- `README.md` gains a section for the command.
- Out of scope: CI publication and builds of the recipes (#7), R2 upload, `pixi.toml` and `pixi.lock` changes, and a change of `r-sources.toml` for `RPMM` (a catalog decision for Linus).
