# Design

`search_newer` exists for conda. It asks for each version between the one of the solution and the newest one, with a complete solve that drops no package of the base. The same search serves PyPI, thus there is one search and one text.

| Rule | Place | Test |
| --- | --- | --- |
| O1. Each request without a version has an entry when its package is older than the newest one of its source | `conda.rs`, `older_in`, and `pypi.rs`, `older_in` | `scenario_only_an_old_version_of_pypi_fits`, `a_request_that_a_conda_package_of_the_base_gives_names_the_newest_one_of_pypi` |
| O2. `newest` of PyPI is a release that its author did not withdraw and that permits our Python, also with no wheel. A pre-release counts only for a pre-release | `pypi.rs`, `newest_release` | `the_newest_version_of_pypi_is_a_release_for_this_python` |
| O3. The line tells what `solve` did, and not what is possible: "The solve found no newer version that fits." It comes when a search ran to its end and gave no request | `older.rs`, `request_for_newer`, and `result.rs` | `scenario_only_an_old_version_of_pypi_fits`, `a_newer_version_that_drops_a_package_of_the_base_has_no_request`, `a_newer_version_that_a_wheel_excludes_has_no_request`, `one_request_for_a_newer_version_is_for_each_platform` |
| O3b. An environment whose solution drops a package of the base gets no search, because each search would fail | `older.rs`, `search_newer` | `scenario_another_request_drops_a_package_of_the_base` |
| O4. The search sees each newer version: `>1.0` of PEP 440 excludes `1.0.post1`, and a limit has no local part | `older.rs`, `request_for_newer` | `each_newer_version_of_pypi_counts_in_the_search` |
| O5. The line comes first in each report | `result.rs`, `plan.rs`, `activate.rs`, `format_report` | `scenario_an_install_from_pypi_gets_an_old_version`, `an_older_version_of_a_request_names_the_newest_one_and_its_request` |
| O6. Only a request of this install has an entry, and only such a request asks the index for its versions | `mod.rs` and `pypi.rs`, `reports_older_of` | `scenario_an_install_from_pypi_gets_an_old_version`, `a_request_that_the_result_does_not_name_gets_no_second_list` |
| O7. When PyPI has no newer version that fits and conda has one, `hint` names the request for conda and the version that it gives. A solve proved it, and it drops no package of the base. The version must be the one of the Python package | `older.rs`, `newer_of_conda`, and `hint.rs`, `conda_section_hint` | `scenario_conda_has_a_newer_version_than_pypi_gives`, `a_newer_version_of_conda_that_drops_a_package_of_the_base_is_no_hint`, `a_second_python_package_of_a_conda_package_gets_no_hint` |
| O8. The list and the search are no part of the solution, thus their error stops no solve and makes no claim | `pypi.rs`, `newest_release`, and `older.rs`, `request_for_newer` | `an_index_that_fails_after_the_solution_keeps_the_solution` |

An install with a request for an R package from source has no search, because one solve does not decide it. Its line names the two versions and makes no claim.

The search costs at most three solves, or one and the trial of the hint, for each of the first ten requests. One of them took 1 to 5 s on the real base.

An earlier form took a failed search as the proof that no newer version fits. That was false when another request drops a package of the base: `plotly >=7` with `anndata`. The search has other conditions than the real solve, thus it can only tell what it found.
