# pkg-install Delta

## MODIFIED Requirements

### Requirement: A package with no wheel comes from conda
When a `--pypi` request of this install has no solution on PyPI, `install plan` SHALL take the conda package of the same project, and SHALL solve the project with a conda request in the place of the PyPI request. The conda request SHALL have the version limits of the PyPI request, and its name, except for a package that `bioconda` has under another name. A request has no solution on PyPI only when a solve of this request alone, with the platform and the Python of the environment, fails also after each package of the environment that the failure names left. A package of the environment that gives a dependency of the request SHALL stay in this solve. After 16 such solves, the request SHALL count as one that has a solution.

`plan` SHALL take the conda package only when all of these are true:
- The request has no extras, and the environment has no conda request for this name that a person made.
- The archive in the solved lock has the metadata of a Python package with the requested name, directly in `site-packages` for a noarch Python package, and else directly in the `site-packages` of the Python of the environment.
- The recipe in this archive has the SHA-256 of a file of the PyPI project, or the conda package has the name of the PyPI project, and the metadata of the archive and of the PyPI project have one address in common. Only the home page and the labels `homepage`, `source`, `repository`, `sourcecode`, and `github` SHALL count, without capital letters, spaces, and punctuation. On a code host, the address SHALL be the path of the repository, and `github.com/pypa/sampleproject` and a page of an owner (`github.com/sponsors/<name>`, `github.com/orgs/<name>`, `gitlab.com/groups/<name>`) SHALL not count. On another host, the address SHALL be the host, and it SHALL count only when one of its labels before the last one is the name of the project.
- The version of the record of the conda package satisfies the PyPI request in PEP 440, and the version of its Python package does too. The version of the Python package SHALL be the one of the release of PyPI whose file has the SHA-256 in the recipe, else the one of the metadata. When PyPI has the version of the record and not the one of the metadata, the one of the metadata is a placeholder, and the version of the record SHALL count. When one of these candidates is equal to the version of the record in PEP 440, the version of the record SHALL count. When two or more other versions that are not equal are candidates, `plan` SHALL refuse the package. When only the version of the Python package does not satisfy the request, the last line of `reason` SHALL name the two versions.
- The install drops no package of the base that the project has after its removals and before its new requests.
- The environment keeps the minor version of the Python for which PyPI has no solution.
- The install has at most 10 such packages, without the packages of earlier installs that `plan` decides again.

The rules about a drop and about Python SHALL hold for each environment that has such a package, and each environment SHALL count alone.

Else `plan` SHALL exit `3` with the conflict of this PyPI request. The last line of `reason` SHALL say why the package of conda does not take the place. When no conda package of the name solves, this line SHALL have the reason. When the index gives an answer of no use, for example one over the limit or the facts of another project, this line SHALL have the cause. `hint` SHALL name another request only when a solve proves it: the request for the package that the base gives under another conda name, or, after a complete solve, the conda request of the package when the base has it under this conda name, and when the package of the base and the one of the solve give the PyPI name. `hint` SHALL be null when another package of the install comes from conda, when the project has an earlier request for the package, or when an earlier package gets an archive that is not the one of the project and not one of the base for this Python package. With two or more such requests, the conflict SHALL be the one of a request that cannot come from conda. `lock` SHALL exit `1` and name the package when its lock has another archive of a package of `from-pypi` than the one of `plan`. For each package that this install takes from conda, it SHALL also exit `1` when the environment has another minor version of Python, or drops a package of the base that `plan` kept. When the index or the channel gives no answer or a server error, `plan` SHALL exit with the code of a network error. When the configuration has two or more indexes, or its index gives no `/pypi/<name>/json`, there SHALL be no proof of the address and of the SHA-256.

`project.toml` of the new generation SHALL have the conda request and not the PyPI request, and the table `from-pypi` of the environment SHALL have the PyPI request with its name and its limit, under the conda name. A new `--pypi` request for a name of this table SHALL replace the conda request, and `plan` SHALL decide again. A `--conda` request and a `--remove` for the name SHALL delete it from the table.

In each later install, the version of each package of `from-pypi` SHALL satisfy its PyPI limit in PEP 440, and an archive that is not the one of `from-pypi` in the active generation for the same `site-packages` folder, and not one of the base that gives the Python package, SHALL have the proof of the same project. Else `plan` SHALL exit `3` with a conflict whose chain is this conda request, `reason` SHALL name the package, the PyPI request, and the cause, and `hint` SHALL name the removal of the package when the install solves with it, and be null when such packages are in two environments, or when one of them breaks its limit and another one needs a proof. A later install can change the minor version of Python and drop a package of the base, and its result SHALL name each one.

