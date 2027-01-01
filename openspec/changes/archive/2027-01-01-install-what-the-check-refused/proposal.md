# Correct three faults that the first 300 packages showed

## Why

The run of the first 300 packages (#213) found three faults of ours. The check starts Python with `-I`, which Python 2.7 does not know, thus it gives a false cause for `strelka`, and for `manta` on arm64 (F11). The two still do not install after this change: they move `tools` of the base to Python 2.7, and `executing` of the base does not load there. `ensembl-vep` has the link `bin/modules` to a folder, and the check refuses it (F12). The repository of `MERINGUE` has compiled files of another machine, and `make` takes them (F14).

## What Changes

- The check starts each Python without `-I`. The environment is clear, and `HOME` and the working directory are empty folders.
- The check passes over a link in `bin/` to a folder inside the prefix.
- The script of a package with `src` from a git repository deletes `src/*.o` and `src/*.so` first.

## Impact

- Specs: `pkg-load-check`, `r-recipe-generator`. Code: `inflexa-pkg` (`load_check.rs`, `install/table.rs`), `inflexa-r-recipes` (`builder.rs`).
