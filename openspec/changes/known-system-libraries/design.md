# Design

## Context

- `rules.json` has the rules of `rstudio/r-system-requirements`. `COUNTERPARTS` had a package for a part of them. `install` refuses a compiled package with a rule that has no package.
- r-universe records the libraries that each CRAN binary links. Nobody states the terms of this data (looked at on 2026-12-28). Thus no copy and no part of it is in the repository.
- `r-base` of conda-forge brings `gsl`, `libcurl`, `bzip2`, `cairo`, and `icu` into `host` and into the project. Thus a package that uses one of them and does not declare it works, when `host` and the project have the same version.
- The trial of the present product had 42 CRAN packages. On linux-aarch64, 8 packages failed for `r-rcppgsl`, 5 for a header, and 1 for a rule without a package.

## Goals / Non-Goals

**Goals:** a package that uses a system library builds and loads at the first try.

**Non-Goals:** the packages that link GSL through `r-rcppgsl` (the next change corrects `plan`), CUDA, the second try after a failure (#143), a build environment with all libraries, the includes of a git source.

## Decisions

### 1. The source says which library a package uses, not a list of package names

One table goes from a header to its library. A list of package names needs a source for the names, and it is old at the next release of a package. The includes come from the version that builds. On the first 926 compiled CRAN archives of the alphabet, 14 packages get a library more. Some of them have the include in optional code. Their cost is one library in `host`, and in the project too when the library has no `run_exports`. An include in a comment has the same cost. Such an include must not stop an install, thus the table has no library that conda-forge has for one platform only (`quantlib`).

The scan reads `src` only. Of the 926 archives, only `dicomtk` includes a header of the table in `inst/include` alone, in its own copy of DCMTK.

### 2. A header that the archive has does not count

Many packages have a copy of their library. The rule compares paths, thus it reads no include folder of a `Makevars`. One file of the folder of a library is sufficient: a copy of OpenSSL makes `openssl/opensslconf.h` during the build. The cost is a package with its own file in a folder with the name of a library. It gets nothing more than before this change. When a package has a copy and also uses the one of the system, it gets no library, as before this change.

The scan is for the packages that a user requests. The catalog builds and loads its own ones before it publishes them. With the scan, one recipe of the catalog changes: `xgboost` has includes of curl and OpenSSL in optional code.

### 3. A library comes with the `.pc` files that its own one names

conda-forge puts the `.pc` file of some libraries into a package that nothing depends on, for example `expat` beside `libexpat`. `pkg-config` stops at the first file that is absent, thus `cairo.pc` alone is of no use. The table has the packages for each library, from a run of `pkg-config` on each `.pc` file of each counterpart on the two platforms.

## Risks / Trade-offs

- [An include in optional code adds a library that `configure` then uses] → its `run_exports` bring it into the project.
- [A header of another library has the same name] → the table has the start of the name with its folder where one exists, for example `gsl/gsl_`. `gsl/gsl` is a library of Microsoft.

## Results

- Refused packages of CRAN, from a model of the rules on the index of 2026-12-28 (26206 packages): 67 before, 19 after. 11 need CUDA. `gibasa` and `RcppMeCab` need `libmecab`, `roxigraph` and `sacRebleu` need `libclang`, `adimpro` needs `dcraw`, `bamm` needs `latex` and `swftools`, `redland` needs `redland`, and `Rsymphony` needs `coinor-symphony`. `NO_COUNTERPART` has each reason.
- The libraries of the issue: each one has a package or a reason in `sysreqs.rs`. Their list is data of r-universe, thus it is not here. The issue takes out the runtimes of the compiler and BLAS. TBB has no rule, because the R package `RcppParallel` brings it.
- The trials on the two platforms: each package that failed for a library of the table installs. The packages with `LinkingTo: RcppGSL` also fail without a change of `plan`: `BayesChange`, `catSurv`, `fingerPro`, `frailtyMMpen`, `mmpca`, `mvabund`, `Rsubbotools`, and `shrinkTVP`. These fail for another cause: `Rhpc` (the libraries of R itself), `raylibr` (extensions of X11), `rlibkriging` (its own script), `rayrender` and `surveyvoi` (the license of a package that they need), `forensim` (an endless loop in `tcltk2`), and on linux-aarch64 `OpenCL` (its code) and `RQuantLib` (no `quantlib`).

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| S1 | Each vendored rule has a counterpart or a reason, and not the two | `COUNTERPARTS`, `NO_COUNTERPART` in `sysreqs.rs` | `each_rule_has_a_package_or_a_reason` | |
| S2 | A library in `host` alone brings itself into `run`, also one that gives only a `.pc` file | `lib()` and `pc` in `sysreqs.rs`, `run_exports.json` | `each_library_in_host_alone_has_run_exports_in_each_build`, and the live test of the record | T2 |
| S12 | `pkg-config` finds each `.pc` file that the one of a counterpart names | `with_pc` in `sysreqs.rs` | `a_library_comes_with_the_pc_files_that_its_own_one_names`, and a run of `pkg-config` for each counterpart on the two platforms | |
| S3 | Each library of the table of headers has a counterpart | `HEADERS` in `includes.rs` | `each_rule_has_a_package_or_a_reason` | |
| S4 | An include of `src` adds its library, and the report names it | `Includes::read` in `includes.rs`, `add_libraries` in `sysreqs.rs` | `a_library_that_only_an_include_names_is_in_host` | |
| S5 | A C or C++ file with the name of a header, or in its folder, adds nothing. Another file does not count | `is_in` and `Includes::libraries` in `includes.rs` | `a_header_that_the_archive_has_gives_no_library`, `a_file_that_is_no_header_does_not_hide_a_library` | C5, K7 |
| S6 | The source does not decide the memory or the time: 4 MiB of each file, 1 GiB of the archive, and only names of the table. The scan reads 27 MiB in a second, thus 1 GiB takes about 40 seconds | `MAX_SCANNED_BYTES` in `includes.rs`, `expanded` in `fetch.rs` | `the_scan_stops_at_the_expanded_limit`, `the_scan_reads_only_the_start_of_a_file` | K12, T3 |
| S7 | A package with a published recipe or a row of the lock takes nothing of the scan | the condition of `add_libraries` in `generate.rs` | `an_ad_hoc_package_takes_the_newest_published_recipe`, `a_new_row_pins_the_newest_published_recipe`. A comparison of all recipes of the catalog, before and after | |
| S15 | No header of the table adds a library that an R package gives through `LinkingTo` in its own copy. `htslib/` of `Rhtslib` adds `liblzma`, which that copy needs from the system | the comment of `HEADERS` | none: a person reads it | K4, T7 |
| S16 | conda-forge has each library of the table of headers on the two platforms | `HEADERS` in `includes.rs`, `ABSENT_IN` in `sysreqs.rs` | `each_library_of_an_include_exists_on_each_platform` | C4, C8 |

### Copies

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `run_exports.json` | subdir and package | the live test | a review of its diff | until the next run of the live test. A solve can take a newer package |
| `HEADERS` | rule | a person, from the file lists of conda-forge | none | a header that moved gives no library, as before this change |
| `pc` of `COUNTERPARTS` | rule | a person, from a run of `pkg-config` on each `.pc` file | none | when conda-forge divides a package, `pkg-config` stops, as before this change |

### Concurrency

The scan has no state that two packages share.

## Open Questions

None.