A requested package that another conda package brings as its dependency SHALL need no proof, and `from_conda` SHALL not have it. `replaces` SHALL give the earlier request, from PyPI or from conda. The results of `plan` and `activate` SHALL have `from_conda`, with one entry for each such package: the request, the environment, the platform, the conda package, its version, the version of its Python package, the newest version of the PyPI project, the Python for which PyPI has no solution, and the SHA-256 of the archive. The text of the two steps SHALL have one line for each entry.

#### Scenario: A package with no wheel
- **WHEN** PyPI has only source archives of `demo` 1.0 and 2.0, conda has `demo` 1.0 whose recipe has the SHA-256 of the first one, and an install gets `--pypi demo`
- **THEN** the install succeeds, `project.toml` has `demo` in `[dependencies]` and not in `[pypi-dependencies]`, and `plan` and `activate` name `demo`, the platform, conda, 1.0, and 2.0

#### Scenario: A dependency has no wheel
- **WHEN** `demo` has a wheel, its dependency `part` has only a source archive, and conda has the same project `demo`
- **THEN** `demo` comes from conda

#### Scenario: Two packages with no wheel in one install
- **WHEN** an install gets `--pypi one --pypi two`, and the two have no wheel and the same project in conda
- **THEN** the install succeeds, and `from_conda` has the two

#### Scenario: The Python package has another version than the conda package
- **WHEN** PyPI has only source archives of `demo` 1.0 and 2.0, the conda package `demo` 2.4 is the same project, its Python package has the version 1.0 by the SHA-256 or by its metadata, and an install gets `--pypi 'demo>=2'`
- **THEN** `plan` exits `3`, the last line of `reason` names 2.4 and 1.0, and the project does not change

#### Scenario: The Python package has another version, and the request permits it
- **WHEN** the conda package `demo` 1.0.post0 has the SHA-256 of the source archive of 1.0, and an install gets `--pypi demo`
- **THEN** the install succeeds, and `from_conda` and the text name the version 1.0 and the conda version 1.0.post0

#### Scenario: PyPI has no one of the two versions
- **WHEN** PyPI has only `demo` 1.0, the conda package `demo` 2.4 is the same project by its address, its metadata has the version 1.5, and an install gets `--pypi 'demo>=2'`
- **THEN** `plan` exits `3`, and the last line of `reason` names 2.4 and 1.5

#### Scenario: One of two packages has no proof
- **WHEN** an install gets `--pypi one --pypi two`, the two have no wheel, `one` of conda is the same project, and `two` of conda is another project
- **THEN** `plan` exits `3`, the chain names `two` and not `one`, and the project does not change

#### Scenario: The conda package excludes another request
- **WHEN** PyPI has no wheel of `demo`, `demo` of conda needs `lib <2`, and one install requests `--pypi demo` and `--pypi 'lib>=2'`
- **THEN** `plan` exits `3` with the conflict of `demo` with PyPI, and the last line of `reason` names `lib`

#### Scenario: Conda has no such package
- **WHEN** PyPI has no wheel of `demo`, and conda has no `demo`, or one that does not solve
- **THEN** `plan` exits `3`, and the last line of `reason` says that no `demo` of conda solves in the environment, with the reason of conda

#### Scenario: The base gives the package under another name
- **WHEN** the base has `python-demo` 1.1, which gives `demo`, conda has `python-demo` 1.0, PyPI has no wheel of `demo`, and an install gets `--pypi 'demo==1.0'`
- **THEN** `plan` exits `3`, and `hint` names the request `python-demo ==1.0`

#### Scenario: Two packages from conda, and one excludes another request
- **WHEN** one install requests `--pypi aaa`, `--pypi demo`, and `--pypi 'lib>=2'`, PyPI has no wheel of `aaa` and `demo`, and only `demo` of conda needs `lib <2`
- **THEN** `plan` exits `3`, the chain names `demo` and not `aaa`, and `reason` names `lib`

#### Scenario: Two other requests exclude each other
- **WHEN** PyPI has no wheel of `demo`, conda has the same project, and the same install requests `lib>=2` and `old`, which needs `lib<2`
- **THEN** `plan` exits `3`, and the chain has `lib` and `old`

#### Scenario: The channel changes between plan and lock
- **WHEN** `plan` took `demo` from conda, and the channel gets a newer build of `demo` before `lock`
- **THEN** `lock` exits `1` and names `demo`, or the new generation has the archive that `plan` proved

