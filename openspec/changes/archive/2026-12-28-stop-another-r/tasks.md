# Tasks

## 1. Another version of R

- [x] 1.1 Stop before Tier 2 when the requests fail with the R of the base: `scenario_a_request_that_needs_another_r_stops`, `scenario_the_count_of_solves_for_another_r_does_not_grow`.
- [x] 1.2 Hold R in Tier 2: `scenario_a_library_does_not_stay_in_place_of_r`, `scenario_a_base_without_r_packages_moves_r`, `scenario_each_r_package_moves_with_r`.
- [x] 1.3 Name the package of PyPI in the hint, from a solve.

## 2. Many dropped R packages

- [x] 2.1 Stop at more than 20 dropped R packages with an exact count: `scenario_more_dropped_r_packages_than_the_limit_stop`, and the random test against the reference.
- [x] 2.2 Try the packages that need a dropped one next: `scenario_an_r_package_that_leaves_takes_the_ones_that_need_it`, `scenario_an_r_package_that_needs_a_dropped_one_can_stay`.
- [x] 2.3 Name the request that causes the drops: `scenario_a_request_that_drops_many_r_packages_stops`.
- [x] 2.4 Name no flag of `install` in the message: `a_request_that_drops_many_r_packages_names_no_flag`.

## 3. The real base

- [x] 3.1 Each request of the issue and of question 3 ends in less than 60 s on the two platforms.
- [x] 3.2 Each request that ends on `main` in the time limit of the comparison gives an equal result.
- [x] 3.3 Give the two stops and their way out in `README.md` and `ARCHITECTURE.md`.
- [x] 3.4 `install plan --cran` solves for `sf`, `terra`, `stars`, and `lwgeom` on the two platforms.
