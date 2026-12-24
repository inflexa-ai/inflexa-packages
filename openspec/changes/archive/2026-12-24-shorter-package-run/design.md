# Design: Shorten the run that adds one R package

## Context

Run 51428075363 added `r-stringdist` and took 45:40. The critical path was the plan (12:08, 7:13 of it a cold compile), the pre-check, `linux-64`, `linux-aarch64`, and the catalog gate of `linux-aarch64` (12:35).

- The live channel has 0 packages. Until the first publication, each plan has new `noarch` packages, thus `linux-aarch64` waits.
- The repository uses more than its limit of 10 GB for GitHub caches. GitHub evicts the entries that are not in use, thus a cache entry is not a safe place for a record. An artifact has a fixed retention.
- `needs` is static in GitHub Actions. A job that waits only sometimes is two jobs.

## Responsibility Map

### The jobs before and after

Before:

```text
binaries x64, arm64 ─┐
plan ────────────────┴─ precheck ─ build-amd64 ─┬─ build-arm64 ─ catalog-gate-arm64 ─┬─ publish ─ smoke
                                                └─ catalog-gate-amd64 ───────────────┘
```

After:

```text
binaries x64, arm64 ─┬─ precheck ─┬─ build-amd64 ─┬─ build-arm64      (new noarch > 0) ─┬─ catalog-gate-arm64 ─┬─ publish ─ smoke
plan ────────────────┤            │               └─ catalog-gate-amd64 ────────────────┼──────────────────────┤
                     │            └─ build-arm64-now (new noarch = 0) ──────────────────┘                      │
                     └─ passed-gates (hosted, reads the records) ─ the two catalog gates ──────────────────────┘
```

- `needs` of GitHub is static. Thus a job that waits only sometimes must be two jobs. The two arm64 jobs share their steps with a YAML anchor, as the two catalog gates do today. One value, `plan.outputs.arm64_waits`, selects one of them.
- Not selected: one job that polls for the artifact. It holds the builder while it waits, and it must find out itself that `build-amd64` failed.

### Rules

The tests of all rules but W11 are in `crates/inflexa-catalog/tests/packages_workflow.rs`. They evaluate the real `if` and `needs` of `packages.yml` with a small evaluator, also the implicit `success()` of GitHub.

| Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- |
| W1. `linux-aarch64` waits for `build-amd64` when the plan has one or more new `noarch` packages. | `build-arm64.if`, `build-arm64-now.if`, `plan.outputs.arm64_waits` | Plan with 1: only `build-arm64` runs, and `build-amd64` is an ancestor. | K1 |
| W2. `linux-aarch64` does not wait when the plan has no new `noarch` package. | the same lines | Plan with 0: only `build-arm64-now` runs, and `build-amd64` is not an ancestor. |  |
| W3. Never do two arm64 jobs run. An absent answer of the plan selects the job that waits. | the same lines | `false`, `true`, and an absent output, with the null rule of GitHub. `plan.json` with 0, 1, and no number. | K1 |
| W4. No builder starts before the pre-check passes, also for `build-arm64-now`. | `build-amd64.needs`, `build-arm64-now.needs` | Pre-check failed, cancelled, skipped: no build job runs. |  |
| W5. `publish` runs only when `plan`, `build-inflexa-pkg-amd64`, `build-amd64`, one arm64 build, and the TWO catalog gates have the result `success`. | `publish.if` | Each of these jobs with each of the results failed, cancelled, skipped: `publish` and `smoke-live` do not run. | K5, K11 |
| W6. `smoke-live` runs only after a successful `publish`. | `smoke-live.if` | The same table. |  |
| W7. The catalog gate runs in full when no passed gate with equal inputs exists, or when the search for it fails. | `if` of the steps of `catalog-gate-*` | No record, a failed search, a failed `passed-gates` job: the gate step runs. | 81-01, K3, K4 |
| W8. The catalog gate runs in full when `pixi.lock` names a package that this run builds. | `PLANNED_LOCKED` in `passed-gates` | Count 1: no search, no record, the gate step runs. | K3 |
| W9. Only a gate that passed in full writes a record, and only when `passed-gates` gave a key. A failed `passed-gates` gives no output. | step `Record the pass` | Gate step failed or omitted: no record. | 81-02, F2 |
| W10. A run accepts a record only from a `workflow_dispatch` run of `packages.yml` in this repo, at its own commit or at an ancestor of it with the same input files. A tag can have the name `main`, and an ancestor can have a reverted workflow. | `find_run` in `passed-gates` | Records of a commit outside the history, of an unknown commit, of a `pull_request` or `push` run, of a different workflow, and an expired one: refused. A commit with a changed workflow or `gate.sh` and its revert: refused. | F1, 81-04, K12 |
| W11. The package gate finds a conflict between a new package and an old one of the channel. | `gate.sh packages` (no change) | Fixture in `scripts/dag-ci/test.sh`: the channel has the two versions, and the message names the old package. | 81-03, K2 |
| W13. `build-arm64-now` reads no artifact and no output of `build-amd64`. `build-arm64` always gets the `noarch` handoff and the list of failures. | `if` of the two downloads, `build-arm64-now.env` | The steps that run in each of the two jobs, and the arguments of `build.sh` for a handoff with packages, without packages, and no handoff. | K10 |
| W12. The jobs that build the same binaries use one Rust cache. | `shared-key` and `save-if` | Equal key, equal cargo packages. | K6 |
| W14. Each value of `passed-gates` is the one of its platform, and each `needs.<job>.outputs.<name>` of the workflow exists. | `passed-gates.env`, `passed-gates.outputs` | The exact `env` and `outputs`. A digest that is not 64 hexadecimal characters stops the job. | K3, K5 |

