# Design

## Context

`pypi_names` in `solve/pypi.rs` decides which Python packages a conda record gives. Its callers are the PyPI solve (a constraint and an installed package for each name), the hint of a conflict, and `install/check.rs`. A record of the base has the PyPI names that pixi wrote into the lock (`purls`), and `preserve_base_purls` copies them to a newer record of the same package. Any other record has none, and then the function takes the conda name when the record depends on Python.

PyPI can have one project under two names, and a conda archive has the metadata of only one of them. A wrong name has two different results:

- A name is missing: the wheel stays beside the conda package, and `materialize` refuses the environment. The user sees an error.
- A name is too much: the wheel goes away and nothing gives the package. Nothing reports it.

Thus a doubtful name must stay out of the list. The own name of a conda package is the exception: `solve` counts it today, and section 2 keeps it.

## Goals / Non-Goals

**Goals:** each Python package one time in an environment. No environment in which parallel R code crashes because of a request.

**Non-Goals:** no constraint on the build of `libopenblas` (decided 2026-12-25: a constraint makes conda take an old pytorch and moves other packages back), no network request for names in a user install, no change of `purls` in a lock, no change of `materialize`.

## Decisions

### 1. The list holds the names of the newest archive

`parselmouth` publishes two forms of its data:

- One map with the names of all versions of a package together. A row with more than one name can be false for the version of today: `ansible` has `setuptools`, `inkscape` has `lxml`. A filter on the names was measured against the exact names of the newest archives, for the 1047 rows with a name that differs: it is wrong for real packages (`cvxpy-base` gets `unknown`, `jupyter-sphinx` gets `fastjsonschema`).
- One file for each archive, with the exact names in it.

The command reads the map only to find the packages to ask for. The names of a row come from the newest archive of the package on `linux-64`, `linux-aarch64`, or `noarch`. The order of the archives is the time of their build, then their file name. When `parselmouth` does not have an archive yet, the next older one decides, and the command asks for at most 5. When it has none of them, the command names the package on stderr and writes no row.

An archive can hold a vendored copy of another project: `flit-core` holds `tomli`, `py` holds `iniconfig`. In an archive with more than one name, a name stays out when the channel has a conda package of that name now, and the map of all versions gives the name to it.

A row exists only when the archive gives another name than the one of the conda package.

### 2. One place reads the list

`pypi_names` reads it when the record has no `purls`. Thus each caller gets the same names, also for a lock that an older version wrote. The names do not go into the `purls` of a new lock: that would be a second copy.

The `purls` of the record win. Without them, the names of the row and the own name of the conda package count together, the own name when the record depends on Python. A row only adds names, thus no request gives a double package that it did not give before this change.

The first version of this change let a row replace the own name. That was wrong for `cvxpy-base`: its archive has the metadata of `cvxpy`, the base has the wheel `cvxpy-base`, and PyPI has the two names for one project. `--conda cvxpy` then gave the package two times. Measured on 2026-12-26: 903 packages with a row depend on Python and do not give their own name, and PyPI has a project with that name for 174 of them. For many it is the same project (`tensorflow-probability`, `mmengine`, `segment-anything`, `daal4py`). For some it is a different one (`mss`, `modal`, `quaternion`): there a conda request removes the wheel of the other project with no message, as it does without the list. No data of the source tells the two cases apart, and a wheel with the name of a different project beside that conda package is rare.

A record with an empty `purls` gives no Python package, and nothing after it counts: pixi writes it for `glib`, which depends on Python. Only a record with no `purls` at all goes to the list.

The list is plain text: a comment with the source and the date, then one line for each conda package with its PyPI names. The diff of an update shows each package. The binary holds it (`include_str!`), and reads it one time.

### 3. The openblas stop

After the conda solve of `default` or of a named environment, `solve` compares the build of `libopenblas` in the base and in the solution. The base has a build that starts with `pthreads`, and the solution has one that starts with `openmp`: the result is a conflict (exit code 3). The trial solve of a hint goes through the same function, thus no hint leads to such an environment.

The package that wants the build is a record of the solution with a requirement (`depends` or `constrains`) on `libopenblas` whose build does not match the one of the base. For `pytorch` it is `libtorch`, which has it in `constrains`. A walk along `depends` from each request finds the requests that need such a package.

- `suggestion`: `replace-or-remove`, also for a request with an exact pin. Without the pin, `solve` takes the newest version, and that one needs the build too.
- `hint`: null when the message names a PyPI package. `pytorch-cpu` solves in `tools`, because it needs Python only through `pytorch`, but Python of `/opt/env` does not see it there. A tool such as `plumed` keeps the hint for `tools`.
- `chain`: the first of these requests. No trial solve proves that it selects the same build alone, thus the rule of a minimal chain does not hold for this conflict, and the spec says so. The conflict of an R package in `tools` is the same kind of exception. When no request leads to such a package, for example because the project requests the OpenMP build itself, the chain is empty.
- `reason`: each of these requests with its path to the package, what the build does, and for each of these requests the first Python package on its path, with the PyPI package that can replace it. `pytorch-cpu` gives none itself, its dependency `pytorch` gives `torch`. The message does not say that the wheel replaces the request: `torch` does not replace `albumentationsx-pytorch`. A wheel has its own BLAS and does not change the one of the base.

