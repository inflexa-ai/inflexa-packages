# Architecture

This document gives the settled architecture decisions, shared interface contracts, and critical traps for `inflexa-ai/inflexa-packages` and its downstream consumers.

## Settled architecture decisions

- **Orchestrator binary:** One static Rust binary, `inflexa-pkg`, embeds the `conda/rattler` crates natively. Linux release binaries build statically (for example with `musl`) so they run on a barebone glibc container with no glibc mismatch.
- **Public package channel:** Cloudflare R2 at `https://packages.inflexa.dev` serves `.conda` archives publicly. CI publishes archives with `scripts/dag-ci/publish.sh` and writes the index with `rattler-index s3`, without shards.
- **Base OS and image ownership:**
  - `ghcr.io/inflexa-ai/runtime` (`inflexa-packages`, under 100 MB): digest-pinned barebone glibc Linux (`debian:trixie-slim` or `debian:bookworm-slim`, with `ca-certificates` from a fixed `snapshot.debian.org` timestamp that a downstream image inherits as its apt source), non-root `uid 1000`, `/opt/env` and `/opt/tools` environment contracts, and `inflexa-pkg`. It contains zero compilers, zero `rocker/r-ver`, zero apt science libraries, zero browser, and zero Node, Java, Tailwind, `uv`, `ruff`, or fonts.
  - `ghcr.io/inflexa-ai/provisioner` (`inflexa-packages`): built `FROM ghcr.io/inflexa-ai/runtime` (the `runtime` stage of the same `images/Dockerfile` build) with `inflexa-r-recipes` and the `build` environment of `pixi.lock` at `/opt/build`: conda GCC, G++, `gfortran`, `cmake`, `make`, `git`, `rattler-build`, and `uv`. `/opt/build/bin` also has the links `ar` and `ranlib`, which no conda package owns. `build` is in the solve group of `default`, thus its compiler records equal the records of `default` (`base.lock`).
  - Each published digest `sha256:<hex>` of the two images has its corresponding source as `:sha256-<hex>-source` in the same registry package, and the source is there before the image. Each static binary in an image has its license texts in `/usr/local/share/licenses/<program>-licenses.txt`. No image has a license label, because no short expression is true for all its packages.
  - `ghcr.io/inflexa-ai/sandbox` (`inflexa`): built `FROM ghcr.io/inflexa-ai/runtime@sha256:...` with the static Go `sandbox-server`, `provtrack.so`, `sitecustomize.py`, `Rprofile.site`, `inflexa-seed-caches.sh`, `sandbox-entrypoint.sh`, and official signed Debian `chromium-headless-shell` (or `chromium`) for `kaleido` static Plotly export.
- **Package sources:**

| Layer | Source | Rule |
| --- | --- | --- |
| `r-base 4.6.2`, `python 3.12`, native C, C++, and Fortran shared libraries | `conda-forge` | Native ABI floor for `linux-64` and `linux-aarch64` in `/opt/env` |
| Bioinformatics command-line tools (`samtools`, `bcftools`, `bedtools`, `vcftools`, `tabix`, `mageck`, `cellsnp-lite`, `plink2`, and `linux-64` `eagle2`) | `bioconda` | Isolated in the `tools` environment (`/opt/tools`). Never pull `bioconductor-*` or `r-*` packages from `bioconda`. |
| Python analysis libraries | PyPI (through `rattler` and `uv`), or `conda-forge` when PyPI has no Linux wheel for the target | Full PEP 508 constraints in the lockfile. Bounds on conda-solved Python packages live in `[dependencies]`. |
| Python packages with no Linux wheel for a target and no usable `conda-forge` package | The source archive of PyPI, through `python-recipes/` | Compile once with `rattler-build` into `https://packages.inflexa.dev`. Never take them from `bioconda`. |
| `torch`, `torchvision`, `torchaudio`, and `xgboost` for the CPU | `xgboost` from `conda-forge`, the other ones from the CPU index of PyTorch (`https://download.pytorch.org/whl/cpu`) | The images have no GPU. The builds on PyPI need the CUDA libraries of NVIDIA. `inflexa-pkg solve` takes a base package that has its own index in the lockfile only from that index. Do not take `pytorch` from `conda-forge`: it needs `openblas` with OpenMP, and then a BLAS call in R crashes each fork of `parallel::mclapply`. A different package that PyPI has only for the CUDA build of `torch`, for example `torchcodec`, can solve and then not import: the `check` step of the install finds it and does not activate the project. |
| R packages (CRAN, Bioconductor `3.24`, pinned GitHub, pinned git) | Upstream CRAN, `bioconductor.org` (`3.24`), and pinned git repositories | Compile once with `rattler-build` against `conda-forge` `r-base 4.6.2` into `https://packages.inflexa.dev` |

- **Per-project isolation:** The base catalog stays immutable and read-only. Each project owns `project.toml`, `project.lock`, and `custom-pkgs/`. There is no shared dynamic binary cache across projects, no `deps.json`, and no persistent symlink farm.
- **Dynamic linking for R and Python:** R and bioinformatics libraries use `gfortran` and GNU `libstdc++`. Compile R, C, C++, and Fortran extensions dynamically against the `conda-forge` sysroot with GCC and `gfortran`. Do not use static linking or `zig cc` for R or Python extensions.
- **Cloud base delivery:** Pack the base catalog into one deterministic read-only SquashFS image (`base-catalog-<version>-<arch>.sqfs`). Hydrate the image onto compute nodes and expose it read-only through a thin CSI driver under Pod Security Standards `restricted` and gVisor.

## Shared interface contracts

Keep these contracts identical across repositories.

### Container prefixes and `tools` isolation invariants

