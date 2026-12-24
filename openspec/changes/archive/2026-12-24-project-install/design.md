# Design

## Context

This is the second of three changes for #83. The first one added `inflexa-pkg fetch` and the hints of a conflict.

Facts that shape the design:

- A build script runs with the user id of the tool that starts it. Without capabilities, one container cannot hide a mounted folder from it.
- `rattler-build` works with a read-only root, no capability, a read-only input, and one writable output (probe: 7.6 s for an empty package).
- A channel index with `base_url` lets `solve` take an archive from another folder, and `solve` writes that URL into the lock.
- A rename of a folder onto a `gen-<N>` that has files fails.
- `materialize` installs each archive of `--custom-pkgs`, also one that the lock does not have. Thus the folder must hold exactly the archives of the lock.
- `generate --lock` writes no recipe for a package of `r-lock.json` whose version the request permits.
- The base packages are preferences of `solve`. The solver uses strict channel priority: the first channel that has a name hides that name in each later channel.
- `check-exceptions.toml` names the prefix `/opt/env`. A row applies only there.

## Goals / Non-Goals

**Goals:** one command, a failure that leaves the active generation as it was, and code of a stranger that sees only what it needs.

**Non-Goals:** the goals that the proposal puts out of scope, a security gate for packages, a wait of one install for another one.

## Decisions

### 1. Five short runs in two images

| Step | Image | Network | Writes | Reads | Code of a stranger |
| --- | --- | --- | --- | --- | --- |
| `plan` | provisioner | yes | the project, the cache | the base | no |
| `build` | provisioner | yes | `build/out` | `build/in` | **yes** |
| `lock` | provisioner | yes | the project, the cache | the base, `build/out` | no |
| `check` | runtime | **no** | two empty scratch folders at `/opt/env` and `/opt/tools` | the project, the base | **yes** |
| `activate` | runtime | no | the project | the result of `check` | no |

Two containers are not sufficient: a container that writes the project and also runs a build script lets the script write the project. Each step always runs. A step with nothing to do ends at once, thus the caller has no branch. In Kubernetes the steps can be the init containers of one Job.

One install has one build container for all its recipes. One of its packages can thus change another one of the same install. They all load in one environment in the end.

### 2. The folder of a project

```text
<project>/
  gen-1/  project.toml  project.lock  envs/<name>.lock  custom-pkgs/<env>/
  gen-2/
  .install-<id>/         one install that is not active
    plan.json            the number of the next generation, and the planned packages
    gen/                 becomes gen-<N>
    private/             the channel index of the packages that this project built
    build/in/            recipes, channels, and build.json
    build/out/           what the build made. Not trusted
```

The caller gives `<id>`, thus it knows the paths before the start.

**The active generation is the `gen-<N>` with the highest number.** `activate` renames `.install-<id>/gen` to `gen-<N>`. This one operation is atomic, it activates, and it refuses a second install from the same generation. A pointer needs a second operation, and a crash between the two leaves a generation that nobody owns. A caller reads the highest number one time for each start. To go back to an older generation, a caller makes a new one from it.

### 3. The order

`plan`:

1. Copy `project.toml` of the active generation, or start with an empty one, and add the requests.
2. With an R request, run `generate --lock --json`. An R package becomes `r-<name>` in `[dependencies]`: `>=<version>` for CRAN and Bioconductor, `==<version>` for a GitHub commit. A later install can then move the first kind when a request needs it, and a commit stays a commit.
3. Solve the project without the packages that this install builds, also without an earlier request for one of them. An impossible request stops here with exit 3, before a build. A conflict with a requirement of a package that this install builds stops in `lock`, because nobody knows that requirement before the build.
4. Write the channels of the build from that lock: the packages that the project built before, then each package of `default` in the version of the lock, then the channels of the configuration.

`build` runs `rattler-build` for all recipes. `lock` takes the outputs, solves with all requests, and fills `custom-pkgs/`.

