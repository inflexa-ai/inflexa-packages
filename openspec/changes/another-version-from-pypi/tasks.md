# Tasks

## 1. The wheel replaces the conda package

- [x] 1.1 Replace a package that nothing needs: `scenario_a_pypi_request_replaces_a_conda_package_that_nothing_needs`.
- [x] 1.2 Give the requirements of the other packages to uv as bounds: `scenario_the_requirement_of_another_package_is_a_bound`, `a_wheel_that_a_request_moves_sets_no_bound`.
- [x] 1.3 Stop when something needs the conda package itself, and name it: `scenario_a_request_that_cannot_replace_the_conda_package_names_the_cause`.
- [x] 1.4 Replace a package and the one that it needs: `scenario_two_requests_replace_a_package_and_the_one_that_it_needs`.
- [x] 1.5 One entry in `moved`: `a_package_that_conda_also_moves_has_one_entry`.
- [x] 1.6 Report only the final environment: `a_conda_copy_of_a_wheel_of_the_base_that_leaves_is_in_no_entry`.
- [x] 1.7 Bounds of extras, and of versions with a pre-release or a post-release: `scenario_a_request_that_cannot_replace_the_conda_package_names_the_cause`.

## 2. Install

- [x] 2.1 An install takes the wheel, and an install with `--remove` gives the conda package back: `an_install_replaces_a_conda_package_with_a_wheel_and_gives_it_back`.
- [x] 2.2 `install check` loads each package that needs the replaced package, also when the wheel has another name than the conda package: the same test.

## 3. The real base

- [x] 3.1 The two examples of the issue on `linux-64` and `linux-aarch64`.
- [x] 3.2 Each request that ends on `main` gives an equal result, except the ones that this change names.
- [x] 3.3 `README.md` and `ARCHITECTURE.md`.