- `/opt/env` is always one flat, self-consistent, read-only prefix for R and Python inside `runtime` and `sandbox`. Never stack `/project` on top of `/base` in `PYTHONPATH` or `R_LIBS_SITE`.
- `/opt/tools` holds the isolated `bioconda` command-line tools environment (`tools` in `pixi.lock`).
- Obey these invariants across the catalog, orchestrator, images, SquashFS archive, and harness:
  - Remove `bioconda` from `/opt/env` (`default`) completely, and attach `bioconda` only to the `tools` environment. This makes stale `bioconda` R packages impossible in `/opt/env`.
  - Put `/opt/tools/bin` last on `PATH`. Then the Python bundled by a `bioconda` tool (for example `mageck`) never shadows `/opt/env/bin/python`.
  - Never set `LD_LIBRARY_PATH` globally across `/opt/env` and `/opt/tools`. Each prefix resolves its own `icu` and `libdeflate` through RPATH.
  - Ship `/base-tools/` beside `/base-env/` inside the SquashFS base image and mount `/base-tools/` read-only at `/opt/tools`.

### Environment variables in `runtime`

- `PATH=/opt/env/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin`
- `R_LIBS_SITE=/opt/env/lib/R/library`
- `HOME=/home/sandbox` (mode `1777`, uid `1000`)
- `RGL_USE_NULL=TRUE`
- `NUMBA_CPU_NAME=generic`: Numba keys each cache entry on the CPU, thus the caches of the catalog load on each machine only with one value.
- `NUMBA_THREADING_LAYER_PRIORITY=omp tbb workqueue`: `tbb` is in the base for `r-rcppparallel`, and Numba takes it first by default. With TBB and a CPU limit of 1, a process can hang at its end (numba issue 10556).
- The image does not set `NUMBA_NUM_THREADS`, because Numba counts the CPUs that the process can use and does not read the CPU limit of a container. The caller that sets the CPU limit of a container sets `NUMBA_NUM_THREADS` to that limit, rounded up and at least 1, only if the user gave no value.
- The image runs no activation script of conda. Thus a package that a user adds, for example `openjdk`, does not get the variables that its script sets. `inflexa-pkg materialize` links the data of PROJ into `lib/R/share/proj`, because `sf` and `terra` depend on such a script.
- Omit `PYTHONPATH`. `/opt/env/bin/python` is the conda Python interpreter, thus `/opt/env/lib/python3.12/site-packages` is its native `site-packages` and `.pth` files execute automatically.

### Environment variables in `provisioner`

- The variables of `runtime`, with `PATH=/opt/env/bin:/opt/build/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/opt/tools/bin`. `/opt/build` holds no `python` and no `R`, thus `/opt/env/bin` keeps the Python and R of the contract.
- The image sets no `CC`, `CXX`, `FC`, or `CONDA_PREFIX`. The caller of a build sets them for its target prefix.
- Each compiler driver of `/opt/build` (`gcc`, and the prefixed names such as `x86_64-conda-linux-gnu-gcc`) adds `-rpath /opt/build/lib` to each link, through the `conda-gcc-specs` of `build`. `/opt/build` is absent in `runtime` and `sandbox`. Thus build for `/opt/env` or a project prefix with the compilers of `/opt/env` (first on `PATH`, without `conda-gcc-specs`) or with `rattler-build`, which makes its own build environment.
- Egress goes through `HTTP_PROXY` and `HTTPS_PROXY` only.

### SquashFS internal layout

`base-catalog-<version>-<arch>.sqfs` holds these paths:

- `/pkg-cache/<name>-<version>-<build>/`: unpacked immutable conda packages, and `/pkg-cache/wheels/<name>-<version>-<tags>/`: unpacked PyPI wheels. A wheel and a `noarch: python` package bring no `.pyc` files, and the image is read-only, thus Python would compile their sources in each new process. `scripts/base-catalog/compile-pyc.py` adds these files here, before `materialize`. For `materialize` they are files of the package, thus the prefixes of the image and a complete environment of a project get the same ones, and no step of an install compiles. A package that a user adds has only the `.pyc` files that it brings.
- `/base-env/` and `/base-tools/`: `default` and `tools`, materialized at `/opt/env` and `/opt/tools` with hardlinks into `/pkg-cache/`. Each prefix is self-contained: a consumer mounts `base-env/` at `/opt/env` and does not mount `pkg-cache/`. Inside one image a hardlink has no second real path, thus `/proc/self/exe` and `$ORIGIN` stay in the prefix. A project prefix that `materialize` makes with symlinks into `pkg-cache/` is on another mount and must have that mount.
- `/warm-cache/numba-cache/` and `/warm-cache/matplotlib_config/`: proven warm caches, and `/warm-cache/record.json`, their record. A consumer copies the two directories to a writable directory of one analysis, and sets `NUMBA_CACHE_DIR` and `MPLCONFIGDIR` to the copies.
- `/base.lock`, `/manifest.json`, and `/sbom.cdx.json`.

`scripts/base-catalog/build.sh` makes the image from `pixi.lock`, and the same lockfile with the same `warm-cache/` gives the same bytes on each builder: one run of the builder image at fixed paths, `mksquashfs` with zstd, and root as the owner of each file. Each entry has the time 0, but a Python source whose `.pyc` file holds a time keeps its time, because Python ignores the `.pyc` file of a source with another time. `scripts/base-catalog/check.sh` mounts the image read-only with a loop device and runs `inflexa-pkg load-check` in `ghcr.io/inflexa-ai/runtime` with the two prefixes at their contract paths. It also replays each workload of `warm/` there.

### Per-project storage layout

