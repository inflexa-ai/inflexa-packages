# Change: Write only the recipes that a run can build

## Why

A dispatch that adds one R package writes the recipes of all packages of `r-lock.json`. In run 51428075363 the step took 4 min 31 s, and about 4 min of it is for packages that the channel can already have. For each one, `generate` downloads the source archive and the published recipe.

`packages.yml` gives all recipes to `dag-plan` for one reason: `dag-plan` reads the dependencies from them. `r-lock.json` has the same dependencies.

The review of pull request 88 also left small findings in the same files. This change fixes them.

## What Changes

- `packages.yml` runs `generate` with `--channel`, thus a package that the channel has gets no recipe.
- `dag-plan` gets `--r-lock`. It takes each package without a recipe from the lock: its version and its dependencies. `dag-plan` stays the only place that decides what a run builds. When a package has no recipe and the channel does not have it, `dag-plan` fails.
- A record of a passed catalog gate counts only when `crates/` is also the same. Before, a reverted commit in `crates/` could write a false record.
- `plan` fails when `plan.json` has no list of the locked packages.
- The two `linux-aarch64` jobs share their outputs, and more tests guard the rules of `shorter-package-run`.

## Out of Scope

- `build.sh`, `common.sh`, `gate.sh`, `publish.sh`, and the generator itself.
- A gate that loads a new version of a package with the old packages that need it.

## Impact

- Affected files: `.github/workflows/packages.yml`, `crates/inflexa-catalog` (`dag_plan.rs`, `r_lock.rs`, `main.rs`, tests), `crates/inflexa-r-recipes/tests/generate.rs`, `README.md`, `ARCHITECTURE.md`.
- Affected spec: `openspec/specs/dag-ci-r2-publish/spec.md`.
- No time is saved before the first publication, because the channel has no package.
