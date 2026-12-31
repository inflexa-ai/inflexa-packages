# Design

## Context

A stop of `--pypi hnswlib` has the hint "conda has a Python package `hnswlib`: request it in `[dependencies]`". The hint is true, because `solve` ran it. It does not say that the two packages are one project, because nothing proves it.

Measured on packages whose PyPI project has no usable wheel: a first form of the proof, in which each address in common counted, accepted 41 of 46 of conda-forge and 66 of 78 of bioconda. The form below accepts 39 and 65: `scine-puffin` (`scine.ethz.ch`), `setuptools_subversion`, and `pycli` have only an address that many projects can have. Each of the 107 packages of the first form was read by the agent that wrote this change, and by no person: no one is another project, and one is a fork (`openduck` for `duck-xchem`). The fork has another name in conda, and this change takes only a package with the requested name.

## Goals / Non-Goals

**Goals:** a `--pypi` request installs when conda has the same project, and the result says where the package came from.

**Non-Goals:**

- A build of a source archive.
- A conflict with the base. PyPI has the package there, thus the person selects.
- A conda package with another name than the one of PyPI, and bioconda. The next change adds the two.

## Decisions

### 1. The solver says "no wheel", and the install decides

`solve_pypi` knows the Python and the platform of the environment. When its minimal chain is one request, it solves this request again alone with the packages of the environment. While this fails, the packages of the environment that the failure names leave, because they can be its cause. No solution when no more package leaves means that PyPI cannot give the package here. A wheel that is absent for a dependency (`biotite` needs `biotraj`) gives the same answer. The packages that the failure does not name stay, because one of them can give a dependency that has no wheel (`annoy` and `macs3` of the base). This ends after 16 turns, and then the stop is the one of a request that asks no conda.

Only `plan` asks this question, and only for the new requests that it can give to conda (`SolveRequest::for_conda`). Such a conflict has no hint for the conda package of the same name, because `plan` runs what the hint says. `plan` tries no other name. Thus the hint stays when the base gives the package under another name (`python-annoy` gives `annoy`).

The install owns `project.toml`. Thus it replaces the request there, and it solves the whole project again. This is a loop, because one install can have two such packages. It ends after 10 packages, and the last line of the conflict of the next one gives this limit. The package of conda can exclude another request, and the conflict then names only that one. Thus all replaced requests leave first. When the install fails without them too, that conflict is the one to report. Else they leave one after the other, and they stay away. The last one that leaves before the install solves is the cause.

Each stop of the fallback says in its last line why the package of conda does not take the place. When no package of the name solves, the line has the reason of conda.

| Alternative | Why not |
| --- | --- |
| Read the list of wheels of the package | It misses a dependency without a wheel, and it copies the tag rules of the solver |
| Replace the request inside of `solve` | `project.toml` then says PyPI and the lock says conda: two facts, and a later install can go back in silence |

### 2. The proof reads the archive of the lock

The archive is the one that the solve selected, with its digest. `plan` takes it from the active generation when that has it, else it downloads it into the folder of the archives that the license check reads. `lock` takes it from the same two places, thus there is no second download.

`lock` solves the project again, and a channel can change between the two solves. Thus `plan.json` keeps the digest of the archive of each package of `from-pypi`, and `lock` stops when the new lock has another one. A new run of the install then starts with a new proof.

The proof is one of an archive, and not of a name. A later install can need another archive of an earlier package. Then `plan` proves the new archive, and with no proof the package cannot stay. An archive of the base needs none, because this repository selects it. The archive that the active generation has keeps its proof, thus an install that does not change the package asks PyPI nothing.

The proof has two parts, and the two are necessary:

1. The archive has the metadata of a Python package with the requested name, directly in the folder that becomes the `site-packages` of the environment: `site-packages` for a noarch Python package, else the one of the Python of the environment. A copy in another folder is a part of another program.
2. One of these:
   - The recipe in the archive has the SHA-256 of a file of the PyPI project.
   - The metadata of the archive and of the PyPI project have one address in common.

The rule says which address counts, and not which one does not: a list of the addresses of licenses, of money, of chats, and of indexes has no end.

- Only the home page and the labels `homepage`, `source`, `repository`, `sourcecode`, and `github` count. These are well-known labels of the packaging specification, in its normalized form.
- On a code host, the address is the owner and the repository. On GitLab it is the complete path, because a repository can be in a group of a group. `github.com/pypa/sampleproject` is none, because the Python tutorial tells each author to copy it.
- On another host, the address is the host, and one of its labels must be the name of the project (`openmm.org`, `tag.readthedocs.io`).

The facts of PyPI come from `<origin>/pypi/<name>/json`, with the origin of the index of the configuration. An index without this address, two indexes, or an answer about a project with another name give no proof.

