# Design: Ship proven Numba and Matplotlib caches in the base catalog

## Context

Facts of Numba 0.68.1 (`numba/core/caching.py`) and Matplotlib 3.11.2, read in the code and measured with the packages of `pixi.lock` on arm64:

- The directory of an entry is the SHA-1 of the absolute directory of its source file. Thus an entry loads only for a source below `/opt/env`.
- The index of a function holds the version of Numba and the SHA-256 of the source file. An index that does not match counts as empty, with no message. The time of the source is not in the key, thus the time 0 of the image does no harm.
- The key of an entry holds the signature, the CPU name, and the CPU features. Without `NUMBA_CPU_NAME`, these are the values of the host. With `generic`, the features are empty.
- Numba uses a cache directory only when it can write to it. Thus a consumer needs a writable copy.
- Numba writes `hex(id(...))` into the names of the generated functions. Two compilations gave 64 of 98 entries with other bytes, also with `PYTHONHASHSEED=0`.
- `matplotlib` writes `fontlist-v<version>.json` into `MPLCONFIGDIR`. It asks `fc-list` on the PATH for the fonts of `/opt/env/fonts`.
- Some kernels of `scanpy` and `fast_array_utils` have a type that Python makes at each import. No run can load them.
- `pynndescent` uses other kernels when the PCA matrix has more than 1 MiB (5,243 cells at 50 components), and the rank kernel of `scanpy` gets another type above 10,000,000 values. A workload of 600 cells prepares neither. Thus `warm/scanpy.py` runs one analysis below the two limits and one above them.

The final scripts of `warm/` on hosted runners (4 CPUs), in the order of the build. "First run" is the run of `prepare` that fills the caches, and "replay" is the run of `check.sh`:

| Workload | First run, amd64 / arm64 | Replay, amd64 / arm64 | Recorded entries |
| --- | --- | --- | --- |
| `matplotlib` | 2 s / 3 s | 2 s / 3 s | 1 (the font list) |
| `pertpy` (before `scanpy`) | 9 s / 11 s | 8 s / 9 s | 3 |
| `scanpy` (after `pertpy`) | 107 s / 138 s | 19 s / 24 s | 95 |
| `scvi-tools` (another lockfile) | 12 s / 13 s | 13 s / 14 s | 0 (no Numba) |

Each replay had 0 entries that compiled again and 0 that did not load. An analysis of 30,000 cells on these caches compiled only two kernels, and no run can load them. The caches have 11 MB.

## Decisions

1. **The caches are in the image, and `build.sh` makes them.** `ARCHITECTURE.md` gives the paths `/warm-cache/numba-cache/` and `/warm-cache/matplotlib_config/`. `build.sh` has the catalog at `/opt/env` already. The builder image is `FROM runtime`, thus it has the same environment. `provisioner` adds only compilers that no workload uses.
2. **One program, two modes.** `scripts/base-catalog/warm-cache.py prepare` runs each workload one time to fill the caches, and then replays each one. The entries that load and do not compile again are the record. `replay` does the same replay and compares it with the record. Thus the record and the check have one definition of "loaded". The image also keeps the entries that the workloads compile and do not load again, mostly kernels inside another kernel: another call of a user can load them, and Numba ignores an entry that does not match.
3. **Each replay gets a new copy of the caches.** An entry that one workload writes cannot hide a miss of the next one.
4. **`warm/` is beside the lockfile.** `build.sh` and `check.sh` mount this directory already, thus they need no new option. A script runs when its package is installed in `/opt/env`; the program prints each script that it does not run.
5. **`--warm-cache-from <image>`.** The second build of the workflow takes the caches of the first one. The comparison then proves each other byte, and the compilation runs one time. A person can also build a published version again from its image.
   Consequence: a second dispatch at the same commit makes an image with other bytes, and `publish.sh` refuses it when the first image is in the bucket. Nothing is overwritten. After a publication that stopped in the middle, run the failed `publish` job of the same run again: it has the same images for one day (`retention-days: 1`). After that day, publish a new commit.
