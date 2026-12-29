# Tasks

## 1. The candidates (#139)

- [x] 1.1 The archives of the base, C1: `scenario_the_channel_does_not_have_the_version_of_the_base`, `a_new_request_can_need_the_version_of_the_base_that_no_channel_has`.
- [x] 1.2 The archives of the project, C1 and C2: `scenario_the_channel_withdraws_the_version_of_a_request`, `scenario_the_channel_withdraws_the_build_of_a_request`.
- [x] 1.3 The packages that the project built, C4: `a_built_package_comes_before_a_version_of_the_base_that_no_channel_has`, `a_removed_fork_in_the_version_of_the_base_does_not_stay_for_a_request`, `the_base_does_not_replace_a_fork_with_an_archive_that_no_channel_has`.
- [x] 1.4 The index of the channel, C3: `the_index_of_the_channel_wins_over_the_lock_of_the_base`.
- [x] 1.5 The explanations, C5: `a_conflict_knows_the_version_of_the_base_that_no_channel_has`, `a_request_is_named_when_only_the_base_has_the_other_version`.

## 2. The provider (#140)

- [x] 2.1 One provider for each order of the packages, P1: `scenario_two_conda_packages_give_the_removed_pypi_package`.
- [x] 2.2 The report asks `python_providers`, P2: `scenario_a_conda_package_without_a_python_version_is_not_the_pypi_package`, `a_package_that_is_not_the_provider_is_not_needed_by_the_wheel`.

## 3. Proof

- [x] 3.1 Random installs: the channel that withdraws archives gives the same files as the channel that still lists them: `random_installs_after_a_withdrawal_are_as_before_it`.
- [ ] 3.2 The same random installs against `main`, whose channel still lists the archives.
- [ ] 3.3 The comparison of the real requests with `main`. Each request that differs is named in the pull request.
