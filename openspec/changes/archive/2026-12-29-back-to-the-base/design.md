# Design

Issues: #139 and #140.

## What occurs

| Case | Result on `main` | Correct result |
| --- | --- | --- |
| The base has `lib` 1.0, a request moved the project to 2.0, the channel withdraws 1.0, and `--remove lib` | `lib` 2.0 stays, exit 0 | `lib` 1.0 of the base |
| The same, with a new request that needs `lib <2` | exit 3, no candidate for `lib <2` | `lib` 1.0 of the base |
| A request has another build of the version of the base, the channel withdraws this build, and `--remove` of another request | exit 3, no candidate | the build stays |
| A request has another version than the base, the channel withdraws it, and `--remove` of another request | the version stays | as now |
| The base has `lib` 1.0 of a channel, and a channel before it has `lib` 3.0. A request moved the project to 3.0, and `--remove lib` | `lib` 3.0 stays, exit 0 | `lib` 1.0 of the base, as in a new project |
| Two conda packages give one PyPI name, and the request for this name leaves | `removed` can name the package that the solver does not use | the one of the solver |
| A conda package with a version outside PEP 440 gives the name of a removed wheel | `removed` names this package | it is not the PyPI package |

Each row is measured with a test in `tests/install.rs`. The fourth one passes on `main`, and each other one fails.

## The cause of #139

`rattler_solve` takes a record of `locked_packages` as a candidate, and it prefers the last one of a name. `additional_packages` are candidates without a preference (`rattler_solve` 15.0.0, `src/resolvo/mod.rs`). Our code uses only the first list, thus "do not prefer this archive" also means "forget it", when the solver does not take the archive from a channel:

- `preferred_records` (`solve/conda.rs`) leaves out the archive of the base when the project has the name.
- `forget_archives_of_base_versions` (`install/channels.rs`) takes the archive of the project out, so that the one of the base comes back.

The query of the channels has the same gap: it goes from the archives of a channel to their dependencies, thus a package that only a withdrawn archive needs is no candidate. `main` then takes an older version of the package with exit code 0.

Strict channel priority has the same effect as a withdrawal: the solver takes a package only from the first channel that lists it. The archive of the base from a later channel is a candidate in a new project, because the lock prefers it, and it is no candidate after a request moved the package.

## The cause of #140

`install/removed.rs` has its own search: the last package of the lock wins, and no version is examined. The solver uses `python_providers` (`solve/pypi.rs`): the first package whose version is one of PEP 440.

To call `python_providers` in the report is not sufficient. The solver gives it the packages in the order of its search, and the report reads them from the lock, which is sorted. "The first one" can be two different packages. Thus the rule must not depend on the order.

## The rules

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| C1 | Each archive that the base or the generation before the solve has is a candidate, also when no channel lists it, or when a channel before its own has the name. The new requests of an install start from the project after its removals, thus an archive that the removals let go of is no candidate for them. | `stored_records`, `CondaRoot::additional` (`solve/conda.rs`), `InstalledEnv::released` | the version of the base withdrawn, the same with a new request, the build of a request withdrawn in `default`, a named environment, and `tools`, a channel that hides the version of the base in `default` and in `tools`, `random_installs_after_a_withdrawal_are_as_before_it` with one and with two channels |
| C2 | The preference does not change: the archive of the project, else the one of the base. After a removal, the archive of the base comes first for its version, when the project had this version. When the project had another version, the archive of the base has no preference: the version of the base comes back, but its build can be another one, and `removed` or `changed` names it. | `preferred_records`, `forget_archives_of_base_versions` | the tests of today, and the build of a request that stays, `random_installs_after_a_withdrawal_are_as_before_it` |
| C3 | An archive that the solver takes from a channel is no additional candidate. The sha256 tells that it is the same archive, because a mirror has another URL. A version that a request excludes is no candidate. Thus, when one channel lists each archive, the candidates are the ones of `main`. | `CondaRoot::additional` | a corrected index of the channel and of its mirror, `the_reason_of_a_drop_has_each_version_of_the_base_one_time`, the comparison with `main` |
| C4 | A package that the project built hides the archives of its version, as it does for a channel. In a named environment, a package that the project built for `default` hides the one of the base, also after its request left. A package of the private channel hides each other archive too, because strict channel priority does not see an additional candidate. A built package that a removal lets go of is no candidate. | `is_kept`, `CondaRoot::additional`, `forget_archives_of_base_versions` | a removed fork, a fork that no removal names, a new request that only the archive of the base accepts, a built package in a named environment |
| C5 | An explanation and a hint see the same candidates as the solve. The solve selects the channel of each requested package, also when only a stored archive fits the request. | `CondaRoot::query` gives them with each answer of the channels, `with_each_version` keeps the channel | a conflict and a move whose cause is the version of the base, a conflict with two channels, with credentials, and beside a built package |
| C6 | The candidates have each package of a channel that a stored archive needs. The answer to a query has only the dependencies of the archives that a channel lists. | `CondaRoot::query` asks for the names of the stored archives and of their dependencies | only a withdrawn archive needs a package of the channel, and the seeds 4398, 6408, and 6823 of the random test |
| P1 | One rule tells which conda package gives a PyPI name: its version is one of PEP 440, and between two packages the name in conda decides, not the order. | `python_providers` (`solve/pypi.rs`) | two providers in the two orders |
| P2 | The report asks `python_providers`, and it has no search of its own. A wheel needs only the provider, only the provider changes to a wheel, and a removed PyPI request names only the provider. | `Packages::new`, `Packages::given_by`, `changes` (`install/removed.rs`) | the two cases of #140, a wheel that needs the other package, a provider that is none after the install, and two packages beside one new wheel |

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

- **C6 makes the query larger.** It has the names of the stored archives and of their dependencies. After a removal, some of them are names that no request can reach. The solver cannot reach such a candidate, and the times of the comparison with `main` show the cost.
- **A preferred archive keeps the requirements of the lock.** The archive of the project or of the base is in `locked_packages` with its record of the lock, as on `main`. When a channel corrects the requirements of this archive, the solver sees the two records. A preference for the record of the channel would move packages of the base in each install after such a correction, also when no request needs it.
- **The channel of a package can change.** When a channel withdraws its last archive of a name, or its last one that the requests permit, the next channel that has the name counts, as in a new project.
- **Wheels are not a part of this change.** A wheel of the base that PyPI deletes has no such rule.
- **P1 can change a solve.** When two providers of one name have different versions, the solver can today take the other one. The comparison with `main` shows each such request.
- **The archive must be there.** A withdrawn archive of the base is in the image. One of the project is in `custom-pkgs/` of the active generation. The tests load the packages of the new generation, and not only its lock.

## The proof

The oracle of the random test is not a rule of this change: an install after the withdrawal must give the same files as the install from the channel that still lists the archives. With two channels, the binary of `main` is no reference, because it does not give the package back when a channel hides it. The binary of `main` can do the second install, thus the comparison also shows that nothing else changes.

## Answers

1. `meme`: a message about a newer version is a new behavior, with one more solve for each such request. Its own pull request after this one, with #138.
2. P1 can change the provider when two conda packages give one PyPI name in different versions. The comparison with `main` names each such request.
