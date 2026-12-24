# Change: Write only the recipes that a run can build

## Why

A dispatch that adds one R package writes the recipes of all packages of `r-lock.json`. In run 51428075363 the step took 4 min 31 s, and about 4 min of it is for packages that the channel can already have. For each one, `generate` downloads the source archive and the published recipe.

`packages.yml` gives all recipes to `dag-plan` for one reason: `dag-plan` reads the dependencies from them. `r-lock.json` has the same dependencies.

The review of pull request 88 also left small findings in the same files. This change fixes them.

## What Changes

- `packages.yml` runs `generate` with `--channel`, thus a package that the channel has gets no recipe.
- `dag-plan` gets `--r-lock`. It takes each package without a recipe from the lock: its version and its dependencies. `dag-plan` decides what a run builds, with one exception: a published version keeps its kind (`noarch` or compiled), because `generate` writes no recipe for it. `dag-plan` fails when a package has no recipe and the channel does not have it, when a recipe and the lock have different versions, and when a package that the run builds needs an unknown R package.
- A record of a passed catalog gate counts only when `crates/` is also the same. Before, a reverted commit in `crates/` could write a false record.
- `plan` fails when `plan.json` is empty or has no list of the locked packages.
- A catalog gate uses a record only when the search for it succeeded.
- One function makes the conda name of an R package, in place of a copy in each file.
- The two `linux-aarch64` jobs share their outputs, and more tests guard the rules of `shorter-package-run`.

## Out of Scope

- `build.sh`, `common.sh`, `gate.sh`, `publish.sh`, and the behavior of the generator.
- A gate that loads a new version of a package with the old packages that need it.

## Impact

- Affected files: `.github/workflows/packages.yml`, `crates/inflexa-catalog` (`dag_plan.rs`, `r_lock.rs`, `main.rs`, tests), `crates/inflexa-r-recipes` (`generate.rs`, `builder.rs`, tests), `crates/inflexa-pkg/tests/fetch.rs`, `README.md`, `ARCHITECTURE.md`.
- Affected spec: `openspec/specs/dag-ci-r2-publish/spec.md`.
- No time is saved before the first publication, because the channel has no package.