Each project environment directory holds immutable generations:

- `gen-<N>/project.toml`: packages requested for that project, and `repairs`, the changes of the recipes that a failed build made necessary. `lock` removes a repair when the lock does not have its package.
- `gen-<N>/project.lock`: full SAT-solved lockfile for that project.
- `gen-<N>/envs/<name>.lock`: optional named per-project environments (Tier 3).
- `gen-<N>/custom-pkgs/<env>/`: private `.conda`, `.tar.bz2`, or wheel archives built or fetched for that project only, in one directory for each environment. It has each archive that the base does not give to this environment, also one that the base has for another environment. It is the only record of what an environment has beside its base, thus a later install reads here which versions it must keep.
- `gen-<N>/attestations.json`: the claims of a person about the licenses that are not clear, when the project has one. Only `plan` writes it: the claims of the active generation, and the given ones. `lock` reads it, because it solves again: a channel can change between the two, and a built archive can need a package that its recipe does not name.
- The active generation is the `gen-<N>` with the highest number. There is no pointer. One atomic rename makes the directory `gen-<N>`, and the content of a generation never changes after it. The rename also refuses the second of two installs from the same generation.
- A caller reads the highest number one time for each start of a sandbox. Active sandboxes on `gen-<N-1>` do not see an install.
- To go back to an older generation, a caller makes a new generation from it.
- Only `--remove` takes a request out of a project, in a new generation. The solver pins the version of a base package, not its archive. Thus, in the environment that a removal names, an install also forgets each archive that has the version of the base, for example the OpenMP build of `libopenblas`. A package that the project built is an exception while a request that stays needs it and no removal names it. Without this rule, the archive stays with no message. `plan` solves all removals of an install first, in one solve. The new requests then start from this result, as from a generation. Thus one install gives the same as an install with the removals and then one with the new requests.
- `.install-<id>/`: one install that is not active. After a crash it can stay, and no later install reads it.

`scripts/project-install.sh` runs an install as containers with one step of `inflexa-pkg install` each. A package of CRAN or Bioconductor comes from a channel when the channel has the same version for the R of the base, and no R package of the base changes for it. Else `plan` writes its recipe. `build` runs the build scripts of the new packages, and `check` runs their load code. Thus the container of `build` has only its recipes and its output, and the container of `check` has no network and cannot write the project. When a build fails, `build` finds the cause in the log. With one clear repair it exits `7`, and the script starts a new round of `plan` and `build` with this repair, in a new `.install-<id>/`, a maximum of three rounds. `build` only gives facts: `plan` and the generator decide what a repair changes. A repair is a value of a closed set, because a build script can forge the result of `build`. The check has two runs in each environment. Before the first run, one table gives the packages that own each module, namespace, and program. A package must load when it is a requested package, a package that we built (in the project, or in the Inflexa channel), or a package of the base. Each other package is a dependency. `Table::main_parts` decides which parts of a package that must load are its main parts: its R namespaces, and each module and program with its name or with the name of a request. When no part has the name of the package, each part is a main part, except a module such as `tests`. Thus a request adds main parts to a package, and makes no part of it a side part. A failure of a main part stops the install. A failure of a dependency or of a side part is a warning. The first run loads the main parts, and the second run loads the other targets. `meme` shows the reason for the side parts: it works, but some of its scripts need a shell that the image does not have. `snakemake` shows the reason for the dependencies: it works, but some of its dependencies do not load alone. In a named environment, a package of the base is a dependency too, also one of the Inflexa channel, unless a request names it, it has the content of a request, or the project built it. The reason is that a request there moves many packages of the base that nobody asked for. The check finds a broken package. It is no security gate, because the code of a package can forge the result of its own check.

### The license of a new package

`inflexa_pkg::licenses` decides alone if a license is clear, for R, conda, and PyPI. An install asks about each archive that the base and the active generation do not have. The rule is small, and what it does not know is not clear:

1. The package states only names of open licenses (`open-licenses.txt`, `license-names.txt`). No archive is read.
2. Else each license file, also a license text in the metadata of a wheel, is, as a whole, the text of one open license, with no more words of a limit than this text has.
3. Else a row of `reviewed-licenses.toml` has the digest of the text, because a review of this repository read it.
4. Else a person must attest the text.

`inflexa-pkg` cannot know who wrote a claim. Thus the caller owns this rule: a harness gives the text to a person, and never lets an agent answer. Only the container of `plan` gets the file of the claims, and this container runs no code of a package.

### A layer on the ready environment of the base

A layer is a directory with only the files that the environment of a project has and `base-env/` (or `base-tools/`) of the base image does not have. `inflexa-pkg materialize --base <base>` makes it, and `inflexa-pkg install layer` makes the same one for `install check`. The kernel shows the two directories as one flat prefix:

- The mount is an `overlay` with `lowerdir=<layer>:<base>/base-env` at `/opt/env`, or with `base-tools` at `/opt/tools`. It has no `upperdir`, thus it is read-only.
- A layer only adds files. If a project changes or removes a package of the base, or if a new file has a path of the base, `materialize` makes the complete environment. The result of `materialize` says which one the prefix is. A named environment is always complete.
- The base of the mount must be the base of the lockfile, with the same SHA-256 of `base.lock`. Do not change a layer while a mount uses it.
- The release of `inflexa-pkg` that made `base-env/` and the one that makes the layer must write the same files for one package. `/manifest.json` of the base is the only proof of this, of the prefix, and of the SHA-256 of `base.lock`. `materialize` takes a base from the release `FILES_SINCE` up to its own release. If a change of `materialize` gives a package other files, set `FILES_SINCE` to the next version. A test fails when these files change, and its message says this. After this release, make a new base image. Until then, and for a base that is newer than its reader, `materialize` makes the complete environment. A binary between such a change and its release has the version of the last release. Thus do not mix it and the last release: each one takes a base of the other one, which has other files.
- The party that has the right to mount makes the mount, and no container gets a new right. On one machine, this is the Docker daemon, through a volume with the options `type=overlay`. On Kubernetes, this is the CSI driver on the node, because Pod Security Standards `restricted` do not let a pod mount. Until a driver does this, the container that starts first makes the complete environment.
- A place without the base image makes `base-env/` one time for each `base.lock`, with `materialize` at the prefix `/opt/env`, and writes `manifest.json` beside it. `scripts/project-install/unpack-base.sh` shows the fields.

