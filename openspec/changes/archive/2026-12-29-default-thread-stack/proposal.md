# Threads of preprocessCore start on linux-64

## Why

`preprocessCore::normalize.quantiles` stops in each call on linux-64 with `return code from pthread_create() is 22`. `affy`, `minfi`, `WGCNA`, `MSstats`, `lumi`, `ChAMP`, and `methylclock` call it. The library asks for a thread stack of 20 KiB. glibc puts the static thread-local storage of the process into this stack, and OpenBLAS alone has 140 KiB of it. The package of bioconda has the same fault. No acceptance test calls the function, thus the suite was green.

## What Changes

- The generator patches the source of `preprocessCore`: a thread gets the default stack of the system.
- The same patch corrects `subColSummarizeMedianpolish`. Its threads compute the median, not the median polish, with no error. The small stack hid this on linux-64.
- An override with a patch names the file of the patch and what can occur without it. The patches with a `delayedAssign` keep their file name.
- The acceptance suite gets a test that calls each function of `preprocessCore` with threads, and the test of `WGCNA` normalizes quantiles.

## Impact

- Specs: `r-recipe-generator`, `acceptance-suite`. Code: `crates/inflexa-r-recipes/src/sysreqs.rs` and `generate.rs`, `scripts/acceptance/tests/`.
- The recipe of `r-preprocesscore` changes, and its version does not. The published package stays as it is. The correction has the build number 1 in `corrections.toml`.
- The suite is red until the base has the correction: on linux-64 because no thread starts, and on linux-aarch64 because of `subColSummarizeMedianpolish`.
