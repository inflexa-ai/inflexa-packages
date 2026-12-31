# A tool uses the R of `default`

## Why

`picard` does not install on linux-64, and linux-aarch64 gets a version of 2019 (#196). The newest `picard` of bioconda needs `r-base`, and `tools` refuses each R package. But such a tool needs no R of its own: it starts `Rscript` by its name, and `/opt/env/bin` is first on `PATH`. Thus in a session with `default` at `/opt/env`, it always gets the R of `default`.

## What Changes

- The solve of `tools` knows that `r-base` of the solved `default` is there. It adds no R package to `tools`, and it does not change `default`.
- A tool that needs an R package, or another version of R, still stops, also when an old version needs none. The message names that R package before `r-base`, and it names the R of the project.
- A hint, and the request for a newer version, are true also when they move R in `default`.

## Impact

- Spec: `pkg-solve`. Code: `crates/inflexa-pkg/src/solve/` (`mod.rs`, `conda.rs`).
- Other tools that need R and no R package also install, for example `macs2`, `rseqc`, `stacks`, and `vardict-java`. Of the 98 comparison requests with a tool, only the two of `picard` get another lock.
- `check-lock`, `materialize`, and the base catalog do not change: they still refuse each R package in `tools`.