`scripts/project-install.sh` checks on a layer first, with `install check --ready <environment>`. Before the code of a package runs, `check` compares the prefix with the lockfile. This check can only pass: after each other result, the script makes the complete environment, and only that check decides.

Links to the folders of `base-env/` cannot replace the overlay: the kernel resolves `..` from the real folder, thus `$ORIGIN/../lib` and a path of `RECORD` leave the prefix.

### Conflict resolution ladder in `inflexa-pkg solve`

- **Tier 1:** Solve with each `base.lock` version pinned first, so compatible additions keep the base intact. If that solve fails, solve with the base versions as preferences, and report each base package that moves (`moved`), with the requirements that forced the move.
- **Tier 2:** If a requested package conflicts with an unused catalog package, drop that unused catalog package, report its name, and solve an ABI-consistent `project.lock`. If the base has R packages, Tier 2 keeps the version of `r-base` and drops at most 20 R packages. A request that needs more stops with a conflict.
- **Tier 3:** Put active packages that conflict into a named lockfile (`envs/<name>.lock`).
- **Tier 4:** If a single-process request is impossible, print the PubGrub conflict chain before download or compile.

A Python package comes from conda or from PyPI, and not from the two. Thus a conda package can replace a wheel of the base. A wheel replaces a conda package only when a PyPI request does not permit the version of the conda package, and when each other package of the environment can use the wheel (`solve/gives_way.rs`). A version that another package requires is a bound of the wheel. The request stops when an R package or a library needs the conda package. After the solves of an environment, `solve` compares the Python packages of the base with the ones of the solution, and `moved` names each new version, also when the source changes. The repodata of conda has no PyPI name, thus `solve` reads the names from `crates/inflexa-pkg/src/solve/conda_names/names.txt` when the lock has none. The name of the conda package counts too. The file has a row for each package of `conda-forge` that gives another Python package than its own name (`pytorch` gives `torch`). `cargo run --locked -p inflexa-catalog -- conda-names` writes it from the data of `prefix-dev/parselmouth`. Run it when the test `the_list_has_the_names_of_the_base` fails after an update of `pixi.lock`.

## Workspace lint policy

Root `Cargo.toml` defines `[workspace.lints]`, and each crate sets `[lints] workspace = true`. CI runs `cargo clippy --locked --workspace --all-targets -- -D warnings`. Each lint below is explicit instead of a broad lint group:

- `unsafe_code = "forbid"`: keeps the workspace in safe Rust and blocks unchecked memory operations.
- `clippy::wildcard_enum_match_arm = "deny"`: makes every enum match exhaustive so a new variant breaks the build until each match handles it.
- `clippy::allow_attributes_without_reason = "deny"`: forces every lint override to state the invariant that makes the exception safe.
- `clippy::unwrap_used = "deny"`: prevents bare panics on absent or error values. Use `expect` with the invariant in its message where a value cannot be absent.
- `clippy::let_underscore_must_use = "deny"`: prevents silent drops of `#[must_use]` results, for example `Result` or write errors.
- `clippy::cast_possible_truncation = "deny"`: blocks silent integer narrowing across 64-bit and 32-bit targets.
- `clippy::cast_sign_loss = "deny"`: blocks silent conversion of negative signed integers into large unsigned values.
- `clippy::cast_possible_wrap = "deny"`: blocks silent wrap of large unsigned integers into negative signed values.

## Language and crate boundaries

- **Rust** owns all code that parses, validates, plans, transforms, or unpacks package-system formats (`pixi.lock`, `project.toml`, `r-sources.toml`, `recipe.yaml`, `repodata.json`, `.conda`, `.tar.bz2`, `.whl`, `conda-meta/`, `*.dist-info/`, ELF, and SBOM) on pinned `rattler*`, `uv-*`, `zip`, and `goblin` crates.
- **`inflexa-pkg`** (the shipped runtime binary) owns the environment lifecycle (`solve`, `fetch`, `materialize`, `load-check`, `elf-audit`, `sbom`, `install`) and the shared cache unpack (`inflexa-pkg extract`).
- **`inflexa-catalog`** (CI and repository tools, never shipped) owns catalog validation (`check-r-sources`, `check-lock`), DAG planning (`dag-plan`), R2 repodata diff and channel probes, archive pre-caching (`prepare-recipes`, `fetch-cache`), the source archives of the packages (`fetch-sources`), and publish-manifest validation (`verify-manifest`).
- **Python** uses the standard library only: no PyYAML (`yaml`) and no `ctypes`. Python is permitted only for standalone ops, CI, or test tools against external APIs or OS and tool output (`compare-ldd.py`, `strict_s3_proxy.py`, `r2_cost_guard.py`, `layer-sizes.py`, `check-links.py`, and `scripts/check-python-imports.py`). CI rejects `yaml` and `ctypes` imports across `.py` files, with two exceptions for `yaml`: `scripts/base-catalog/lock-packages.py` until its migration, and `scripts/acceptance/tests/pyyaml.py`, which tests this library.
- **Bash** is thin process glue only: no format parsing and no graph algorithms.