### 3. No limit of the request is lost

conda and PEP 440 do not agree on each version. Thus the version of the conda package must satisfy the PyPI request in PEP 440, after the solve. The version is the one of the conda record, because some builds have `0.0.0` in the metadata of the Python package.

The limit of the person holds as long as the package stays, and not only in the install that takes it. A later request can force `demo >1.0` from 1.1 to 1.0.post1. Thus `from-pypi` keeps the PyPI limit, and `plan` compares the new and the earlier packages with it. `lock` has the same archives as `plan`, thus it does not compare the versions again. A later install stops, and its hint removes the package. The hint does not repeat the `--pypi` request, because the new solve gets the same version. The solver does not search for a version that obeys the PyPI limit.

conda does not read `==1.0.*` and `===1.0`. They become `1.0.*` and `==1.0`, in the one function that the hints use too.

### 4. A package of the base never leaves for it

A `--conda` request can drop packages of the base. Here the person did not select conda. Thus an install that takes a package from conda drops no package of the base that the project has before its new requests. Another request of the same install can be the cause. The install stops then too, and the last line of the stop says to install that request first. Then the project does not have the package any more, and the drop is one that the person selected.

The project before the new requests is the active generation after the removals of this install. Only when the solution has a drop, `plan` solves it, also because a new base can make old requests drop a package.

PyPI gives its answer for one Python. Each solve of the fallback has all requests of the person. Thus, when the next conflict with PyPI or the solution has another minor version of Python, the last package that came from conda moved it, and the install stops. Each other move stays possible, as for each request, and the result of `lock` names it.

| Alternative | Why not |
| --- | --- |
| `needed_by` of the drop decides | It is an explanation for a person: it names one minimal cause, or all requests when the solver does not know the cause |
| A solve without the package shows if it is the cause | Another request can need the package. Then this solve takes another package from conda, or it has no solution, and it gives a false cause |

The person can want these effects, and a `--conda` request permits them. The hint names this request when the base has the package under this conda name, because the base then decides that the conda package gives the project. `main` uses the same fact, and without this hint a stop such as the one of `scikit-learn ==1.2.2` would lose its way out. The hint needs no proof: `nlopt` of conda and of PyPI have no address in common, and its hint is true. The version that solves must also give the project: `tbb` of conda has versions that are only a library. A package that the base does not have gets no hint, as on `main` when it needs a drop.

The solver proves that a request solves, and an install has more rules than a solve. Thus one function (`hint_of`) decides about the hint of each stop of the fallback, also about the one of the solver for another conda name. It keeps the hint only when each of these is true:

- No other package of the install comes from conda.
- The project has no earlier request for the package, from PyPI or in `from-pypi`. A conda request does not replace it.
- No earlier package gets a new archive in the solution. An archive that the project has, or that the base has for this Python package, is not new.

Else the hint is null, and the reason alone shows. A hint that names each step (`--remove`) can be false in more ways. A proof of each hint with a complete install takes minutes. A conflict that is no stop of the fallback keeps the hint of `main`.

On `main`, each install of this kind is a stop, because the package has no wheel. Thus the strict rule stops nothing that works there.

`plan` gives its Python and its drops to `lock`, and `lock` stops when its own solution has another Python or one more drop in such an environment.

The rule is one of the install that takes the package. In a later install, a person asks for the change that causes the drop or the move, or the base is new. `dropped` and `moved` name each one, thus it is not silent.

### 5. The project knows that a conda request came from PyPI

