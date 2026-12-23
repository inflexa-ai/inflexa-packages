# Design

## Context

`generate` resolves the closure of `r-sources.toml` in the live indexes at each run. The resolver names each package one time and ignores the version constraints. Three facts shape the design (2026-12-23):

- `RadialMR`, `MRMix`, and `MR-PRESSO` come from the `Remotes:` field of `TwoSampleMR`, at the newest commit of the default branch. Thus the indexes are not the only live input.
- Bioconductor moves an old software package to `bioc/src/contrib/Archive/<name>/`. The data repositories have no such folder.
- A CRAN recipe has the `Archive/` URL, a Bioconductor recipe does not. To add it changes 174 recipes, and all of them build again.

## Goals / Non-Goals

**Goals:** one stored fact decides each package. One mechanism serves the catalog and the user install. The recipes of run 51282623082 stay equal byte for byte.

**Non-Goals:** mirrors of upstream sources, the rebuild of dependents of a published package, Python packages, a version solver, a published recipe for an ad hoc package.

## Decisions

### 1. The resolver gets the locked packages as its first source

`Resolver` gets `locked`, a map of packages by lowercase name, and asks it before the explicit sources and the indexes. A `--github` root, or a new entry of `r-sources.toml`, removes the locked package of its name before the resolution. Thus a locked name hides each live record of that name, and new versions are visible only for names with no row. `lock` and an ad hoc `generate` with `--lock` use the same function. It resolves, compares each constraint with the resolved version, removes a locked package that does not satisfy one, records the reason, and resolves again. Each step removes one locked package at least, thus it ends. The package that has the constraint can leave the closure in a later step. Thus, at the end, each package that a constraint moved gets its locked version again, and it moves only if the closure does not resolve with that version, one package at a time (the limit of R10). This repeats while it puts a row back. For 400 moved packages it takes 3.2 s in a debug build.

A user install must work each time that it works without the lock. Thus, when the locked packages make the resolution of an ad hoc run fail, the run resolves one time as without the lock, and then each package gets its locked version again when the closure still resolves with it. An ad hoc run compares only the constraints that have a locked package on one side, because a run without the lock compares none. In `lock`, a live package that does not satisfy a constraint is an error.

The comparison uses the conda version and the conda constraint that the recipe has, because these decide the solve.

Alternative: put the rows into the maps of the two indexes. Then a CRAN record can hide a locked Bioconductor row, and a git row has no place.

### 2. A catalog run does not resolve

After the check, the rows are the closure. `generate --sources` walks them.

### 3. One file

`r-published.json` goes away, and `published` is a field of the row. A row is always written whole: a new version of a source also takes its newest published recipe. The alternative keeps two files with one key and two writers.

### 4. The check is in `inflexa-catalog`

`check-r-sources` is there, and `inflexa-r-recipes` depends on that crate. Thus the types of the lock, the dependency type, the list of the base packages, and the pin of a published archive move there, and `inflexa-r-recipes` uses them.

### 5. The row has no URL of an archive

A git row has the URL of its entry, which obeys the host rule of `r-sources.toml`. For an archive, the code makes the URLs from the name, the version, and the kind. Thus the lock cannot point a build at another host.

### 6. The archive URL of Bioconductor is not in the recipe

One function gives the archive URL for the first URL. `generate` and the source cache of the builder call it.

### 7. A new repository needs an entry

`lock` resolves `Remotes:` only to print the entry that a person must add. Then `r-sources.toml` has each commit that we build.

### 8. An ad hoc compiled package has no published recipe (for later)

Today an ad hoc run translates `SystemRequirements` for each compiled package. These rules caused the failures of the dry runs 3 to 6. A comparison of 2026-12-23 shows the gap: `Rsamtools` has no `liblzma-devel` in `host`, `xml2` has no `liblzma-devel` and no published script, and `hdf5r` has no patch.

The smallest way: an ad hoc run looks up the newest published archive for each compiled package that gets a recipe, with the function that `lock` uses for a new row, and uses it for this run only. When none is usable, it uses the rules and says so. No new flag. The cost is four index files (105 MB, about 2.5 s, 0.5 GB expanded and read as a stream). The sharded index of the same host has 2.2 MB of index and one small file for each package, but it needs a new reader. The recipe is not reviewed by a person, but the R package itself is not reviewed either, and both run in the container of the provisioner. This change does not build it.

## Responsibility map

