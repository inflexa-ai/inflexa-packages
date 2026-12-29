# Tasks

## 1. The candidates (#139)

- [x] 1.1 The archives of the base, C1: `scenario_the_channel_does_not_have_the_version_of_the_base`, `a_new_request_can_need_the_version_of_the_base_that_no_channel_has`, `scenario_another_channel_hides_the_version_of_the_base`.
- [x] 1.2 The archives of the project, C1 and C2: `scenario_the_channel_withdraws_the_version_of_a_request`, `scenario_the_channel_withdraws_the_build_of_a_request`.
- [x] 1.3 The packages that the project built, C4: `a_built_package_comes_before_a_version_of_the_base_that_no_channel_has`, `a_removed_fork_in_the_version_of_the_base_does_not_stay_for_a_request`, `the_base_does_not_replace_a_fork_with_an_archive_that_no_channel_has`.
- [x] 1.4 The index of the channel, C3: `the_index_of_the_channel_wins_over_the_lock_of_the_base`, `the_reason_of_a_drop_has_each_version_of_the_base_one_time`.
- [x] 1.5 The explanations, C5: `a_conflict_knows_the_version_of_the_base_that_no_channel_has`, `a_request_is_named_when_only_the_base_has_the_other_version`, `a_conflict_has_the_withdrawn_archive_that_the_solve_had`, `a_conflict_has_the_other_versions_of_a_channel_with_credentials`, `a_conflict_beside_a_built_package_has_the_withdrawn_archive`.
- [x] 1.6 The dependencies of a withdrawn archive, C6: `scenario_only_a_withdrawn_archive_needs_a_package_of_the_channel`.

## 2. The provider (#140)

- [x] 2.1 One provider for each order of the packages, P1: `scenario_two_conda_packages_give_the_removed_pypi_package`.
- [x] 2.2 The report asks `python_providers`, P2: `scenario_a_conda_package_without_a_python_version_is_not_the_pypi_package`, `a_package_that_is_not_the_provider_is_not_needed_by_the_wheel`, `a_conda_package_that_stops_to_be_the_pypi_package_is_not_the_successor`, `only_the_provider_changes_to_the_wheel`.

## 3. Proof

- [x] 3.1 Random installs: the channel that withdraws archives gives the same files as the channel that still lists them: `random_installs_after_a_withdrawal_are_as_before_it`.
- [x] 3.2 The same random installs against `main`, whose channel still lists the archives.
- [x] 3.3 The comparison of the real requests with `main`. Each request that differs is named in the pull request.
