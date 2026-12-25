# Change: Let R find the data of PROJ

## Why

`sf`, `terra`, and `lwgeom` load in `runtime`, but they find no coordinate reference system. The distance between two points one degree apart is 1, not 111195 m, and R shows only a warning.

## What Changes

- `inflexa-pkg materialize` makes the link `lib/R/share/proj` in a prefix that has R and `share/proj`.

## Out of Scope

- The other activation scripts of conda packages. `ARCHITECTURE.md` says that `runtime` runs none.
- Python `osgeo` of the conda package `gdal`. It has the same defect, in another folder.
- The release of `inflexa-pkg` and its pin in `images/Dockerfile`.

## Impact

- Affected files: `crates/inflexa-pkg/src/materialize/mod.rs`, `scripts/project-install/test.sh`, `ARCHITECTURE.md`, `README.md`.
- Affected spec: `openspec/specs/pkg-materialize/spec.md`.
