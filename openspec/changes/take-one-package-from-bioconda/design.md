# Design

## Context

The change `take-a-package-with-no-wheel-from-conda` gives a `--pypi` request to conda when PyPI has no solution, and it proves that the two are one project. It asks only the channels of `default`. The configuration refuses bioconda there, because bioconda has old R packages.

Measured on 2026-12-30: 1559 of the 3847 Python packages of bioconda have only dependencies that conda-forge has. The user approved on 2026-12-30 that the one requested package can come from bioconda, never an R package.

## Goals / Non-Goals

**Goals:** `mappy` and `edlib` install with one `--pypi` request, and the result names bioconda.

**Non-Goals:**

- A Python package of bioconda with a dependency that only bioconda has.
- A package of conda-forge with another name than the one of PyPI.
- `--conda` and `--tool` do not change.

## Decisions

### 1. The solver gets archives, and no channel

`plan` reads the archives of the one name from bioconda with a query that is not recursive. They become candidates of the environment with no preference (`InstalledEnv::released`), as an archive of the project that a removal lets go of. The solver sees no other archive of bioconda, thus the rule "only this package" holds by construction, also for a dependency of a dependency.

| Alternative | Why not |
| --- | --- |
| bioconda as a channel of `default` with a filter | Each solve, each explanation, and each hint must have the filter. One place without it lets an R package in |
| Recipes in `python-recipes/` | A builder run and a publication for each package, and the next such package stops again |

### 2. bioconda is the last source

`plan` asks bioconda when the conda request has no solution alone: the conflict of the conda solve then has only this request in its chain. This is so when conda-forge has no package of the name, or none that solves (`edlib` of conda-forge ends at Python 3.7). A package that solves alone and that another request excludes, or that a rule stops (the proof, a drop, Python, the limit), stays a stop. bioconda is no second try for a refused package.

### 3. The name

bioconda has the C library `edlib` and the Python package `python-edlib`. Thus an archive with no dependency on Python is no candidate. The names are the one of the request, except when the list of names says that this package gives another project, and then each name whose row in the list gives only this project (`firecloud` has copies of its dependencies). The name of the request comes first, then the others in alphabetical order. The first one with a candidate counts, and there is no try of another one after it. `inflexa-catalog conda-names` writes the rows of bioconda too. A name that conda-forge has keeps its row of conda-forge.

With another name, an address in common is no proof: `openduck` is a fork of `duck-xchem`, and its metadata still names the address of the original. The SHA-256 of a file of PyPI proves the source.

The version of a conda package is not always the one of its Python package. bioconda has `graph_embed` 2.4, whose source is `graphembed` 0.0.107, and conda-forge has `copilotkit` 1.93.2, the tag of the repository, whose Python package is 0.1.97. The person asked for a version of the Python package. Thus each of the two proofs gives this version: the release whose file is the source, else the one of the metadata, with this table:

| PyPI has the version of the metadata | PyPI has the version of conda | The version of the Python package |
| --- | --- | --- |
| yes | yes or no | the one of the metadata |
| no | yes | the one of conda: the metadata has a placeholder such as `0.0.0` |
| no | no | the one of the metadata (`rpextractsink` 6.8.2 of conda has 6.8.1, and PyPI ends at 1.0.1) |

When the two are equal, there is no question. This version must satisfy the request too, and `from_conda` names it and the one of conda. An equality with the version of conda is no rule, because conda-forge gives a suffix to some versions (`purepng` 0.2.0.post0 from 0.2.0). The rule also holds for a package of conda-forge.

### 4. `project.toml` has the PyPI request

`[dependencies]` has the conda name. `from-pypi` has the complete PyPI request under this name (`from-pypi = { python-edlib = "edlib>=1.3" }`). Thus a new `--pypi edlib` finds the conda request that it replaces, and the check of the limit and its message have the words of the person.

### 5. Each later solve has the archive

`plan.json` has the record of the archive that the solution took, and `lock` offers only this one. A later install finds the archive in the active generation, as each archive that no channel lists. 

### 6. A package that has no solution any more

A base with a new Python takes the solution of an archive for the old Python away. The channels of `default` can have a new build, but no solve sees the ones of bioconda. Thus each later install would stop. When the conda request of `from-pypi` has no solution alone any more, `plan` puts the PyPI request of the person back in its place, as if the install had it. PyPI, the channels of `default`, and bioconda then decide again in this order, with a new proof, and `from_conda` names the result.

