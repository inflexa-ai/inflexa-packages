# Design

## Context

`solve` solves conda first. Then the PyPI solve gets each Python package of the conda solution as installed, with the constraint `==<version>` (`CondaInstalledPackages` in `pypi.rs`). Thus no wheel can replace a conda package. Measured on `09a2286` with `pixi.lock`: `hmmlearn ==0.3.2` and `pyBigWig ==0.3.24` stop with exit code 3 on `linux-64` and `linux-aarch64`.

Two facts of the real base decide the design:

- `macs3` 3.0.5 of the base needs `hmmlearn >=0.3.2`. Thus "no other package needs the conda package" would refuse an example of the issue. Its done condition asks for the version: a package that needs the *version* of the base stops the request.
- `pyBigWig` 0.3.24 has no wheel for `linux-aarch64`. `solve` builds no source, thus the request stops there. `hmmlearn` is the proof for `linux-aarch64`.

Linus accepted the two on 2026-12-28.

## Decisions

### 1. The conda solve does not change

The conda solve still pins and solves each package of the base. After it, `GivesWay` finds the conda packages whose version a PyPI request does not permit. The PyPI solve does not get them as installed, and `ProjectSolver::env` takes their records out of the solution. Thus a request without such an exclusion has the same input as before, and the same result.

Alternatives:

- A conda solve without the package. A request for conda could then bring it back, and each solve of the base has another input. The dependencies that only the replaced package needs would leave too, but they do no harm.
- A new Tier. It would be a second owner of "which package gives this Python package".

### 2. Who needs the conda package

A conda package can have more than Python code. The metadata tells only who depends on it:

| Who needs it | Answer | Example of the base |
| --- | --- | --- |
| a Python package, with a version | a bound of the wheel | `macs3` needs `hmmlearn >=0.3.2` |
| a package that is not a Python package | the request stops | `r-nloptr` needs `libnlopt.so` of `nlopt` |
| a requirement with a build | the request stops | `xgboost` needs `py-xgboost 3.4.2 cpu_*` |
| `constrains` of any package | a bound of the wheel | `pandas` has `numexpr >=2.8.4` |
| a wheel of the base | a bound of the wheel | `scirpy` needs `airr >=1.6.1` |
| a conda request | the request stops | |

A Python package can need more than the import, for example a library in the package folder. The metadata does not tell this. `install check` loads each package that needs a package from a new source (`packages_to_check`), before the generation becomes active.

### 3. A bound is a constraint of the PyPI solve

Each bound goes to uv as a constraint, in place of `==<version>`. Thus one fact decides each solve of the search and of the explanation, and the search has no new step. A request such as `hmmlearn <0.3.3` gets the newest version that all bounds permit.

Without the bound, Tier 1 would move a wheel of the base that needs the version of the base to an old version, or Tier 2 would drop it. The issue wants a stop there.

The requirement of an extra counts when a request or another wheel of the base asks for the extra. The base has such ones: `fast-array-utils[accel]` needs `numba >=0.57`.

The text of a stop compares the versions with the ranges of PEP 440 that uv has, also a pre-release and a post-release. `astral-version-ranges` gives only the name of this type, and uv already brings it.

A wheel of the base that a request moves sets no bound. The bound of its new version comes from uv.

### 4. A wheel replaces only one Python package

When the conda package gives two Python packages, the wheel gives only one of them, and the other one would be lost. Then the request stops.

### 5. The report

`moved` has the entry, from `conda` to `pypi`. No new field. The entry of the conda solve for the same package goes away, because the new entry names the version of the base too.

## Responsibility map

### Rules

