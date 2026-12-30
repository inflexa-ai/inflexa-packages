# Design

## Context

`tools` refuses each R package, because an old R package of bioconda must never reach an analysis. Thus a tool that needs only R stops, or gets a version of the time before it needed R.

An R in `tools` has no use, and it is a danger:

- `picard` starts `Rscript` by its name. `PATH` has `/opt/env/bin` first and `/opt/tools/bin` last, thus the R of `default` always runs.
- `R_LIBS_SITE` names the R packages of `/opt/env`. An R 4.3 of `tools`, started by its path, would load packages that are built for R 4.6.

Measured: `picard` 3.5.0 with no R beside it makes the plot of `CollectInsertSizeMetrics` with R 4.6.2 of `/opt/env`. With no R on `PATH`, the same command fails.

## Goals / Non-Goals

**Goals:** a tool that needs only R installs, and `tools` stays without R.

**Non-Goals:** tools that need R packages, and a package that links `libR.so`, as `rpy2`: it needs an R in its own prefix. No build of `rpy2` accepts R 4.6 on 2026-12-31, thus `tools` stops for it. The R packages of `default` could serve them in the same way, but a later install can move or drop one, and then the tool breaks with no message. R itself cannot leave `default` while an R package is there. A `default` with R and no R package can move or drop R. Then the next solve of `tools` takes the moved R, or it stops, because `tools` permits no R.

## Decisions

### 1. R is a virtual package of the solve

rattler has the concept: a package that the machine has, with no record. The lock gets no new kind of entry, and no later step changes.

| Alternative | Why not |
| --- | --- |
| R in `tools` | It never runs, and it can load wrong packages |
| `picard-slim` in place of `picard` | A list of names, and its plots need R too |
| Remove `r-base` from the requirements of each record | A tool that needs R 4.4 would install and fail |

### 2. No R package is a candidate

With the R of `default`, `tools` solves as if no channel has an R package, R itself included. Else three things go wrong:

- rattler makes each virtual package a requirement of the root, and a newer R of a channel also satisfies it. A newer R in conda-forge would then stop each request for a tool.
- An old R of a channel comes into the solution for a tool that needs it, and `tools` refuses the solution.
- A dependency comes in a version that needs an R package, although an older version needs none.

The solves that only explain a stop have R packages as candidates, because the message names the one that the tool needs.

### 3. The solved `default` gives the version

The base has the same R in each project with an R package. But a base with no R package can move R. Thus the solved `default` is the one source.

A trial solves `default` with other requests, thus it can move R too. The real run then gives the moved R to `tools`. Thus each trial of `default` uses the R of its own solution:

- The hint `[tools.dependencies]` solves `default` without the request first, and gives that R to `tools`.
- Each other trial of `default` also solves `tools` with the R of the trial, when `tools` did not solve with this R before. A hint comes before the first solve of `tools`, thus its trial always solves `tools`.

### 4. A tool stops when only an older version can use the R

The virtual package is a requirement of the root, thus the solver keeps it and goes back through the versions of the tool. `trinity` 2.16.5 needs R packages for another R, and `trinity` 2.1.1 needs none: the solve gave 2.1.1 with exit 0, where it stopped before. Of 402 tools of bioconda that need an R package, at least 14 did so. A person must not get a tool of some years ago in silence.

Thus, when a newer version or build of a requested tool is a candidate, `tools` solves one time more without the R of `default`. When that solution has a newer tool and an R package, two questions decide for each requested tool, with the version and the build number that it has there:

1. Does exactly this version, as the only request, have a solution with the R of `default` and without an R package? With a yes, the R alone does not hold this tool back.
2. With a no: do all requests together have such a solution in which this tool is not older? With a no, `tools` stops.

One function (`refusal`) asks them, and no other place decides it. First it asks one time for all requests with the lower bound of each tool, because a yes is a yes for each one, and with one request it is the second question.

The first question is about one tool, because two tools can exclude each other in their newest versions for a reason that is not R. Without the R of `default`, the solver can then take one of them back to a version that cannot use this R. `busco` with `muscle` is such a pair: an older `muscle` comes with the newest `busco`, and the R has no part in the older `muscle`. Thus only `busco` gets the second question, and nothing stops.

The second question is about the project, because another request can exclude the newest version of a tool, directly or through a dependency. The newest `hmftools-sage` needs `openjdk <=21`, `trimmomatic >=0.42` needs `openjdk >=25`, and each version of `hmftools-sage` between the newest ones and 2.2 needs R packages. A question for `hmftools-sage` alone has the answer yes because of the newest version, which this project cannot have, and a person gets 2.2 with exit 0.

A limit: a yes to one of the two questions does not say that the solver selects that version in the project. Then an older version can come with exit 0, also where the program before this change stopped. `older` names the newest version only for a request without a version. A request with a version, for example `>=0.1`, gets no entry, as for each other package: the version obeys the request.

