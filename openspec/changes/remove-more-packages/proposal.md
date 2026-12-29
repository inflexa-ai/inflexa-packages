# Remove more packages that we cannot distribute

## Why

The terms of GENIE3, SomaDataIO, ChAMPdata, liana, and ms_deisotope do not let us distribute them. ChAMP needs ChAMPdata. Issue #167.

## What Changes

- GENIE3, SomaDataIO, ChAMP, and ChAMPdata leave the catalog, and get a row in `takedowns.toml`. liana and ms_deisotope leave the base. They were never in our channel, thus they have no row.
- The packages that only the removed ones needed leave too, except the ones that have their own users: goseq, globaltest, DNAcopy, wateRmelon, mofax, and plotnine become direct entries. psims becomes one, so that lxml and sqlalchemy stay conda packages.
- RPMM stays in `r-sources.toml`. A user install of ChAMP needs it, and finds it only there.
- `take-down.sh` finds a `.tar.bz2` archive of a listed package too, and a row can name it. `check-taken-down.sh` fails when the public address does not have the complete index. No request to the store reads the `.curlrc` of the machine.
- `README.md` tells that a promotion ends red while its target has a listed package.

## Impact

- Specs: `catalog-manifest`, `dag-ci-r2-publish`.
- A user can still install each of these packages into a project, from its own source.
- The list of `takedowns.toml` changes, thus each `files_sha256` of an earlier list is not valid now.
- Not in this change: the check of the license of each package (issue #167).
