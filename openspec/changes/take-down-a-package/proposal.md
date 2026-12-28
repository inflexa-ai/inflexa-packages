# Take a package down

## Why

The terms of four R packages of the catalog do not let us distribute them: copykat, cosmosR, phyclust, and rngWELL. infercnv, randtoolbox, and PKPDsim need one of them. The repository has no tested way to remove a public package, and nothing stops a later run that publishes it again. Issue #167.

## What Changes

- The seven packages leave the catalog, with the packages that only they needed.
- `takedowns.toml` names each package that the catalog and the channel must not have, the reason, and its public files.
- `inflexa-catalog check-takedowns` stops when the catalog has such a package. `verify-manifest` refuses its archive, thus no publication and no promotion takes it.
- `take-down.yml` deletes exactly the files of `takedowns.toml` from a test prefix or from production, writes the index again, and examines the public address. Without the SHA-256 of the list of files it deletes nothing, and prints the list.
- `README.md` tells how to use it.

## Impact

- Specs: `dag-ci-r2-publish`, `r-recipe-generator`. Code: `crates/inflexa-catalog`, `scripts/dag-ci`, a new workflow.
- A lock file of a user that names a deleted file cannot install it again. This is the intent.
- Not in this change: the check of the license of each package, and the notice about the limits of the KEGG service (issue #167).