The solve of the project before the new requests decides about the removals and about a new drop (W6 of the first change). It obeys the same rule through the same function, because a wheel that stays can need the new build. When nothing gives the package there, it leaves this solve, because a new request can replace it. But the solve with the new requests does not start with this new archive. It finds the package again, with a proof, and `from_conda` names it. A `--conda` request that replaces the PyPI request finds no archive of bioconda, also when the solve of the removals has it under another name.

An earlier package that asks again can drop a package of the base, and `dropped` names it. This is the rule of the first change for each later install. Only a new request stops at a new drop. A rule that asks if the new build causes a drop has no exact answer: the package, the wheels that need it, and the old requests decide together.

A new archive with no new proof is no alternative: it can be of another project.

A wheel of the project can need the package that asks again. Then the two requests fail alone on PyPI, and the solver names the first one by name. The missing package is the cause, thus its conflict counts: when the failed solve of a request names another request that can ask conda, and PyPI has no solution for that one, the result is the conflict of that one. A wheel of an earlier install can also need only a dependency that the package of conda brings, and then its failed solve does not name the package. Thus for such a wheel, each request that can ask conda counts. The rule also holds for two new requests in one install. Each step of this search looks at fewer requests, thus its depth is at most the count of the `--pypi` requests that can ask conda.

Packages of more than one environment can ask again in one install. Each environment has its own Python and its own drops, thus the last package of one environment decides nothing for another one. The limit of 10 packages is for the new requests, because a person did not ask for the earlier ones in this install.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| B1 | bioconda is asked only when PyPI has no solution and no package of the name solves from the channels of `default`. | `install/plan.rs` | conda-forge has the package: it comes from there. conda-forge has an unproven one: stop. conda-forge has one that does not solve: bioconda | |
| B2 | Only the requested package comes from bioconda. | `install/channels.rs`, `select`: the only records of bioconda that a solve gets | A dependency that only bioconda has stops, and `reason` names it. A dependency that the two channels have comes from conda-forge | |
| B3 | Never an R package, a package that needs R, or an archive with no Python package. | `install/plan.rs`, the filter of the query | A package that needs `r-base`, one that needs `bioconductor-x`, and a C library with the requested name | |
| B4 | The proof of the first change. With another name, only the SHA-256 counts. The version of the Python package satisfies the request, for the two proofs. | `install/from_conda.rs`, `prove`, and `install/plan.rs`, `prove` | `python-demo` with the SHA-256, and with only the address. A conda version 2.4 with the Python package 1.0, by the SHA-256 and by the metadata, in a new and in an earlier request. A suffix of conda, each row of the table of decision 3, two other versions, one version two times, and 2025.11 for 2025.11.0 | B-K1, B-K14, B-K15, B-K19, B-K20, P2-K12, S92, C94 |
| B5 | `lock` and a later install keep the archive, in `default` and in a named environment. | `Plan::offered`, `Installed::select` | An install, then another one without bioconda. A channel with credentials in its URL | B-K2, S85 |
| B6 | The two results name the channel. | `FromConda::channel` | The text of `plan` and `activate` | |
| B7 | `--conda <name>` takes no new package of bioconda. | No channel of an environment changes, and `install/channels.rs`, `forget_unproven`, removes a new archive of the solve of the removals. `install/plan.rs`, `hint_of`, thus gives no hint for it | `--conda demo` stops, also after a base with a new Python and beside a removal, and when the package gets another name. A package that needs a drop has no hint | C103, C105 |
| B8 | The rules W5, W6, and W7 of the first change hold with another name. | `project.rs`, `from-pypi` | The limit in a later install, the same request again, a `--conda`, a `--remove`, and the hint of a removal, with `python-demo` | |
| B10 | When the conda request of `from-pypi` has no solution alone any more, the PyPI request decides again, with a new proof. | `install/plan.rs`, `with_conda`, for the solve with the new requests and for the one before them (`solve_before`, which `solve_removals` and `new_drop` call). `proven`: only a new request stops at a new drop | A base with a new Python, with and without a removal, for a package of bioconda and of conda-forge. The new archive is of another project: stop. An old request drops a package of the new base: no stop. Two environments with two versions of Python. The new build drops a package of the base: `dropped` names it. More than 10 earlier packages, and an earlier one that PyPI gives beside 11 new ones. A wheel that needs the new build, with a removal, beside a drop of an old request, and with a drop of its own | C85, C86, C96, B-K27, B-K29, B-K4, B-K16, C89 |
| B11 | When a `--pypi` request fails because it needs another request that PyPI does not have, the one that PyPI does not have asks conda, and the order of the two names decides nothing. For a wheel of an earlier install, this also holds for a dependency that the package of conda brings. | `solve/pypi.rs`, `with_absence` | A wheel with a name before and after the one of the package: an earlier and a new wheel, the two in one install, through a third request, with a removal, and with a drop. A wheel that needs only a dependency of the package. A request with no wheel and no package of conda stays the conflict | B-K27, B-K30, B-K33, B-K40 |
| B9 | One query for each package in each search of an install (the removals, the requests, and the drops), not recursive, to a channel that a solve of `tools` reads already. The searches share the repodata cache on the disk. A failure of the query is a network error. | `install/plan.rs` | A channel that does not answer | |