The build sees the versions that the project will have, because its channels come from the lock of step 3 and not from `base.lock`. One limit: when a requirement of a recipe excludes the version of the lock, `rattler-build` takes another version from a later channel. The solve of `lock` must then move that package too, or it finds a conflict. A solve in `plan` always runs, also when only R packages are new. There is then one path.

### 4. The private channel

The packages that a project built are in `custom-pkgs/default/` of its generation. `lock` makes a channel index over the archives of the active generation whose locked URL ends with their place in it, and over the new ones. A package of a channel is not one of them, also when its file has the same name. Its `base_url` is the final place, `<project>/gen-<N>/custom-pkgs/default/`. Thus the lock never names a temporary folder. The index is made again from the archives in each install, thus it cannot be old.

It comes before the other channels. An archive of conda-forge in `custom-pkgs/` is not in the index, because strict priority would hide each newer version of it.

An environment names a built archive in its own folder: `solve` changes `custom-pkgs/default/` to `custom-pkgs/<env>/` in the lock of a named environment. Thus a named environment can keep a version that `default` does not have any more.

**Each request takes its source.** `--github me/demo@c1` means the bytes of that commit, but the solver knows only a name and a version. The base, an earlier install, and this install can each have an archive with that version, or with a higher one that the request permits. Two rules decide it:

- **One source for each name.** Before a solve, `install` removes the archives that the project built of each package that this install requests. In `lock` it also gives the new archives to the solver as preferences, in the place of the base records. Thus the solver needs no change. A dependency that the project built before in the same version is not built again, and it keeps its source.
- **The guard.** After the solve, `lock` compares each request with the locked archive: the sha256 of the archive that this install built, or an archive that the project did not build. Another source stops the install. The guard does not know why the solver took it, thus it also finds a cause that nobody thought of.

### 5. `fetch` takes a local copy first

For each archive that the base does not have, `lock` examines the private archives, and `custom-pkgs/<env>/` and `custom-pkgs/default/` of the active generation, by file name. A named environment can have a package that the project built, and that archive is in `custom-pkgs/default/`. If the sha256 is the one of the lock, it makes a hard link, or a copy when a link is not possible. Else it downloads. Thus each generation is complete, and a second install downloads only what is new.

### 6. What `check` loads

For each environment whose archives differ from the ones of the active generation: each package whose archive the base does not have, and each package that names a moved package directly in its requirements. A package that needs a moved package through another package is not checked.

`default` and `tools` go to `/opt/env` and `/opt/tools`. Each named environment then goes to `/opt/env` alone, because it is mounted there in use.

The rows of `check-exceptions.toml` are for the versions of the catalog, and a user cannot change them. Thus `check` applies a row by its package and its target only, and a row without a failure is no error. `load-check` itself does not change.

`check` works in two empty prefixes, and refuses one that has files. It deletes only what it made there.

A `.dist-info` folder that the record of a conda package lists belongs to that package. Some conda packages have one without a `RECORD`, for example `pycairo`, and they work.

The check loads the modules of a wheel, and it does not start the programs of a wheel. `load-check` never did that for the catalog either.

**The check finds a broken package. It is no security gate.** The code of a package runs in the check container and can forge its own "passed". A bad package hurts its own project only.

### 7. `activate` needs the result for the same bytes

`check` gives the sha256 of the content of `gen/`: each file with its path. `activate` computes it again, and refuses another value or an outcome that is not `passed`. It syncs each file before the rename.

### 8. The versions of the first install stay

The solver gets the packages of the active generation that have an archive in its `custom-pkgs/<env>/`, and each one replaces the base package of the same name in the list of preferences. This is an input of the library that `install` gives. `inflexa-pkg solve` has no option for it, because no other caller needs it. Without this input, the list is the one of today, thus no lock changes.

Each other package of the generation came from the base, and the base of this install decides its version. Without this rule, a plan on a new base with 320 packages does one solve for each of them: 6.3 s, against 0.23 s (debug build).

