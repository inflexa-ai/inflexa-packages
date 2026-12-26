## Context

`check` makes the complete environment of the project again, to load one or two new packages: 187,324 paths of 1210 conda packages and 324 wheels. The base catalog image already has this environment in `base-env/`, at the same prefix `/opt/env`.

A layer is a folder with only the files that a project has and `base-env/` does not have. The question of this design is how the layer and `base-env/` become one `/opt/env`, who does it, and with which rights.

The consumers do not have the same place:

| Place | Who makes `/opt/env` of a project today | Has `base-env/` |
| --- | --- | --- |
| `scripts/project-install.sh` on Linux | the container of `check`, as the user of the project, with no capability | yes, when `--base` is the mounted image |
| The same script on a Mac | the same container, in the virtual machine of Docker | yes, when `--base` has it |
| The local CLI (inflexa-ai/inflexa#1027, plan) | `materialize`, with hardlinks from its own `pkg-cache/` | no. It has no base image |
| Kubernetes with gVisor (inflexa-ai/inflexa#1026, plan) | an offline `initContainer`, uid 1000, no capability, Pod Security Standards `restricted` | yes, through the read-only CSI volume |

## The evidence

Hosted runner, 4 cores, linux-64, Docker 28, uid 1000, no capability, the base of today's `main` with the R packages of the last dry run. The total of the step `check` with the start of each container. "Cold" is an empty page cache.

**The ways.**

- *Overlay*: the kernel shows two read-only folders as one: the layer, and `base-env/` below it.
- *Files*: each folder of the prefix is real, each file is a link into `base-env/`, and each program is a copy. This is the symlink mode of `materialize`, with `base-env/` in the place of `pkg-cache/`.
- *Folders*: a folder without a new file is one link to the folder of `base-env/`.

| `check`, cold | `lubridate` | `harmony` | `sf` | `topGO` | `SingleR` | `CellChat` |
| --- | --- | --- | --- | --- | --- | --- |
| today | 56.6 s | 37.9 s | 55.8 s | 57.8 s | 63.6 s | 63.9 s |
| overlay | **4.5 s** | **3.3 s** | **5.0 s** | **6.4 s** | **7.5 s** | **9.8 s** |
| files, on the disk | 12.6 s | 23.1 s | 15.6 s | 17.8 s | 26.4 s | 31.9 s |
| folders, and `check` fails | 5.1 s | 5.3 s | 5.7 s | 7.1 s | 9.4 s | 10.9 s |
| (the load alone) | 1.1 s | 1.0 s | 1.7 s | 3.2 s | 4.6 s | 5.9 s |

`lubridate` again on another machine, as uid 1000, the median of 3: 27.1 s today, **3.0 s** with the overlay. Two more packages, cold, today and with the overlay: `DoubletFinder` 49.5 s and 5.3 s, `nichenetr` 60.3 s and 11.5 s (8.3 s of it is the load). For the tools: `blast` 26.5 s and 19.5 s, `snakemake` 46.4 s and 39.3 s. Their load is the largest part, and `base-tools/` has only 40,212 paths.

**The same environment.** For each of these packages, the complete environment is `base-env/` (or `base-tools/`) plus new files. No path of the base went away. Only `.pyc` files changed, because the check of today writes them into its prefix. The overlay agrees with the complete environment in each path and its bytes, and `check` gives the same JSON result.

**Folders are wrong.** A `..` below a linked folder leaves the prefix, because the kernel resolves it from the real folder. The check stops at the first case that it meets: `RECORD` of `nlopt` names `../../../bin/...`. A library with `$ORIGIN/../..` in its search path has the same problem, and there it is silent. This way is out.

**The rights.**

| | Docker with `runc` | Docker with gVisor | OrbStack on a Mac |
| --- | --- | --- | --- |
| The Docker daemon mounts the overlay (a volume of the driver `local`) | works | works | works, also with two folders of the Mac |
| The container mounts it (`unshare -Urm`) | refused by the default seccomp profile | refused. It works only with `seccomp=unconfined`, which `restricted` does not permit | refused |
| The user makes a whiteout, which hides a file of the lower layer | works | works | works in a volume, refused on a folder of the Mac |

Docker Desktop is not tested: this machine does not have it.

**gVisor**, `lubridate`, cold: complete environment 82.5 s, overlay of the host **5.9 s**, *files* on the disk 28.1 s, *files* in memory 7.6 s.

**Move and removal of a base package.** What each way does:

| | An install that moves or removes a package of the base |
| --- | --- |
| Overlay | Correct only when a whiteout hides each file of the old package. The user cannot make one on a folder of a Mac, and somebody must decide the files of a package (records, wheels, entry points, a path with two owners) |
| Files | Correct, when the links leave out the files and the empty folders of the old package. The same decision |
| Folders | Wrong in silence: a library below a linked folder finds the old library |
| Complete environment | Correct, as today |

Three real cases: `hdbscan` (it moves `scirpy` and removes four Python packages, because my base has no source archives of PyPI), `polars` (the same), and `samtools <1.22`. I made their layers from the difference to the complete environment, thus I did not measure the decision about the files of the old package. With whiteouts, the overlay agrees with the complete environment in each path: `hdbscan` 63.1 s and 11.8 s, `samtools` 9.5 s and 1.3 s. My first version of *files* left the empty `.dist-info` folders of the removed packages, and the check failed.

## The product, measured

The code of this change, with `scripts/project-install.sh` as uid 1000 on hosted runners, cold, one request for each run (run 51980177235). "Today" is the same script on a base without `base-env/`. The time is from the start of `layer` to the end of the last check, with the start of each container.

| Request | Today | This change |
| --- | --- | --- |
| `lubridate`, the median of 3 | 51.9 s | **3.9 s** |
| `sf` | 56.4 s | 5.9 s |
| `harmony` | 57.0 s | 5.6 s |
| `CellChat` | 31.5 s | 7.7 s |
| `topGO` | 80.3 s | 8.0 s |
| `DoubletFinder` | 60.4 s | 8.4 s |
| `SingleR` | 60.0 s | 8.6 s |
| `nichenetr`, with 36 new packages | 71.5 s | 13.6 s |
| `blast` | 31.1 s | 22.9 s |
| `snakemake` | 48.7 s | 44.9 s |
| `hdbscan`, removes packages of the base | 63.2 s | 63.9 s, complete |
| `polars`, removes packages of the base | 64.6 s | 71.5 s, complete |
| `numpy <2.5` | 238.0 s | 237.8 s, complete |
| `pandas >=3` | 199.9 s | 204.9 s, complete |
| `samtools <1.22` | 6.9 s | 7.4 s, complete |

- The check gives the same result in the two ways for each request.
- For each request with a layer, 0 paths are more, less, or different, of 187,000 in `default` and 40,000 in `tools`. The modes are the same too.
- Each complete environment came with one line that names the package of the base. The decision for it costs less than 1 s with the start of its container.
- `sf` gives the distance of 111195.1 m on the merged prefix.

The records of the prefix are the largest part of the rest. After this run, `check` reads them one time and not two times. On an EPYC 7763, `lubridate` takes 5.0 s before and **4.6 s** after this. On a Xeon 6975P, it takes 3.5 s and **3.2 s** (the median of 3, run 51983610293).

The rules of the review (R2, R14, R15, and R17 read more) cost about 0.1 s or less: `lubridate` takes 3.3 s, 3.8 s, 3.8 s, and 4.7 s on four runners (run 51991397046). Each request of the table that had a layer still gets one.

## Goals / Non-Goals

**Goals:**

- `check` of an install that only adds packages does not make the packages of the base again: `lubridate` below 5 s on a hosted runner with a cold cache.
- The layer never gives another environment than the complete one. When this is not sure, the install makes the complete environment.
- One command makes the layer for an analysis, and the contract for its mount is written.

**Non-Goals:**

- The mount in the sandbox of an analysis. It is in other repositories.
- A faster move or removal of a base package.
- A faster complete environment.

## Decisions

**1. An overlay of two read-only layers.** It is the fastest way, and the only one where each real path is in the prefix: a program needs no copy, and `$ORIGIN`, `/proc/self/exe`, and `..` give the paths of the contract. Alternatives: *folders* is wrong. *Files* is correct, but 3 to 5 times slower on a disk. In memory it takes 1 GB for the copies of the programs, and it needs a list of the programs that the base image does not have.

**2. The party that already has the right makes the mount. No container gets a new right.**

- Linux and a Mac: the Docker daemon, through a volume of `docker run`. The script needs only the access to Docker that it has. The volume has no name, thus `--rm` removes it.
- Kubernetes: the CSI driver on the node. A pod under `restricted` cannot mount.
- There is no top layer that can be written, thus no `upperdir`, no `workdir`, and no root. The code of a package cannot change the environment that `check` reads.

**3. Only an install that adds packages uses the layer.** When each package of the base is in the lockfile of the project with the same archive, no new file has a path of `base-env/`, and no two new packages have one path, the complete environment is `base-env/` plus the new files. The last condition is there because the winner of a shared path depends on the order of all packages, and a layer knows only the new ones. Else the install makes the complete environment, as today. Thus no whiteout is necessary, and nobody has to decide the files of an old package. The ten packages of the pilot whose request changes nothing in the base are such installs: each CRAN, Bioconductor, and GitHub package, and each tool. Whiteouts for a move and a removal are possible later in the same function, without a change of the contract: the mount stays the same.

**4. The decision is before the first write, in one function of `materialize`.** It reads the base lockfile, the lockfile of the project, and the names of the records in `base-env/`. `install layer` and `materialize --base` call it.

The function reads each record of `base-env/conda-meta/`. This is the price of the comparison by SHA-256 (R3), and the same files are warm for the check after it. The base of today has 33 header files that two packages share (`xorg-xorgproto` lost each one), thus R15 is a real case.

**5. The layer has a step of its own.** `install layer` runs only our code, and writes the layer at `/opt/env`, because scripts hold this path. The container of `check` gets the two layers read-only. A new conda package that comes from `pkg-cache/` is a copy in the layer, thus the layer needs no other mount. A new wheel cannot come from there: only `default` has wheels, and `pkg-cache/` has the ones of the base. If one does, there is no layer.

**6. The fast way can only pass.** When `install layer` or the check on the two layers gives any exit code but `0`, the script prints one line and runs the check on the complete environment, and only that check decides. Thus the script needs no list of the reasons: a Docker that refuses the mount, a base without `base-env/`, a pinned image that does not have the step, a prefix that is not the lockfile (decision 7), and also a package that does not load. An install that fails takes about 5 s more than today. The messages of the two steps go to a file. The script shows the ones of the check when it passed, and the ones of a failed step when its exit code is 125 or higher (a message of Docker, or a signal). Else the complete check decides, and the exit code in the one line is sufficient. A failure of a package thus comes one time.

**7. `check --ready <environment>` makes sure that the mount is the environment of the lockfile.** Each package of the lockfile has its record in the merged prefix, and no other package has one. A daemon that shows only one of the two layers stops here with exit `2`. A pass that is false is the only danger of decision 6, and this rule and R1 to R3 are against it. Without `--ready`, `check` works as today: the prefix must be empty.

**8. A named environment always uses the complete environment.** It is at `/opt/env` too. When a named environment needs a check in the same install, `default` gets no layer, because the container needs an empty folder there.

## The contract for an analysis

- `inflexa-pkg materialize --base <base>` with the lockfile and the `custom-pkgs/` of a generation gives the layer, or the complete environment. The JSON result says which one.
- The mount: `lowerdir=<layer>:<base>/base-env`, read-only, at `/opt/env`. For `tools`: `base-tools/` at `/opt/tools`. No `upperdir`, no `index`, no `metacopy`.
- The base of the mount is the base of the lockfile, by the SHA-256 of `base.lock`. The caller must not change a layer while a mount uses it.
- Kubernetes: the CSI driver makes the layer in the local scratch of the node, as uid 1000, and then the mount. Until the driver can do this, the `initContainer` makes the complete environment (82.5 s in gVisor), as in inflexa-ai/inflexa#1026.
- A place without the image, such as the local CLI, makes `base-env/` one time for each `base.lock`, with `materialize` at the prefix `/opt/env`. On a Mac it is in a Docker volume, because the kernel headers need a file system that knows the case of a name.

## Responsibility map

The paths are below `crates/inflexa-pkg/src/` and `scripts/`.

The bases that count are the ones that `scripts/base-catalog/build.sh` and `scripts/project-install/unpack-base.sh` make: always for the prefixes `/opt/env` and `/opt/tools`, and mounted read-only. R1 refuses a base with other packages. R3 finds a `base-env/` that is not the one of its `base.lock`, and R14 finds one for another prefix. No rule finds a lost file whose record is there. The rules are no defense against a base that somebody forged, because the party that mounts the base also decides what is in it.

| Rule | The change must keep | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | A layer exists only when each package of the base environment is in the lockfile of the project with the same SHA-256, each other installed package is a new package of the lockfile, and no name comes two times. A package without a SHA-256 does not count as the same | `materialize/layer.rs:69`, `:87`, `:162` (`OnReady`) | `tests/materialize.rs`: `scenario_a_package_of_the_base_that_moves_or_leaves_...`, `..._without_a_digest_...`, `scenario_an_archive_that_the_lockfile_does_not_name_...`, `scenario_two_packages_of_one_name_...` | K6 (C5) |
| R2 | A layer exists only when no new path is a path of `base-env/`, no folder above a new path is a link or a file there or the `.dist-info` or `.data` folder of a wheel, and no two new packages have one path | `materialize/layer.rs:193`, `:202`, `:203`, `:211` | `scenario_a_new_path_that_meets_another_package_...`, `scenario_a_link_at_the_share_folder_of_r_...` | K1 (C6), C22 rejected |
| R3 | A layer exists only when the records in `base-env/` are the packages of `base.lock`, each one time: a conda package by its SHA-256, a wheel by its name and version | `materialize/layer.rs:101`, `:104`, with `InstalledPackages::difference` of `load_check.rs:888` | `scenario_a_ready_environment_that_is_not_the_one_of_base_lock_is_not_used` | audit C1, K7 (C3, T3), C23 rejected |
| R4 | In each other case, also when the base is damaged, `check` makes the complete environment, and gives the result of today | `materialize/mod.rs:142`, `:163` (`write_layer`), `install/check.rs:309`, `project-install.sh:202` | each `..._gives_the_complete_environment`, and `check_of` of `tests/install.rs` | K9 |
| R5 | The merged prefix and the complete environment have the same paths, bytes, modes, and link targets. The exceptions are a package of `pkg-cache/` (a copy in place of a link) and its record, and the metadata of the channel in the record of a package of the base | `materialize/mod.rs:299` (`place`), the same code for the two | `scenario_an_install_that_only_adds_packages_gets_a_layer`, and `case_ready` of `test.sh` with real packages | K11 |
| R6 | The layer needs no other mount: no link leaves the prefix | `materialize/conda.rs:887`, `materialize/layer.rs:172`, `install/check.rs:307` | `scenario_a_layer_has_copies_of_the_packages_of_pkg_cache`, `scenario_a_new_wheel_of_pkg_cache_...`, `a_link_out_of_a_ready_prefix_is_a_failure` | K15 |
| R7 | The PROJ link for R is in the merged prefix, also when `base-env/` does not have it | `materialize/mod.rs:436` | `scenario_a_layer_has_the_proj_link_that_the_ready_environment_does_not_have` |  |
| R8 | No code of a package runs in the container that writes the layer, and the code of a package cannot write a layer | `project-install.sh:183`: no `upperdir`, and `layer` is a container of its own | `case_ready` of `test.sh`: the program of `r-writes` |  |
| R9 | The fast way can only pass. After each other result, the check on the complete environment decides. The script says so in one line, and a path of a stranger cannot add one | `project-install.sh:159`, `:167`, `:202`, `materialize/mod.rs:169` | `case_ready` and `case_strangers` of `test.sh`, and the path with a line break in `scenario_a_new_path_that_meets_another_package_...` | K10, K12, K13, K21 |
| R10 | `check --ready` exits `2` when the merged prefix does not have the packages of the lockfile, or has one more | `install/table.rs:86` | `scenario_the_mount_shows_only_one_layer`, `scenario_the_prefix_has_not_the_packages_of_the_lockfile` | K7 (C3, T3), C24 rejected |
| R11 | `check --ready` loads each package that the complete check loads, or it does not pass. A failure of a package has the same answer (stop, or warning) in the two ways | `install/check.rs:121`, `:269`, `:308`, `:357` (`load_in`), the same code for the two | `check_of` of `tests/install.rs`: each scenario runs on the two ways, and the answers are the same. `scenario_a_ready_prefix_is_a_link`, `the_code_of_a_package_replaces_a_ready_prefix`, `scenario_a_ready_environment_has_nothing_to_check` | K5 (C4), K8 |
| R12 | `materialize --base` gives an analysis the same layer that `install layer` gives to `check` | `materialize/mod.rs:163` (`write_layer`), which the two call | `scenario_an_install_on_the_ready_base_adds_a_package` |  |
| R13 | `default` gets no layer when a named environment needs a check in the same install | `install/layer.rs:61`, `install/check.rs:274` | `scenario_a_named_environment_needs_the_prefix` |  |
| R14 | A layer exists only when a file of `base-env/` proves that it was made for this prefix, because scripts and libraries hold this path | `materialize/layer.rs:109`, `:267` | `scenario_a_layer_for_another_prefix_...`, `scenario_a_layer_for_the_end_of_the_prefix_...` | audit C2, K4 (C1, C2, T2), C21 rejected |
| R15 | A layer exists only when the packages of the base that share a path, or have a file above a path of another one, keep their order. `rattler` gives such a place to one package by the order of all packages, and a new package can change this order | `materialize/layer.rs:124`, `:285` | `scenario_a_new_package_that_changes_which_file_of_the_base_stays`, `..._which_path_of_the_base_stays` | K2 |
| R16 | After an interrupt of the user, no other step starts | `project-install.sh:100` | `case_ready` of `test.sh` | own finding, K14 |
| R17 | A layer exists only when the wheels of the base have the same order in the two lockfiles. The last wheel wins a path that two wheels have. In real projects the order is the same, because the lockfile sorts the wheels by their URL | `materialize/layer.rs:136` | `scenario_the_wheels_of_the_base_have_another_order` | K3 |
| R18 | The release of `inflexa-pkg` that made `base-env/` writes the same files for one package as the release that makes the layer | missing: `base-env/` does not name its release. It is a contract in `ARCHITECTURE.md`: a change of the files needs a new base image, or a rule such as R7 | none | K19 |

**Access**

| Caller | Action | Data | Answer |
| --- | --- | --- | --- |
| `install layer`, our code, the user of the project | read | the base, the generation | yes, read-only mounts |
| `install layer` | write | the layer, in the work folder of this install | yes |
| `check`, the code of a package | write | the layer, `base-env/`, the project | no: each mount is read-only |
| `check` with the complete environment, the code of a package | write | the base | no: `/base` is a read-only mount, and the prefix is another mount. The kernel makes no hardlink between two mounts (`EXDEV`), thus the prefix has links to `/base` and copies |
| The Docker daemon | mount | the layer and `base-env/` | yes, with the access that `-v` already has |

**Copies**

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The layer of an install | the random work folder | `install layer` | the script deletes it at its end | one install |
| `base-env/` | the SHA-256 of `base.lock` | the build of the base image | a new base image | none in one release. R3 finds a different one |

**Concurrency**

| Operations at the same time | Result |
| --- | --- |
| Two installs with one base | Each has its own layer and its own volume. The base is read-only |
| An install, and the end of the script by a signal | The volume has no name and goes with its container. The cleanup of the script deletes the layer |
| A mount, and a change of a layer | Not possible in an install: `install layer` ends before the mount. For an analysis, the contract forbids it |

**The answers (2026-12-26)**

1. On Kubernetes, the contract asks the CSI driver for the overlay, with the `initContainer` as the way until then. It is a contract only. The user decides about it before the integration.
2. An install that moves or removes a package of the base takes the time of today.
