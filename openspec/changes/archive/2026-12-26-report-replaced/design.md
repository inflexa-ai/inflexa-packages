# Design

## Context

`solve` runs the conda solve first. The wheels of the base that a conda package of the solution gives then leave the PyPI solve (`extract_base_state`). `settle` compares versions only for the packages of its own solve, thus nobody compares a wheel with the conda package that takes its place.

Facts of the real `pixi.lock`, 21 requests, two platforms:

- `moved` misses 1 to 6 packages for each request that brings a conda package over a wheel. No package is absent without an entry in `dropped`.
- The Python package `igraph` goes to 0.11.9 with `louvain`. The 0.10.17 of the issue is the version of the C library `igraph`, another conda package.
- `needed_by` is empty for each wheel that moves or goes because of conda: 47 entries for `numpy <2`, 77 for `pandas ==1.5.3`, 4 for `s3fs ==2022.11.0` (`linux-64`).
- 292 conda packages that can give a wheel of the base have metadata in the data of parselmouth. Their conda version is the version of the Python package, with these exceptions: `rpy2` 3.6.9 has `rpy2-rinterface` 3.6.7 and `rpy2-robjects` 3.6.6, and three archives have careless metadata (`tensorly`, `scikit-misc`, `deepchem`).

## Decisions

### The change comes from a comparison, not from the solver

After the solves of an environment, one function compares the Python packages of the base with the ones of the solution, by the names of `pypi_names`. It gives an entry for each package whose source or conda package changes and whose version differs. `settle` stays the owner of the moves inside one source. The two sets cannot overlap: the comparison skips a conda package that still gives the name, and a conda package with a move of its own.

One function (`python_providers`) says which conda package gives a Python package. The PyPI solve and the comparison use it: the first package in the order of the solution whose version is one of PEP 440.

The comparison also finds the other direction: Tier 2 drops a conda package, and its Python package comes back as a wheel in another version. The drop explains this move. Real case: `numpy <1.20` drops `flowio` 1.4.0 of conda, and `flowio` 0.9.13 comes back from PyPI.

### The version of a replaced package

- Two versions are equal when PEP 440 says so (`2026.09.3` and `2026.9.3`). `2.15.0+cpu` and `2.15.0` differ, as for a wheel today.
- The version of a conda package counts for its Python package. When the PyPI names of a conda package (`purls` or its row) have its own name and also other ones, the version of the other ones is not known without the archive. They get no entry. Of the wheels of the base, this is true only for `rpy2-rinterface` and `rpy2-robjects`: conda `rpy2` 3.6.9 has the same `rpy2-rinterface` 3.6.7 as the base, and an entry "3.6.7 -> 3.6.9" would name a change that did not occur. The entry of `rpy2` itself stays.

### The cause comes from the dependencies of the solution

The conda solver does not know the wheels. "The base version cannot solve with these requests" is thus no question for it: conda can have no archive of the version of the wheel, and most replacements have no conflict at all, because the solver takes the newest archive. The question is who brings the conda package.

`needed_by` of a replaced package has the conda requests that lead to it through the dependencies of the solved records, from the package back to the requests:

1. The edges into a package are the dependencies on it and the requests for it.
2. When a package has a version in the base and an edge excludes that version, only the edges that exclude it count. `s3fs ==2022.11.0` excludes `fsspec` 2026.9.0, and a second request that needs `fsspec >=0.6` does not, thus only the first one is the cause.
3. At a conda package of the base that moved, the requests in `needed_by` of that move count, and the way ends. Real case: `numpy <2` moves `tifffile`, and the older `tifffile` brings `imagecodecs`.
4. When no way leads to a request, each conda request of the environment is in `needed_by`. In the 42 runs this did not occur. It keeps the report true, because without the requests the base stays.

`reason` has the way as text, one dependency in each line.

A package of the base can keep its version and get another build, with other dependencies. Its users do not cause that. The record of the base tells the cause: a requirement of the build of the base that a package of the solution does not satisfy. `py312_0` needs `python 3.12.*`, thus the way goes to `python`. A build that needs `numlib >=2` leads to `numlib`. When no requirement of the build tells it, `needed_by` has each conda request, and `reason` says so.

`needed_by` can have one request too many, and it can omit one. The known limits are at the end of the next section.

Alternative: ask the solver for each replaced package. It costs solves for each one, gives no answer for the two cases above, and then needs the way through the dependencies too.

### Who holds a version down