#### Scenario: Python changes between plan and lock
- **WHEN** `plan` took `demo` from conda with Python 3.12, and a new release of a dependency of `demo` needs Python 3.11 before `lock`
- **THEN** `lock` exits `1`, and the message names `demo` and the two versions of Python

#### Scenario: A named environment
- **WHEN** an install gets `--env x --pypi demo`, and `demo` has no wheel
- **THEN** `[envs.x.dependencies]` has `demo`, and `default` does not change

#### Scenario: Another project with the same name
- **WHEN** PyPI has only a source archive of `demo`, and `demo` of conda has another address and another source archive
- **THEN** `plan` exits `3` with the conflict of the PyPI request, `reason` says that nothing proves that the two are one project, `hint` is null, and the project does not change

#### Scenario: The address is the proof
- **WHEN** the recipe of `demo` has no SHA-256 of PyPI, and the metadata of the two name one repository
- **THEN** the install succeeds

#### Scenario: The address of an index is no proof
- **WHEN** the only address in common is `https://pypi.python.org/pypi/demo`
- **THEN** `plan` exits `3`

#### Scenario: An address that many projects have
- **WHEN** the only address in common is `https://opensource.org/licenses/MIT`, `https://example.com`, `https://github.com/pypa/sampleproject`, or an address with the label `Funding`
- **THEN** `plan` exits `3`

#### Scenario: Two repositories of one GitLab group
- **WHEN** the metadata of the two name `gitlab.com/group/sub/demo` and `gitlab.com/group/sub/other`
- **THEN** `plan` exits `3`

#### Scenario: The conda archive has the metadata of another Python package
- **WHEN** the metadata in the archive of `demo` names another Python package
- **THEN** `plan` exits `3`

#### Scenario: PyPI has a wheel that conflicts with the base
- **WHEN** `demo` has a wheel that needs `lib <2`, a package of the project needs `lib >=2`, and conda has the same project `demo`
- **THEN** `plan` exits `3`, and `demo` does not come from conda

#### Scenario: The base gives a dependency that has no wheel
- **WHEN** `demo` has a wheel that needs `part` and `lib <2`, PyPI has no wheel of `part`, and the base has `part` and a `lib` 2.0 that another package needs
- **THEN** `plan` exits `3`, and `demo` does not come from conda

#### Scenario: The conda package needs another Python
- **WHEN** the environment has Python 3.12, and `demo` of conda needs Python 3.11
- **THEN** `plan` exits `3`, and `reason` names the Python of the environment

#### Scenario: The conda package needs a drop
- **WHEN** the base has `demo` 2.0, an install gets `--pypi 'demo<2'`, and `demo` 1.0 of conda solves only when a package of the base leaves
- **THEN** `plan` exits `3`, `hint` names the request `demo <2` in `[dependencies]`, the project does not change, and an install with `--conda 'demo <2'` succeeds

#### Scenario: A package that the base does not have needs a drop
- **WHEN** the base has no `demo`, and `demo` of conda solves only when a package of the base leaves
- **THEN** `plan` exits `3`, and `hint` is null

#### Scenario: The project has an earlier request for the package
- **WHEN** the project has `demo>=3` from PyPI, the base has `demo` 2.0 of conda, and an install gets `--pypi 'demo<2'`, whose conda package needs a drop
- **THEN** `plan` exits `3`, and `hint` is null, because a conda request does not replace the one from PyPI, also when the base has the package under another conda name, or when the earlier request took the package from conda

#### Scenario: A new base has a library with the name of an earlier package
- **WHEN** the project has `demo` 1.0 of conda for `--pypi demo`, a new base has `demo` 1.1 of conda that is no Python package, and an install gets another request
- **THEN** `plan` exits `3`, the chain has `demo`, `hint` names `--remove conda:demo`, and the install with this removal succeeds

#### Scenario: The base has the package with no proof
- **WHEN** the base has `demo` 2.0 of conda, nothing proves that it is the project of PyPI, and an install gets `--pypi 'demo<2'`, for which PyPI has no wheel and conda has `demo` 1.0
- **THEN** `plan` exits `3`, and `hint` names the request `demo <2` in `[dependencies]`, also when `demo` 1.0 needs a drop

#### Scenario: Another request makes the drop
- **WHEN** an install gets `--pypi demo` and `--conda old`, `demo` comes from conda, and `old` alone drops a package of the base
- **THEN** `plan` exits `3`, the last line of `reason` names the package and says to install the other request first, and the install of `old` and then the one of `demo` succeed