### Builder cache and reproducibility invariants

- **Builder caches (Rule 3):** A builder cache holds only SHA-256-verified downloaded archives (`conda/`, `pypi/`, `r-sources/`) and the builder image. It never holds extracted trees and, for a run that publishes, never holds build outputs (`built-wheels/` or `built-conda/`). Each branch uses its own cache directory. A dry run can keep its outputs for the next dry run (`build.sh --kept-outputs`), under a key of each input. No build container mounts them, and a run that publishes never reads them.
- **A correction of a public package has a higher build number:** `corrections.toml` gives the number and the reason, and a package without a row has the number 0. `generate --corrections` writes the number into the recipe, and `dag-plan` builds a package only when its recipe has a higher number than the channel. A number never goes down. Only the packages with a row build again. `check-corrections` names the packages that have a copy of the defective code (`LinkingTo`).
- **Published channel as the only output cache:** A rebuild that produces a different `sha256` for an already-published `(name, version, file name)` never overwrites the published object. The run reports a reproducibility finding and uses the published artifact.

## Catalog and lockfile workflow

- `pixi.toml` is the direct human-edited manifest for `conda-forge` packages, isolated `bioconda` command-line tools, and PyPI packages. Contributors run `pixi add`, `pixi update`, and `pixi lock` directly.
- **The packages of our channel in `pixi.toml`:** `inflexa-catalog channel-packages` writes the block at the end of `pixi.toml`, the feature `inflexa` of `default`. The block has each package of `r-lock.json` and `python-recipes/` with one version and with our channel in its row. `conda-forge` has some of these names too, and without the channel in the row it can hide an absent package. The order of a change is: `r-lock.json` or a recipe, the publication, `channel-packages`, then `pixi lock`. Between the first step and the last step, the base keeps the old versions. The job `build` of `base-catalog.yml` stops when the R versions of the block are not the ones of `r-lock.json`.
- **The PyPI names of the conda packages in `pixi.lock`:** they have three sources. `pixi` knows the names of the `conda-forge` packages. A person writes the names of `tbb` and `tcm` into `pixi.toml`, because these libraries have no Python metadata, but the wheels of these names install the same files. The generated block gives the names of our Python packages, and no R package gets a name. Without a name, an environment can have the conda package and the wheel of one project.
- `r-sources.toml` holds the upstream R build inputs for `inflexa-r-recipes` (`bioconductor = "3.24"`, CRAN and Bioconductor package lists, pinned GitHub sources, and pinned git sources).
- Every `[[github]]` entry in `r-sources.toml` carries a 40-character lowercase `commit` SHA. An optional `tag` label lets `inflexa-r-recipes` make sure that `refs/tags/<tag>` resolves to that `commit`. Every `[[git]]` entry uses an allowlisted HTTPS git host (`git.bioconductor.org`) and carries a 40-character lowercase `commit` SHA.
- `r-lock.json` decides each R package that the catalog builds: its version, the SHA-256 of its source, its dependencies, and its published recipe. Only `inflexa-r-recipes lock` writes it, and a row changes only when a person asks for it or when a requirement forces it. `generate --sources` reads no index, no default branch, and no tag. A user install reads the current indexes, but each package of the lock keeps its version.
- A pull request updates `r-sources.toml` and `r-lock.json` together, and `pixi.toml` and `pixi.lock` together. `check-r-sources` makes sure, with no network, that `r-lock.json` is the closure of `r-sources.toml`. CI runs `inflexa-catalog check-r-sources`, `pixi lock --check`, and `inflexa-catalog check-lock` with no post-publish bot commits.
- **Lockfile threat model:** `pixi` generates `pixi.lock`, `pixi lock --check` keeps it aligned with `pixi.toml`, and a maintainer approves each pull request. `pixi.toml` isolates `default` to `conda-forge` and our channel. `inflexa-catalog check-lock` reads `pixi.lock` with `rattler_lock` to ban `r`, `r-*`, `_r-*`, and `bioconductor-*` packages from `tools` across all platforms.
- **Bounded `pixi.lock` URL host allowlist:** `inflexa-catalog check-lock` also inspects the parsed package URLs in `rattler_lock`. Each conda URL must use `https` with `conda.anaconda.org/conda-forge` in `default`, `build`, and `tools`, `packages.inflexa.dev/{noarch,linux-64,linux-aarch64}/<file>.conda` in `default` only, or `conda.anaconda.org/bioconda` in `tools` only. Each PyPI URL must use `https://files.pythonhosted.org/`, or be a `+cpu` wheel of `torch`, `torchvision`, or `torchaudio` below `https://download-r2.pytorch.org/whl/cpu/`. The `index:` of a PyPI record must be the CPU index of PyTorch for these wheels, and `https://pypi.org/simple` for each other one, because `inflexa-pkg solve` gets the package of each user from that index. For the same reason, an environment cannot have a second PyPI index. Each PyPI record must be a wheel: a Python package with no wheel gets a recipe in `python-recipes/`.
- **Accepted check failures:** `check-exceptions.toml` lists each failure of `elf-audit` and `load-check` that we accept in a package of others, with its reason. A package of our channel never has a row. Add a row only after you find the cause of the failure. If an import loads the file of an `elf-audit` row, `load-check` must import it and pass.
- **Incremental DAG CI and R2 publication:** `inflexa-catalog dag-plan` compares generated recipes against live R2 repodata only. `generate --channel` writes no recipe for a published package, and `dag-plan` takes the version and the dependencies of that package from `r-lock.json`. Thus the plan is the same as with all recipes, but a published version keeps its kind (`noarch` or compiled) until its version changes. It plans `noarch` on `linux-64` only, finds cycles, and compares locked R2 records in `pixi.lock`.
  - `scripts/dag-ci/precheck.sh` solves the environments of each planned recipe on both arches before a builder starts. It runs the `rattler-build` of the `provisioner` image wave by wave against predicted outputs, and compiles nothing.
  - The recipes of `python-recipes/` join the generated recipes before `dag-plan`. A recipe names each requirement that `default` takes as a wheel in `run_constraints`, and `inflexa-catalog gate-requirements` gives these wheels of `pixi.lock` to the package gate.
  - `inflexa-catalog lock-channel` makes `pixi.lock` the only source of each package that the runtime holds. The builds, the pre-check, and the package gate put this channel ahead of `conda-forge`.
  - `scripts/dag-ci/build.sh` builds absent recipes in topological waves inside one ephemeral `provisioner` container per recipe. Each container gets a private `/out` and a read-only archive cache. The host indexes intra-DAG outputs through `scripts/index-channel.sh fs` and validates outputs through `inflexa-pkg extract` and `inflexa-catalog`. It reconciles already-published archives without overwrite. `build-arm64` waits for `build-amd64` and does a SHA-256 check of each `noarch` handoff archive before it builds `linux-aarch64`. When the plan has no new `noarch` package, `build-arm64-now` does the same steps without the handoff and without the wait. `needs` is static in GitHub Actions, thus these are two jobs, and one of them is always skipped. For this reason, `publish` names the result of each job that it needs. In a dry run (`--keep-going`), a failed recipe skips only the recipes that need it. Each wave runs, `build-failures.json` lists each failed and skipped recipe, and the build fails at the end. `build-arm64` then skips each recipe that needs a failed or skipped `noarch` recipe of `build-amd64`.
  - `scripts/dag-ci/gate.sh` fetches verified archives through `inflexa-catalog fetch-cache`. It unpacks per-run caches solely through `inflexa-pkg extract`. Then it runs symlink-mode `materialize`, JSON `<= 10%` `#33` copy share, `check-links.py`, `elf-audit`, `load-check`, and `compare-ldd.py` inside offline `runtime`. One run shows the failures of all checks.
  - A full pass of `gate.sh catalog` counts for 30 days for the same inputs, because the packages of a run are not in `pixi.lock`. The hosted job `passed-gates` makes one key for each platform from the digests of the two binaries and from each file of the commit, but not from the lists of the R packages, `openspec/`, and the Markdown files. The gate writes an artifact with this key in its name. `passed-gates` accepts it only from a dispatch of `packages.yml` at a commit of the history of the current commit, with the same input files. When `pixi.lock` names a package that the run builds, the gate always runs in full.
  - `inflexa-catalog check-build-paths` runs in `gate.sh packages` on the packages of the run. It fails when a compiled R object holds a path of the build machine. It has no list of exceptions, and it does not run in a user install.
  - `scripts/dag-ci/publish.sh` runs in `environment: r2-publish` on a fresh hosted runner. It does a check of independent manifest digests through `inflexa-catalog verify-manifest` with zero writes. Then it uploads each source and each package write-once, and writes the index with `scripts/index-channel.sh` and ETag locks at the end of each publication. `rattler-build publish` has no retry, and its next run refuses the packages of a stopped run. Thus `publish.sh` uploads with `curl`, and accepts an object that is there with equal bytes.
  - **The channel has no shards.** With the shards of CEP-16, a client sends one request for each package name, and the solve of the catalog passes the rate limit of the channel (HTTP 429). Without shards, it gets `repodata.json.zst` of each subdir. The one of the complete catalog has less than 50 KB. A client takes `repodata_shards.msgpack.zst` when it is there, and `rattler-index` does not delete an old one. Thus `scripts/index-channel.sh` refuses a channel that has this object, because a client would see no newer package there.
  - **The tested files are the public files.** No build gives the same bytes two times. `promote.yml` publishes the files of a test prefix that passed the acceptance suite, and builds nothing. `scripts/dag-ci/promote.sh` compares them with two sha256 values and with the index of the target, without credentials. Then `publish.sh` writes them, and the store compares each object that is there. The releases use one test prefix, because a new prefix gets a new build of each package.
  - **A take-down deletes the archive before the index.** `rattler-index` makes the index from the bucket. An index without the package, beside an archive that is still there, lasts until the next index run only. `takedowns.toml` is the one list for the block and for the deletion, and the SHA-256 of the files of one target is the approval.
  - **The source is up before the package.** The terms of the GPL and the LGPL ask for the source from the same place as the binary. A hosted job runs `inflexa-catalog fetch-sources` beside the builds. `publish.sh` refuses a package without a source, and writes `<stem>.source.tar.gz` for each package before the first package, because an index run publishes each package of the bucket, also one of a publication that stopped. Thus a run that stops at any point leaves no package without its source.
  - **The bytes of a source are a contract.** After a run that stopped, the next run compares the stored source with its own bytes. Thus `fetch-sources` writes the archive of a commit itself: the bytes of `git archive` change with the version of git, and the bytes of `zlib-rs` change with the size of the parts that it gets.

