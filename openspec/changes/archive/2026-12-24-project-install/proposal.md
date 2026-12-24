# Proposal: one command installs a package into one project

## Why

A user must be able to install a package that the catalog does not have into one project (issue #83). It is the primary goal of the package system. Each part exists: `generate` writes a recipe, `rattler-build` builds it, `solve`, `fetch`, `materialize`, and `load-check` do the rest. No command joins them. The trial needed scripts of its own for the private channel, the versions of the base, and the generations.

## What Changes

- Add `inflexa-pkg install` with the steps `plan`, `build`, `lock`, `check`, and `activate`. Each step is one short run with its own mounts, thus code of a stranger never runs beside the files of a user.
- Add `scripts/project-install.sh`, which runs the steps in the `provisioner` and `runtime` images. It is the one command for a person and for CI.
- The active generation of a project is the `gen-<N>` with the highest number. There is no pointer. **This changes `ARCHITECTURE.md`.**
- A second install keeps the versions of the first one.
- `inflexa-r-recipes generate --json`: the report as a document, with the conda name of each root and the version of each locked package.
- The provisioner image gets `r-lock.json`, and the runtime image gets `check-exceptions.toml`.

## Capabilities

### New Capabilities
- `pkg-install`: `inflexa-pkg install` and `scripts/project-install.sh`.

### Modified Capabilities
- `pkg-cli-frame`, `pkg-json-results`: the subcommand `install` and its result.
- `container-images`: the two files.
- `r-recipe-generator`: `--json`.

## Impact

- `crates/inflexa-pkg`: a new module `install`, and changes in `cli`, `project`, `fetch`, `solve`, `load_check`, and `exceptions`.
- `crates/inflexa-r-recipes`: the JSON report.
- `scripts/project-install.sh` and its test, one job in `.github/workflows/packages.yml`, `images/Dockerfile`, `README.md`, and `ARCHITECTURE.md`.

Out of scope: conda-forge as the first source of an R package, the published recipe of an ad hoc package, the stop before a build for an unknown system library, and no second build of a package that the project has. They are the next change for #83, in `generate`. Also out of scope: the removal of a package, a smaller named environment, macOS, and Windows.
