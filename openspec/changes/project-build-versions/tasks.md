# Tasks

- [x] 1. The random test solves the `host` of each build again with the versions of the lock. It fails before the fix, with a silent case (K1) and with the loud ones (K3, K4, K5)
- [x] 2. A named test for each case, with a builder that solves `host`. Each test of a corrected case fails before the fix. These tests pass before it, and they hold a rule that the fix must keep: `a_package_that_the_build_gets_in_a_newer_version_has_its_needs_in_the_build`, `a_package_that_only_host_of_a_package_of_a_channel_needs_has_no_recipe_that_counts`, `the_check_clears_a_folder_that_nobody_can_list`, and `the_check_opens_a_prefix_that_the_code_made_empty`
- [x] 3. `lock` compares each archive with the new generation, and it names each package that goes to a lower version. A test for each case fails before it: a channel that changes after `plan`, a pin that only the archive has, and an empty `host`
- [x] 4. The solve of `host`, the channels of each build, the order from the same sets, and the stop for a build that permits the version of the lock
- [x] 5. The packages that a channel can replace, and the hint with the request that solves the conflict
- [x] 6. The result of the check and the place that it clears, with a red test for each case
- [x] 7. The random test, the mutants, the container test with a real `rattler-build` case, and SeedMatchR on linux-aarch64 with its time
