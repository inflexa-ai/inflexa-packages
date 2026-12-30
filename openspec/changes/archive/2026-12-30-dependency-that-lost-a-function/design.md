# Design

Issue: #196, `TCGAbiolinks`.

## Decisions

**Two proofs before a version changes.** The name is certainly absent in the newest version, and it is certainly there in the older one. A `NAMESPACE` with a pattern can export each name, thus it proves neither. An export below `if` proves neither too, because only R knows the condition. The two proofs come from the files of the authors, not from a build log.

**Complete rounds.** The older version can have other dependencies, and it can have a published recipe of its own. Thus the run starts again with the older archive as the source of the package. Each round compares all names again, because the packages of the run are other ones. The last round has the proof on the archives that its recipes use. It ends: a round that gives no report looks for an older version of one more dependency, takes an older version away for ever, or adds a bound that changes no version. The cost is a second download, only for an install that has the fault.

**An older version never fails an install.** It can need a package that no source has, or a version that the lock does not permit. Such a round fails, and then the run starts again without an older version. The install is then the one of today, with the text of the lost name. A failure of the network is no such failure, because a second install can then give another result.

**The bound is in the recipe of the importer.** It is `<=` the version with the proof, not `<` the newest one, because a version between the two has no proof. The solver keeps it in each later install, and a request for the newer version gives a conflict with the two names. No list of versions is in the project.

**The lock needs no check of its own.** A dependency leaves the lock only when a package needs a newer version than the row. A constraint of a locked package holds for the row and for the newest version, thus it holds for each version between the two. The exception is `!=`: then the next round finds the violation, as for each other package.

**The result has the parts and not a text.** The generator knows the version of its recipe. The solver selects the version of the install, and a channel can give the importer or the dependency. Thus `plan` keeps an entry when the install builds one of the two, takes the version from the new lock, and makes the text.

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| E1 | A name is lost when a package of the run imports it with `importFrom`, not below `if`, and the newest version on CRAN of that dependency has it in no `export` directive. | `hold_back` (`generate.rs`) | `a_dependency_that_lost_a_name_gets_its_newest_version_that_has_it` |
| E2 | It is not lost when we cannot be sure: a pattern, an export below `if`, an argument that is no plain name, a class, or a text that we cannot read, also one that is no UTF-8. | `Namespace::lacks` (`namespace.rs`) | `a_name_is_absent_only_when_no_export_can_have_it`, `a_name_that_can_be_there_changes_nothing` |
| E3 | The older version is older than the newest one, also when CRAN has a newer file in its archive. It has each lost name in an `export` or `exportMethods` that is not below `if`, lacks no other name that the packages of the run import from it, and satisfies each constraint of these packages. Its `DESCRIPTION` has the version of its file name. The newest such version wins. | `older_version`, `Namespace::exports_all` | `an_older_version_needs_two_proofs`, `a_name_is_there_only_when_each_r_exports_it`, `a_damaged_archive_is_no_older_version`, `a_dependency_that_left_the_lock_gets_an_older_version_too`, `one_older_version_has_the_names_of_each_package` |
| E4 | Without that proof nothing changes, and the result names the lost names. The build then fails as today. | `Run::lost_names` | `an_older_version_needs_two_proofs` |
| E5 | The recipe of each importer has the bound `<=` the older version. | `undeclared` (`generate.rs`) | `a_dependency_that_lost_a_name_gets_its_newest_version_that_has_it`, `each_round_compares_the_names_again` |
| E6 | An older version is never silent. `planned` and `activated` have the package, the dependency, the two versions, and at most 5 lost names, when the install builds the package or the dependency. The older version is the one of the new lock. | `plan_in` (`install/plan.rs`), `activate`, `LostNames` | `scenario_a_dependency_lost_a_function`, `the_text_of_a_lost_name_has_the_version_of_the_install` |
| E7 | A dependency that the person requests with `--cran` in the same install keeps its newest version. Then E4. The generator does not see a request with `--conda`: when the bound does not permit it, the solver gives the conflict. | `hold_back` | `a_request_for_the_dependency_keeps_its_newest_version` |
| E8 | A dependency of Bioconductor, of GitHub, or of the lock never changes, and a run of the catalog never takes an older version. | `hold_back`, `generate_round` | `a_locked_dependency_never_gets_an_older_version`, `a_dependency_of_bioconductor_keeps_its_version`, `the_catalog_never_takes_an_older_version` |
| E9 | Each round compares the names again. An older version leaves when no package needs it, when it lacks a name, or when it does not agree with the packages of the run. A new importer gets the bound. The run looks one time for an older version of one dependency, thus it ends. | `hold_back`, `generate` | `each_round_compares_the_names_again`, `an_older_version_of_a_dependency_that_changed_its_imports_leaves` |
| E10 | A failure of the network during the search stops the run with exit code 4, also HTTP 404 for a file of the listing, because the listing names only files that are there. A file that is no package gives no name, and a full disk stops the run. | `older_version` | `an_older_version_that_fails_with_a_network_error_fails_the_run`, `a_damaged_archive_is_no_older_version` |
| E11 | A run keeps the names of no `NAMESPACE` with more than 10000 arguments or more than 4 MiB, and no name of more than 100 bytes. Such a file gives nothing. | `Reader::arguments`, `name_of` (`namespace.rs`), `scan_entries` (`fetch.rs`) | `a_name_is_absent_only_when_no_export_can_have_it`, `a_run_keeps_the_names_of_no_large_file`, `a_name_that_can_be_there_changes_nothing` |
| E12 | A round that fails with an older version runs again without one. | `generate` | `an_older_version_never_fails_the_run` |
| E13 | A run reads at most 10 archives for one dependency, and looks for an older version of at most 10 dependencies. | `MAX_OLDER_VERSIONS`, `MAX_LOST` (`generate.rs`) | `the_search_for_an_older_version_reads_ten_archives`, `a_run_looks_for_an_older_version_of_ten_dependencies` |

**Access.** `NAMESPACE` is a text of a stranger. The reader evaluates nothing. A lost name goes only into a text, which the output escapes, and never into a recipe or a path.

**Copies.**

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| `lost`: the newest version, its `NAMESPACE`, the older version, and the lost names of each importer | the dependency in one call of `generate` | `hold_back`, in each round | the end of the call | the names are the ones of the last round. The newest version stays the one of the first round |
| the bound | the recipe and the archive of the importer | the generator | a new build of the importer | until then, also when CRAN gives the name back |
| `lost_names` in `plan.json` | the folder of the install | `plan` | `activate` deletes the folder | none, no step decides with it |

**Concurrency.** The change adds none.

## Limits

- The numbers of E11: of 828 real files, the maximum is 547 exports and 73 bytes for one name (2026-12-30). The number of E13: of 2485 packages of Bioconductor, none has more than one dependency that lost a name.
- `pkg::name` in the code is in no `NAMESPACE`.
- A package can export a name in its `.onLoad` with `namespaceExport()`. Its `NAMESPACE` does not show this, thus the name looks lost. The older version then has the name too.
- A package of the lock or of a channel that imports from the dependency is not in the comparison, because the run does not read its source. Its constraints count.
- A dependency of the base never changes, thus a package that needs an older version of it still fails.
- A bound can make a later request of another package impossible. The conflict names the two packages, and not the lost name.
- When a round fails, each older version of the run leaves, also one that is not the cause.