The first pass of `solve` still pins the base versions, and `moved` and `dropped` compare with the base. When each base pin solves, the reason of an earlier move is gone, and the package goes back to the base version.

A preferred record is also a candidate. Thus a package that the project built gets its place in the new generation before it goes into the list, else the new lock names the old generation.

The alternative, the previous lock as the base, breaks when the base image gets a new version.

A source archive of the base has a wheel in `pkg-cache/` for the Python of the base only. An environment with another Python (`major.minor`) thus takes no source archive, and `solve` gives it in `dropped`. This also changes `inflexa-pkg solve`: before, the lock of such an environment named an archive that `materialize` refused.

### 9. The lock of the R packages and the lock of the base must agree

`generate` keeps the version of `r-lock.json`, but the build uses the version of the solve. When the two images are from different commits, the versions can differ. For each locked package that the closure uses, `plan` compares the version with `base.lock`, and stops with the two versions.

### 10. Derived images in the test

The script takes `--provisioner-image` and `--runtime-image`. The test builds two images `FROM` the pinned ones that add only the binaries and the files of the commit. Thus the product has no switch for a test.

### 11. A random test for the combinations

Each review round found a pair of requests that no test had. `pkg/tests/random/mod.rs` makes small projects from a seed: a base, a channel that gets new versions, a wheel index, and R packages with dependencies. It runs one to three installs, and its builder solves the host environment of each recipe with resolvo. After an install, each request has its source. When `plan` accepts an install and a later step stops, the test looks for a set of packages that satisfies the requests. If one exists, it is a failure. It counts a limit only when its cause is the one of the map. For I13, `build` names a requirement of a recipe that excludes the version of a conda request of the same install. For I48, a set of packages exists only when a dependency stays in the version of the project, and the stop is in `lock`, or `build` names a requirement of a recipe that excludes a request of the project (seed 5711). Each other stop is a failure. The test also reads the first solve: a dependency with no recipe must be in it in its version, unless no set of packages has it. A conflict of `plan` can name only requests of the user. The cases of CI at a limit are a fixed list, thus a new one needs a decision. Random requests almost never make a dependency give way (0 of 5,000 cases), thus the seeds from 2^32 on have a shape that does it often. CI runs a fixed set of seeds, with the ones that found a fault before.

## Responsibility map

