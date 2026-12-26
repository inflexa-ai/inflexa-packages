# Design

## Context

`conda_section_hint` in `solve/hint.rs` finds the conda package that gives the PyPI package in the base lock, and proves the hint with a complete solve. Without a package in the base, it stops.

## Decisions

### The name

Without a package in the base, the conda name is the normalized PyPI name. A package whose two names differ (`torch` and `pytorch`) gets no hint.

Alternative: a search of the list of names (`solve/conda_names/names.txt`) for the conda package that gives the PyPI name. More than one conda package can give one name, thus each of them is one more trial, and no request of a user shows the need.

### The proof stays the same

The trial is the complete solve of today, for each platform, and conda must give a Python package of that name in it. A conda package that does not depend on Python gives no Python package, thus a tool with the same name gets no hint.

The trial does not depend on the text of the conflict ("no usable wheels"). A conflict with one request can also come from an absent version or from the needs of the package. When the conda request solves, the hint is true in each case. The hint of a package of the base has the same rule today.

### No drop

The trial for a package that the base does not have stops when the request needs the drop of a base package (`may_drop: false`). With the search of the drops, an old pin of a package with no wheel for the Python of the catalog waits a minute for its conflict, and the hint then gives a request that drops a part of the catalog. Measured with a release build on a loaded Mac:

| PyPI request | With the search | Without | Hint |
| --- | --- | --- | --- |
| `rdkit ==2022.9.5`, `linux-64` | 66 s | 2 s | none (25 drops) |
| `pyarrow ==10.0.1`, `linux-64` | 76 s | 2 s | none |
| `prody`, `linux-aarch64` | 20 s | 2 s | none (19 drops) |
| `basemap`, `linux-aarch64` | - | 10 s | yes (38 moves) |
| `hdbscan`, `linux-aarch64` | 1 s | 1 s | yes |

The trial still pays for the moves: `lightning ==2.0.0` on `linux-64` takes 26 s in place of 0.1 s, and gets no hint.

A project whose other requests already drop a package gets no such hint (`numpy <2` in `[dependencies]` with `hdbscan` from PyPI), although the conda request adds no drop. The hint is absent, not false.

The hint for a package that the base has does not change: it can lead to drops, and the next solve reports them.

### The text

The project of PyPI and the conda package can have the same name and different code (`polaris`). Thus the hint says "conda has a Python package `X`", and not that it gives the requested one.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| H1 | A hint comes only from a complete solve with the request in the section that it names. | `solve/hint.rs` `conda_section_hint` | `scenario_a_conflict_names_the_way_out` solves the manifest of each hint | |
| H2 | Conda gives a Python package of the requested name in that solve. | `gives_package` | the cases `no-python` and `dist` of the same test | |
| H3 | The conda package of the base has priority over the package of the same name. | the `match` on `provider` | the case `lib` | |
| H4 | The trial for a package that the base does not have drops no package of the base, and does not search for one. | `may_drop` in `solve/conda.rs` and `solve/pypi.rs` | the case `needs-drop` | |

No copy of state and no operation at the same time.

### Questions for the user

None.

## Risks / Trade-offs

- [The list of names has no row for a conda package that its source does not know] → `solve` takes the name of the conda package, and the hint has the same limit as the solve itself. A conda package that has the name of another Python project can get a hint, and the hint names the conda package.
