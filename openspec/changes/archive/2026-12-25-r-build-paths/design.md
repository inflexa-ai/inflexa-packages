# Design

## Context

Issue #85. Each number comes from the local channel (744 archives, `linux-aarch64` and `noarch`, 2026-12-23), unless the text says something else.

- One cause for the four packages: the package computes an object while it installs, and R stores the result.
- R has a mechanism for this. `delayedAssign` stores the expression, and R computes it at the first use, in the running session.
- `tools:::makeLazyLoadDB` treats two records in a special way (`set.install.dir`), because they hold the install path: the `path` of the namespace record, and the `filename` of a source file. The loader of a package filters the first one out (`nspackloader.R`). The second one is a name for display. Its text has `#line 1 "<path>"` for each file.
- Without these two records, only the four packages of the issue have a path of the build in `R/` and `data/`. `r-vctrs`, `r-futile.logger`, and `r-lambda.r` have it in source file records only.

| Package | Object | Path | Effect |
| --- | --- | --- | --- |
| `r-azimuth` 0.5.1 | `AzimuthUI` | folder of `shinydashboard` | the page does not start |
| `r-rcppparallel` 6.2.2 | `TBB_LIB`, `TBB_INC` | `lib`, `include` | the flags name an absent folder |
| `r-infercnv` 1.30.0 | `pargs` | `bin/python3.12` | none seen: the only use is a comment. The parser itself has an error of the source: `add_argument` gets a vector, and Python refuses it, also outside of the package |
| `r-processx` 3.10.0 | `client`, the bytes of `client.so` | library search path | the loader searches absent folders |

Other paths, not reported:

- `/home/conda/feedstock_root/.../r-base-split_*` in 140 packages: the conda-forge machine that built `r-base`. It is not a path of our build.
- `r-mrgsolve`: the prototype of its model class holds the temporary folder of the build. `mread()` replaces the value, and each install of the package has it, also the one of CRAN.

## Goals / Non-Goals

**Goals:** no object of our channel that needs a path of the build, a check that finds the next one, and one rule for the one cause.

**Non-Goals:** the goals that the proposal puts out of scope, and a search for such an object in the source text of a package.

## Decisions

### 1. The check is Rust, in `inflexa-catalog`

`ARCHITECTURE.md` permits no reader of a package format in Python or bash. The check reads the packages that `inflexa-pkg extract` unpacked in the gate, thus no archive is unpacked a second time. It reads only the packages that the run built.

It parses the serialized form of R only for the index and for objects of 1 MiB or less. Each other record is a stream of bytes, in blocks of 1 MiB with an overlap of 4096 bytes, the longest path of Linux. The largest record has 535 MB.

*Alternative:* `R` in the runtime image reads the bytes. Base R decompresses a record with zlib through `memDecompress`, but it has no reader for its raw LZMA2 form outside of `lazyLoadDBfetch` (129 records of the channel). `lazyLoadDBfetch` makes the object, thus it needs the memory of the complete object.

### 2. The two records are known by structure

The namespace record is the one that the variable `.__NAMESPACE__.` names. No other record of the channel refers to it. A source file record has a divided key (`eagerKey`, `lazyKeys`) in the index, which `makeLazyLoadDB` writes for a source file only, or the class `srcfile`. The class counts only for an environment record.

One loop reads each record to its end, also these two. "Left out" only decides if a path is reported (`Index::is_left_out`). A record that the check cannot read makes the database one error without findings: the package is damaged, somebody must build it again, and the next run then reports its findings.

*Alternative:* collect the errors, and report the findings of the other records. With a damaged namespace record, the check does not know which environment to leave out, and reports a false finding.

### 3. The path to search comes from the package

`build_dir` of `rendered_recipe.yaml`, up to `/rattler-build_`. A package can also hold the path of the build of a dependency, thus the name after it does not count. A build tool that names its folder in another way makes the check fail, and not pass.

### 4. A `delayedAssign` patch, in the table of overrides