`pkg` is `crates/inflexa-pkg`, `rec` is `crates/inflexa-r-recipes`, `ps` is `scripts/project-install.sh`, and `ct` is its test in containers (`scripts/project-install/test.sh`). A test with no file is in `pkg/tests/install.rs`.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| I1 | Only `activate` makes a `gen-<N>`, with one rename. After the rename, no failure is a failure of the install | `pkg/src/install/activate.rs:80`, `:67` | `scenario_each_other_step_leaves_the_list_of_generations`. No test makes the last sync fail, because that needs a fault of the disk | X2, T2 |
| I2 | `activate` needs a passed result of `check` for the same bytes | `pkg/src/install/activate.rs:50` | `scenario_a_result_that_is_not_for_these_bytes` | |
| I3 | Of two installs from one generation, one wins. The other one changes nothing and says that it must run again. Two installs of two hosts have two ids | `pkg/src/install/activate.rs:44`, `:80`, `ps:80` | `scenario_two_installs_from_one_generation`, `the_rename_refuses_a_generation_that_another_install_made` in `pkg/src/install/activate.rs` | X3, K10 |
| I4 | The content of a generation never changes after its activation. Two generations can have one inode, thus no step changes a file of `custom-pkgs/` | no code opens a `gen-<N>` for write; `ps:145` mounts it read-only for `check` | `scenario_a_second_install_keeps_the_first_one`, `ct` case `packages` | T4 |
| I5 | A failure leaves the active generation as it was. The script removes its own `.install-<id>`, also when a build took its rights away | `pkg/src/install/plan.rs:103`, `ps:82` | `scenario_a_conflict_leaves_the_project_as_it_was`, `ct` cases `packages` (refusal) and `strangers` (`crash`, `litter`) | K20 |
| I6 | The build container has `build/in` read-only and `build/out`. No project, no cache, no base, no token | `ps:135` | `ct` case `strangers` (`hostile`) | |
| I7 | Of `build/out`, `lock` takes only a regular file with the name, the version, and the platform of a planned recipe, of a limited size, and gives it the mode 0644. It compares the name before it copies the file. Another archive, or an absent one, stops the install | `pkg/src/install/lock.rs:172` | `scenario_a_build_leaves_an_archive_that_is_not_planned`, `a_file_of_a_build_that_is_too_large_is_refused_before_the_copy`, `the_archive_of_a_build_is_readable_with_each_mode_that_the_build_gave` | T1, T3, T7 |
| I8 | The check container has no network, and the project is read-only | `ps:144` | `ct` case `strangers` (`hostile`) | |
| I9 | The token goes to `plan` only. A URL in `build/in` has no credentials | `ps:129`, `pkg/src/install/plan.rs:238` | `the_input_of_the_build_has_no_credential`, `ct` case `strangers` (`hostile`) | |
| I13 | A build sees the versions of the project before each channel. Limits: the first solve does not know the requirements of the recipes, thus a build stops when a recipe excludes the version of the lock. An exact request for an old version of a dependency that this install builds again | `pkg/src/install/channels.rs:274` | `scenario_a_second_install_keeps_the_first_one`, `a_dependency_that_this_run_builds_is_the_one_of_the_new_generation` | K8 |
| I14 | A locked R package that the closure uses, and that the base has, is in the version of `base.lock`. Else `plan` stops and names both. A channel gives a locked package that the base does not have | `pkg/src/install/plan.rs:338` | `scenario_the_lock_of_the_r_packages_does_not_agree_with_the_base` | X4 |
| I15 | A second install keeps the versions of the first one, unless a request needs another one. No lock of `inflexa-pkg solve` changes, except for I37 | `pkg/src/solve/conda.rs:272`, `pkg/src/solve/pypi.rs:998` | `scenario_a_second_install_keeps_the_first_one`, `a_wheel_of_the_first_install_keeps_its_version`; a comparison with the binary of `main` for the last sentence | |
| I20 | `check` loads each package that the base does not have, and each package that directly needs a moved one, by its conda name or its PyPI name. A file list that it cannot read is a failure. Limit: it does not start the programs of a wheel | `pkg/src/install/check.rs:245`, `pkg/src/load_check.rs:573` | `scenario_a_package_that_does_not_load`, `scenario_a_moved_package_breaks_a_package_of_the_base`, `a_wheel_that_requires_a_moved_conda_package_is_checked`, `only_an_environment_with_a_new_lock_is_checked`, `a_failed_check_names_the_environment`, and `a_named_wheel_whose_record_cannot_be_read_fails` in `pkg/tests/load_check.rs` | X5, X6, X7, K9, K13, K25 |
| I21 | A row of `check-exceptions.toml` accepts a failure of its package and its target, in each version. A row never stops an install | `pkg/src/install/check.rs:146` | `the_rows_of_the_base_do_not_stop_an_install` | K1, K6 |
| I33 | `custom-pkgs/<env>/` holds exactly the archives of the lock that the base does not have. A built package that the lock does not use is not there | `pkg/src/install/lock.rs:109` | `scenario_the_first_install_makes_the_first_generation`, `a_named_environment_can_have_a_package_that_an_earlier_install_built` | |
| I34 | The lock names no temporary folder, and the lock of an environment names only its own folder | `pkg/src/install/channels.rs:171`, `pkg/src/solve/mod.rs:271` | `scenario_the_first_install_makes_the_first_generation`, `each_lock_names_the_archives_of_its_own_folder` | K11 |
| I35 | A package counts as built by the project only when its locked URL is `file://` and ends with its place in the generation, never by its file name alone | `pkg/src/install/channels.rs:159` | `a_package_of_a_channel_with_the_name_of_a_built_archive_stays`, `only_an_environment_with_a_new_lock_is_checked` | X8 |
| I36 | A dependency that the project built in the same version is not built again. An old request for a package that this install builds is not in the first solve | `pkg/src/install/plan.rs:154`, `:182` | `a_dependency_does_not_replace_the_commit_of_an_earlier_install` | K3, K4, K8, N4 |
| I42 | Each name of `default` has one source in a solve, in this order: what this install requests or builds, what the project built, the base. What a build sees is I49. Limits: another package of the project can need the old archive in `plan` (N4), and a named environment keeps its archive (N5) | `pkg/src/install/channels.rs:60` | `a_fork_in_the_version_of_the_base_replaces_the_package_of_the_base`, `a_request_takes_its_source_also_when_the_project_has_a_higher_version_of_a_fork`, `a_new_commit_of_the_same_version_replaces_the_old_one`, `random_installs_give_the_packages_of_their_requests` in `pkg/tests/random/mod.rs` | K5, R1, N2, N3, N4, N5, N9 |
| I43 | `lock` stops when `default` has another source for a request than the user asked for. A conda request takes no package that the project built. The guard does not trust `plan`: `plan` prevents each known case, and the guard stops one that `plan` does not know (Y13). The message names the package and the two sources | `pkg/src/install/lock.rs:130` | `a_lock_with_another_source_than_the_request_is_refused` in `pkg/src/install/lock.rs` | N2, N3, Z1, Z2, Y13 |
| I48 | A build makes a dependency only when nothing else gives it: this install has no conda request for it, and the project does not have it in that version from any source. Else its recipe is deleted, and the build takes the package from the lock. When the project has the package, the first solve also requests that exact version. Such a request gives way: when the solve conflicts and its chain names one, `plan` removes that one and solves again. Thus the chain of the last conflict names only requests of the user. Each solve with a conflict costs its explanation, and there is at most one for each such package. Limit: a dependency is built in the version of CRAN, also when the version of the project is sufficient. When it needs a newer version than an earlier request gives, `build` stops and names the requirement | `pkg/src/install/plan.rs:154`, `:167`, `:220`, `pkg/src/install/channels.rs:118` | `a_conda_request_wins_over_the_recipe_of_a_dependency`, `a_dependency_of_a_channel_that_the_project_has_is_not_built`, `a_dependency_without_a_recipe_keeps_its_version_in_the_build`, `a_dependency_without_a_recipe_moves_when_a_request_needs_another_version`, `a_conflict_names_only_requests_of_the_user`, `random_installs_give_the_packages_of_their_requests` | Z1, Z2, Z4, Y6, W1, W3 |
| I49 | The channels of a build are complete: each package in them finds its dependencies in them or in a later channel. A package that this install builds again stays in them in its old version, and the output of the builder comes first. Limit: a recipe that needs the package only through another one can see the old version | `pkg/src/install/channels.rs:274` | `the_channels_of_a_build_have_each_dependency_of_their_packages`, `random_installs_give_the_packages_of_their_requests`, and with the real builder `ct` case `rebuild` | Z3 |
| I44 | One package owns each `.dist-info` of a prefix: the conda package whose record lists it, else the wheel. A `RECORD` that is absent is a failure of a wheel only | `pkg/src/load_check.rs:491` | `a_conda_package_with_a_dist_info_without_a_record_is_installed`, `a_named_wheel_whose_record_cannot_be_read_fails` in `pkg/tests/load_check.rs` | X5, N1 |
| I45 | A requirement of a wheel counts with each marker, thus `check` can load a package too many, and never one too few | `pkg/src/install/check.rs:231` | `a_wheel_that_requires_a_moved_conda_package_is_checked` | K25, R2 |
| I46 | `check` names each failure that a row accepted, on stderr and in its result. Limit: when two packages own one module, a row of one accepts the failure of the other | `pkg/src/install/check.rs:159` | `the_rows_of_the_base_do_not_stop_an_install` | R3, N8 |
| I47 | The containers have a limit of processes, and `/tmp` of `check` has a limit of size. No limit of memory, because a large package can need it | `ps:108`, `:144` | none: the flags of docker | T5, T6 |
| I37 | An environment with another Python than the base has no source archive of the base | `pkg/src/solve/pypi.rs:1066` | `scenario_conda_pypi_deduplication_multi_platform_extras_and_python_upgrade` in `pkg/tests/solve_local.rs` | K2 |
| I38 | `check` deletes only what it made. The two prefixes are examined before the first use, also the one of an environment that has nothing to check. Limit: another program that writes into the prefix at the same time. The script mounts a private folder | `pkg/src/install/check.rs:72`, `:142` | `the_check_refuses_a_prefix_that_has_files` | K7, R4, T8 |
| I39 | The base decides the version of each package that has no archive in the generation. An archive folder that is absent has no archive | `pkg/src/install/channels.rs:189` | a measurement (decision 8), because the solution is equal and only the time differs; `a_copy_of_a_project_without_its_empty_folders_takes_an_install` | K12, N6 |
| I40 | One run has one request for each package of a section | `pkg/src/install/plan.rs:253` | `two_requests_for_one_package_are_a_usage_error` | K14 |
| I41 | A wrong argument of the script stops before the first container, and makes nothing | `ps:69` | `ct` case `arguments` | K18, K19 |

