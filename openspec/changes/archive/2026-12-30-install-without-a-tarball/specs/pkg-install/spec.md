## MODIFIED Requirements

### Requirement: A build uses the cores and the memory of its container
`install build` SHALL run each build with one number of jobs. Without a value in `CPU_COUNT`, this number SHALL be the smaller one of two: the cores that the container can use, with its affinity and its CPU limit, and the 3 GiB parts of the memory that the container can use, after 1 GiB for the other tools. This memory SHALL be the smallest one of the free memory of the machine and of each limit of its cgroup and of the parents of it. The number SHALL be at least one, and SHALL be one when the memory is not known. A number in `CPU_COUNT` SHALL win, an empty value SHALL be no value, and each other value SHALL exit `2` before the first build. The build script of each recipe SHALL get the number in `CPU_COUNT`, and `make` SHALL get it with no change of the recipe. When a build with more than one job fails, `build` SHALL run it one more time with one job and SHALL say so on stderr, and the result of the second build SHALL decide. It SHALL not do so when a library of our table is a possible repair, when the build wrote nothing for the limit, or when it was the third build of the package in the rounds where it failed. `scripts/project-install.sh` SHALL give `CPU_COUNT` of the caller to `build`.

#### Scenario: Each form of a recipe gets the jobs
- **WHEN** a recipe has a `build.sh`, and another one has only the command `R CMD INSTALL .`
- **THEN** `make` runs `CPU_COUNT` rules at the same time in each of the two

#### Scenario: The container has a limit
- **WHEN** a container with 2 cores has a memory limit of 7 GiB or of 6 GiB
- **THEN** the build has 2 jobs with the first limit, and 1 job with the second one

#### Scenario: A value of the user
- **WHEN** `CPU_COUNT` is `3`, is empty, or is `0`
- **THEN** the build has 3 jobs, has the number of the machine, or does not start, and `build` exits `2` for `0`

#### Scenario: A build fails only with parallel jobs
- **WHEN** a rule of `make` does not name a file that it needs, and the build fails with 3 jobs
- **THEN** the package builds with one job, and stderr names it one time

#### Scenario: A build fails with one job
- **WHEN** the second build also fails
- **THEN** `build` ends with the outcome `not-built`, names the recipe, and leaves no archive