The dependencies tell who brings a package, and not always why its version is lower. Real case: `numcodecs *` alone gives 0.18.0. With `numpy <2` it gives 0.16.6, because `numcodecs` 0.18.0 needs `numpy >=2`. A report that names only `numcodecs` sends the user to the wrong request.

Only the solver knows the versions that it refused. Thus `solve` asks it, when each of these is true:

- The version is lower than the one of the wheel.
- No requirement on the package excludes the version of the wheel.
- The environment has two or more conda requests, and the cause does not name each one yet.

The question is a minimal set of the requests that cannot solve with `<package> >=<version of the wheel>`. `>=` and not `==`, because `conda-forge` often has no archive of the exact version, and a newer one also answers why the version is lower. The set goes into `needed_by`, and the derivation into `reason`. A set with no request says that conda has no such version.

When the requests can solve with that version, a package of the base holds it down. Then, and after an error or the limit, `reason` says that the requests bring the package, and that a different request or a package of the base can hold its version down.

The limit is 40 solves for all packages of one run of `solve` or one install. `plan` has 0, because it reports no move. Measured on 32 real cases (16 projects, two platforms): 0 solves for each project with one conda request, 3 to 6 with two or three, and 13 at most, with four (`louvain`, `s3fs ==2022.11.0`, `napari`, `r-sf`). A conda solve of the catalog takes 0.1 s to 0.5 s, thus the limit is about 20 s.

The holders of each package on the way count, not only the ones of the package itself. An old version can bring a package that no new version needs. Real case: `s3fs ==2022.11.0` holds `zarr` down, and only the old `zarr` needs `asciitree`.

Known limits of `needed_by`. Each one is about the names of the requests, not about the change itself:

- A new package on the way that is not in the base can be held down too, and only its old version can exclude the version of the wheel or bring another package. `needed_by` then names the request that brings it, and omits the one that holds it down.
- A new build of a package of the base can have dependencies that depend on two changes. `needed_by` names the changes that the build of the base does not permit.
- Tier 2 can drop the conda package of a name while another conda package gives the name in another version. `needed_by` names the requests of the drop, and omits the one that brings the other package.
- A conda package of the base can keep its version and get a build that gives one more Python name. When that name replaces a wheel, a move or a drop of PyPI that follows from it does not name the conda request.
- When no way leads to a request, `needed_by` names each one, and `reason` does not say so. No real case has this.

Known limits of the entries. A change has no entry of its own in these cases:

- Two conda packages of the base give one Python name in two versions. Tier 2 drops the first one, and the second one moves. `moved` has only the move of the second one, and not the change from the version of the first one.
- A conda package of the base has its Python name only from its dependency on Python (no purls and no row in `names.txt`). It stays, and its new build does not depend on Python. The Python name goes away, and `dropped` does not have it.

Neither can occur with the catalog of 2026-12-26. In `default` of `pixi.lock`, no Python name has two conda packages, and each conda package has purls, which `solve` keeps. To see if a later catalog changes this, run the script of this folder in the root of the repository. It is a note, and not a check of CI:

```bash
python3 -I openspec/changes/archive/*-report-replaced/names_of_base.py
```

The rules M1 to M3 are for `default` and the named environments. `tools` has no PyPI package, thus `solve` does not compare Python names there. It reports only the changes of conda packages.

### A wheel that moves or goes because of conda

The derivation of uv names the packages of the conflict. When it names a Python package of conda whose version is not the one of the base, the causes of that conda package go into `needed_by` of the move or the drop. When the minimal set has no PyPI request, the derivation names none, and Python has another `major.minor` than in the base, the causes of `python` do: the conda packages, Python, and the index are then the only input. The names come from the failure of the same set that gives `reason`. No solve is added.

Packages of the base solve together in the base. Thus a minimal set with only packages of the base has the same meaning as an empty one: conda or Python is the cause.

Tier 2 can drop the conda package that gave the Python package. The requests of that drop are then the cause.

The conda requests of this rule are each one that takes part in the derivation. They are not a minimal set, because uv does not solve conda packages.

The rule of the names holds for each move and drop of PyPI, also when `needed_by` already has a PyPI request. The search of `pin` reads only the minimal set of the solver, thus a conda request starts no search.

### The entry

`ecosystem` and `name` stay the ones of the base. `to_ecosystem` and `to_package` give the other side, also when nothing changes there, so that a reader has no rule to know. `to_package` is the name for the next request: `python-igraph`, not `igraph`.

### The warning