The reason does not promise that PyPI has the package or that it solves. Only `hint` makes such a promise.

Alternative: a trial solve with the PyPI request, as a `hint`. It costs a solve, and it gives no answer for two requests (`pytorch` and `torchvision`).

### 4. Limit: an MKL build of BLAS does not stop

A request that names an MKL build (`libblas * *mkl`, only on `linux-64`) also replaces the BLAS that R uses, and `solve` accepts it. `solve` does not select MKL by itself: for `pytorch` on `linux-64` it takes the generic build. Nobody measured R with MKL, thus this change makes no claim about it.

## Responsibility map

### Rules

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| N1 | One function decides the PyPI names of a conda record: `pypi_names`. | `solve/pypi.rs:561` | `scenario_a_conda_package_with_another_python_name_replaces_the_wheel`; `a_conda_package_gives_the_names_of_the_list_and_its_own` | K10 |
| N2 | The `purls` of a record win over the list. | `solve/pypi.rs:562` | `the_metadata_of_a_record_wins_over_the_list` | |
| N3 | Each base package of `pixi.lock` that has PyPI names in its `purls` gets each of these names without them, and no other name but its own. | the test | `the_list_has_the_names_of_the_base` | K9, K15, X5 |
| N4 | A row has the names of one archive, the newest one that the source knows. A package that gives only its own name, or none, has no row. | `inflexa-catalog/src/conda_names.rs:138`, `:180` | `scenario_conda_names_takes_the_names_of_the_newest_archive` | X4 |
| N5 | A name stays out of a row with more than one name when the channel has a conda package of that name now, and the map of all versions gives the name to it. | `inflexa-catalog/src/conda_names.rs:207` | the same test (`flit-core`) | K13, X3, X14 |
| N6 | An error of the source stops the command, and the old list stays. A package with no answer has no row, and the command names it. | `inflexa-catalog/src/conda_names.rs`: the file is the last write | the same test (HTTP 500, `too-new`, `unread`) | |
| N7 | No environment of a solution has the OpenMP build when the base has the pthreads build. This holds for `default`, a named environment, each platform, and each trial of a hint. | `solve/mod.rs:279`, `solve/openblas.rs:71` | `scenario_a_request_that_changes_openblas_to_openmp_stops`: each target of `env` goes through the one call, and the case of `torch-legacy` shows the trial of a hint | K6 |
| N8 | The reason names each request that needs the build, the package that wants it, and the PyPI package with the conda package that it can replace. | `solve/openblas.rs:108`, `:116` | the same test, with a request that needs it through another package, and with two requests | K4, K14 |
| N9 | The stop writes nothing: no lock, no download. | `solve/mod.rs:279`: before each write | the same test | |
| N10 | A row only adds names. A conda package that depends on Python always counts under its own name. | `solve/pypi.rs:570` | `scenario_a_conda_package_with_another_python_name_replaces_the_wheel` (`cvxpy`); `a_conda_package_gives_the_names_of_the_list_and_its_own` | K1, K2 |
| N11 | The advice of the stop is not false: no `relax-pin`, and no hint for `tools` when the message names a PyPI package. | `solve/openblas.rs:122`, `solve/hint.rs:77` | `scenario_a_request_that_changes_openblas_to_openmp_stops` | K3, K5 |

### Access

The command reads three public hosts and writes one file of the repository. A user install reads no new host.

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The list in the repository | the conda name | `inflexa-catalog conda-names` | a person runs the command. The test N3 fails when a new `pixi.lock` has other names | no maximum. A package that is newer than the list has the behavior of today: `materialize` refuses a double package |
| The list in the released binary | the same | the release | a new release | the age of the release |

### Concurrency

No pair of operations runs at the same time on the same state. The command asks for the archives in parallel, and each answer has its own row.

### Questions for the user

None. The answers of 2026-12-26: the names of the newest archive, the way out in the text of the conflict, no stop for MKL (section 4).

## Risks / Trade-offs

- [An MKL build of BLAS does not stop] → section 4.
- [The source has not read each archive: on 2026-12-25 `nbconvert-core` and `fastapi-core` have no row] → `solve` takes the conda name, as today. The test of N3 names `nbconvert-core`. The base has its names in the lock, thus an install is not affected.
- [A record of an older version has other names than the newest archive] → rare, and the result is the refusal of `materialize`, or a name too much when the old archive does not hold a project of the row.
- [About 1300 conda packages depend on Python and give no Python package, and the list does not have them, because the source has no name for them] → `solve` takes the conda name, as today.
- [The version of a conda package and of the wheel can differ in their form, `opencv 4.12.0` and `opencv-python 4.12.0.88`] → a wheel with an exact pin on the PyPI version gives a conflict that names it.
