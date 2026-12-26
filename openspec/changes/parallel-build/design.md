# Design

## A flag of `rattler-build`, not a change of the recipes

`rattler-build` 0.81.0 has `--parallel-builds <builds>:<jobs>`. With one build, it makes a jobserver of `make` with that many slots, and gives each script the jobserver in `MAKEFLAGS`. `install build` sets `CPU_COUNT`, which `rattler-build` gives to the script. The two are also in the clean environment of a script. Thus the two forms of a recipe get the jobs, and a program that is a client of the jobserver (`make` 4.4, `ninja` 1.13, Cargo) shares the slots.

`scripts/dag-ci/build.sh` already builds the catalog with this flag and 4 jobs. Only the builds of a user did not have it.

The alternative was `export MAKEFLAGS="-j${CPU_COUNT}"` in the recipes. `inflexa-r-recipes` writes the recipes of the catalog too, thus each package of the catalog builds again, or the generator gets a second mode.

## The number of jobs

`std::thread::available_parallelism` reads the affinity and the CPU limit of the cgroup. The standard library has nothing for the memory, thus `jobs.rs` reads `/proc/meminfo` and the limits of the cgroup of version 1 and version 2.

Measured on hosted runners with 4 cores and 4 jobs (the largest memory of the compilers, in GiB):

| Package | All compilers together | The four largest files |
| --- | --- | --- |
| `sf`, with `s2` and `units` | 1.5 | 0.5, 0.5, 0.5, 0.4 |
| `OpenMx` | 5.1 | 2.3, 1.5, 1.5, 1.4 |
| `mlpack` | 6.2 | 2.2, 1.9, 1.9, 1.3 |
| `rstanarm` | 10.8 | 3.5, 2.9, 2.7, 2.7 |

With 1 GiB and 3 GiB for each job, 4 jobs need 13 GiB, 3 need 10, and 2 need 7. The largest files of `rstanarm` need 11.8, 9.1, and 6.4 GiB together, thus each case has room. With 2 GiB for each job, 4 jobs in 8 GiB go over the limit with `rstanarm`.

A free hosted runner has 14.4 GiB, thus it has 4 jobs. On one runner (EPYC 7763), `sf` builds in 274 seconds, and in 557 seconds before. On another one (Xeon 6973P-C), it builds in 180 seconds, and in 394 seconds before.

One limit is not seen: a combined hierarchy of cgroup version 1 with no folder `/sys/fs/cgroup/memory`. No real install shows such a host.

One job can need more than a small container has: the largest file of `rstanarm` does not compile in 3 GiB. No number of jobs corrects this.

A Docker machine with 8 GiB has about 6.3 GiB free, thus it has one job and `sf` gains nothing there. The three largest files of `sf` have room in it, but the ones of `rstanarm` do not. A build that is slow ends, and a build with too little memory does not (see below). Thus the worst package decides, and `CPU_COUNT` is the way out.

Cargo and a script with `make -j${CPU_COUNT}` used each core before, with no limit of the memory. With two jobs or more, they now have the jobs of this rule. With one job there is no jobserver: a script gets `CPU_COUNT` of one, and Cargo uses each core as before, because it does not read `CPU_COUNT`. Thus this rule does not limit the memory of Cargo there.

The number comes from the memory at the start of the build. Two installs at the same time on one machine without limits see the same free memory. The caller gives each container a limit, or sets `CPU_COUNT`.

## The second build

A package with wrong rules for `make` can fail only with parallel jobs. Before this change, a plain `make` had one job. The second build is the command of before: it has no jobserver, and only `CPU_COUNT` is one. Thus each package that built before still builds.

What the measurements show:

- No real package failed with parallel jobs and then passed with one job. The catalog builds its packages with 4 jobs and has no second build. A user can request a package that the catalog does not have, for example of GitHub. `targeted` and `statgenIBD` have `all: clean $(SHLIB)`, where `clean` deletes the object files while the compilers write them. The two built in the first attempt with 8 jobs. The `Makevars` of `xcms` and `mzR` have the same rule. The result depends on the time, thus a run that passes does not show that the rule is safe.
- The second build does not repair a lack of memory. With 4 jobs in 4 GiB, the kernel stopped no compiler of `mlpack`, and the build was not complete after 95 minutes. Only the number of jobs prevents this. With its own choice in 8 GiB, `mlpack` had 2 jobs, a peak of 5.0 GiB, and a build of 645 seconds.

The price is the time of a build that cannot work: the parallel attempt, and then at most the time of today. The same is true for a source that does not download and for a test that fails. A list of the messages of a compiler could prevent the second attempt, but it is one more thing that can be wrong.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| J1 | One function decides the number of jobs of `make`. The flag and `CPU_COUNT` of a run have the same number, and one job has no flag | `jobs` in `jobs.rs`, `run` in `build.rs` | `scenario_a_value_of_the_user` | |
| J2 | The jobs reach `make` in each form of a recipe | `--parallel-builds` in `build.rs` | `test.sh`: case `jobs`, whose rules wait for each other | |
| J3 | The smallest limit of the cores and of the memory counts, and an unknown memory gives one job | `for_machine`, `memory` | `the_smallest_limit_of_the_memory_counts`, `each_job_has_a_core_and_its_memory`, `test.sh`: case `jobs` with `--cpus` and `--memory` | |
| J4 | `CPU_COUNT` of the user wins. A wrong value stops before the first build. A script never sees an empty value, because `make -j` has no limit | `jobs` | `scenario_a_value_of_the_user` | |
| J5 | A failed build with more than one job runs one more time, with one job, and the second result decides | `build.rs` | `scenario_a_build_fails_only_with_parallel_jobs`, `scenario_a_build_fails_with_one_job`, `test.sh`: `order` in case `jobs` | |
| J6 | The builds of the catalog do not change | no change below `scripts/dag-ci/`, `crates/inflexa-r-recipes/`, `python-recipes/`, and in `r-lock.json` and `pixi.lock` | `git diff` of these paths is empty | |
| J7 | The script starts our `inflexa-pkg`, not a program of a package | the path in `project-install.sh` | `test.sh`: `crash` in case `strangers` also has a program `inflexa-pkg` | |
