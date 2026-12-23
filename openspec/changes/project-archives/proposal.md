# Proposal: the archives and the messages of a project install

## Why

A user must be able to install a package that the catalog does not have into one project (issue #83). A trial showed three obstacles that do not need the install command itself:

- No shipped command downloads the archives of a solved `project.lock`. The trial needed a script for it.
- `materialize --custom-pkgs` ignores a `.tar.bz2` archive. conda-forge has some older packages in that format only, thus an environment with `pandas` 1.5.3 stops with "the package is absent", although the file is there.
- A conflict of `solve` does not name the way out. A user who writes `seqkit` in `[dependencies]` reads "No candidates were found", and nothing names `[tools.dependencies]`.

## What Changes

- Add `inflexa-pkg fetch`: it downloads each archive that one environment of a lock has and the base catalog does not have.
- `materialize --custom-pkgs` accepts `.tar.bz2`, and an archive that the lock names comes before the package of the base with the same name, version, and build.
- A conflict of `solve` gets a `hint`: one sentence that names the section of `project.toml` that solves the problem, or null.
- `inflexa-catalog` uses the download code of `inflexa-pkg`, so that one function verifies a downloaded archive.

## Capabilities

### New Capabilities
- `pkg-fetch`: `inflexa-pkg fetch`, the download of the archives that the base catalog does not have.

### Modified Capabilities
- `pkg-materialize`: `custom-pkgs/` can hold `.tar.bz2`, and comes before `pkg-cache/`.
- `pkg-solve`: a Tier 4 conflict has a hint.
- `pkg-json-results`: the field `hint` of `conflict`, and the result of `fetch`.
- `pkg-cli-frame`: the subcommands `extract` and `fetch` are in the list.

## Impact

- `crates/inflexa-pkg`: a new module `fetch`, and changes in `cli`, `error`, `materialize/conda`, and `solve`.
- `crates/inflexa-catalog/src/cache_prep.rs`: `fetch_verified_archive` calls `inflexa-pkg`.
- `README.md`.
- No change to `images/`, to a workflow, or to `inflexa-r-recipes`.

Out of scope: the install command, the generations, and conda-forge as the first source. They are the next changes for #83.
