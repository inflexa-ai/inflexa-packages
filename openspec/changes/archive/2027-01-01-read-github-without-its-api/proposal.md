# GitHub without its API

## Why

The API of GitHub permits 60 requests in one hour for all clients behind one address (#213, F8). An install of a package of GitHub needs some of them for each package, thus the installs of more than one person behind one address stop. A token moves the limit, and a person then must have one.

## What Changes

- `git ls-remote` gives the commit of a branch, a tag, or the default branch. One shallow fetch without the contents of the files gives the tree, and `git` then reads only the files that the generator asks for.
- A GitHub source and a `[[git]]` source of the catalog use the same code.
- The generator reads no `GITHUB_TOKEN`. `scripts/project-install.sh` gives the token to `plan` until its pinned images have this generator.

## Impact

- Specs: `r-recipe-generator`, `pkg-cli-frame`. Code: `crates/inflexa-r-recipes`, `crates/inflexa-pkg/src/retry.rs`, `.github/workflows/packages.yml`.