### Access

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| A build script | read or write the project, the cache, the base | the user | No: not mounted |
| A build script | read the token | the user | No: not in its environment |
| A build script | open a connection | | Yes: some packages download sources. A proxy address must hold no password |
| The load code of a package | write the project, open a connection | the user | No |
| The load code of a package | forge the result of its own check | the user | Yes, a documented limit |

### Copies

| Copy | Of what | Written by | When it is wrong | Who sees it |
| --- | --- | --- | --- | --- |
| `plan.json`, the next number | the highest `gen-<N>` | `plan` | another install won | I3 |
| The result of `check` | the content of `gen/` | `check` | the content changes | I2 |
| The index of the private channel | the archives that the project built | `plan`, `lock` | never: each install makes it again | |
| `r-lock.json` of the image | the base image | the image build | the two images are from different commits | I14 |
| `--cache` | the index of a channel | `plan`, `lock` | the server has a newer one | `solve` asks the server |

### Concurrency

| Pair | Result |
| --- | --- |
| Two installs, one project | Each one works in its own folder. The first `activate` wins, the second one exits 1 |
| An install and a sandbox on the old generation | The sandbox does not see the install |
| An install and the start of a sandbox | The sandbox gets the old or the new generation, both complete |
| Two installs, two projects, one cache | Only `plan` and `lock` write the cache, and they run no code of a stranger |

There is no lock file, because `flock` is not safe on a network file system.

### A crash

A crash before the rename leaves `.install-<id>/`, which no later install reads. A caller can delete it. A crash after the rename leaves a complete and active `gen-<N>`.

## Risks / Trade-offs

- The build container downloads R and the compilers in each install, because a cache that a stranger can write must not be shared → 5 s on a runner of GitHub for one R package with C++. If it becomes more than 60 s, the read-only `pkg-cache` of the base is a candidate.
- An R package with a system library that `generate` does not know stops in the build → the next change stops before the build.
- A second install builds a dependency again when the closure needs a newer version than the project has. The package then moves to that version → the next change examines it.
- A project that moves to a base with another minor version of R keeps the R packages that it built for the old one, and they conflict with the new R → a new request for such a package builds it again.

## Questions for the user

- The active generation is the highest number, with no pointer. Preliminary until the approval of the pull request.
