## ADDED Requirements

### Requirement: Tier 1 pins the base versions first and reports each move
`inflexa-pkg solve` SHALL solve each environment and ecosystem in two passes over the base packages of the base lockfile. The base packages of an ecosystem are its packages in the base lockfile, the requested ones and the unused ones. A PyPI package that the solved conda packages give is not a base package of PyPI.

- A base package whose project requirement has a version constraint that excludes its base version moves by the request, for example `matplotlib ==3.11.2` with the base version `3.11.1`. No pass SHALL pin it. A project requirement that admits the base version changes nothing.
- Pass 1 SHALL pin each other base package to its version in the base lockfile. A pin SHALL be a hard root requirement of the solver: for PyPI, a uv root requirement `name===<version>`, not a uv `Preference` (PEP 440 `==<version>` also admits each local variant `<version>+<label>`); for conda, a resolvo root spec `name ==<version>` in `specs`, not an entry of `locked_packages`. If pass 1 solves, its result is the result of the tier, and only the requests move base packages. If a solution that `solve` keeps moves a base package that `moved` does not report, `solve` SHALL stop with a solve error that names the package.
- Pass 2 SHALL run only when pass 1 has no solution. Pass 2 SHALL prefer the base versions and not pin them. An operational error of pass 1 SHALL stop the solve.
- If pass 2 solves, `solve` SHALL pin each base package that pass 2 moved again (except a move by a request), in the order of the names, and SHALL keep the pin when the solve still succeeds. The base packages that stay off their base versions are the moves, an inclusion-minimal set, and `solve` SHALL report each move. The lock SHALL be the last solve that succeeded.
- The final solve of Tier 2, over the project requirements and the kept catalog packages, SHALL obey the same two passes. Thus no tier changes the version of a base package without a report.

For each move, the report SHALL give `from`, the base version, and `to`, the solved version. For conda, each SHALL be the text of the lockfile or of the record. For PyPI, each SHALL be the normalized PEP 440 form of the version. A pin fixes the version, not the artifact: a different conda build, or a different wheel or sdist of the base version, is not a move. A PyPI local variant `<version>+<label>` is a different version, thus its selection is a move. The report SHALL also give `reason` and `needed_by`:
- For a move by a request, `needed_by` SHALL hold exactly that request with the source `project`, and the suggestion and `pin` SHALL be null.
- For each other move, `needed_by` SHALL be a minimal set of the project requirements of the same environment and ecosystem and the kept base packages, each kept package pinned to its base version, that cannot solve with the base version of the moved package. Minimal means that each proper subset solves with that base version. Each entry SHALL name the requirement and its source (`project` or `base.lock`). A pinned base package has the specifier `==<base version>`.
- `needed_by` SHALL be empty when the base version of the moved package does not solve alone, for example when a conda request changes `python` and the PyPI base version has no artifact for the new `python`.
- `reason` SHALL be the derivation that the solver gives, as it gives it, for the base version of the moved package with the requirements of `needed_by`.

A project requirement forces a move when `needed_by` of the move holds it and no other requirement with the source `project`. For each project requirement that forces a move, `solve` SHALL search the relaxed plan: the project requirements with that requirement relaxed, each kept base package pinned, each move that the requirement forces pinned, and the other moved unused packages by name. A relaxed requirement has no version constraint, and keeps each other part of the requirement. A PyPI requirement keeps its extras and its marker. A conda requirement keeps each other field, its build included. The search SHALL find the newest version of the package of that requirement that the relaxed plan accepts. Each solve of the search asks for a version newer than the version of the last solve (`>`), and the search stops when a solve fails. Thus the count of solves is one more than the count of versions that the search finds. If the plan accepts a version, each move that the requirement forces SHALL get the suggestion `pin-base` and `pin`: the requirement with only its version constraint replaced by `==<newest version>`, and the source `project`. Else the suggestion and `pin` SHALL be null.

The claim of `pin` is scoped to the moves that its requirement forces: `pin` keeps the base version of those moves. The relaxed solve leaves each other move free, thus a move that a different requirement forces can stay.