### `publish` for each result of one gate

| Result of a gate | Today | After |
| --- | --- | --- |
| success, in full | runs | runs |
| success, with the record of an earlier pass | does not exist | runs |
| failed, cancelled, or skipped | does not run | does not run |

The gate JOB always runs. Only its steps are omitted, and its summary gives the URL of the run that passed. Thus a skipped job is never a pass. `publish` gets an `if` with each result by name, because one of the two arm64 jobs is always skipped, and the implicit `success()` of GitHub is then false.

### Copies

| Copy | Key | Writer | Invalid when | Maximum age |
| --- | --- | --- | --- | --- |
| Record of a passed gate (artifact, no content that a run uses) | platform + digest of the commit files (below) + SHA-256 of `inflexa-pkg` and `inflexa-catalog` | the catalog gate, after a full pass | one byte of an input changes | 30 days (`retention-days`), the decision of the user below |
| Rust cache | command, OS, arch, `rustc`, `Cargo.lock` | a push to `main` or a dispatch, without an exact hit | GitHub evicts it, or a new Rust release | a miss costs time only |

**The files in the key:** each file of the commit, but not `r-sources.toml`, `r-lock.json`, `crates/`, `openspec/`, and `*.md`. A new file is thus an input without a change of the workflow. The two digests cover `crates/`: the binaries are reproducible (runs 51334121262 and 51364746454 differ only in test files, and their two binaries have equal digests). So the gate runs again after a change of `pixi.lock`, `gate.sh`, `common.sh` (the digest of the `runtime` image is there), `images/`, `check-exceptions.toml`, `packages.yml`, the Rust compiler, or the code of the two programs.

### Concurrency

| Pair | Result |
| --- | --- |
| `build-amd64` and `build-arm64-now` | Different builders, different artifacts, no shared input but the plan. |
| `build-arm64-now` and `catalog-gate-arm64` | The gate needs the build, thus never together. |
| Two runs on one builder | As today: the concurrency group of the builder. A gate with a record also waits for the builder, and then prints one line. A different `runs-on` for this case is not worth a second place that decides, because two dispatches at the same time are rare. |
| Two runs that write the same record | Two artifacts with one name in two runs. Each one is a full pass. |

### Access

| Caller | Action | Answer |
| --- | --- | --- |
| `passed-gates` (hosted) | read the artifact list, `actions: read` | yes |
| The builders | that permission | no |
| A person with write access | a record that does not come from a full gate: a tag, a branch, or a reverted commit that changed an input file | no (W10) |
| A person with write access and a commit in `main` | the same, with a reverted commit that changed only `crates/` | yes, a known gap of W10 (R1). `git diff` in `find_run` does not look at `crates/`. This gate does not examine the published packages. PR 2 closes the gap. |
| A pull request or a fork | write a record that `main` accepts | no (W10) |

### The catalog gate: the decision

**Decision of the user (2026-12-24): keep the full catalog gate, and do not run it again on inputs that passed.** It does not become smaller. No check goes away.

What the catalog gate can find and the package gate cannot:

| What | Example | Can a new R package cause it? | With the change |
| --- | --- | --- | --- |
| A Python library that does not load | a wheel needs a `.so` that the image does not have | no, only `pixi.lock` or the image | runs again when these change |
| Two locked packages with the same file | a wheel and a conda package write one path | no | the same |
| More than 10% copied files | a new `inflexa-pkg` copies more | no | digest of the binary changes, runs |
| The audit and the loader do not agree | an error in `elf-audit` | no | the same |
| A Python source archive that does not build | `rpy2-rinterface` | no, but PyPI can: `uv build` downloads its build tools at each run | **found later**, at the next full gate, 30 days at most |
| A locked archive that is not available now | deleted upstream | no | **found later**, the same |
| **A package of ours in `pixi.lock`** | the runtime gets `r-x`, and this run builds `r-x` | **YES** | **always runs in full (W8)** |

The two rows with "found later" are about the catalog image and not about the packages that `publish` uploads. The workflow `base-catalog.yml` builds that image. `pixi.lock` has 0 packages of our channel today.

A conflict between a new R package and an old one is the work of the package gate. It installs and loads the new packages with the old ones that they need (W11).

**A gap of today, not of this change:** a new VERSION of an old package is not loaded with the old packages that need it. `dag-plan` plans only absent versions, and no gate installs the dependents. The catalog gate does not find it either. This is a proposal for an issue.

## Expected times

Waits for a runner are not in the values.

| Step | Measured, cold | Dry run today, first run after the merge | The same, second run | After the first publication, one compiled package |
| --- | --- | --- | --- | --- |
| Binaries (beside the plan) | 8:06 | 2:32 | 2:32 | 2:32 |
| Plan | 12:08 | 6:00 (computed) | 6:00 | 6:00 |
| Pre-check | 1:42 | 1:42 | 1:42 | 0:30 (estimate) |
| Build linux-64 | 9:23 | 9:23 | 9:23 | 3 to 4 (estimate) |
| Build linux-aarch64 | 8:01 | 8:01, waits | 8:01, waits | beside linux-64 |
| Catalog gate, last one | 12:35 | 12:35 | 0:15 (estimate) | 0:15 (estimate) |
| **Until the publication** | **43:57** | **37:40** | **25:20** | **10 to 11** |

- A new `noarch` package waits as today: about 3 min more in the last column.
- PR 2 (part 4) removes about 4 min more from the plan.
- Without #87 on `main`, the plan of a new branch stays at 12:08.
- A new Rust release makes the cache cold until the next push to `main`. This occurred today: the newest caches have a new compiler hash.


Questions for the user: none.
