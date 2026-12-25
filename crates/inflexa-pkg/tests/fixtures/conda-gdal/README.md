# conda fixture: the moves of `gdal 3.9.*`

`records.json` has real records of conda-forge for the regression test of the count of solves (#47):

- `base`: the file names of the conda packages of `default` for `linux-aarch64` in the `pixi.lock` of this repository.
- `records`: the records of these packages, and the records of the solution of `gdal 3.9.*` with this base on 2026-12-25.

The records come from the lockfiles, thus they keep `depends`, `constrains`, `build`, and `timestamp`. The test writes them as a local channel.

The channel has no other version of a package. As a result, the moves and the count of solves differ from a solve with the complete conda-forge.
