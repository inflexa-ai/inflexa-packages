# Design

## The checks of an author

`KineticCafe/actions-dco` 4.0.1 refuses each event but `pull_request` and `pull_request_target`. `version-guard` reads the author and the head repository, which `merge_group` does not have. A pull request must pass its required checks before it goes into the queue, a new push takes it out of the queue, and a rebase changes no message and no author. Thus the two steps have a condition, and the job passes in the queue. A script of our own for the sign-offs would be a second owner of the DCO rule.

## The tests of the code

With only `dco` and `version-guard` as required checks, the queue would test nothing, and two green pull requests that break each other would go into `main`. Thus `ci.yml` runs in the queue, and its two jobs become required checks. `images.yml` and `packages.yml` do not: they take 30 and 12 minutes, and they run on the pull request and on `main`.

## No secret and no publication

A run of `merge_group` can read the secrets of the repository, also for a pull request of a fork. The three workflows have no secret, no environment, no write permission, and no self-hosted runner. The ref of the run is a branch of the queue and not `main`, thus also a condition of a publication is false there.

`release.yml` waits for the two jobs of `ci.yml` on its commit, and takes the newest run of each. With the queue, the run before the merge has the same commit, thus it is a correct proof.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| Q1 | Each required check reports a result for `merge_group` | the triggers of `ci.yml`, `dco.yml`, `version-guard.yml` | `only_the_workflows_of_the_required_checks_run_in_the_queue` | T25 |
| Q2 | No other workflow runs in the queue, and none of the three has a secret, a write permission, or a builder | the same | the same test | T25, G25 |
| Q3 | The queue tests the code: no step of `ci.yml` has a condition or `continue-on-error` | `ci.yml` | `only_the_checks_of_an_author_skip_their_steps_in_the_queue` | T26, G26 |
| Q4 | A pull request still runs the two checks of its author | the conditions in `dco.yml` and `version-guard.yml` | the same test, and the checks of this pull request | G27 |

Not provable before the setting: a real run of `merge_group`. The first pull request in the queue is the proof.
