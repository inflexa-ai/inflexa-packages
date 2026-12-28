# Design

## Context

Measured in the base image of run 52350025900, in the pinned `runtime` image, as uid 1000:

| | linux-64 | linux-aarch64 |
| --- | --- | --- |
| Stack that the library asks for (`PTHREAD_STACK_MIN` + 1 page) | 20480 | 135168 |
| Smallest stack of glibc in the R process | 168320 | the call works |
| Static thread-local storage of `libopenblas` | 143360 | 61440 |

- With a changed size and nothing else, 131072 bytes fail on linux-64, and 1048576 bytes work.
- `configure` has a test for the smallest stack of glibc. The test does not compile, because `RTLD_DEFAULT` needs `_GNU_SOURCE`.
- The package of bioconda stops in the same way with R 4.5.3 and the OpenBLAS of conda-forge.

## Decisions

### 1. Drop the size

The patch deletes each call of `pthread_attr_setstacksize`. A thread then gets the default stack of the system.

| Candidate | `normalize.quantiles` and its variants, `rma.background.correct`, and three summaries on the two platforms | 500000 x 40 with 4 threads, linux-64 |
| --- | --- | --- |
| Drop the size | work | 2.3 s |
| No threads | work | 6.8 s, `R_THREADS` has no effect |
| Correct the test of `configure` | work | 2.4 s, and the package calls a private symbol of glibc |

The results of the three differ by 4.1e-16 at most, relative. `subColSummarizeMedianpolish` was not in this comparison, and it differs: see decision 4.

### 2. A patch has its own name and effect

The file `threads.patch` has the changes of `preprocessCore`. The file name `compute-at-first-use.patch` and the text of its report are about objects with a build path. Both are false for this patch. The other patches keep their name, because a new name changes their recipes.

### 3. A test calls each function

A load of the package shows nothing. The new test calls each function that starts a thread, with 1 and 4 threads, and compares the result with values that base R computes. The values of `rma.background.correct` and `subrcModelPLM` come from a measurement of the build without threads, equal on the two platforms.

A check must also fail for a wrong function. The test ran with each summary in the place of each other one, with the two models exchanged, and with calls that ignore `subset`, the target, or the groups. Each substitution made only the checks of its function fail.

### 4. The threads of the median polish run the correct function

`R_subColSummarize_medianpolish` starts its threads with `subColSummarize_median_group`, and `subColSummarize_medianpolish_group` has no caller. Thus `subColSummarizeMedianpolish` gives the medians, with no error. On linux-64 the small stack hid this fault, and a patch for the stack alone shows it to the user. On linux-aarch64 the public package has it today, measured with the new test. The other thread starts run the same function as their branch without threads.

A user who compares with upstream gets other numbers from this one function. The patch keeps to the documentation of the function and to its branch without threads.

### 5. No other library of the base has the fault

Each program and library of the base that calls `pthread_attr_setstacksize` was read in its machine code on linux-64, and the complete acceptance suite ran with a log of each size.

- A fixed size above the minimum: the copies of `htslib` (3 MiB), `lz4`, SVT-AV1, and `libarrow_s3` (1 MiB), `affyio` (272 KiB), and `libaom` (256 KiB). `affyio` read four CEL files with 1 and 4 threads.
- `plink2` asks for 128 KiB and links OpenBLAS. Its first `pthread_create` fails, then it tries again with the default stack, and each thread starts.
- The others compute the size, or take it from their caller. In the suite, none of them asked for less than the minimum.

A package that a user adds can have the same fault, and `load-check` does not show it. `ARCHITECTURE.md` names the trap.

### 6. Only `preprocessCore` builds again

`affy` is the only package of the catalog with `preprocessCore` in `LinkingTo`. It compiles only the stubs, and each function of the stubs finds its function in the installed `preprocessCore` at run time (`R_GetCCallable`). Thus `affy` has no copy of the defect. Measured with the package of the real build, on the two platforms: the C code of RMA in the public `affy` gives the same values as `rma.background.correct`, `normalize.quantiles`, and `subColSummarizeMedianpolishLog` in sequence. With the public `preprocessCore`, it stops on linux-64.

## Rules

| Rule | Where | Test |
| --- | --- | --- |
| T1. No function of `preprocessCore` asks for a fixed stack | `sysreqs/preprocesscore.patch` | `scripts/acceptance/tests/preprocessCore.R` calls each one, and `WGCNA.R` is a real caller |
| T2. The patch applies to the version of the catalog, or the run fails and names it | `patch_refusal` in `generate.rs` | `a_refused_patch_of_preprocess_core_names_its_own_file_and_effect` |
| T3. A user who gets a package without its patch reads the effect of that patch | `Patch::without` in `sysreqs.rs` | the same test, and `an_ad_hoc_package_takes_the_patch_when_it_applies_and_else_tells_that_it_is_absent` |
| T4. The recipes of the other patched packages do not change | `at_first_use` in `sysreqs.rs` | the tests of `compute-at-first-use.patch` in `tests/published.rs` |
| T5. A function gives the same result with threads as without them. Each check fails when the call runs another function or ignores an argument | `sysreqs/preprocesscore.patch` | `preprocessCore.R` compares each function with known values, for 1 and 4 threads |
| T6. The corrected package passes the two tests before it is public | task 1.5 | `preprocessCore.R` and `WGCNA.R` on the package that `build.sh` makes and `gate.sh packages` accepts (run 52405010871, GitHub-hosted runners) |
| T7. The catalog builds the correction, although this version is public | the row in `corrections.toml`, and `--corrections` in `packages.yml` | `check-corrections` compares the row with the catalog, and `a_correction_builds_only_its_package_beside_the_published_one` has each case. Before the publication, `generate` and `dag-plan` on the production channel plan `r-preprocesscore` only, with the build number 1 |
