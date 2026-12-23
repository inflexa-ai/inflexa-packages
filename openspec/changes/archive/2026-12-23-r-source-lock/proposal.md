# Proposal

## Why

`inflexa-r-recipes generate` reads the live CRAN and Bioconductor indexes at each run, and takes the newest commit of each repository that only a `Remotes:` field names. In 14 hours 5 packages changed, and 176 of 747 recipes had to build again with no request of a person. A user who installs one more package has the same problem: each dependency that moved upstream builds from source. Issue #7 asks that a new upstream version changes no plan and that an added package builds only itself and its new dependencies.

## What Changes

- Add `r-lock.json`: one row for each R package of the closure of `r-sources.toml`, with its version, its source, the sha256 of its archive, its dependencies, and its published recipe.
- Add `inflexa-r-recipes lock`, the only writer. It keeps each row that agrees with `r-sources.toml`, adds the absent rows, and moves a row only when a person names it (`--update`, `--update-all`) or when a requirement forces it.
- **BREAKING** `generate --sources` needs `--lock`, takes each package from its row, and reads no index, no branch, and no tag.
- `generate` with ad hoc roots takes an optional `--lock`. The locked packages keep their versions and get no recipe. Without `--lock` nothing changes.
- **BREAKING** `generate --sources` refuses ad hoc roots.
- **BREAKING** Remove `r-published.json`, `--published`, and `--update-published`. The pin of the published recipe is a field of the row.
- `check-r-sources` also makes sure that `r-lock.json` agrees with `r-sources.toml`, with no network.
- Name `RadialMR`, `MRMix`, and `MR-PRESSO` in `r-sources.toml`, each with its commit.
- A source of Bioconductor software that left its first URL comes from the `Archive/` folder of its release.

## Capabilities

### New Capabilities

- `r-source-lock`: the lock of the R sources: its format, its agreement with `r-sources.toml`, the command that writes it, and how a run uses it.

### Modified Capabilities

- `r-recipe-generator`: the catalog run reads the lock instead of the indexes, the moved tag is refused by `lock`, and the pins of the published recipes move into the lock.

## Impact

- `crates/inflexa-catalog`: a new module for the lock, `check-r-sources`, and the source cache of the builder.
- `crates/inflexa-r-recipes`: `lock`, `generate`, the resolver, and the pins of the published recipes.
- `.github/workflows/packages.yml`, `README.md`, `ARCHITECTURE.md`, `r-sources.toml`.
- No runtime variable and no secret changes. The recipes of the catalog stay equal byte for byte.
