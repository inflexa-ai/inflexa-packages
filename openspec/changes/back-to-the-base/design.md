# Design

Issues: #139 and #140.

## What occurs

| Case | Result on `main` | Correct result |
| --- | --- | --- |
| The base has `lib` 1.0, a request moved the project to 2.0, the channel withdraws 1.0, and `--remove lib` | `lib` 2.0 stays, exit 0 | `lib` 1.0 of the base |
| The same, with a new request that needs `lib <2` | exit 3, no candidate for `lib <2` | `lib` 1.0 of the base |
| A request has another build of the version of the base, the channel withdraws this build, and `--remove` of another request | exit 3, no candidate | the build stays |
| A request has another version than the base, the channel withdraws it, and `--remove` of another request | the version stays | as now |
| Two conda packages give one PyPI name, and the request for this name leaves | `removed` can name the package that the solver does not use | the one of the solver |
| A conda package with a version outside PEP 440 gives the name of a removed wheel | `removed` names this package | it is not the PyPI package |

The first four are measured with tests in `tests/install.rs`: three fail, and the fourth passes. The last two are by reading.

## The cause of #139

`rattler_solve` takes a record of `locked_packages` as a candidate, and it prefers the last one of a name. `additional_packages` are candidates without a preference (`rattler_solve` 13.0.1, `src/resolvo/mod.rs`). Our code uses only the first list, thus "do not prefer this archive" also means "forget it", when the channel does not list the archive:

- `preferred_records` (`solve/conda.rs`) leaves out the archive of the base when the project has the name.
- `forget_archives_of_base_versions` (`install/channels.rs`) takes the archive of the project out, so that the one of the base comes back.

## The cause of #140

`install/removed.rs` has its own search: the last package of the lock wins, and no version is examined. The solver uses `python_providers` (`solve/pypi.rs`): the first package whose version is one of PEP 440.

To call `python_providers` in the report is not sufficient. The solver gives it the packages in the order of its search, and the report reads them from the lock, which is sorted. "The first one" can be two different packages. Thus the rule must not depend on the order.

## The rules

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| C1 | Each archive that the base or the generation before the solve has is a candidate, also when no channel lists it. The new requests of an install start from the project after its removals, thus an archive that the removals let go of is no candidate for them. | `stored_records`, `CondaRoot::withdrawn` (`solve/conda.rs`), `InstalledEnv::released` | the version of the base withdrawn, the same with a new request, the build of a request withdrawn in `default`, a named environment, and `tools` |
| C2 | The preference does not change: the archive of the project, else the one of the base. After a removal, the archive of the base comes first for its version. | `preferred_records`, `forget_archives_of_base_versions` | the tests of today, and the build of a request that stays, `random_installs_after_a_withdrawal_are_as_before_it` |
| C3 | An archive that a channel lists is no additional candidate. Thus, when the channels list each archive, the candidates are the ones of today. | `CondaRoot::withdrawn` | a corrected index of the channel, the comparison with `main` |
| C4 | A package that the project built hides the archives of its version, as it does for a channel. A package of the private channel hides each other archive too, because strict channel priority does not see an additional candidate. A built package that a removal lets go of is no candidate. | `is_kept`, `CondaRoot::withdrawn`, `forget_archives_of_base_versions` | a removed fork, a fork that no removal names, a new request that only the archive of the base accepts, a built package in a named environment |
| C5 | An explanation and a hint see the same candidates as the solve. | `CondaRoot::query` gives them with each answer of the channels, thus no solve is without them | a conflict and a move whose cause is the version of the base |
| P1 | One rule tells which conda package gives a PyPI name: its version is one of PEP 440, and between two packages the name in conda decides, not the order. | `python_providers` (`solve/pypi.rs`) | two providers in the two orders |
| P2 | The report asks `python_providers`, and it has no search of its own. A wheel needs only the provider. | `Packages::new`, `Packages::needing` (`install/removed.rs`) | the two cases of #140, and a wheel that needs the other package |

### Access

No caller, right, or owner changes. The solve reads only the base lock, the active generation, and the channels, as today.

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| The archive of a withdrawn build in `custom-pkgs/` | the generation and the environment | `install fetch` | none, a generation does not change | none: the lock has its sha256 |

There is no new state.

### Concurrency

| Operations | Result |
| --- | --- |
| The channel withdraws an archive between `plan` and `lock` | `lock` has the archive as a candidate, when the base or the active generation has it. Else it stops, as today |
| Two installs of one project | as today, this change adds no write |

## `meme` 4.11.2 on `linux-aarch64`

`--tool meme` gives 4.11.2 of 2016, and `linux-64` gives 5.5.9.

- `meme` 5.5.7 to 5.5.9 needs `icu` 73 or 75. 4.11.2 needs no `icu`.
- `tools` of the base has `libsqlite` 3.55.0 on `linux-aarch64`. One build of it excludes each `icu`, and the other one needs `icu >=79.1`.
- `tools` of the base has `libsqlite` 3.53.4 on `linux-64`. It has no such limit, and `icu` is 75.1 there.

`solve` keeps each version of the base when it can. A request without a version then takes the newest version that fits. It is not a preference for an old package, and it is not the cause of #139: no candidate is absent. `--tool 'meme >=5.5'` gives 5.5.9, and it moves `libsqlite` and `python`.

The fault is the silence. The person gets a version of 2016 and does not learn that 5.5.9 is there, or which request gives it. A correction is a new line in the report, from a trial, as each hint. It needs one more solve for each such request. Thus it is not in this change (question 1).

## One pull request or two

#139 and #140 share no rule: one is about the candidates, the other one about the report. They are two commits of one branch, because the second one is small.

## Overlap with #145

C1 closes K38 of PR 174, and it is the rule F2 of `correct-a-defective-build`: `rattler` hides a marked archive, thus no channel lists it. If the user says yes to C586, that change needs no candidates of its own.

PR 178 changes `install/plan.rs` and `solve/host.rs`. This change does not touch `HostSolver`: a `host` gets the packages of the lock, thus it has a withdrawn archive only when the project has it.

## Risks

- **P1 can change a solve.** When two providers of one name have different versions, the solver can today take the other one. The comparison with `main` shows each such request.
- **The archive must be there.** A withdrawn archive of the base is in the image. One of the project is in `custom-pkgs/` of the active generation. The tests load the packages of the new generation, and not only its lock.

## The proof

The oracle of the random test is not a rule of this change: an install after the withdrawal must give the same files as the install from the channel that still lists the archives. The binary of `main` can do the second install, thus the comparison also shows that nothing else changes.

## Answers

1. `meme`: a message about a newer version is a new behavior, with one more solve for each such request. Its own pull request after this one, with #138.
2. P1 can change the provider when two conda packages give one PyPI name in different versions. The comparison with `main` names each such request.