## Critical traps and invariants

### Merge queue

- `ci.yml`, `dco.yml`, and `version-guard.yml` run on `merge_group`, because the merge queue of `main` waits for each required check. A new required check needs this event too, else no pull request can merge.
- A run in the queue can read the secrets of the repository, also for a pull request of a fork. Thus a workflow with a secret, a write permission, or a self-hosted builder does not get this event.
- `dco` and `version-guard` are about the author of a pull request. They run before the queue, and in the queue their jobs pass without them.

### Public repository hygiene

- `inflexa-ai/inflexa-packages` and `inflexa-ai/inflexa` are public repositories.
- Never commit cloud account IDs, network filesystem IDs, internal bucket names, VPC CIDRs, or private repository internals into public code, workflows, issues, or pull requests.

### R, `rattler-build`, and R2 channel traps

- **The jobs of a build are a flag, not a recipe:** `rattler-build` gives a script a clean environment, thus a `MAKEFLAGS` of the container does not reach `make`. `--parallel-builds 1:<jobs>` gives each script a jobserver in `MAKEFLAGS`. `scripts/dag-ci/build.sh` uses it with a fixed number for the catalog. `install build` finds the number from the machine, and sets `CPU_COUNT` too. Do not put `MAKEFLAGS` into a recipe or into `inflexa-r-recipes`: each package of the catalog builds again.
- **Never pull R packages from `bioconda`:** `bioconda` serves stale Bioconductor and R builds. The generator reads their recipes as data only. Keep `bioconda` isolated in `tools` through `pixi.toml`. Reject `r`, `r-*`, `_r-*`, and `bioconductor-*` packages in `tools` with `inflexa-catalog check-lock`.
- **Conda `r-base` `Makeconf` compiler wrappers:** `conda-forge` `r-base 4.6.2` bakes prefixed compiler names (for example `x86_64-conda-linux-gnu-gcc`) into `lib/R/etc/Makeconf`. Dynamic `provisioner` builds must activate the conda compiler environment (`CC`, `CXX`, `FC`, `CONDA_PREFIX`) so `R CMD INSTALL` finds GCC and `gfortran`.
- **`LinkingTo` is build-time only:** Put R `LinkingTo` packages (`RcppEigen`, `RcppNumerical`, `BH`) into `requirements.host`, never into `requirements.run`.
- **Published recipes are the source of the build facts:** `inflexa-r-recipes` reads the system packages, the build script, and the patches of a compiled package from the recipe that conda-forge or bioconda publishes in `info/recipe/`. The field `published` of `r-lock.json` pins each archive. Do not add a build fact for one package to the code, unless its published recipe cannot give the fact, as for `arrow`, `V8`, and the patches of `override_for`. The R dependencies come from `DESCRIPTION` only.
- **A published recipe of a noarch package does harm:** 24 data packages of bioconda have an empty build and download the data in `post-link.sh`. Never copy a link script, and never use the recipe of a noarch package.
- **An R object can hold a path of the build machine:** A package can compute an object from a folder while it installs, for example `includeCSS(system.file(...))` at the top level. R stores the result in the compressed `R/<Package>.rdb`, where a conda install does not correct the path. `check-build-paths` finds it. Correct it with a patch in `override_for` of `inflexa-r-recipes` that makes the assignment a `delayedAssign`: R then computes the object at its first use. Do not use `sed`: it does nothing, with no error, when the source changes.
- **A small fixed thread stack fails under R on linux-64:** glibc puts the static thread-local storage of the process into each thread stack, and `libopenblas` has 140 KiB of it, which R loads at its start. A library that asks for less than about 164 KiB with `pthread_attr_setstacksize` thus gets `EINVAL` (22) from `pthread_create`, and a load of the package does not show it. `preprocessCore` has a patch for this in `override_for`.
- **`r-arrow` build trap:** `OlinkAnalyze` pulls `arrow` and `duckdb`. The published recipe gives `libarrow`, but its script builds the Apache source tree, thus our recipe does not take the script. Keep `LIBARROW_BUILD=false` and `LIBARROW_BINARY=false` in `inflexa-r-recipes`. When `libarrow` has another major version, `configure` gets its own Arrow C++, and the build does not fail. Without the first variable, it builds the library. Without the second one, it downloads a binary, and a list on the `main` branch of apache/arrow selects the systems.
- **`r-v8` static V8 build trap:** `conda-forge` `libv8` is abandoned at `8.9.83` (`icu 73`) and conflicts with `r-base 4.6.2` (`icu >=78.3`). Do not add `libv8` to `pixi.toml`. `inflexa-r-recipes` gives the static V8 archive as a second source with a pinned SHA-256 checksum, and points `V8_PKG_CFLAGS` and `V8_PKG_LIBS` at it, so `r-v8` has zero runtime `libv8` or `icu` conflict. Do not set `DOWNLOAD_STATIC_LIBV8=1`, as the published recipe does: with it, `configure` downloads the archive with no checksum.
- **R version syntax and GitHub subdirectories:** R versions use `-` (`1.18-4`), which conda normalizes to `_` (`1.18_4`). GitHub entries can specify `subdir` (for example `Danko-Lab/BayesPrism` with `subdir = "BayesPrism"`). Each GitHub entry carries a 40-character `commit` SHA, and when `tag` is set, `inflexa-r-recipes` makes sure that `refs/tags/<tag>` resolves to that `commit`.
- **R load-check DLL cap:** If one `Rscript` process loads hundreds of R namespaces, it hits the DLL cap of R (default 614, maximum 1000) and crashes. Run batches of about 48 packages per `Rscript` process with `R_MAX_NUM_DLLS=1000` and feed package names on stdin (never `-e`, which stops past 10 KB). Call `tryCatch(loadNamespace(p), error = conditionMessage)` without `quietly = TRUE` so exact absent SONAMEs print.
- **R2 concurrent index writes:** Keep conditional ETag controls on in `rattler-index s3`. Never pass `--disable-precondition-checks`, or concurrent `linux-64` and `linux-aarch64` jobs can overwrite `noarch` repodata.