6. **`NUMBA_CPU_NAME=generic` on each architecture**, in the `runtime` image (card C454). The cost: Numba code on `amd64` uses SSE2 and not AVX2. Measured with a warm cache on an AMD EPYC 7763 and 30,000 cells x 3,000 genes: 18.4 s against 18.1 s with the CPU of the host, and 2 % in the slowest step (`umap`). `prepare` refuses to run without this value.
7. **The PATH of a workload.** The containers of `build.sh` and `check.sh` keep the PATH of the stage. `warm-cache.py` puts `/opt/env/bin` first only for the process of a workload, in the two modes, as in a sandbox. Thus `matplotlib` finds the `fc-list` of the catalog when it makes the font list.
8. **The proof on arm64 before #48.** A lockfile with the packages of the workloads at the versions of `pixi.lock`, and no source archive. The builders prove the full `pixi.lock` after #48.

Not selected:

- A normalization of the addresses in the entries: it changes compiled code after the compiler.
- `setarch -R` for stable addresses: docker refuses the call in its default seccomp profile, and the threads also change the order of the allocations.
- A separate archive: `publish.sh`, the hydration, and each consumer would get one more object for 11 MB.

## How a sandbox uses the caches (not in this change)

At the start of an analysis, copy `/warm-cache/numba-cache` and `/warm-cache/matplotlib_config` to a writable directory of that analysis, and set `NUMBA_CACHE_DIR` and `MPLCONFIGDIR` to the copies. Do not share a copy between analyses, because an entry is machine code. `NUMBA_CPU_NAME` comes from the `runtime` image. A project that changes a package misses only the entries of the changed source files.

## Responsibility Map

| Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- |
| C1. The entries are for sources below `/opt/env`, with the interpreter of the catalog. | `build.sh`: `warm-cache.py` runs before `/opt/env` moves to `base-env` | the replay on the fixture | |
| C2. The entries are for the CPU `generic`, and the `runtime` image has the same value on each architecture. | `images/Dockerfile`; `warm-cache.py prepare` refuses another value | `check-runtime.sh`; a case without the variable | |
| C3. The record holds the SHA-256 of each script and only entries that a replay loads and does not compile again. | `warm-cache.py prepare` | the replay on the fixture; a kernel that no run can load is not in the record; a warning on the line of an entry | K1 |
| C4. Each script of `warm/` whose package is installed has a row in the record, and no other row exists. | `warm-cache.py replay`; a directory without a workload stops the two modes | a record without a row; a script with other bytes; an empty `warm/` | K3 |
| C5. A recorded entry that does not load or that compiles again fails the check, and the message names it. | `warm-cache.py replay` | an image without one entry; an image with a damaged index; a record with an entry that no run loads | K1, K2 |
| C6. A workload that compiled entries and can load none of them stops the build. A cache directory with files and no recorded entry also does. | `warm-cache.py prepare` | a unit case for each | |
| C7. The replay runs in `runtime` with no network, as uid 1000, on a writable copy, with the image read-only. | `check.sh` | the same case as C5, through `check.sh` | |
| C8. The workloads change no byte of `base-env/`. | `build.sh`: uid 1000 cannot write to `/opt/env` | the byte comparison with `--warm-cache-from`, which runs no workload | |
| C9. Two builds with the same inputs and the same caches give the same bytes. | `build.sh --warm-cache-from`, step "Build the image two times" | the determinism case of `test.sh` | |
| C10. `manifest.json` names the record and its SHA-256, and its shape stays one literal (card C281, rule 3). | `build.sh`, `check_manifest` | the cases of the missing and renamed keys; a record with other bytes | |
| C11. The host opens no path of the caches (card C281, rule 1). | `check.sh`: `lstat` of `warm-cache` with the other bind sources | an image whose `warm-cache` is a link | |
| C12. The font list has the fonts of `/opt/env/fonts`. | `warm-cache.py`: the PATH of a workload | `warm/matplotlib.py` stops when the list has no font of the catalog | K4, W4, F7 |
| C13. A second dispatch at one commit overwrites no published image. | `publish.sh`, phase 1 | the existing case of an object with other bytes | C2 |
| C14. No link is below `warm-cache/`, and this check comes before each read of the image. | `check_modes` | a link in place of `record.json` | F2 |

### Copies

| Copy | Key | Writer | Invalid when | Maximum age |
| --- | --- | --- | --- | --- |
| `warm-cache/` of the image | source directory, source SHA-256, Numba version, signature, CPU | `build.sh` | a package of the lockfile changes; the image is then a new version | the life of the image |
| the writable copy of a replay | none | `warm-cache.py` | the replay ends | one replay |

### Concurrency

| Pair | Result |
| --- | --- |
| two workloads of one build | they run one after the other |
| two replays of one image | the image is read-only, and each replay has its own copy |

## Questions for the user

None. The user decided `generic` on each architecture (card C454).
