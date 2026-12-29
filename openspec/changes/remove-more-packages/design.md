# Design

The mechanism is the one of the change `take-down-a-package` (archive, 2026-12-29). This change adds rows to its list, and corrects three edges of it. No rule of its responsibility map changes its owner.

## The base-only packages have no row

A row names the public files of a package, and `take-down.sh` deletes them. liana and ms_deisotope come from PyPI and conda-forge, thus our channel has no file of them. A test makes sure that the base does not have them (T12). Later, the license check of #167 owns this rule for each package.

## What stays

A package that only a removed one needed leaves, except when a user takes it for its own function. The versions of all other packages stay.

RPMM: CRAN archived it, and the generator does not search the archive for a dependency. Without its row, a user install of ChAMP stops with "no source gives these R packages: rpmm (needed by champ)".

psims is a direct conda entry. Without it, pixi takes psims, lxml, and sqlalchemy from PyPI (measured). The wheel of lxml has its own copy of libxml2. dill and pyteomics become wheels with the same versions.

## One owner for each rule

For a take-down, `validate_repodata_bytes` decides if a text is an index. `take-down.sh` uses it through `takedown-files`, and `check-taken-down.sh` through `check-repodata`. A `jq` line that decides it takes an empty answer, a section of another type, text after the JSON, and the index of another subdir.

A row can name each archive that the search can find. Thus the approval, the deletion, the purge, and the check are the same for the two formats of conda, and no file needs a deletion by hand.

## Responsibility map

The rules that this change touches. The ids are the ones of `take-down-a-package`.

| Id | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| T1 | The catalog has no package of the list | `takedowns.rs`: `check` | `catalog_integration.rs`: the files of the repository | |
| T4 | The search finds each archive of a listed package, in each format of conda, and a row can name each one | `takedowns.rs`: `search`, `read`, and `files` | `the_search_finds_each_file_below_each_prefix`, `a_row_names_an_archive_in_each_format` | S6, P1, S9, F22, R2 |
| T10 | The check of the public address reads each index of a target that has one, and for a take-down only `validate_repodata_bytes` decides what an index is. The text of an index has a limit of 64 MiB | `check-taken-down.sh`: `absent`, `head -c`, and `check-repodata` | `each_index_of_a_target_that_has_one_is_read`, `a_bad_index_hides_no_other_error`, `the_decompression_of_an_index_stops_at_the_limit` | S7, P4, F19, F20, F23, F24, S12 |
| T11 | A request to the store has only the options of the script | `take-down.sh`, `publish.sh`, and `refuse_shard_index` of `index-channel.sh`: `curl -q` | `test.sh`: `curl_home`. `only_a_complete_list_of_the_bucket_is_read` | S8, P8, S10 |
| T12 | The base has no liana and no ms_deisotope, from any channel or from PyPI | `catalog_integration.rs` | `scenario_conda_forge_sdist_replacements_and_woff_extras_hold` | P2, F21, S11 |

Copies: the cache of Cloudflare can keep a 404 of an index. T10 makes this a failure, and the purge of the URL that the job names corrects it. Limit: when the cache gives 404 for each index of a test prefix, the check cannot see that the prefix has one. `take-down.sh` compared the index in the store before it. There is no new copy, no new writer, and no new concurrent operation.

Questions for the user: none. The packages, and the ones that leave with them, are decided (2026-12-29).
