# A dependency that lost a function

## Why

`TCGAbiolinks` does not install with one request (#196). It has `importFrom(rvest, "%>%")`, and `rvest` 1.1.0 does not export `%>%` any more. R stops the build of `TCGAbiolinks` with "object '%>%' is not exported by 'namespace:rvest'". Its `DESCRIPTION` has no version for `rvest`, thus nothing before the build shows the fault.

Of 2485 packages of Bioconductor, 4 have such a fault, and a version of the CRAN archive repairs 3 of them (2026-12-30).

## What Changes

- An install compares the names that its new packages import with the names that their new dependencies export.
- When the newest version of a dependency of CRAN lost such a name, the install takes the newest older version that has it. The recipe of the package gets the bound, for example `r-rvest <=1.0.5`.
- The results of `plan` and `activate` name the package, the dependency, the two versions, and the lost names.
- Without an older version that has each name and that agrees with the other packages, nothing changes, and the results name the lost names.

## Impact

- Specs: `r-recipe-generator`, `pkg-install`, `pkg-json-results`, and one sentence of `r-source-lock` (a correction of the change before this one). Code: `crates/inflexa-r-recipes`, `crates/inflexa-pkg`.
- An install that takes an older version reads each source of its closure at least two times.
- An install without such a fault reads nothing more and gives the same recipes.