### Materialization, caches, and Chromium traps

- **Cross-mount hardlinks fail with `EXDEV`:** Hardlinks work only inside one filesystem. `inflexa-pkg materialize` must use symlinks from a read-only CSI SquashFS mount into container scratch storage, and hardlinks or reflinks on one local disk. In symlink mode, `materialize` copies each file whose meaning depends on its real path: each program and each script, because `ld.so` gives a program the `$ORIGIN` of its real path (#33), and each script of `ld` (for example `libc.so` of the sysroot), because `ld` puts the sysroot in front of its paths only when its real path is in the sysroot.
- **Numba cache safety and CPU parity:** Never share a writable Numba cache across analyses because `.nbc` files hold executable machine code. Numba skips read-only cache directories after a write probe, thus seed a writable copy per analysis. An entry loads only for a source at the same absolute path (`/opt/env`), with the same content, the same version of Numba, and the same CPU name and features. Each other entry is a silent miss, thus only a replay proves a cache. Pin `NUMBA_CPU_NAME=generic` on each architecture across `provisioner`, `runtime`, and `sandbox`.
- **Chromium for `kaleido`:** `kaleido >= 1.x` ships no browser and drives `BROWSER_PATH` over CDP. Do not repackage Chromium into `/opt/env` or install it in `ghcr.io/inflexa-ai/runtime`. Install official signed Debian `chromium-headless-shell` (or `chromium`) directly in `ghcr.io/inflexa-ai/sandbox` on `amd64` and `arm64`, and set `BROWSER_PATH` there. `import kaleido` passes `load-check` in `runtime` with no browser, and `fig.write_image()` runs in `sandbox` acceptance tests.

### Test fakes

- **A fake must be stricter than the service, never looser.** The fake of the AWS CLI in `scripts/base-catalog/test.sh` gave the stored checksum of an object without `--checksum-mode ENABLED`, where S3 gives none. The first publication on the real bucket would have stopped after the image upload, and that version would have been blocked. When a fake stands in for a service, read the contract of the service, and make the fake refuse what the service refuses.

### Public logs

- **The text of an AWS error names the account, the role, and the bucket.** The logs of this repository are public, and GitHub masks only the complete value of a secret. Thus `scripts/base-catalog/publish.sh` prints the operation and the error code only. The unique id of a role (`AROA...`) is also an internal name, because IAM gives the ARN for it. `aws-actions/configure-aws-credentials` prints this id, also with `mask-aws-account-id`.

### Existing format readers

- **Find the reader by its verb and call it.** Before you write a reader for a format that this repository already reads (`pixi.lock`, `.conda` or `.whl` archive, ELF, or package path), find the reader by its verb and call it. Extend it where it lives, with its tests. Never copy it.

### Acceptance of the published artifacts

- **`scripts/acceptance/run.sh`** takes a channel by its URL and the images of `scripts/project-install/images.sh`, and no output of a commit. `.github/workflows/acceptance.yml` starts it by hand, after a publication of packages, and after a publication of the base catalog image. It is no gate of a pull request.
- **One directory decides what the suite reads.** `--base` gives the mounted base catalog image. Without it, `base.sh` makes a directory with the same layout from the channel. This directory has no PyPI package, thus an absent Python library is a `WAITS` row, and the first line of the summary names the number of them. With `--base`, an absent library fails the run, and the suite only solves the packages of the channel. `base-catalog.yml` gives the image as an artifact with its SHA-256, thus the job that runs the code of all packages has no role.
- **Two pairs of image pins.** The pins of `scripts/dag-ci/common.sh` are an input of each package build, and a change of them builds all packages again. The pins of `scripts/project-install/images.sh` are the images of a user install. Move the two together after each change of `r-lock.json`, because the provisioner has its own copy of this lock, and an install stops when a version in it is not the one of the base. Move the pins of `images.sh` also when an install needs a newer `inflexa-pkg`, and after a change of `check-exceptions.toml`, because the images have a copy of this file for the packages of `pixi.lock`.

### Checks of a built image

`scripts/base-catalog/check.sh` and `scripts/base-catalog/publish.sh` obey four closed rules (card C281):

1. The host touches no path of the image: no read, no write, no docker -v mount, no blocking open. All host-image interaction goes through a container that mounts the image read-only, or through lstat on the host. lstat before each -v (refuse a link or a non-directory), the write probe runs inside the container (or touch -h), never cmp, cat, or realpath of an image path on the host.
2. The special-file check runs first and is fatal: it is the first check of check.sh, and the spec states the order.
3. manifest.json is compared to one literal at every level. The test iterates the cases: any one key missing or renamed, at any depth, fails.
4. publish has two strict phases: read and verify every checksum (a failure writes nothing), then write all. Collect, then act; not a reordering of one loop.

### Cloud runtime and concurrency traps

- **Pod Security Standards `restricted` and gVisor:** Sandboxes and provisioner jobs run under Pod Security Standards `restricted` (non-root `uid 1000`, all Linux capabilities dropped, `seccompProfile: RuntimeDefault`). `hostPath`, OCI `volumes[].image`, and `CAP_NET_ADMIN` do not pass admission. Base delivery uses a read-only CSI volume, and provisioner egress uses an HTTP/CONNECT forward proxy with `HTTP_PROXY` and `HTTPS_PROXY`.
- **Node startup ordering:** If a node runtime installer restarts `containerd` at boot, it kills pods on that node. Gate sandbox scheduling until gVisor, the SquashFS loop mount, and the CSI socket are ready.
- **Do not use `flock` on shared network filesystems:** Serialize concurrent per-project installs through an external transactional coordinator rather than POSIX file locks.
