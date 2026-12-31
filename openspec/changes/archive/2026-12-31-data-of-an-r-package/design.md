# Design

Issue: #196, `msigdbr` and `STRINGdb`.

## Decisions

**Data is a repair.** A repair changes the recipe of one package. The project keeps it, a later install gives it to a new version of the package, it leaves with the package, and the results name it. Data needs the same. Thus `data:<code>` is one more kind of repair, and one owner has the state: `repairs` in `project.toml`. A package of its own for the data would need a root in the project, a rule for the removal of the two, and a rule for a new version. The cost: the package is built from source, also when a channel has it.

**The caller gives the code.** We cannot know which call of a package gets which data: a species, a version, a collection. No list of packages is in the program. The code has the same rights as each build script of a stranger, thus it gives no new right.

**The check decides, not the build.** That the code wrote files does not prove that a session can use them. Only the same call with no network and with the data proves it.

**The code is a file of the recipe.** `rattler-build` and the shell change `$` and quotes in a text of `script`.

**A build script cannot give code.** The scripts of a build can forge the result of `build`, and the next round reads it. Thus this result has no code, `plan --after` ignores one, and the script gives the `--data` of the caller again in each round.

**The home folder is the only place.** The code can write everywhere in the container of the build, but a session only has the files below `~`. The variables `XDG_*` and `R_USER_*` are absent in the build and in the check. Thus the cache folders of R are below `~`.

**A hint and no refusal.** The functions of a package show that it can get data, and not that the analysis needs it. Thus the hint does not stop the install.

## Responsibility map

| Id | Rule | Enforced by | Test |
| --- | --- | --- | --- |
| F1 | The code runs in the container of the build after the script of the recipe, with the package and its dependencies. It reaches the network. It does not reach the project, the base, or `GITHUB_TOKEN`. | `get_data` (`generate.rs`), step `build` of `project-install.sh` | `each_code_of_data_is_a_file_that_the_end_of_the_build_runs`, `case_data`, `case_strangers` |
| F2 | Only the caller gives code. The code is one text of at most 4096 bytes, and it arrives unchanged. No message of a failed build has it. Each round gets it from the caller again. | `is_code` (`repair.rs`), `After::read`, `NotBuilt`, and `Knowledge::message` (`failure.rs`), `project-install.sh` | `no_result_of_a_build_gives_code`, `the_message_of_a_failed_build_has_no_stored_code`, `case_data`, `case_repair`, the tests of `repair.rs` |
| F3 | The home folder of the code is `$PREFIX/share/inflexa/home`. A file outside it is no data. | `get.sh` | `case_data` |
| F4 | The new files of one package have at most 1 GiB, and each hard link counts, because the copy of a session is a file for each link. Its codes have at most 30 minutes together. Then the build fails, and the message has the limit. | `get.sh`, `Knowledge::cause` | `case_data`, `scenario_the_code_gives_no_data` |
| F5 | Code that ends with an error fails the build, and code that writes no new file too. A second build with one job does not start. | `get.sh`, `Knowledge::cause`, `NotBuilt` | `case_data`, `scenario_the_code_gives_no_data` |
| F6 | The check runs each code again with no network, on a copy of the data of all packages. When one fails, the install fails, and the project does not change. Each install that changes `default` does this for each package with data, because another package can have the same file, or a dependency can change. When a code fails, the message names each other package with data, and the way out for a stored code. | `check_data` (`install/data.rs`) | `scenario_the_code_needs_the_network_each_time`, `each_code_runs_on_a_copy_of_all_data`, `a_new_package_with_data_checks_the_data_of_each_other_one`, `scenario_the_script_of_a_build_ends_before_the_code`, `a_named_environment_can_have_the_package_without_its_data`, `case_data` |
| F7 | No install loses data in silence. A package with a stored code is always built, never taken from a channel. When the lock takes it from a channel, `plan` and `lock` stop with the two ways out. No hint that `Inputs::hint` solves names an install that stops so, thus one place, `Inputs::decide`, asks this for the stored codes and for the codes of this install. | `in_channels` and `Inputs::refuse_lost` (`plan.rs`), `refuse_lost` (`install/data.rs`) | `scenario_a_channel_has_a_package_with_data`, `a_hint_names_no_install_that_loses_data`, `scenario_an_install_would_lose_data`, `the_data_leaves_with_the_last_request_that_needs_it`, `a_built_package_would_lose_the_data_of_another_one` |
| F8 | A later install takes the same archive and gets no data again. `project.lock` has the SHA-256 of the archive, thus of the data. | the lock, no change | `scenario_an_install_puts_data_into_the_project`, `case_data` |
| F9 | A new version of the package runs the stored code again. When that fails, the install fails, and the old generation stays. | `repairs` of `project.toml`, no change | `scenario_a_new_version_of_a_package_with_data` |
| F10 | A second `--data` for a package adds its code. The codes run in the order of their texts. | `BTreeSet<Repair>`, no change | `scenario_a_person_confirms_the_license_of_the_data`, `each_code_of_data_is_a_file_that_the_end_of_the_build_runs` |
| F11 | The data and the code of a package leave with the package: when `--remove` takes out each request for it and each request that needs it. | `lock`, no change | `scenario_an_install_puts_data_into_the_project`, `the_data_leaves_with_the_last_request_that_needs_it` |
| F12 | `planned` and `activated` have the code in `repairs`. `activated` has the package, the version, the address of the source, the count of the files, and their bytes. | `PlannedBuild::source`, `activate` | `scenario_an_install_puts_data_into_the_project` |
| F13 | A person confirms the license of the data before the build. The question has the package, the version, the source, and the code. The claim is for this text, thus another version of the package asks again: it can get other data. | `questions` (`install/data.rs`) | `scenario_a_person_confirms_the_license_of_the_data`, `case_data` |
| F14 | After a request without `--data`, `passed` and `activated` name each requested R package that the base does not have and whose functions name a cache folder and a download, with the arguments for the data. A failure of this search stops nothing. The arguments come from the requests, not from the result of `check`. | `find_first_use` and `GetsData` (`install/data.rs`), `data.R` | `scenario_a_plain_request_names_the_package_that_gets_data`, `a_search_for_data_that_fails_does_not_stop_the_install`, `the_arguments_for_data_name_the_source_of_the_package`, `a_package_of_the_base_has_no_hint`, `a_forged_check_gives_no_arguments`, `case_data` |
| F15 | `--data` for a package that the install does not build, or whose archive the project does not get, because only the build of another package needs it, in this version, stops `plan`, and the message gives the way out, also for a package of the base. `plan` knows only the recipes, and `lock` solves again with the built archives. Thus `lock` stops when the final lock does not have the archive of the build of a new code. A code whose data the project keeps can come again. | `Inputs::refuse_lost` and `refuse_without_effect` (`plan.rs`), `refuse_absent_data` (`lock.rs`) | `scenario_the_install_does_not_build_the_package_of_the_code`, `a_package_that_only_a_build_needs_gives_no_data`, `a_build_in_another_version_than_the_one_of_the_project_gives_no_data`, `a_built_package_does_not_take_the_data_of_another_one`, `a_code_that_the_project_has_can_come_again` |

