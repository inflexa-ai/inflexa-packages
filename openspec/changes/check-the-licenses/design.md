# Design

## What the check reads

The stated license: the `license` of a conda record in `pixi.lock`, the `about.license` of a recipe, and the metadata of a wheel from PyPI (one request for each wheel, about 3 seconds). It reads no archive and no license text. The SBOM takes the packages and the metadata from the same functions.

The SBOM selects ONE statement of a wheel, because it describes the package. The check takes all of them, without an exception: the `License-Expression`, the `License` field, and each classifier. `Free for non-commercial use` beside an MIT classifier is a limit, and the SBOM says MIT. A `License` field with a text that starts with the holder of the copyright has no title. Its first line counts, thus such a wheel needs a row.

## A review is for the archives whose text a person read

Issue #167 asks for the SHA-256 of the license text. A check of this digest needs the archive of each package, and the check must be fast on a pull request. `pixi.lock` has the SHA-256 of each archive, and another text comes with another archive. Thus a row names the archives, and a new build of the same version needs a new review.

A recipe has no archive yet (L9). There the version and the stated license count, and the row has no `sha256`. The digests come into the row in the change that brings the package into `pixi.lock`: the check fails without them. The error of the check says this, so that nobody waits for a digest that does not exist. The limit: a new build of a reviewed version goes into the channel before a person reads its text, and the base image does not get it before that.

## What it does not find

- A changed text of a package that states an open license, and thus has no row. A changed sentence in a text with a known title is the same case. A `License` field that is a complete text counts with its title, for example `BSD 3-Clause License`.
- A limit that no statement names, for example data of another project in a package. Only a person finds it.

## Alternatives

- The rows of `reviewed-licenses.toml` of `inflexa-pkg`: they clear a text by its digest, for an install that has the archive. None of them clears a package of the base.
- The families of names (`BSD`, a number, a word of a list) in place of `open_names`: more rules, and issue #168 has them. The list is short, and a name without use fails the check.

## Responsibility map

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| L1 | The check sees each conda package and each wheel of each environment and platform. A statement that it cannot read exactly is an error, and not a guess: a recipe with a template or a list as license, and a wheel whose own metadata the index does not have | `sbom/mod.rs`: `stated_licenses` with `collect_artifacts`, which the SBOM uses too, and `Fallback::Nothing`. `dag_common.rs`: `parse_recipe_header` | `one_run_names_each_package_of_each_environment_and_platform`, `a_wheel_without_metadata_in_its_index_is_not_a_wheel_without_a_license`, `a_new_package_of_our_channel_needs_a_clearance_before_the_base_has_it` | C11, C12, T8 |
| L2 | An open license passes: `MIT OR LicenseRef-x` does, `MIT AND LicenseRef-x` does not. A name of `open_names` counts only when SPDX cannot read the text, or for a `LicenseRef` | `licenses.rs` of the catalog: `is_open`, with `inflexa_pkg::licenses::is_open` | `an_open_license_passes_and_another_one_does_not`, `an_open_name_clears_and_a_name_or_a_row_without_use_does_not_stay` | K4, T7 |
| L3 | A wheel states its `License-Expression`, its `License` field, and its classifiers, and each of them must be open | `sbom/license.rs`: `licenses_of_wheel` | `each_license_that_a_wheel_states_must_be_open` | C2, T2, T3, K1 |
| L4 | A package without an open license and without a row fails, and one run names all of them | `licenses.rs`: `check` | `one_run_names_each_package_of_each_environment_and_platform` | |
| L5 | A row clears the archives of `pixi.lock` that it names, of one version with one stated license. It has a reason, and a link to a file of a commit or a version. For a recipe, the version and the stated license count | `licenses.rs`: `check`, `read` | `a_row_clears_one_version_with_one_license`, `a_new_build_with_the_same_version_and_license_needs_a_review_of_its_text` | C1, C4, T1, T4, K6, K12 |
| L6 | A row, an archive of a row, or a name that clears nothing fails. A row for a package of `r-lock.json` can wait for the lock | `licenses.rs`: `check`. Each lookup uses `Key`, which has the ecosystem | `an_open_name_clears_and_a_name_or_a_row_without_use_does_not_stay`, `a_new_build_with_the_same_version_and_license_needs_a_review_of_its_text` | C5 |
| L7 | A lost answer of PyPI is asked again, and at the end the error names the network and no license. An index without the metadata of a wheel is an error too | `sbom/pypi.rs`: `fetch_bounded_opt_404`, with `retry.rs`. `sbom/mod.rs`: `stated_licenses` | `a_lost_answer_of_the_index_is_asked_again_and_is_never_a_license_problem`, `a_wheel_without_metadata_in_its_index_is_not_a_wheel_without_a_license` | C3, K8 |
| L8 | The lock of the repository passes | `ci.yml`: job `rust` | the step itself | |
| L9 | A new package of our channel needs a clearance before its publication. Before that, the check names a package that is only in `r-lock.json` as not checked | `packages.yml`: job `plan` | `a_new_package_of_our_channel_needs_a_clearance_before_the_base_has_it`, `packages_workflow.rs`: the order of the commands | K2, K9, T5, C14, K11 |

Copies: none. The check reads the metadata of each wheel again in each run. Concurrency: it only reads.

Questions for the user: none.