The generator has the names of the packages, the check has none. A new finding needs one more patch, thus the check has no list of exceptions, and its error says so.

*Alternative:* change the text with `sed` in the build script. It does nothing, with no error, when the source changes.

*Alternative:* a general rule in the generator that finds such an object. The source text does not show which call returns a folder.

`TBB_LIB` and `TBB_INC` are the folders of the environment only when `libtbb.so` and `include/tbb` are there, and else `""`. In the catalog, the published recipe gives the TBB of conda-forge to `RcppParallel`. A user build without the published recipe makes its own TBB. It gets `""` only when no other package put `libtbb.so` and `include/tbb` into the environment, and else the folders of that other TBB.

### 5. A user is never stopped by our patch

A person who asks for another version or commit cannot correct a patch. An archive is tested before the build. A git tree is not read by the generator, thus an ad hoc git source never gets the patch, also at the commit of the catalog. The report has a note for the two cases, and `install plan` prints the report. For the catalog, the run or the build stops, because a maintainer can correct the patch.

### 6. `lzma-rust2` and `bzip2`

R writes some records with LZMA2, and the workspace had no reader for it. `lzma-rust2` is Rust only, without C code, under Apache-2.0.

No record of the channel has bzip2, but a package can select it (`LazyDataCompression: bzip2`), and an error would then stop the gate for a correct package. `bzip2` was in `Cargo.lock` before, thus it is a new direct dependency and no new code in the build.

## Risks / Trade-offs

- `linux-64` is not scanned before the dry run.
- A path in an attribute of a source file record, or a copy of a path in another encoding, is not found.
- The check does not read `extdata` of a package, or a compiled cache of another tool.
- R reads a compressed record up to the end of its stream. The check does not report bytes of the record after that end.

## Responsibility map