Copies: the record in `plan.json`. `plan` writes it, `lock` reads it, and it is gone after `activate`.

Concurrency: no new state. Two installs of one project are ordered by the generation, as before.

| Access | Answer |
| --- | --- |
| `plan` reads the repodata of bioconda | `plan` reads it today for each `--tool` |
| `plan` and `lock` read one archive of bioconda | As for `tools` today |

## Risks

- A Python package of bioconda with a dependency that only bioconda has stays a stop.
- A request with no wheel that also bioconda does not have reads the index of bioconda one time before its stop.
- With B10, a package can go from conda to PyPI with a new base, when PyPI has a wheel for the new Python. It is what the person asked for, and the limit of the person holds.
- bioconda has some packages with `_` or `.` in the name (`py_fasta_validator`). `plan` asks for the normalized name only, thus such a request stays a stop.
- The rule that refuses the OpenMP build of `libopenblas` counts as "no solution" for a package of the channels of `default`, thus `plan` then asks bioconda. The proof holds for this package too.
- When B10 gives a package back to PyPI, only the result of `activate` names it.
- The channel in `from_conda` comes from the address of the archive. A channel with its archives on another host gives that address.
- The solver sees only the version of the conda package, as for each package of conda. Thus a later wheel that needs `demo>=2` can accept `demo` 2.4 whose Python package is 1.0. An archive with a second project also gives this project the version of the conda package (`versioned_pypi_names`), because the channel does not tell it.
- When PyPI has the version of conda, a version of the metadata that PyPI does not have is seen as a placeholder. A project that built a tag with the true version in the metadata, beside a release of PyPI with the version of the conda package, has the version of conda in the result. No package of this form is known.
- A placeholder in the metadata of a version that PyPI does not have counts as the version. Then a request with a limit stops (`rpcompletion>=6`, whose metadata has 0.0.0), and a request with no limit gets a result with the placeholder.
- A later base can have the conda package of `from-pypi` itself. An archive of the base needs no proof, thus only its conda version must satisfy the request, as for each `--pypi` request for a package of the base. Each Python package of the base has the version of its conda package (measured on `pixi.lock` of this change).
- When nothing gives the new build of an earlier package, the package leaves the solve before the new requests, and a wheel that needs it stays there. Then an install with `--remove other --pypi 'demo>=2'` stops although `demo` 2 exists. The way out is an install of `--pypi 'demo>=2'` first. When an old request also drops a package of the new base, that install stops too, and `--remove` of the wheel in the same install is the way out.
- A conda package that needs an earlier package of `from-pypi`, from bioconda or because of a `--conda` request: after a base with a new Python, each later install can stop, because the solve of the first one does not have the new build of the other one. A dependency that only bioconda has is a non-goal. A removal of the first one is the way out.
- Two new requests in one install, where the wheel of one needs a dependency that the package of conda for the other one brings, or where the package of conda for one needs the other one: the order of the names can decide. Two installs are the way out.
- `--pypi demo --pypi user`, where `user` needs `demo`, and nothing proves the `demo` of conda: the install stops, also when conda has a proven `user` that brings the same `demo`. `--pypi user` alone is the way out.
- An earlier package with another conda name asks conda for its PyPI name first. When a person has a conda request for that name, the install stops after a base with a new Python, and `reason` names the request.
- The first change says that a fork with the same name and the address of the original passes the proof. This is now also possible for a package of bioconda. With another name, it is not possible.
- A dependency from the channels of `default` can need the R of `default`. No R package of bioconda comes in, because only the requested package comes from there.
