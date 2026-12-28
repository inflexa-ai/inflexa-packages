# Stop a solve that needs another version of R

## Why

The base has 748 packages that need `r-base ==4.6.2`. A conda request that needs another R (`prophet`, `r-base <4.6`, `gdal 3.9.*`) can solve only without all of them. `solve` finds this out one package at a time, and the person gets no result after minutes. Issue #149.

## What Changes

- When the packages of the base do not all stay, `solve` first asks if the requests solve with the R of the base. When they do not, it stops with a conflict (exit code 3) that names the requests and `r-base ==4.6.2`.
- The search for the packages to drop keeps the R of the base. Thus a library never stays in place of R.
- The conflict has a hint when PyPI has the package and the project solves with it.
- A request that keeps the R of the base, but drops more than 20 of its R packages (`r-sf`, `r-terra`, `libprotobuf <6`), also stops with a conflict. On main it has no result, or a project without 132 or more R packages after 8 to 14 minutes. `README.md` gives the way out for an R package, `--cran`.
- The rule applies only when a package of the base needs `r-base`.

## Impact

- Specs: `pkg-solve`, and one license row of `r-recipe-generator`. Code: `crates/inflexa-pkg/src/solve/` (`conda.rs`, `explain.rs`, `hint.rs`, `result.rs`, and the calls in `pypi.rs`).
- `install` uses the same solve.
- No new flag, no new field in the JSON, no new dependency.