A person who runs `--pypi demo` one more time does not know that `project.toml` has a conda request now. Without a mark, the two requests exclude each other. A rule by the name is false: `tango` of conda and `tango` of PyPI are two projects, and a person can request the two. Thus `project.toml` has the table `from-pypi` in each environment, with the PyPI limit of each name (`from-pypi = { demo = ">1.0" }`). A new `--pypi` request for a name of the table replaces the conda request, and the solver decides again. A `--conda` or a `--remove` for the name deletes it from the table.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| W1 | Conda comes only when PyPI has no solution for the request on this platform with the Python of the environment, also after each package of the environment that excludes the request left. The packages that one failure names leave together, thus one of them can leave without a need. | `solve/pypi.rs`, `with_absence` | A package with no wheel. A dependency has no wheel. A conflict with the base stays a conflict. The base gives a dependency with no wheel | K4, K10, K25 |
| W2 | Only a new `--pypi` request of this install changes its source. No extras, and no conda request of a person for the same name. | `install/plan.rs`, `for_conda`, and `project.rs`, `request_from_conda` | A request with extras stops. An earlier request stays | C22, S20 |
| W3 | The two packages are proven to be one project. An equal name is no proof. An address counts only when it can be the one of one project. The metadata is the one that Python finds in the environment, and the facts are the ones of the requested project. | `install/from_conda.rs`, `same_project`, `prove`, `site_packages`, `is_metadata`, and `address` | Another project with the same name stops. Each proof alone. Each address of the review. The labels. A repository of a GitLab group. A page of an owner. Metadata in another folder. Facts of another project | K1, K24, C16, C17, S16, C28, C29, C41 |
| W4 | Each generation has a proof for the archive of each package of `from-pypi`, and the proof reads the bytes of this archive. An archive of `from-pypi` in the active generation needs no new proof while its `site-packages` folder is the same, and one of the base needs none when it gives the Python package, also when the configuration cannot give one. A library of the base can have the same name, and it is no such package. No step writes to an archive of the active generation. | `install/plan.rs`, `proven`, with the archives of the lock of the active generation. `fetch.rs`: `fetch_archive` and `link_or_copy`. `Plan::archives`: the digest of each such archive, which `install/lock.rs` compares with the final lock. `ArchiveFacts::read` compares it with the open file | The channel gets a newer build between `plan` and `lock`: `lock` stops, for a new and for an earlier package. A later install takes another archive of the same project, and stops at one of another project, also when a removal brings it. A second proof in one `plan` keeps the archive of the project. One download, also when the license is open, and none when the active generation has the archive. A move of Python stops a package whose files are only for the old one, in `plan` and in `lock`, and not a noarch one. Two indexes, and an archive of the base. A new base with a library of the name stops the install | K13, S23, C30, S30, K41, S41, K49, C49, C51, C74 |
| W5 | The version of the conda record satisfies the PyPI request, in this install and in each later one, and each form of a limit reaches conda. | `install/from_conda.rs`, `misplaced`, which `plan` calls for each name of `from-pypi`. `lock` has the same archives (W4). `project.rs`, `conda_limits` | A version that only conda accepts stops, also in a later install, in `default` and in a named environment. The hint of the stop installs, and there is none when the removal does not solve, or when the packages are in two environments. `==1.0.*` and `===1.0` | K7, K12, K16, C21, S28, K31, K45, K46, S42 |
| W6 | An install that takes a package from conda drops no package of the base that the project has before its new requests, and it does not change the minor version of the Python for which PyPI gave its answer. A later install can have the two effects, and `dropped` and `moved` name them. | `install/plan.rs`: `new_drop`, `with_conda`, and `proven`. `install/lock.rs` with `Plan::dropped` and `FromConda::python` | A conda package that needs a drop, or another Python, stops, also when another new request needs this package, or when two requests make the drop together. The same in `lock`. A drop that another request makes stops, and it installs when that request comes first, also for a wheel. One of three packages moves Python: the stop names it. A request that the new Python stops is not the cause. A later drop, a new base with a drop in two environments, and a later move of Python install. A wheel and a conda package with one name are two drops | K11, C20, C31, C38, C42, K28, K29, K30, K34, K42, K43, K44, K47, K57 |
| W7 | `project.toml` has one request, and it is the conda one, with its name and its PyPI limit in `from-pypi`. A new request for the name replaces it, and each later command of a person has the usual effect. | `project.rs`: `request_from_conda` writes the name, `request_pypi`, `request_conda`, `request_r`, and `remove` delete it. `solve_removals` knows that a `--pypi` request replaces it | A later install keeps the conda package. The same request again, in `default` and in a named environment. A new version from conda, and from PyPI. A `--conda` and a `--remove` after it. A removal that needs the old request to leave. An R package with the name | K2, K20, K37 |
| W8 | The results name each such package: the request, the platform, the version of conda, and the newest version of PyPI. `replaces` names the earlier request, from PyPI or from conda. A requested package that comes with another conda package as its dependency is not one of them: it has no proof and no line, as on each install with `--conda`. | `PlanSummary`, `Plan`, which `activate` reads, and `ActivateSummary` | A package with no wheel comes from conda, with the text of the two steps. An earlier request from PyPI | K5, K21, K22, K23 |
| W9 | When a rule stops the fallback, the install gives the conflict and the exit code of a request with no wheel, for the request that the rule stops, and the last line says which rule, with the reason of conda when the package does not solve. One function decides if this stop has a hint: only with one package of conda, no earlier request for the package, and no earlier package with a new archive. The hint is the one of the solver for another conda name, else the conda request for a package that the base has under this name, when the solution has a version of it that gives the Python package. The last line of a drop names each package that comes from conda. An earlier package that breaks W4 or W5 is a conflict of its conda request. | `install/plan.rs`, `hint_of`, `take_from_conda`, `cause`, `stopped`, and `outdated`, and `solve/hint.rs` | The tests of W2, W3, W5, W6, each with its last line. One of two packages has no proof. The conda package excludes another request, with two packages that are not the cause. Conda has no such package. Two other requests exclude each other. A hint for a package that the project built stays. The base gives the package under another name. The hint of a drop and of a move of Python, in `default` and in a named environment, and its install. A package of the base with no proof has it, for the two rules. No hint for a package that the base does not have, for a library with the name, in the base or in the version that solves, with two packages of conda, beside an earlier package that needs a new proof, and with an earlier request for the package. The last three also for the hint of the solver, and for a version over the limit. An earlier package with an archive of the base takes no hint away | K3, K6, K8, K9, K17, K19, K26, K32, K50, K51, K54, K60, K61, K62, K63, C18, C22, C23, C39, S20, L1, L2, C62, C67, C68, K67, K68, K69, K70, K74, K75, K76, K80, K82, K83, C82 |
| W10 | The archive and the answer of the index are not trusted: each read has a limit, also for the paths and the count of the files. A path of the archive makes no new line in the reason. An install takes at most 10 packages from conda, and `with_absence` has at most 16 turns. A drop needs one more solve. | `archive.rs`, `sbom/pypi.rs`, `MAX_FROM_CONDA`, `MAX_TURNS_OF_ABSENCE` | A file, the paths, and an answer over the limit. A path with a line break. Eleven packages. Seventeen turns | K9, K27, S21, S22, S74, S75 |
| W11 | A failure of the network, and one of the disk before the digest of the archive agrees, is an error, and no conflict and no absent proof. After that, an archive that cannot be read gives no proof, and the last line has the error. | `sbom/pypi.rs`, `Failure::NoAnswer`, and `from_conda.rs`, `read` | Each server error, a redirect with no end, and a channel without the archive | C19, C32, S17, K14 |

