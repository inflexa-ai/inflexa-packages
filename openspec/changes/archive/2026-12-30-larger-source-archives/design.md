# Design

Issue: #196, `ReactomePA`.

## Decisions

**One limit for one unpacked archive.** `MAX_UNPACKED_BYTES` moves from `archive.rs` to `bounded.rs` of `inflexa-pkg`, and the generator uses it. The number is not larger, because `materialize` refuses a package that unpacks to more than 8 GiB. Thus a larger source only fails later, after a long build.

**A check of the disk before the builds.** A larger source makes a full disk more probable, and a full disk stops the last build after all the others. The check is in `build`, because this step has the folder of the builds. The generator knows the size, thus the size goes through the plan.

**Only a source above 1 GiB starts the check.** Such a source is new with this change. An install without one starts as before, because its disk depends more on the packages of `host` and on the compilers: `STRINGdb` used 1.36 GiB for a source of 4.66 MB. A full disk then stops the build as before, and the project does not change.

**The numbers 3 and 4 come from measurements.** `rattler-build` deletes the work folder after each build. The archive of the source, the unpacked source, and the package stay.
- `ReactomePA` used 8.86 GiB (linux-64) and 8.88 GiB (linux-aarch64) for 1.33 GiB of unpacked source, with about 1.4 GiB for the environments of the build. The rule asks for 9.3 GiB.
- Three sources of 256 MiB that do not compress had peaks of 2013, 2701, and 3586 MiB, and 769, 1537, and 2305 MiB stayed after each build. Thus each one keeps 3 times its size, and one build has about 5 times more at its peak. For three such sources the rule asks for 3328 MiB.

The two are estimates and no law. A source that does not compress can need more than the rule asks for.

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| B1 | The limit of the unpacked size of a source is the limit of an unpacked package, 8 GiB. One constant has it. The size is each byte of the unpacked archive, also after the end marker of the tar. | `MAX_UNPACKED_BYTES` (`bounded.rs`), `scan_tarball` (`fetch.rs`) | `a_source_archive_can_unpack_to_eight_gibibytes`, `the_scan_stops_at_the_expanded_limit` |
| B2 | For an R source, the error names the limit that stopped the run, and what has it: the download, a file of the package such as `DESCRIPTION`, a tar record, the unpacked source, or the source that a patch changes. | `FetchError::TooLarge`, `FetchError::Unpacked`, `FetchError::of_document`, `from_refusal` (`fetch.rs`), `SourceTree::unpack` (`patch.rs`) | `another_failure_gets_one_request`, `a_git_description_over_the_limit_fails_the_run`, `an_archive_document_over_the_limit_fails_the_run`, `a_pax_record_over_the_document_limit_fails_the_run`, `a_source_archive_can_unpack_to_eight_gibibytes`, `a_source_above_one_gibibyte_gets_no_patch` |
| B3 | The limit of the download stays 1 GiB. | `MAX_TARBALL_BYTES` (`fetch.rs`) | no change |
| B4 | When a source unpacks to more than 1 GiB, no build starts with less free disk than one sum: 3 times all sources together plus 4 times the largest one. The error has the two numbers, never two equal ones, and the project does not change. An install without such a source does not read the free disk. | `disk_of_builds`, `refuse_small_disk` (`install/build.rs`) | `scenario_the_disk_is_too_small_for_the_sources`, `only_a_large_source_needs_a_part_of_the_disk`, `the_error_of_a_small_disk_never_has_two_equal_numbers` |
| B5 | A git source has no known size and adds nothing to the sum. Each archive has its size, also one of the CRAN archive, and a report without the size is invalid. | `package_facts` (`generate.rs`), `RecipeFacts` (`install/plan.rs`), `build` | `scenario_the_disk_is_too_small_for_the_sources`, `the_json_report_has_each_package_of_the_closure`, `a_cran_root_absent_from_the_index_comes_from_the_archive`, `a_report_without_the_size_of_a_source_is_invalid` |
| B6 | A source that a patch changes unpacks to at most 1 GiB, because this tree is in memory. Above it, the catalog stops, and an install leaves out the patch or the published recipe with a note. | `MAX_TREE_BYTES` (`patch.rs`) | `a_source_above_one_gibibyte_gets_no_patch` |

**Access.** The size comes from our scan of the archive, not from a field of the archive. `rattler-build` unpacks the same bytes, because the recipe has their sha256.

**Copies.** `unpacked` in `build.json` has the life of the install folder. No later step reads it.

**Concurrency.** Two builds on one machine can both pass the check, and then fill the disk together. The build then fails, and the project does not change.

## Limits

The scan reads the archive to its last byte. Thus an archive with bytes that are not gzip after its end is refused, and before this change it was read. 0 of 2996 random archives of CRAN have such bytes.

The check reads the disk of the build only. The project and the cache can be on another disk.

The step `plan` has its files in memory (`--tmpfs /tmp`): at most 4 downloads of 1 GiB at the same time, as before. When a package has a patch, this step also unpacks the source there, thus rule B6. Before this change, the scan stopped each source above 1 GiB, also one with a patch. Now such a source installs without the patch. Data packages such as `reactome.db` have no patch.

The scan of a source reads the C files for the names of the system libraries, and it runs in the one task of the generator. 8 GiB of zeros take about 2 s. 8 GiB of C files take 2 to 5 minutes, and another download can then stop at its time limit of 90 s and start again. We know of no such package, and the first large ones are data packages.