`Moved::new` is the one constructor. It sets `warning` when the major version of `to` is lower than the one of `from` (the epoch, then the first number), for each kind of move. `solve` and `install lock` read the same field. The text goes to stderr with and without `--json`.

### The text of an install

`install lock` prints a move without its cause. It now prints the line of `solve`, from one function.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| M1 | Each Python package of the base whose version differs in the solution is in `moved`, one time. The known limits of the entries give the exception. | `solve/replaced.rs`, `moves`; `settle` for the moves inside one source | each solved case of `tests/solve_local.rs` compares the base and the lock with a reader of its own, and the script of the real cases does the same | 120-2, 120-22, S1 |
| M2 | Each Python package of the base that is absent is in `dropped`. The known limits of the entries give the exception. | `solve/conda.rs`, `solve/pypi.rs` | the same comparison | 120-3 |
| M3 | No entry names a change that did not occur: equal versions give none, a second name of a conda package gives none, and a conda package that the PyPI solve does not see replaces no wheel. | `solve/replaced.rs`, `is_equal`; `solve/pypi.rs`, `versioned_pypi_names` and `python_providers` | equal version, `2026.09.3`, `rpy2`, `weird 1.0_r5x` | 120-1, KEN-7 |
| M4 | `needed_by` of a replaced package has the requests that bring it, not the ones that only permit it, and the ones that hold its version down. It can have one request too many. The known limits of `needed_by` give the exceptions. | `solve/replaced.rs`, `cause`, `deciding`, and `excluded_by_base`; `solve/conda.rs`, `holders` | two requests, one of them the cause; a way through other packages; `numcodecs` with `numpy <2`; a `constrains`; a new build because of Python, because of another package, and with no known cause; an old version that brings another package | KEN-3, KEN-4, KEN-5, KEN-10, KEN-16, KEN-17, KEN-22, KEN-23, KEN-24, 120-5, S2 |
| M5 | `needed_by` of a wheel that moves or goes because of conda has each conda request that takes part in the conflict: through a conda package in another version, through one that Tier 2 dropped, or through Python. It is not a minimal set. The known limits of `needed_by` give the exceptions. | `solve/pypi.rs`, `needed_by`; `solve/replaced.rs`, `requests_for` | a changed dependency, a dropped one, Python with an empty set and with a set of the base, and a request of each source | KEN-1, KEN-2, KEN-6, KEN-9, 120-4, 120-6, 120-23 |
| M6 | Each entry has the two sources and the name of the package in each. | `solve/result.rs`, `Moved::new` | `msgpack` and `msgpack-python`, and the schema | |
| M7 | A move to a lower major version has a warning in the entry and on stderr, and the exit code stays 0. | `solve/result.rs`, `Moved::new`; `output.rs`, `emit` | a lower major, a lower minor, an epoch; with and without `--json` | S3 |
| M8 | The lock does not change. No solve is added, except to find who holds a version down (M4). These solves have a limit for one install, and an error of them stops nothing. | `solve/mod.rs`, `solves_for_holders`; `solve/explain.rs`, `with_limit` | byte comparison of the locks of main and of the change for the real cases; the exact counts of today in the tests of #103; a limit of 0, of 1, and one that the first of two environments uses | KEN-3, KEN-20, KEN-21 |
| M9 | A solve that explains nothing (the trial of a hint) computes no cause. | `solve/mod.rs`, `env`: `CondaChanges` exists only when it explains | the counts of the test of today | |
| M10 | `install` prints each move with its cause, and the warning. | `install/lock.rs`, `LockSummary` | an install that replaces a wheel | |

Copies: `FailedSet` keeps the names of a failure beside its derivation, written by the solve that failed, for the time of one solve of one environment. `CondaChanges` keeps the causes of one solution, and clears them when the holders come. No other copy of state. No operation at the same time. No access rule: `solve` reads the lock and the project of the caller.

Lane limits: `install/lock.rs` changes only in its text report, where #115 adds a field near it. The second one rebases.

### Questions for the user

None is open. The answers of 2026-12-26: `rpy2-rinterface` and `rpy2-robjects` get no entry (M3), and M5 is in the change. The solver finds who holds a version down, with a limit (M4, M8).

## Risks / Trade-offs

- [A conda archive has other metadata than its version] → The entry gives the version of the conda package. `solve` gives the same version to uv.
- [A request that only permits the version can bring the package too] → Rule 2 names only the edge that excludes the base version. When no edge excludes it, each request that brings the package is named.