The files are in `crates/inflexa-pkg/src/solve/`. The tests are in `crates/inflexa-pkg/tests/solve_local.rs`.

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| G1 | One value (`GivesWay`) decides which conda package leaves for a wheel. The PyPI solve, the records of the lock, the report, and the text of a conflict read it. | `pypi.rs:178`, `gives_way.rs:97` | each test below | K1, X1 |
| G2 | Only a request that excludes the version of the conda solution replaces a package. No request has a marker (`project.rs` refuses it). | `gives_way.rs:392` | `scenario_a_request_that_the_base_satisfies_moves_nothing` | A-C2 |
| G3 | No Python package is lost: the replaced package gives one name, and the solution has a wheel of this name. | `gives_way.rs:402`, and the request is a root of the PyPI solve | `scenario_a_request_that_cannot_replace_the_conda_package_names_the_cause` | |
| G4 | No package that stays needs the conda package itself. | `gives_way.rs:79`, `gives_way.rs:156` | the same test, and `scenario_two_requests_replace_a_package_and_the_one_that_it_needs` | K3 |
| G5 | The version of the wheel satisfies each requirement of a package that stays. A wheel of the base stays also when a wheel takes the place of its conda copy. | `gives_way.rs:259`, `gives_way.rs:191`, `gives_way.rs:362` | `scenario_the_requirement_of_another_package_is_a_bound`, `a_wheel_of_the_base_whose_conda_copy_leaves_sets_its_bounds` | A-C2, K6, X2, X3, X6, X7 |
| G6 | A stop names the packages whose requirement the request does not satisfy, or the other cause. The text is true when the conflict has another cause too. | `gives_way.rs:274`, `gives_way.rs:38` | `scenario_a_request_that_cannot_replace_the_conda_package_names_the_cause`, `only_a_version_is_a_bound` | K2, K4, K5, K7, K11, X4, X5 |
| G7 | The report names each replaced package of the base one time, and it reads the final environment: no entry and no cause comes from a conda package that left. A conda package that the base does not have has no entry, because nothing of the base moved. | `gives_way.rs:308`, `mod.rs:391`, `replaced.rs:153`, `replaced.rs:436` | `scenario_a_pypi_request_replaces_a_conda_package_that_nothing_needs`, `a_package_that_conda_also_moves_has_one_entry`, `a_conda_copy_of_a_wheel_of_the_base_that_leaves_is_in_no_entry` | K1, X1, T1 |
| G8 | A request that solves today has the same result. | decision 1 | the comparison with `main` | |
| G9 | When the request leaves, the package of the base comes back. | the conda solve starts from the base each time | `an_install_replaces_a_conda_package_with_a_wheel_and_gives_it_back` (`install.rs`) | |
| G10 | The check of an install loads each package that needs the replaced package, by its conda name or its PyPI name. | `packages_to_check` (`install/check.rs`) | `an_install_replaces_a_conda_package_with_a_wheel_and_gives_it_back` (`install.rs`) | A-C1 |

### Access

`solve` reads the base lock, the manifest, the public channels, and the package index. No caller, right, or owner changes.

### Copies

No new cache and no stored state. The lock is the one record of the result.

### Concurrency

| Pair | Result |
| --- | --- |
| Two solves of one project | Each one computes `GivesWay` from its own input. `activate` decides which generation wins, as today. |

### Questions

None. Linus answered the two questions on 2026-12-28 (Context).

## Results

Release build, the real `pixi.lock`, the public channel and PyPI, 2026-12-28:

| Request (PyPI) | `linux-64` | `linux-aarch64` |
| --- | --- | --- |
| `hmmlearn ==0.3.2` | solves, `moved` from `0.3.3` of conda | the same |
| `pyBigWig ==0.3.24` | solves, `moved` from `0.3.30` of conda | stops: "pybigwig==0.3.24 has no usable wheels" |
| `hmmlearn ==0.3.0` | stops, names `macs3` | the same |
| `airr ==1.5.0` | stops, names `scirpy` | the same |
| `nlopt ==2.10.0` | stops, names `r-nloptr` | the same |

Each other request of the comparison has the result of `main` (JSON, lock, named locks, and stderr). The requests that differ are the ones above, `numpy ==2.4.0` (solves now), and `numpy <2` and `pandas ==1.5.3` with `numpy >=2.4` (another text).

## Risks / Trade-offs

- [More requests now solve from PyPI, for example `numpy ==2.4`, beside conda packages that were built with another NumPy] → the bounds of their metadata hold, and `install check` loads them.
- [The hint for the conda section comes only when the request stops] → a person who asks for PyPI gets PyPI.
- [A conda package with only dependencies counts as a package that is not a Python package. `jsonschema-with-format-nongpl` holds `idna`, `jsonschema`, and `webcolors`, and `typing-extensions` holds `typing_extensions`] → the request stops as on `main`, and the text names the package. The archive is `noarch`, thus it has no compiled library, but this change does not use that. For most of them the hint names `[dependencies]`.
- [When no bound excludes the complete request, the text names each bound that excludes a part of it, also when the cause is another package] → the line is true, and the derivation of uv above it names the cause.
- [A bound from an extra of a request holds in each solve of the search. Thus `chain` can omit that request: `pypdf` with the extra `full` and `brotli ==1.1.0` give a chain with only `brotli`, and no hint] → the last line of `reason` names `pypdf` and its requirement. `main` gives the same chain.
- [The dependencies of the replaced package stay] → they are packages of the base, and the project does not copy them.