Copies: none. Each proof reads the facts of PyPI again, and `project.toml` holds the decision and its origin.

Concurrency: no new state. Two installs of one project are ordered by the generation, as before.

| Access | Answer |
| --- | --- |
| `plan` reads `<origin>/pypi/<name>/json` | A new address of a host that `plan` reads today |
| `plan` reads the conda archive of the lock | As `lock` does today |

## Risks

- A fork with the same name, whose metadata names the original address, passes the proof. The sample has none.
- Two versions of a package can fail for two causes, for example one for a package of the base and the other for a dependency with no wheel that the base has in an old version. Then the two leave, and conda gives the package, although a person could remove the first one. The proof still holds.
- `==1.0.*` in a conflict stops a build with debug assertions, in the report of uv. A release build has none.
- An archive of conda-forge can be large (`openmm`), and an install that stops after the proof downloaded it for nothing.
- The project is solved again after each fallback, thus an install with such a package takes longer than one without it. A stop is not slower: `pandas ==1.5.3` for linux-64 stopped after 197 s before this change and stops after 87 s now (release builds on one machine, one run each, the old program first). Such a request asks no hint any more.
- A conda package whose name has `_` is not found, because PyPI normalizes the name to `-`. The install stops, and it takes no other package.
- On a code host, each path of two parts counts as a repository, except the known pages of an owner. A page that is no repository can thus be the address in common. The metadata must also have the requested name.
- On another host, a label with the name of the project counts. For a project with the name of a service, for example `docs`, the host of another project can thus be the address in common. The metadata must have this name too.
- `--pypi demo --conda old` stops when `old` drops a package of the base. Two installs give the result, or `--conda demo --conda old`.
- The proof does not look if the list of paths in the archive has the metadata. No tool that builds a conda package makes such an archive. A dishonest one can also have false metadata, and the channel is trusted as the one of the base.
- An archive of the base whose files are only for one Python, and whose dependencies do not say so, does not work after a move of Python. This change does not look for it: each package of the base has this risk on `main`, and a package of `conda-forge` for one Python has a limit for `python` or a dependency on `python_abi`.
- The hint for a package that breaks its limit in another environment does not solve the removal alone, thus a second old request that a new base refuses can stop it.
- A hint proves a solve. `plan` looks for an earlier package with a new archive only in the solution of the fallback, and only when it has one. In another case, the install with the hint can stop, and its message gives the reason.
- `solve` gives the PyPI names of a package of the base to each other version of it. Thus a hint can name a version of `tbb` that is only a library.
- The solve that proves the hint of a removal keeps the packages of conda of the install that stopped. When the removal makes a wheel available again, the stop can have no hint.
- When the base has the project under another conda name, and conda also has it under its own name with the metadata, an install can have the two packages, with one folder in `site-packages`. A search of the index of conda-forge found no such pair for the base of today.
- An install solves each environment of the project. If a new base makes an earlier package of two environments break its limit at the same time, the removal in one environment stops because of the other one. This stop has no hint, and an edit of `project.toml` is the way out. Two old requests that a new base refuses have the same effect today.