#### Scenario: Another request needs the package
- **WHEN** an install gets `--pypi demo --pypi other`, the wheel `other` needs `demo`, and `demo` of conda needs a drop of a base package
- **THEN** `plan` exits `3`, the chain names `demo`, and the last line of `reason` names the package of the base

#### Scenario: Metadata in another folder
- **WHEN** the environment has Python 3.12, and `demo` of conda has the metadata of `demo` only in `share/app/lib/python3.12/site-packages` or in `lib/python3.11/site-packages`
- **THEN** `plan` exits `3`, and `reason` says that nothing proves that the two are one project

#### Scenario: More than 10 packages
- **WHEN** an install gets 11 `--pypi` requests with no wheel, and conda has the same projects
- **THEN** `plan` exits `3`, and the last line of `reason` names the limit of 10

#### Scenario: The conda version does not satisfy the request
- **WHEN** an install gets `--pypi 'demo >1.0'`, and conda has only `demo` 1.0.post1, which conda permits and PEP 440 does not
- **THEN** `plan` exits `3`

#### Scenario: A limit that conda writes in another form
- **WHEN** an install gets `--pypi 'demo==1.0.*'` or `--pypi 'demo===1.0'`, and `demo` has no wheel
- **THEN** the conda request is `demo 1.0.*` or `demo ==1.0`

#### Scenario: A request with extras
- **WHEN** an install gets `--pypi 'demo[more]'`, and `demo` has no wheel
- **THEN** `plan` exits `3`, and the last line of `reason` names the extras

#### Scenario: A later request forces a version that the limit excludes
- **WHEN** the project has `demo` 1.1 from conda because of `--pypi 'demo>1.0'`, and a later install requests a package that needs `demo` 1.0.post1
- **THEN** `plan` exits `3`, the chain has `demo`, `reason` names 1.0.post1 and `>1.0`, `hint` names `--remove conda:demo`, and the install with this removal succeeds

#### Scenario: A later install drops a package of the base
- **WHEN** the project has `demo` from conda because PyPI had no wheel, and a later request solves only with a drop of a base package, also when `demo` is a cause of it
- **THEN** the install succeeds, and `dropped` names the package

#### Scenario: A later install needs another archive
- **WHEN** the project has `demo` 1.0 from conda because PyPI had no wheel, and a later request needs `demo` 1.1
- **THEN** the install succeeds when `demo` 1.1 of conda is the same project, and else `plan` exits `3`, the chain has `demo`, and `hint` names `--remove conda:demo`

#### Scenario: A removal brings another archive
- **WHEN** the project has Python 3.11 because of a request and `demo` from conda because of `--pypi demo`, conda has another project `demo` for Python 3.12, and an install removes the request for Python
- **THEN** `plan` exits `3`, and the chain has `demo`

#### Scenario: A person moves Python later
- **WHEN** the project has `demo` from conda because PyPI had no wheel for Python 3.12, and a later install gets `--conda 'python 3.11.*'`
- **THEN** the install succeeds when the files of `demo` are for each Python, and `moved` names Python, and else `plan` exits `3`, and the chain has `demo`

#### Scenario: A later install keeps the source
- **WHEN** the project has `demo` from conda because PyPI had no wheel, PyPI gets a wheel of a newer `demo`, and an install requests another package
- **THEN** the new generation has the same archive of `demo` of conda

#### Scenario: The same request again
- **WHEN** the project has `demo` from conda because PyPI had no wheel, and an install gets `--pypi demo` again
- **THEN** `demo` is only in `[dependencies]`, and `from_conda` has it

#### Scenario: A new version of a package from conda
- **WHEN** the project has `demo` 1.0 from conda because PyPI had no wheel, and an install gets `--pypi 'demo>=2'`
- **THEN** `demo` 2.0 comes from conda when only conda has it, and from PyPI when PyPI has a wheel of it, and `replaces` is `demo`

#### Scenario: A person requests the conda package
- **WHEN** the project has `demo` from conda because PyPI had no wheel, an install gets `--conda 'demo ==1.0'`, and a later one gets `--pypi 'demo>=2'`
- **THEN** the later `plan` exits `3`

#### Scenario: The index does not answer
- **WHEN** `demo` has no wheel, and the project address of the index gives a server error
- **THEN** `plan` exits with the code of a network error, and the project does not change

## ADDED Requirements

