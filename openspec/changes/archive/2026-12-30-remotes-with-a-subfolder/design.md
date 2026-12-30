# Design

Issue: #196, `monocle3`.

## Decision

`--github` and `Remotes` name the same thing, a package in a folder of a repository at a ref. Thus they have one parser, `parse_github_ref`. In front of the source, `Remotes` can have `<package>=` and `github::`, each one time. One pattern reads this front. The `DESCRIPTION` of the source decides the name of the package, as before.

An **entry** is a repository, a subfolder, and a ref. It decides what the generator reads. A **place** is a repository and a subfolder. It gives one package. Two entries can name one place, and the first one that has a package gives it.

An entry of another type (`gitlab::`, `bioc::`, `url::`, `git::`), a pull request (`#12`), and a release (`@*release`) give no source, as before.

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| A1 | An entry in the form of `--github`, with `github::`, `<package>=`, or the two in front, names the same source as `--github`. | `REMOTE` and `parse_remotes` (`dcf.rs`), which calls `parse_github_ref` (`fetch.rs`) | `a_remote_has_the_form_of_a_github_root`, `a_remotes_entry_can_name_a_subfolder` |
| A2 | Another type, a wrong ref, or a prefix two times gives no source, also when a part of the entry looks like `owner/repo`. The generator reads no repository, and the error names the absent package. | `REMOTE` | `a_remote_has_the_form_of_a_github_root`, `a_remotes_ref_that_is_not_a_reference_gives_no_entry` |
| A3 | A run that resolves without `Remotes` reads none of them, thus it does not change. | `resolve_with_remotes` (`generate.rs`) | `a_run_that_misses_no_package_reads_no_remote` |
| A4 | Two subfolders of one repository are two places. The generator reads each entry one time, and the case of the repository makes no second one. A place gives one package. | `Run::remotes` by entry, and `given` by place in `resolve_remotes` (`generate.rs`) | `a_remotes_entry_can_name_a_subfolder`, `a_remote_is_read_one_time`, `a_remote_without_its_commit_gives_no_source` |
| A5 | Each line and each error for a GitHub package names the repository and the subfolder. A line names the commit when the generator resolved it, and an error of an entry of `Remotes` names it when it is known. The build enters the subfolder. | `github_place` (`fetch.rs`), `read_remote` and `resolve_remotes` (`generate.rs`), `build_script` (`builder.rs`) | `a_remotes_entry_can_name_a_subfolder`, `a_github_root_by_branch_pins_the_commit`, `a_root_and_another_source_of_one_name_are_refused`, `a_remote_that_fails_with_a_network_error_fails_the_run` |
| A6 | The `[[github]]` entry that `lock` prints is complete: with it, the next `lock` succeeds. | `resolve` (`lock.rs`) | `a_package_of_remotes_needs_an_entry`, with and without a subfolder |
| A7 | An entry that GitHub does not have gives no source, does not stop the run, and hides no other entry of its place: no repository or no `DESCRIPTION` (404), no such ref (422), or an empty repository (409). 409 and 422 say this only in the answer for the commit. Each other failure is a network error. | `read_remote` (`generate.rs`) | `a_remote_without_its_commit_gives_no_source`, `a_remote_that_fails_with_a_network_error_fails_the_run` |
| A8 | What a round read stays for the later rounds, thus the order of the needs decides nothing. | `Run::remotes` | `a_remote_can_give_a_package_that_a_later_round_needs`, `a_user_install_takes_a_remote_that_an_earlier_round_did_not_need` |
| A9 | A GitHub package in a subfolder ships the text of each license file that its `DESCRIPTION` names: the file of the subfolder, else the one at the root of the repository. The report shows the same text to the person who decides. A `License` field that the generator does not know gives no license file in the package, as before, and the report shows the text. | `license_on_github` and `generate_package` (`generate.rs`) | `a_package_in_a_subfolder_ships_the_license_text_that_it_names` |

**Access.** A `DESCRIPTION` of a stranger selects the repositories, as before. Each part of an entry obeys the rule of `--github`, thus it cannot leave the repository or the folder.

The text of a license file is of the same stranger. It goes into `license/<name>.txt` of the recipe directory. The suffix is necessary: `rattler-build` reads each `recipe.yaml` in the directory, and `License: file recipe.yaml` could give one.

**Copies.** `Run::remotes` holds each `DESCRIPTION` that a run read through `Remotes` and that gave no package, by entry. It goes with the run. All of them together have a maximum of 16 MiB: 1000 entries with 16 KiB each. The largest recorded `DESCRIPTION` has 2.9 KiB.

**Concurrency.** The change adds none.

## The license file

`rattler-build` looks for a license file at the root of the repository, and there a package in a subfolder has no file, or the file of another package. In a sample of 130 packages, 49 have the file only in the subfolder, and 8 only at the root. A path in the recipe is not sufficient: `rattler-build` copies the link `r/LICENSE -> ../LICENSE` as a link, and the package then has no text. The API of GitHub gives the text also for a link. Thus the recipe directory has the text. The recipe costs one request for each file, and one more when only the root has it. When the field is not clear, the report reads the same files one more time.

A person decides about a license with a name in `DESCRIPTION`. When the field names no file, only the subfolder can give one, because a `LICENSE` at the root can be for another package.

## Limits

When neither folder has the file, the build stops after the compile, as before (16 of the 130 packages). One name is different: with `License: file recipe.yaml` and no such file, the package ships our own recipe as its text, and the report shows no file. This is as before too.

When the license file is a link to a folder, or to a file that is absent, GitHub gives the text of the link, and the package ships this text. When it is a folder, GitHub gives a list of its files. None of 395 packages in a subfolder has such a link or folder (2026-12-30).

Each license file has a maximum of 4 MiB. The number of the files that one `License` field names has no maximum.

A `[[git]]` entry with a subfolder looks for its license file at the root, as before. The catalog has no such entry.

`monocle3` also names a fork of `speedglm`. CRAN has a package with this name, thus the generator takes the one of CRAN, as before. The test of the survey passes with it.

A run that needs one entry of `Remotes` now also reads the entries that it ignored before. When two entries give one name, the run stops, as before for two plain entries. None of the 740 tools has two such entries (2026-12-30).

`remotes` of R also takes `GitHub::owner/repo` and a `/` at the end. We take neither, and none of the 740 tools has one.

`r-sources.toml` refuses two entries whose subfolders differ only in case. The generator takes them as two sources, because the paths of git have a case. `lock` then stops with a message, and no such repository is known.
