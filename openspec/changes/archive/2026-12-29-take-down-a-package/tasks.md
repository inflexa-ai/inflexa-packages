# Tasks

- [x] 1.1 The seven packages leave the catalog, with the ones that only they needed. kernlab, MCMCpack, fitdistrplus, mixtools, and coin become roots.
- [x] 1.2 infercnvpy in place of infercnv: `scripts/acceptance/tests/infercnvpy.py`.
- [x] 2.1 `takedowns.toml`, `check-takedowns`, and the check in `verify-manifest`: `no_part_of_the_catalog_has_a_package_of_a_row`, `a_row_names_the_files_of_its_package_only`, `a_publication_with_an_archive_of_a_row_is_refused`.
- [x] 2.2 `take-down.sh`: `the_search_finds_each_file_below_each_prefix`, `the_files_of_a_target_are_the_archives_and_then_their_sources`, `a_package_that_needs_one_of_a_row_stops_the_run`, `the_index_loses_the_packages_of_the_rows_and_no_other`, and the complete way with a real store in `scripts/dag-ci/test.sh`.
- [x] 2.3 `take-down.yml` and `check-taken-down.sh`: `takedowns.rs`, the test of the workflow.
- [x] 2.4 `README.md` and `ARCHITECTURE.md`.