### Requirement: One requested package comes from bioconda
When a `--pypi` request of this install has no solution on PyPI, and the conda request in its place has no solution alone with the channels of `default`, `install plan` SHALL solve the project again with the archives of this one package from the bioconda channel of `[tools].conda_channels` as candidates. With no such channel in the configuration, `plan` SHALL not do this. No channel of an environment SHALL change, thus each other package SHALL come from the channels of `default`, from PyPI, or from the project. A package that solves alone and that another request excludes, or that a rule of the requirement for a package with no wheel stops, SHALL stay a stop, and `plan` SHALL not ask bioconda for it.

The names to ask for SHALL be the requested name, except when the list of names says that this conda package gives another project, and then each conda name whose row in the list has only the requested name. The requested name SHALL come first, and then the others in alphabetical order. The first name with a candidate SHALL count, and `plan` SHALL try no other one after it. When a person made a conda request for this name in the environment, `plan` SHALL exit `3`, and the last line of `reason` SHALL name that request. An archive SHALL be no candidate when its name is one of an R package (`r`, `r-*`, `_r-*`, `bioconductor-*`), when it depends on such a package, or when it does not depend on Python.

Each rule for a package with no wheel that comes from conda SHALL hold for this package. When the conda package has another name than the PyPI project, only the SHA-256 of a file of the PyPI project in its recipe SHALL be a proof, and not an address in common. When the package does not solve, the last line of `reason` SHALL name bioconda and have the reason of the solver, which names the dependencies that no channel of `default` has. When this package needs a drop or another Python, `hint` SHALL not name a `--conda` request for it, because such a request cannot give it. `older` SHALL not have this package while `from-pypi` has its request.

`[dependencies]` SHALL have the conda name. The value in `from-pypi` for this name SHALL be the PyPI request, with its name and its limit. A new `--pypi` request for the PyPI name SHALL replace the conda request.

When a `--pypi` request has no solution because it needs another `--pypi` request that PyPI cannot give, the other one SHALL ask conda, and the order of the two names SHALL have no effect. For a wheel of an earlier install, this SHALL also hold when it needs a dependency that the package of conda for the other request brings.

`lock` and each later install SHALL keep the archive while it solves. When a conda request of `from-pypi` has no solution alone any more, `plan` SHALL put its PyPI request back in its place, and SHALL decide as for a new `--pypi` request, with a new proof. But the package can drop a package of the base, as in each later install, and `dropped` SHALL name it. The solve of the project before the new requests SHALL decide in the same way, and it SHALL not have the package when nothing gives it. `from_conda` SHALL have the package when it comes from conda again, also beside a removal. When the PyPI request has no solution then, `plan` SHALL exit `3` with the conflict of this PyPI request, also when this install does not have it, and `hint` SHALL be null, except when the base has the conda package under another name and the solver proves a request for it. A `--conda` request SHALL take no new archive of bioconda, also when the solve of the removals took one for the PyPI request that it replaces.

Each entry of `from_conda` SHALL have `channel`, the URL of the channel of the archive, without credentials. The text of `plan` and `activate` SHALL have it. When bioconda does not answer, `plan` SHALL exit with the code of a network error.

#### Scenario: Only bioconda has the package
- **WHEN** PyPI has only a source archive of `demo`, conda-forge has no `demo`, bioconda has `demo` 1.0 of the same project, and an install gets `--pypi demo`
- **THEN** the install succeeds, `project.toml` has `demo` in `[dependencies]` and `demo = "demo"` in `from-pypi`, and the results of `plan` and `activate` name the bioconda channel

#### Scenario: The package has another name in bioconda
- **WHEN** PyPI has only a source archive of `demo`, bioconda has the C library `demo` and the Python package `python-demo` whose recipe has the SHA-256 of this source archive, and the list of names has the row `python-demo demo`
- **THEN** `[dependencies]` has `python-demo`, and `from-pypi` has `python-demo = "demo"`

#### Scenario: Another name with only an address in common
- **WHEN** `python-demo` of bioconda and `demo` of PyPI have one repository in common, and the recipe has no SHA-256 of PyPI
- **THEN** `plan` exits `3`, and the last line of `reason` says that nothing proves that the two are one project

#### Scenario: conda-forge has the package
- **WHEN** conda-forge and bioconda have `demo`, and the one of conda-forge solves
- **THEN** `demo` comes from conda-forge when it is the same project, and else `plan` exits `3`

#### Scenario: The package of conda-forge does not solve
- **WHEN** each `demo` of conda-forge needs an older Python than the one of the base can be, and `demo` of bioconda solves
- **THEN** `demo` comes from bioconda

