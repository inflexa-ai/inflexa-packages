# Install without a tarball of R

## Why

`R CMD INSTALL --build` packs the installed package into a tarball after the install. No step of ours reads this tarball: `rattler-build` makes the archive from the installed files. For `reactome.db`, the tarball took 305.6 s of the 485.1 s of the whole install of `ReactomePA` (run 52747267822, linux-64).

## What Changes

- Each script that the generator writes has `R CMD INSTALL .`, for an install and for the catalog.
- A script of a published recipe does not change.
- A package that our channel has does not change: the generator skips it.

## Impact

- Spec: `r-recipe-generator`, `pkg-install` (one scenario). Code: `crates/inflexa-r-recipes`.
- A package that such a script builds does not have the file `SHA256` any more. R writes this list of digests only for a tarball. `paths.json` of the archive has a digest of each file.
