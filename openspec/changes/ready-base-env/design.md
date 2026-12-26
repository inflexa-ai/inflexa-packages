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

**3. Only an install that adds packages uses the layer .** When each package of the base is in the lockfile of the project with the same archive, and no new file has a path of `base-env/`, the complete environment is `base-env/` plus the new files. Else the install makes the complete environment, as today. Thus no whiteout is necessary, and nobody has to decide the files of an old package. The ten packages of the pilot whose request changes nothing in the base are such installs: each CRAN, Bioconductor, and GitHub package, and each tool. Whiteouts for a move and a removal are possible later in the same function, without a change of the contract: the mount stays the same.

**4. The decision is before the first write, in one function of `materialize`.** It reads the base lockfile, the lockfile of the project, and the names of the records in `base-env/`. `install layer` and `materialize --base` call it.

**5. The layer has a step of its own.** `install layer` runs only our code, and writes the layer at `/opt/env`, because scripts hold this path. The container of `check` gets the two layers read-only. A new package that comes from `pkg-cache/` is a copy in the layer, thus the layer needs no other mount.

**6. The fast way can only pass.** When `install layer` or the check on the two layers gives any exit code but `0`, the script prints one line and runs the check on the complete environment, and only that check decides. Thus the script needs no list of the reasons: a Docker that refuses the mount, a base without `base-env/`, a pinned image that does not have the step, a prefix that is not the lockfile (decision 7), and also a package that does not load. An install that fails takes about 5 s more than today. The output of the fast way goes to a file, and the script shows it only when the fast way passed, so that no failure comes two times.

**7. `check --ready <environment>` makes sure that the mount is the environment of the lockfile.** Each package of the lockfile has its record in the merged prefix, and no other package has one. A daemon that shows only one of the two layers stops here with exit `2`. A pass that is false is the only danger of decision 6, and this rule and R1 to R3 are against it. Without `--ready`, `check` works as today: the prefix must be empty.

**8. A named environment always uses the complete environment.** It is at `/opt/env` too. When a named environment needs a check in the same install, `default` gets no layer, because the container needs an empty folder there.

## The contract for an analysis

- `inflexa-pkg materialize --base <base>` with the lockfile and the `custom-pkgs/` of a generation gives the layer, or the complete environment. The JSON result says which one.
- The mount: `lowerdir=<layer>:<base>/base-env`, read-only, at `/opt/env`. For `tools`: `base-tools/` at `/opt/tools`. No `upperdir`, no `index`, no `metacopy`.
- The base of the mount is the base of the lockfile, by the SHA-256 of `base.lock`. The caller must not change a layer while a mount uses it.
- Kubernetes: the CSI driver makes the layer in the local scratch of the node, as uid 1000, and then the mount. Until the driver can do this, the `initContainer` makes the complete environment (82.5 s in gVisor), as in inflexa-ai/inflexa#1026.
- A place without the image, such as the local CLI, makes `base-env/` one time for each `base.lock`, with `materialize` at the prefix `/opt/env`. On a Mac it is in a Docker volume, because the kernel headers need a file system that knows the case of a name.

## Responsibility map

`missing` is the state before the code.

| Rule | The change must keep | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | A layer exists only when each package of the base environment is in the lockfile of the project with the same SHA-256. A package without a SHA-256 does not count as the same | missing | an install that adds, one that moves, one that removes a package of the base | |
| R2 | A layer exists only when no new path is a path of `base-env/`, and no folder above a new path is a link or a file there | missing | two packages with one path. A new file below a link of the base (`lib64`) | |
| R3 | A layer exists only when the records in `base-env/` are the packages of `base.lock` | missing | a `base-env/` with one record too many, and with one too few | |
| R4 | In each other case, `check` makes the complete environment, and gives the result of today | missing | the tests of R1 to R3, and the present tests of `check` | |
| R5 | The merged prefix and the complete environment have the same paths, bytes, modes, and link targets | missing | a comparison path by path: a conda package, a `noarch` package with an entry point, a wheel with a script | |
| R6 | The layer needs no other mount: no link leaves the prefix | missing | a new package that is only in `pkg-cache/` | |
| R7 | The PROJ link for R is in the merged prefix, also when `base-env/` does not have it | missing | a base with R and PROJ and without the link | |
| R8 | No code of a package runs in the container that writes the layer, and the code of a package cannot write a layer | missing | a package that writes into its prefix while it loads | |
| R9 | The fast way can only pass. After each other result, the check on the complete environment decides, and the script says so in one line | missing | a real refusal of Docker (a comma in the path of the base breaks the mount options, and `-v` takes it). An image without the step. A package that does not load gives one failure | |
| R10 | `check --ready` exits `2` when the merged prefix does not have the packages of the lockfile, or has one more | missing | a mount of only one layer, and a record too many | |
| R11 | A failure of a package has the same answer (stop, or warning) in the two ways | missing | the scenarios of `pkg-install` with a layer | |
| R13 | `default` gets no layer when a named environment needs a check in the same install | missing | an install that changes the two | |
| R12 | `materialize --base` gives an analysis the same layer that `install layer` gives to `check` | missing | the digests of the two layers | |

**Access**

| Caller | Action | Data | Answer |
| --- | --- | --- | --- |
| `install layer`, our code, the user of the project | read | the base, the generation | yes, read-only mounts |
| `install layer` | write | the layer, in the work folder of this install | yes |
| `check`, the code of a package | write | the layer, `base-env/`, the project | no: each mount is read-only |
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