#### Scenario: Another request excludes the package of conda-forge
- **WHEN** conda-forge has `demo`, which needs `lib <2`, bioconda has `demo` with no such limit, and an install gets `--pypi demo --pypi 'lib>=2'`
- **THEN** `plan` exits `3`, and the last line of `reason` names `lib`

#### Scenario: A person has a request for the other name
- **WHEN** the project has `python-demo` from conda because of `--conda python-demo`, and an install gets `--pypi demo`, whose package in bioconda is `python-demo`
- **THEN** the conda request of the person stays

#### Scenario: A dependency that only bioconda has
- **WHEN** `demo` of bioconda needs `helper`, which only bioconda has
- **THEN** `plan` exits `3`, the last line of `reason` names bioconda and `helper`, and the project does not change

#### Scenario: A dependency that the two channels have
- **WHEN** `demo` of bioconda needs `lib`, conda-forge has `lib` 1.0, and bioconda has `lib` 2.0
- **THEN** the new generation has `lib` 1.0 of conda-forge

#### Scenario: A package that needs R
- **WHEN** `demo` of bioconda depends on `r-base` or on `bioconductor-x`
- **THEN** `plan` exits `3`, and the project does not change

#### Scenario: A later install without bioconda
- **WHEN** the project has `demo` from bioconda, in `default` or in a named environment, and an install with no bioconda channel requests another package
- **THEN** the new generation has the same archive of `demo`

#### Scenario: A base with another Python
- **WHEN** the project has `demo` from bioconda for Python 3.12, the new base has Python 3.13, bioconda has a build of `demo` for it, and an install requests another package
- **THEN** the install succeeds with the new build of `demo`, and `from_conda` has it

#### Scenario: A base with another Python, a removal, and a wheel that needs the package
- **WHEN** the project has `demo` from bioconda, `other`, and the wheel `user`, which needs `demo`, a new base has another Python, bioconda has a build of `demo` for it, and an install gets `--remove other`
- **THEN** the install succeeds, and the project has the new build of `demo` and `user`

#### Scenario: The name of the wheel is before the name of the package
- **WHEN** the project has `demo` from bioconda, a new base has another Python, bioconda has a build of `demo` for it, and an install requests the wheel `a-user`, which needs `demo`
- **THEN** the install succeeds with the new build of `demo`, as for a wheel with the name `user`

#### Scenario: A base with another Python, and two environments
- **WHEN** `default` and a named environment each have a package from bioconda, the new base has another Python, and the new build of only one of the two needs a drop of a package of the base
- **THEN** the install succeeds, and `dropped` names the package

#### Scenario: A base with another Python, and another project
- **WHEN** the project has `demo` from bioconda for Python 3.12, the new base has Python 3.13, and the only `demo` for it in bioconda is another project
- **THEN** `plan` exits `3`, and the last line of `reason` says that nothing proves that the two are one project

#### Scenario: The same request again with another name
- **WHEN** the project has `python-demo` from bioconda because of `--pypi demo`, and an install gets `--pypi 'demo>=2'`
- **THEN** only one of `[dependencies]` and `[pypi-dependencies]` has the package, and `replaces` is `python-demo`

#### Scenario: The limit of the person in a later install
- **WHEN** the project has `python-demo` 1.1 from bioconda because of `--pypi 'demo>1.0'`, and a later request permits only a version that `>1.0` excludes in PEP 440
- **THEN** `plan` exits `3`, `reason` has `--pypi demo>1.0`, and `hint` names `--remove conda:python-demo`

#### Scenario: The package of bioconda needs a drop
- **WHEN** the base has `demo` 2.0 of conda-forge, an install gets `--pypi 'demo<2'`, and only bioconda has `demo` 1.0, which solves only when a package of the base leaves
- **THEN** `plan` exits `3`, `hint` is null, and the project does not change

#### Scenario: A conda request
- **WHEN** only bioconda has `demo`, and an install gets `--conda demo`
- **THEN** `plan` exits `3`

#### Scenario: A conda request beside a removal, and a base with another Python
- **WHEN** the project has `demo` from bioconda for Python 3.12, the new base has Python 3.13, only bioconda has a build of `demo` for it, and an install gets `--remove other --conda demo`
- **THEN** `plan` exits `3`, as it does with no removal

#### Scenario: bioconda does not answer
- **WHEN** PyPI and conda-forge have no solution for `demo`, and the bioconda channel gives a server error
- **THEN** `plan` exits with the code of a network error, and the project does not change