Paths are in `crates/`. `cat` is `inflexa-catalog`, `rec` is `inflexa-r-recipes`.

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | A catalog run asks no index, no default branch, and no tag. A new upstream version changes no recipe | `rec/src/generate.rs` | `rec/tests/lock.rs`: `a_new_upstream_version_changes_no_recipe` | |
| R2 | One function decides that the lock and `r-sources.toml` agree. `check-r-sources`, `generate`, and `lock` call it | `cat/src/r_lock.rs` | `cat/tests/r_lock.rs`: one case for each part, and the committed files | |
| R3 | Only a commit in `r-sources.toml` selects the code of a git repository | `rec/src/lock.rs` | `a_package_of_remotes_needs_an_entry`, `a_repository_that_the_closure_does_not_need_wants_no_entry` | |
| R4 | The sha256 of the row decides. Different bytes stop the run, with no second URL | `rec/src/generate.rs` | `different_bytes_stop_the_run` | |
| R5 | The source has the name, the version, and the dependencies of its row, also at a git commit | `rec/src/generate.rs` | `a_git_row_that_disagrees_with_its_commit_is_refused`, `rec/tests/published.rs`: `a_row_with_other_dependencies_than_the_archive_is_refused` | |
| R6 | The sha256 of a published recipe decides | `rec/src/published.rs` | `rec/tests/published.rs`: `an_archive_with_another_sha256_is_refused` | |
| R7 | `lock` keeps each row that agrees with `r-sources.toml`, also when upstream has a newer version or deleted the package | `rec/src/lock.rs` | `an_added_package_changes_only_its_row_and_its_new_dependencies`, `a_deleted_package_keeps_its_row` | |
| R8 | A locked name hides the live records of that name | `rec/src/resolve.rs` | `a_locked_name_hides_the_live_records` | |
| R9 | A source that left its first URL comes from the archive URL, in `generate` and in the source cache. The recipe stays equal | `cat/src/r_lock.rs` | `a_source_that_moved_comes_from_the_archive`, `cat/tests/dag_ci.rs`: `the_source_cache_uses_the_archive_of_bioconductor` | |
| R10 | A row moves with no request only when a constraint forces it. Only that row moves, and the report names the constraint. Limit: two rows that agree only with each other can stay moved when the package that moved them leaves the closure in the same command. Example: `aaa 1` needs `bbb <2`, `aaa 2` needs `bbb >=2`, and `lib 2` needs the two new versions, but the new `keep` does not need `lib` any more. The report names the two rows, and git brings them back when a person restores the two lines together. In a user install, the two can also move when no package leaves, if the closure does not resolve with the locked packages: the install then gets recipes for the two new versions, and the lock does not change. To find each such set, a solver is necessary, and this change has none | `rec/src/generate.rs` | `a_requirement_moves_one_locked_package`, `a_constraint_that_no_version_satisfies_stops`, `a_requirement_does_not_move_a_pinned_commit`, `a_package_that_leaves_the_closure_moves_no_row`, `two_rows_that_need_each_other_move_together`, `two_rows_that_agree_only_with_each_other_come_back_from_git` | K2, K19, C6 |
| R11 | `--update` makes the named rows again, `--update-all` makes all rows again | `rec/src/lock.rs` | `an_update_moves_only_the_named_packages`, `an_update_of_all_moves_each_package` | |
| R12 | A failure of `lock` changes no file | `rec/src/lock.rs` | `a_failure_changes_no_file` | |
| R13 | A user install keeps the locked versions, writes recipes only for packages with no row and for moved packages, and never writes the lock | `rec/src/generate.rs` | `a_user_install_keeps_the_locked_versions`, `a_user_package_moves_one_locked_package`, `a_locked_root_does_not_read_the_cran_archive` | K20, C7 |
| R14 | A user install that works without the lock works with it | `rec/src/generate.rs` | `a_user_install_reads_a_repository_again_after_a_move`, `a_user_install_finds_a_repository_that_a_locked_package_names`, `a_user_install_moves_a_locked_package_that_forbids_a_new_version`, `a_user_install_moves_a_locked_root_to_the_cran_archive`, `a_user_install_takes_an_archived_root_and_not_its_repository`, `a_user_install_does_not_compare_two_live_packages` | K1 |

### Special cases

| Case | `generate --sources` and CI | `lock` |
| --- | --- | --- |
| A GitHub or git source | The commit is the pin, with no sha256. R5 compares `DESCRIPTION` at the commit | A changed entry is the request. The tag check runs only for a new or changed entry |
| Upstream deleted a CRAN or a Bioconductor software package | The archive URL gives it | The row stays. `--update` of it fails: no index has it. Then a person pins a mirror in `[[github]]` |
| Upstream deleted a Bioconductor data package or a git repository | The run stops and names the package | The row stays |
| A new Bioconductor release | The check fails until the lock agrees | Each Bioconductor row is made again. A CRAN row moves only when a constraint forces it |
| A root or an entry goes away | The check fails until the lock agrees | The rows that nothing needs go away. A package that another package needs comes from the index |

### Access

| Actor | `r-sources.toml` | `r-lock.json` |
| --- | --- | --- |
| A person | writes | reads the diff |
| `inflexa-r-recipes lock` | reads | the only writer |
| `generate --sources --lock`, `check-r-sources` | reads | reads |
| `generate` with ad hoc roots and `--lock` (a user install) | no | reads |

### Copies

| Copy | Of what | Wrong when | Found by |
| --- | --- | --- | --- |
| The entry in a git row | `r-sources.toml` | the entry changes | R2 |
| The dependencies in a row | `DESCRIPTION` of the source | a person edits the lock | R5 |
| The Bioconductor release in the lock | `r-sources.toml` | the release changes | R2 |
| The source archives on a builder | the upstream archive | never: the sha256 is the file name | the source cache |

### Concurrency

| Pair | Result |
| --- | --- |
| Two pull requests add different packages | Git merges different lines. For lines that touch, take one side and run `lock` |
| Two pull requests merge with no conflict, but the result does not agree | R2 fails on `main`, and `lock` corrects it |
| Two `lock` commands in one clone | The last one wins, with a whole file |

## Risks / Trade-offs

- A new conda-forge build of a compiler or a library still makes packages build again → out of scope, a check before each start.
- `--update-all` stops when the newest version of one package breaks an upper bound → a person names the packages to update.
- `lock` downloads four published index files when a row is new → about 2.5 s.