**Access.**

| Who | Can |
| --- | --- |
| The caller, an agent or a person | give the code. The same caller can already run code in a session |
| The code in the build | reach the network, the recipes, and the packages of this build. Write its home folder and the output of this build |
| The code in the check | the same without the network, on a copy |
| A package whose function the code calls, and each dependency | write each file of the home folder, also one that a shell or R reads at the start of a session. This is no new right: a build script can already put `lib/R/etc/Rprofile.site`, a `.pth` file, or a program of `bin/` into the environment of each session. A list of names would stop only some of these files. Thus the contract of the session permits only the home folder of a container |
| A person | confirm the license. An agent never does this |

**Copies.**

| Copy | Key | Writer | Invalidation | Staleness |
| --- | --- | --- | --- | --- |
| the data in the archive | the archive in `project.lock` | the build | a new build of the package | the data of the day of the build. This is wanted: the same generation gives the same result |
| the code | the package in `project.toml` | `lock` | the package leaves the project (F11) | none |
| the home folder of a session | the session | its owner, at its start | the end of the session | none, a session has one generation |
| the home folder of the check | the check | `home_of_session` | the end of the check | none |

**Concurrency.**

| Two operations | Result |
| --- | --- |
| two installs of one project | each has its own folder, and the second `activate` stops with "the project changed", as before |
| two sessions of one project | each has its own copy, thus none sees a file that the other one writes |
| an install and a session | the session keeps its generation |

## Limits

- The check proves the given call and no other one. Data that another call needs is not there.
- `STRINGdb` uses a new temporary folder in each session. Its code, and then the analysis, must name a folder below `~` in `input_directory`. The enrichment functions of `STRINGdb` ask the server each time.
- The last package of the install order gives a file that two packages with data have. A code can also change a data file of a package that its build uses, but its archive has only new files. In these two cases the check refuses the install when a code needs the other content, and the message says to give the codes to one package.
- A published script that ends with `exit 0` ends before the code. The check refuses the archive without data.
- The archive of a package with data has the limit of each archive, 1 GiB. Data that does not get smaller in the archive can pass its own limit and then stop at this one, and the message names `--data`.
- The check is no security gate, as before: the code of a package can change the environment and the copy before the code of `--data` runs.
- A code that fails in the check runs two times, because the check on the ready base can only pass, and the complete check decides.
- The program measures the size after the code ends. Thus the code can use more disk in the build, as each build script can.
- `--remove` and a new request for the same package in one install keep the code, as they keep each other repair of the package. The message of a refusal thus names an install of its own for the removal.
- When only the build of another package needs a package with a stored code, in another version than the project keeps, the code runs in this build too, and a person confirms the license again. The project keeps its own data.
- The check of `lock` leaves out a code that the project has already. One install can remove a package with data, request another package whose recipe needs it, and give the same code again. If the archive of the other package then needs less than its recipe says, the data and the code leave with no message. Of 80 archives of our channel with 192 `run` requirements, none needs less than its recipe (2026-12-31).
- A package of the base gets no data, because no install builds it. Its data goes to a package that needs it.
- Only R packages of `default` can have data. A named environment can have another version of such a package from a channel, without the data.
- Each install that changes `default` runs the codes again in its check. The check of `msigdbr` takes 25 s to 36 s with the data and 3 s without it, on hosted runners (2026-12-31).
- An install that changes nothing in `default` starts no check, thus it does not give the hint of F14 again.
- F14 reads the names in the functions of a package. It does not see a download in a dependency, and it can name a package that has a download and a cache for other purposes. Of the 90 R packages of the survey that have a source, a search for the same names finds 8, `msigdbr` and `STRINGdb` are 2 of them.