`solve` SHALL not search for a pin, and the suggestion and `pin` SHALL be null, when:
- `needed_by` holds two or more project requirements.
- The forcing requirement has no version constraint.
- The forcing requirement names a base package. A pin of it gives its base version, and undoes the request.

`inflexa-pkg` does not change the order of candidates of the solver (uv for PyPI, resolvo for conda). Thus each `to` version is the version that the solver selects. A PEP 440 `>V` excludes the post-releases and the local variants of `V`, thus the search of `pin` does not find a post-release or another local variant of a version that it found. When different sets of moves each solve, the order of the names decides which base packages move. When the search does not look for a pin, a pin of one requirement can still keep the base.

#### Scenario: Compatible addition preserves base lockfile pins
- **WHEN** `project.toml` adds a package compatible with the base catalog (for example adding `polars` alongside a locked `numpy`)
- **THEN** `inflexa-pkg solve` succeeds with exit code `0`, includes the requested package and its dependencies, keeps each base catalog package at its locked version, and reports no move

#### Scenario: A request with no pin takes a version that fits the base
- **WHEN** a version of a requested package fits each base version, and a newer version of it needs a different version of a base package
- **THEN** `solve --json` exits `0` with an empty `moved` and an empty `dropped`, and the lock holds the version that fits

#### Scenario: A move names the requirement that forced it
- **WHEN** `project.toml` pins a package version that needs a different version of a base package, and an older version of that package fits each base version
- **THEN** `solve --json` exits `0` with the outcome `solved`, `moved` names the base package with its base version as `from` and its solved version as `to`, `needed_by` holds exactly the pin with the source `project`, the suggestion is `pin-base`, and `pin` names the older version of the pinned package

#### Scenario: A conda move names the requirement that forced it
- **WHEN** a conda request in `[dependencies]` needs a different version of a requested or unused conda base package
- **THEN** `solve --json` gives a `moved` entry with the ecosystem `conda`, the base version as `from`, the solved version as `to`, and the conda request with the source `project` in `needed_by`

#### Scenario: A drop does not hide a move
- **WHEN** a request drops an unused catalog package in Tier 2, and the final solve of Tier 2 also needs a different version of a kept base package
- **THEN** `solve --json` gives the drop in `dropped` and the kept base package in `moved`

#### Scenario: A pin of a base package to another version is the request
- **WHEN** `project.toml` pins a base package to a version that is not its base version, and pins another base package to its base version
- **THEN** `solve --json` exits `0`, `moved` holds exactly the first package with `needed_by` that holds only its pin with the source `project`, a null suggestion, and a null `pin`, and each other base package keeps its base version

#### Scenario: The pin is the newest version that the plan accepts
- **WHEN** a forcing requirement has some versions that the relaxed plan accepts, and the solver selects an older one first
- **THEN** `pin` names the newest of them, and the count of relaxed solves is one more than the count of versions that the search finds

#### Scenario: A request on a base package gets no pin
- **WHEN** a request with a version constraint names a base package, and the request needs a different version of that base package
- **THEN** `solve --json` gives the move with `needed_by` that holds the request, and the suggestion and `pin` are null

#### Scenario: A move whose base version does not solve alone
- **WHEN** a conda request changes `python`, and the PyPI base version of a package has no artifact for the new `python`
- **THEN** `solve --json` gives the PyPI move with an empty `needed_by`, a null suggestion, and a null `pin`

## MODIFIED Requirements

### Requirement: Regression of the scanpy, anndata, and numpy conflict
`inflexa-pkg solve` SHALL solve, or explain before any download, the request that the old package store refused: a base catalog with `pandas 2.3.3` and `numpy 2.5.5`, and a plan that adds `scanpy`, `anndata 0.13.2`, `h5py`, `contourpy`, and `matplotlib`, where `anndata 0.13.2` needs `numpy ==2.5.2`. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: The plan solves onto one numpy
- **WHEN** `project.toml` requests the plan with `anndata ==0.13.2`
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `numpy` (`2.5.2`) and one `matplotlib`, `moved` holds exactly `numpy` from `2.5.5` to `2.5.2` with `needed_by` `anndata` (`==0.13.2`, source `project`) and the suggestion `pin-base` with the `pin` `anndata` (`==0.13.5`), and no archive is downloaded

