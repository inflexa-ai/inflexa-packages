# Design

## Why PROJ does not find its data
PROJ looks beside its library first. It takes the path of `libproj.so`, and removes the last two parts as text. R loads the library through the RPATH of a package, `lib/R/library/sf/libs/../../../../libproj.so.25`, thus PROJ looks in `lib/R/share/proj`. Then it uses its built-in path. conda replaces the build prefix there and fills the rest of the constant with NUL bytes, thus this path does not work. conda-forge sets `PROJ_DATA` in an activation script, and `runtime` runs no activation script.

## Why a link
- `PROJ_DATA` in the environment of the image also reaches Python, and `rasterio` takes it before the data of its own wheel.
- A site file of R (`R_ENVIRON`) reaches only R, but R does not read it with `--vanilla`.
- The link needs no variable. All packages in `lib/R/library` have the same depth, thus one link is sufficient. A value of the user in `PROJ_DATA` still comes first.

A package that has its own `lib/R/share/proj` keeps it.

In `r-base` of conda-forge, `lib/R/share` is a real folder. A prefix with another layout is not one that this change knows, thus `materialize` stops. It does not support the layout, and it does not go on without the link, because then a distance is wrong with only a warning.

## Limits
- `vapour` and `gdalraster` get `libproj` through `libgdal`. Thus the result also depends on the RPATH of `libgdal`, which is `$ORIGIN/` today. With `$ORIGIN/.`, PROJ would look in `lib/share/proj`.
- Python `osgeo` of the conda package `gdal` has the same defect: PROJ looks in `lib/python<X.Y>/share/proj`. This change does not repair it.
- Remove the link when `proj` of conda-forge finds its data by its built-in path.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| D1 | In a prefix with `share/proj` and `lib/R/share`, `lib/R/share/proj` resolves to `share/proj` of the same prefix | `link_proj_data_for_r` | `scenario_r_finds_the_data_of_proj_in_its_own_share_folder`: `both` | |
| D2 | The link is relative and stays in the prefix | `link_proj_data_for_r` | the same test: `both` | |
| D3 | A prefix without R or without PROJ gets no link and no folder | `link_proj_data_for_r` | the same test: `only-r`, `only-proj` | |
| D4 | The data of a package stays | `link_proj_data_for_r` | the same test: `own` | K4, 107-C6 |
| D5 | `sf` measures in metres with `Rscript --vanilla` and no variable | the link | `case_geospatial` of `scripts/project-install/test.sh` | 107-C7 |
| D6 | A `lib/R/share` that a link leads to another folder stops `materialize`. A file or a broken link there counts as a prefix without R, because no real package has it | `link_proj_data_for_r` | the same test: `linked` | 107-C1, 107-T1, 107-T2, 107-C9, K6, K7, K10 |

There is no copy of state and no concurrency: `materialize` writes a new prefix, and it is the only writer.