`cat` is `crates/inflexa-catalog/src/build_paths.rs`, its tests are in `crates/inflexa-catalog/tests/build_paths.rs`. `rec` is `crates/inflexa-r-recipes`, its tests are in `tests/published.rs`. `gate` is `scripts/dag-ci/test.sh`.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| B1 | Each row gives the package folder that `extract` makes. Each `.rdb` and `.rdx` in `R/` and `data/` of each R library folder of it is read. `help/` is not | `cat`: `check_build_paths`, `databases` | `each_object_that_an_install_computed_from_a_folder_of_the_build_is_found`, `a_build_with_the_name_of_an_archive_has_its_own_folder`, `a_file_next_to_the_r_packages_is_no_package` | C5, K11, K16 |
| B2 | A path in the record of `.__NAMESPACE__.` is not reported, and the same path in another record is | `cat`: `Index::namespace`, `Index::is_left_out` | `each_object_that_an_install_computed_from_a_folder_of_the_build_is_found` | K10 |
| B3 | A path in a source file record is not reported, and the same path in another object of the package is | `cat`: `Index::read` (`is_divided`), `Index::is_left_out` | the same test, `an_object_that_r_computes_at_its_first_use_passes`, `an_object_with_the_class_of_a_source_file_is_reported` | C2, T5, K10 |
| B4 | The path to search comes from `build_dir` of the package. An absent or other form fails | `cat`: `build_root` | `a_package_that_does_not_tell_its_build_folder_fails` | T3 |
| B5 | Each record is read to its end, also one that is left out. zlib, bzip2, LZMA2, and no compression are read. Data that the check cannot read is an error with the package and the file, and its database gives no findings | `cat`: `check_database`, `entries`, `open_regular`, `Index::read`, `Index::open`, `Index::scan`, `parse` | `a_damaged_record_that_the_check_leaves_out_fails`, `a_file_that_the_check_cannot_read_fails`, `a_record_that_r_did_not_compress_with_zlib_is_read`, `half_a_pair_a_link_and_a_bad_index_fail`, `a_package_that_the_cache_does_not_have_fails` | audit W1, W3, C1, C4, C6, C7, T4, K1, K5, K13, K15 |
| B6 | The check holds no record as a whole. A path on the border of two blocks is found one time. The index and the depth of an object have a limit | `cat`: `Index::scan`, `MAX_INDEX_BYTES`, `MAX_DEPTH` | `a_path_is_found_at_each_position_around_the_end_of_a_block`, `half_a_pair_a_link_and_a_bad_index_fail` | audit W2, C3 |
| B7 | One run reports the findings of each database that the check can read, with the package, the file, the object, and the path, and with what to do. The variables of an environment come from references | `cat`: `check_build_paths`, `described`, `Index::holders` | `one_run_shows_the_findings_of_all_packages`, `a_finding_names_the_variable_that_leads_to_the_environment_through_other_ones` | C8, K10 |
| B8 | `gate.sh packages` runs the check after `check-links`, and goes on after its failure | `scripts/dag-ci/gate.sh`: `record_check build-paths` | `gate`: the package `r-fixture` |  |
| B9 | The check has no row parser, reader of `info/`, or escape of its own: `parse_archive_entry`, `read_conda_info_file_bounded`, `sanitize_single_line` | `cat`: `check_build_paths`, `build_root` | `a_row_without_the_name_of_an_archive_is_refused`, `a_package_that_does_not_tell_its_build_folder_fails`, `a_name_of_a_package_cannot_start_a_line_of_the_log` | T1, T2, K17, K18, K19 |
| P1 | The patch of an override comes after the published patches, and its file is in the recipe directory | `rec/src/generate.rs`: `generate_package` | `the_patch_of_an_override_comes_after_the_published_patches`, `the_patch_of_an_override_applies_to_the_result_of_the_published_patches`, `a_git_source_takes_the_patch_at_the_commit_of_the_catalog_only` | T6, K2, K6, K21 |
| P2 | A patch that does not apply never gives a package of the catalog. For an archive, the run of the generator stops. For a git source (`Azimuth`), the generator does not read the tree, and `rattler-build` stops the build of the package | `rec/src/generate.rs`: `patch_refusal`, `applies`. For a git source: `rattler-build` | `a_patch_of_an_override_that_does_not_apply_fails_a_run_of_the_catalog`, `a_published_file_with_the_name_of_the_patch_of_an_override_is_refused`. The stop of a git source has no test in the repo. A probe with `rattler-build` 0.81.0 of the `provisioner` image showed it: exit 1, `Patch application error` | audit W5, K7, K8 |
| P3 | A user gets the package without the patch and with a note, when the patch does not apply or the source is a git commit | `rec/src/generate.rs`: `patch_refusal` | `an_ad_hoc_package_takes_the_patch_when_it_applies_and_else_tells_that_it_is_absent`, `a_git_source_takes_the_patch_at_the_commit_of_the_catalog_only` |  |
| P4 | Each patched object is right in the installed package | the four patch files | a build of the four packages on `linux-aarch64`, `gate.sh packages` on them, and the use of each object next to the old package: the page of `r-azimuth` gives 200 and not 500, and `TBB_LIB` and `TBB_INC` name folders that exist |  |
| P5 | No other recipe changes | `rec/src/sysreqs.rs`: `override_for` | a comparison of the recipes of the full lock before and after: 747 recipes, and only the four differ | T7, K3 |

### Access

The check reads files that the gate unpacked, with the rights of the runner. It opens only regular files, and refuses a link in the place of a file. `inflexa-pkg extract` made the folders and refuses a link that leaves its package. It writes only its output and runs no code of a package.

### Copies

None. The path to search comes from each package at each run.

### Concurrency

At most 4 threads read the packages. They share only the number of the next package, and each result has its own place. The memory of a thread is the index (8 MiB at most, and about 14 times this size when it is parsed), one block, one LZMA2 dictionary, and one object of 1 MiB at most. After a finding, it also holds the names of the environments of the index and of the records that refer to them. Measured: 239 MB for the full channel.

### Questions for the user

None. Linus answered the four questions of the first map.