The solution without the R only shows the newest tools. It permits the drop of base packages also in a trial, because the real run compares with it too. Else a trial does not see the newer tool that stops the real run. The result has a drop only when the solution with the R has one: a last solve has this drop policy. Without a drop it gives the same solution, or none. Then the solution with the R is the result.

| With the R | Without the R | Result |
| --- | --- | --- |
| A solution | No solution, or no newer requested tool | With the R |
| A solution | A newer tool, no older one, no R package | Without the R. When only this one drops a package of the base: with the R, and `older` names the newer version |
| A solution | A newer tool and an older one, no R package | With the R, and `older` names the newer version |
| A solution | A newer tool, an R package, and it can use the R | With the R, and `older` names the newer version |
| A solution | A newer tool, an R package, and it cannot use the R | The conflict of the solution without the R |
| No solution | A solution with no R package | Without the R |
| No solution | None without an R package | The conflict. It names the R package, when a solution with one exists |

The two solutions differ for other reasons too, thus a newer tool is no answer to the question. On linux-aarch64, `seacr` needs only R, and `meme` needs none. Without the R of `default`, an old R of bioconda moves packages of the base, and `meme` comes in a newer version. The fourth row installs the two.

The third row is for two tools that exclude each other in their newest versions, for example because of `openjdk`: the solve without the R would take back the tool that needs R. The second row, and the one with no solution with the R, are for a tool that only excludes the R of `default` in `run_constrained`, and needs no R. No package of bioconda or conda-forge does this on 2026-12-30.

A limit of the row before the last one: when only an old version of a tool excludes the R of `default`, and its newest version needs an R package, the old version comes, and `older` names the newest one.

An old version can still come for another reason, for example because it keeps the packages of the base. `cpat` 2.0.0 and `bali-phy` 4.0beta15 are such cases: the solver selects them also without the R of `default`. `older` names the newest version, as for each other tool.

A limit: a tool that needs R packages in its newest version can install alone in an older version, and stop together with another tool. On linux-aarch64, `metaphlan` and `seacr` do so. The reason names the R package, thus it is true.

| Alternative | Why not |
| --- | --- |
| Solve without the R first, and with it only after a stop | On linux-aarch64 the first solve gives `picard` 2.20.4 of 2019, and nothing stops |
| Accept the old version, and name it in `older` | A person gets a tool of some years ago. The stop of today is honest |
| Stop when the solution without the R has a newer tool | `seacr` with `meme` stops, although a solution exists |

The comparison reads only the requested tools. A dependency can come in an older version or build that needs no R package: the requested tool permits it.

### 5. A tool that cannot use the R stops without a search for drops

The solve with the R can go to a version of a tool that is years old. That version often conflicts with many packages of the base, and the search for the packages to drop takes minutes. The table then discards the result. On linux-64, a solve without this rule had no answer after 240 s for 8 of 410 tools of bioconda, and the program before this change stopped for each of them.

A conda solve that can drop each package of the base has a solution exactly when the requests alone have one. Thus small solves of the requests, without the base, come before the search:

1. No solution with the R of `default` and without an R package: the last two rows of the table decide. A search runs only when the requests alone have a solution with no R and no R package.
2. The requests alone select a version that cannot use the R (`refusal`): `tools` first solves without the R. When that solution has such a version too, its conflict is the result. Each solution with the R has an older version of this tool, because of the second question. Thus the table stops too.
3. When no drop is permitted, the conflict of the solve with the R is the result. No other solve comes after it.

In each other case the table decides as before. A tool that installs in an older version with a drop has the two searches.

A trial of a newer version in `tools` permits no drop in its result, but its comparison permits one (decision 4). Thus such a trial can have one search for drops, which takes minutes for some tools.

`refusal` has at most one small solve for all requests, and two for each requested tool.

Measured on hosted runners, one time each, for the 820 requests (410 tools, two platforms) against the program before this change (workflow run 52908200093, with one question for each tool; each request here is for one tool, thus the loop of `refusal` over the tools has no part in it, and the present code does no more solves for it):

