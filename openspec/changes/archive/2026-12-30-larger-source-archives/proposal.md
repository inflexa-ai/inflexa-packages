# Larger source archives

## Why

`ReactomePA` does not install. It needs `reactome.db`, a download of 318 MiB that unpacks to 1.33 GiB (#196). The generator has a limit of 1 GiB for each of the two sizes, and its message says "response", also when the unpacked size is the problem. A package can unpack to 8 GiB when the project installs it, thus the smaller limit of its source protects nothing.

## What Changes

- The limit of the unpacked size of a source archive is 8 GiB, the limit of an unpacked package. One constant has it.
- The error names the limit that stopped the run: the download or the unpacked size.
- `generate --json` gives the unpacked size of each source archive.
- When a source unpacks to more than 1 GiB, `install build` compares the free disk with the disk that the builds can use, before the first build.

## Impact

- Specs: `r-recipe-generator`, `pkg-install`. Code: `crates/inflexa-r-recipes`, `crates/inflexa-pkg`.
- `fs4` is a direct dependency of `inflexa-pkg`. The lock has it already, through `rattler_cache`. The standard library cannot read the free disk.
- The limit of the download stays 1 GiB. Of the 1365 data packages of Bioconductor, 10 have a larger archive, up to 5.7 GiB (2026-12-30).
