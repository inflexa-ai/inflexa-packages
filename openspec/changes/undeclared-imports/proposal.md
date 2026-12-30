# Undeclared imports

## Why

`seurat-wrappers` and `SnapATAC` do not install with one request (#196). Their `NAMESPACE` imports from packages that `DESCRIPTION` does not name: `R.utils` and `reticulate`, and `doSNOW` and `plot3D`. CRAN and Bioconductor refuse such a package, and GitHub does not. The build then fails, one absent package at a time, after minutes. A build log can add only a package that the project has already, and only one in each round.

Of 740 R tools on GitHub, 72 have this fault, and 32 of them miss more than one package (2026-12-30).

## What Changes

- An install reads the `NAMESPACE` of each GitHub package, and gives the package each import that `DESCRIPTION` does not name.
- The result names each one as a repair, for example `r-snapatac=package:r-dosnow`. `project.toml` does not keep it, because each install finds it again.
- A name that no source has gives a note.
- A `License` field names at most 10 files (a finding of the review of #199).

## Impact

- Specs: `r-recipe-generator`, `pkg-install`. Code: `crates/inflexa-r-recipes`, `crates/inflexa-pkg`.
- One more request to GitHub for each GitHub package. Without a token, GitHub permits 60 requests in one hour.
- `NAMESPACE` has the same author and the same trust as `DESCRIPTION`. A build log still adds no package of CRAN.