| Requests | Before | After |
| --- | --- | --- |
| The stops of linux-64 that took more than 150 s before, but not `anvio` | 155 s to 292 s each | 6 s to 13 s each |
| `anvio` linux-64 | 365 s | 226 s |
| All 729 stops | 14538 s | 5348 s |
| The 36 installs that both programs have | 515 s | 504 s |
| `picrust` linux-64, an older version with a drop | 123 s | 167 s |
| The slowest changes of a stop, linux-64: `jcvi`, `gubbins` | 42 s, 4 s | 104 s, 40 s |

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | `tools` never has an R package, also not R. | `solve/mod.rs` `tools`: `validate_tools_records` of each result. `materialize/mod.rs` (unchanged) | A tool that needs R installs with no R in `tools` | S4 |
| R2 | A tool gets the R of the `default` that the same run solves, for its platform and with its build. A trial uses the R of its own `default`. | `solve/mod.rs` `r_of`, a parameter of `tools`. `ProjectSolver::trial`, `tools_hint` | A request moves R in `default`. The two platforms have another R. A tool needs a build of R. Another request moves R, and the tool is in the wrong section | T1, S3, K2, K7 |
| R3 | A request for a tool never changes `default`. | `solve/mod.rs` `solve_project`: `default` is solved before `tools` | A tool that needs R installs with no R in `tools` | |
| R4 | An R or an R package of a channel never enters a solution with the R of `default`, and never stops a request that has a solution without it. | `solve/conda.rs` `is_refused` | The channel has a newer R than the project. A dependency with an R package gives way to an older one | K12 |
| R5 | A tool stops only when the version that the solver selects without the R of `default` cannot use this R, and no solution of all requests with this R and without an R package has the tool in a version that is not lower. Then an older version is not the answer. The limit of decision 4 for a version that excludes the R is the exception. `1.0` and `1.0.0` are the same version. | `solve/mod.rs` `refusal`, `solve/conda.rs` `release` | The newest version or build of a tool cannot use the R. A newer tool that can use the R stops nothing. A newer tool does not take a tool that needs R back. A withdrawn tool cannot use the moved R. Two tools exclude each other in their newest versions. The version of another request leaves only an old version of a tool, directly or through a dependency | K1, K11, C13, C16, K16, S6, K22, F2, K30, K31 |
| R6 | The message of a stop names an R package that a requested tool needs, before an indirect one, and R itself last. | `validate_tools_records`, `solve_without_r` | A tool needs an R package. A tool needs R packages through another package | K1, K4 |
| R7 | A hint, and a request for a newer version, are true for the complete project: `tools` has a solution with the R that the trial gives. A trial stops for each tool that stops the real run. | `ProjectSolver::trial`, `r_of_tools`, `tools_hint`. `solve_tools`: `without_r` permits drops | A tool that needs R is in the wrong section. The newer version of an old tool needs R. A newer version in `default` moves R away from a tool. A conda package in place of a PyPI one moves R away from a tool, or keeps an R that a tool cannot use. A newer version that cannot use the R needs a drop | T1, T2, K2, K7, C12, S5, C17, K18 |
| R8 | No other environment changes. | `CondaSolveInput::r_of_default`, `refuses_r_packages`, and `not_lower` have no value there | The 346 comparison requests | T3, S1 |
| R9 | A conflict of `tools` that names `r-base` also names the R of the project. | `with_r_of_default` | A tool needs another version of R, a newer one included | K3 |
| R10 | A request that installs without the R of `default` also installs with it. A requested tool is older only when another one is newer, or when the newer one drops a package of the base and the older one does not. | `solve_tools`, `solve_without_r` | A tool that installs without the R of `default` also installs with it. A tool that only excludes the R of `default` installs. A newer tool that needs no R does not drop the base | F1, C11, K13, K17 |
| R11 | A tool that cannot use the R of `default` stops without a search for the packages that its old versions drop. | `solve_tools`: `requests_alone` before `solve_conda` | The count of solves of such a stop does not grow with the base. A trial that needs a drop repeats no solve | K10, K20, C22, S10, K25, K26, K27 |
| R12 | Two tools that install alone also install together, when the newest version of each one can use the R, and a solution exists. The exceptions are the limits of decision 4, and a tool that another request keeps from each version that is not older (R5). | R4 and R5 | The sweep of pairs on the two platforms. Two tools exclude each other in their newest versions. The version of another request selects the channel of a dependency | K11, K15, K16, K23, K24, C30, K32 |

Copies: `r_of_tools` has the R with which `tools` solved, in the memory of one run. `solve_project` writes it one time, after the solve of `tools`.

Each place that skips a solve, with its condition:

| Skipped | Condition | Why it is sufficient |
| --- | --- | --- |
| The solve without the R | No newer version or build of a requested tool is a candidate, from a channel or stored | No solution has a newer tool |
| The solve with the R | The requests alone have none | The base only adds requirements, and its archives are candidates in the small solve too |
| The solve with the R, after a conflict without it | `refusal` of that solution | Decision 5 |
| `tools` in a trial | `tools` solved with an equal R before | The input is equal |

Concurrency: none. The two environments are solved one after the other in one process. Two installs of one project are ordered by the generation, as before.

Access: no new access.

### Answers

1. A named environment without R: a tool that needs R fails there with its own message. `README.md` says it. There is no warning and no code for it.
