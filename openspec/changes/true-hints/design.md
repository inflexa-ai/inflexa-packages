# Design

Issue: #138, in the form of 2026-12-29: only true hints, and a message when a request gets an old version.

## What occurs

| Case | Result on `main` | Correct result |
| --- | --- | --- |
| `--remove old-a --conda 'old-b >=2' --conda other`, and a new base refuses only `old-b <2` | the hint has `--remove conda:old-b --remove conda:other` | only `--remove conda:old-b` |
| A conflict of `default` in an install with `--env x` | the hint has `--conda r-dep`, which makes a request in `x` | no such hint |
| The project has `one ==1.0`, and an install requests `two`, which excludes it | the hint names `one`, which needs a removal too | the hint names `two` |
| The install of a hint has builds in a cycle | no hint, since the plan of an install orders its builds | the same, now with a test |
| `--tool meme` on `linux-aarch64` | 4.11.2 of 2016 and no message | the same version, and the message names 5.5.9 and `meme >=5.5.9` |

The cause of `meme` is in the design of `back-to-the-base`: `solve` keeps each version of the base when it can, and a request without a version then takes the newest version that fits.

## Decisions

1. **The hint for an old request is minimal.** `solve_removals` takes one replaced request after the other out of the hint, and keeps it out when the removals still solve. A request can be necessary only because another one leaves, for example when it needs a fork that the project built. Thus each name comes again after one that stays in the project. Each solve of a conflict takes seconds, thus there are at most 10 solves after the one that shows that the hint is true. After them the hint is still true, but it can name too much.
   When two requests exclude each other, `solve` names a request that solves in an environment of its own. A request that the project does not have comes first, because the person only adds `--env` to the command. An old request would also need a removal.
2. **`solve` finds the older versions, and a complete solve proves each request.** `solve_conda` has the candidates, thus it compares the version of the solution with the newest one of the channel. The trial solves the environment with the request in its place, the PyPI requests included, and it drops no package of the base.
3. **There are at most three trials.** The first one asks for a version after the one of the solution, up to the newest one. The second one is the request of the entry: `>=` with the version that the first one gave. When it gives a pre-release, the third one also has the limit `<=<newest>`. A first trial with `>=<newest>` would only add a solve that fails: on real requests, most newer versions do not solve beside the base.
   A project has one request for all platforms, thus one search is for all entries of it. A `project.toml` has no limit for its requests, thus only the first 10 requests get trials. The other ones still name the newest version. A solve of the environment is one conda solve, and one more for each package of the base that must move.
4. **A pre-release is no newest version,** unless the solution has one. conda-forge lists `numpy` 2.6.0rc1 beside the releases, and nobody asks for it. The rule also holds for the version that a trial gives. It is the one of PEP 440, but one letter after the last number is a release: 2.7.11b of STAR. A release with a hash, such as 4.645b789, counts as a pre-release and gets no entry.
5. **A null `request` makes no claim.** The trial can also fail for a network error, thus the text says only which version the channel has.
   **An install with an R package gets no trial.** Its plan has more than one solve: the package of the channel must satisfy the release on CRAN, each build needs its `host`, and a new archive can have limits that only the build gives. An install without an R package is exactly one solve, thus the trial is the install that the person runs.
6. **Only the requests of the install.** A project keeps its versions, thus after some months many old requests are behind their channel. A message and a solve for each of them in each install is noise.
7. **`plan` gives the list, and `plan.json` takes it to `activate`.** `plan` runs before the build, thus a caller can stop and select the newer version. `scripts/project-install.sh --json` prints only the result of the last step, thus `activate` gives the list too.

## The rules

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| H1 | The hint for an old request has only the arguments that it needs. | `solve_removals` (`install/plan.rs`) | `the_hint_names_only_the_old_requests_that_the_base_refuses`, `the_hint_looks_again_at_a_request_after_another_one_can_stay`, `a_long_hint_stops_to_shrink_and_stays_true` |
| H2 | A hint works in the command that the person runs: no `--conda` for `default` with `--env`. | `Inputs::hint` (`install/plan.rs`) | `a_conflict_of_default_has_no_hint_for_an_install_into_a_named_environment` |
| H3 | The install of a hint can build. | `Inputs::hint` calls `decide`, which orders the builds | `an_install_with_builds_in_a_cycle_is_no_hint` |
| H4 | A hint names no removal that `plan` did not run. | only `solve_removals` writes a `--remove` | `the_hint_names_only_the_old_requests_that_the_base_refuses`, which runs the install of the hint |
| H5 | When a new request and an old one exclude each other, the hint names the new one, if it solves alone. | `ProjectSolver::hint` (`solve/hint.rs`), with `InstalledProject::requests` | `a_hint_for_an_environment_names_the_request_of_the_install`. When only the old one solves alone: `a_chain_has_the_request_of_a_commit_that_the_project_keeps` |
| V1 | A conda request without a version whose package is older than the newest one of its channel has an entry with this version and a request that a complete solve proved. | `CondaRoot::older_in` (`solve/conda.rs`), `ProjectSolver::search_newer` (`solve/older.rs`) | `an_older_version_of_a_request_names_the_newest_one_and_its_request` in `default`, `tools`, and a named environment, `the_newest_version_is_the_one_of_the_channel_that_gives_the_package`, `another_spelling_of_a_version_is_not_newer`, `one_request_for_a_newer_version_is_for_each_platform` |
| V5 | A pre-release is never newer than a release, also as the result of a named request. | `is_newer` (`solve/older.rs`) | `a_prerelease_is_newer_only_for_a_prerelease`, `a_request_for_a_newer_version_gives_no_prerelease` |
| V6 | A named request is only from an install that is one solve. | `searches_for_newer` in `attempt` (`install/plan.rs`) | `an_older_version_has_no_request_in_an_install_with_an_r_package` |
| V2 | When no such solve exists, the entry has no request. | `may_drop` is false in each trial | `a_newer_version_that_drops_a_package_of_the_base_has_no_request`, `a_newer_version_that_a_wheel_excludes_has_no_request`, `only_the_first_older_versions_get_a_search` |
| V3 | No package of a solution depends on the entries. | `solve_project` makes the lockfiles before the trials | the comparison of the real requests with the base branch |
| V4 | Only a request of the install has an entry. | `SolveRequest::reports_older_of` | `only_a_request_of_the_install_names_a_newer_version` |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `older` in `plan.json` | the folder of the install | `plan` | `activate` deletes the folder | the time between `plan` and `activate`. No step decides with it |

### Access and concurrency

No caller, right, or owner changes. The trials read the channels through the same gateway as the solve, and they write no lockfile. Two installs of one project behave as before.

## Out of scope

- The message of a dropped package can name a request that has no part in it.
- An older version of a PyPI request has no message.
- Each named request is proved alone, thus two of them can exclude each other.
- The hint `--conda r-dep` stays absent for some packages that were built only as a dependency, and a conflict of an old request hides the one of a new request. The two are absent hints, not false ones.
- A hint of `solve` for a request that the project already has names a section of `project.toml`, as before. It does not say that an install must also remove the old request. The order can matter: when the project built the package, a removal before the install into the named environment lets go of the only archive.
- For a `solve` on two platforms, a named request can give a pre-release or a lower version on a platform that has no entry. An install has one platform.
- A pre-release of the newest version can hide an older release that also solves. Then `request` is null.