#### Scenario: A pinned numpy gives the chain
- **WHEN** `project.toml` requests the plan and pins `numpy ==2.5.5`
- **THEN** `solve --json` exits `3`, writes no lockfile, downloads no archive, `conflict.chain` holds exactly `anndata` (`==0.13.2`) and `numpy` (`==2.5.5`) with the source `project`, and `suggestion` is `relax-pin`

#### Scenario: A re-solve keeps no state from the earlier lock
- **WHEN** a `project.lock` from a solve of `pandas ==2.3.3` and `matplotlib ==3.11.2`, with `numpy 2.5.5`, exists at the `--output` path, and `project.toml` then requests the plan and `pandas ==2.3.3`
- **THEN** `solve --json` exits `0`, the new `project.lock` holds `numpy 2.5.2` and `matplotlib 3.11.1`, and it is equal to the lock that the same request writes where no earlier lock exists

### Requirement: Regression of the inflexa-mdvtools and anndata conflict
`inflexa-pkg solve` SHALL keep one `anndata` for the request that the old package store refused: a base catalog with `scanpy 1.12.6` and `anndata 0.13.2`, and a plan that adds `inflexa-mdvtools`, which needs `anndata >=0.12.2,<0.14`, where `anndata 0.13.5` is in the index. A request that also adds the upstream `mdvtools` SHALL keep the base when a version of `mdvtools` fits it, and SHALL report each move when a pin of `mdvtools` forces one. The tests SHALL use an offline PyPI fixture with the real versions, and SHALL assert on the `--json` result.

#### Scenario: inflexa-mdvtools keeps the base anndata
- **WHEN** `project.toml` requests `inflexa-mdvtools` with no pin
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, the `default` environment holds exactly one `anndata` (`0.13.2`) and `inflexa-mdvtools 1.3.0.post1`, each base package keeps its base version, and no archive is downloaded

#### Scenario: mdvtools with no pin keeps the base
- **WHEN** `project.toml` requests `inflexa-mdvtools` and `mdvtools`, each with no pin
- **THEN** `solve --json` exits `0` with the outcome `solved`, an empty `moved`, and an empty `dropped`, each base package keeps its base version, the lock holds `mdvtools 1.2.4`, and no archive is downloaded

#### Scenario: A pin of mdvtools reports each move
- **WHEN** `project.toml` requests `inflexa-mdvtools` and `mdvtools ==1.4.0`
- **THEN** `solve --json` exits `0` with the outcome `solved` and an empty `dropped`, and `moved` holds exactly `anndata` (`0.13.2` to `0.12.2`), `numpy` (`2.5.2` to `2.2.6`), `pandas` (`2.3.3` to `2.3.2`), and `scanpy` (`1.12.6` to `1.11.4`), each with `needed_by` `mdvtools` (`==1.4.0`, source `project`), the suggestion `pin-base`, and the `pin` `mdvtools` (`==1.2.4`)

#### Scenario: A re-solve without mdvtools changes nothing else
- **WHEN** a `project.lock` from the request of `inflexa-mdvtools` and `mdvtools` with no pin exists at the `--output` path, and `project.toml` then requests only `inflexa-mdvtools`
- **THEN** `solve --json` exits `0` with an empty `moved`, the new lock has no `mdvtools`, and each other PyPI record of the new lock is equal to its record in the earlier lock

## REMOVED Requirements

### Requirement: Tier 1 soft-prefers base lockfile versions
**Reason**: A soft preference moved base packages in silence (#43). Pass 1 now pins the base versions, and pass 2 reports each move.
**Migration**: The requirement "Tier 1 pins the base versions first and reports each move" keeps the scenario "Compatible addition preserves base lockfile pins".
