# Tasks

- [x] 1.1 Cases with no wheel in `scenario_a_conflict_names_the_way_out`: a conda package of the same name, no version for the request, no Python package, no conda package, and a package of the base with another name.
- [x] 1.2 `conda_section_hint` takes the PyPI name when the base has no package.
- [x] 1.3 The trial for a package that the base does not have stops before the search for the drops, and the text of its hint claims only the name.
- [x] 1.4 Run the real request of `hdbscan` on the real `pixi.lock`, and the manifest that obeys the hint.
