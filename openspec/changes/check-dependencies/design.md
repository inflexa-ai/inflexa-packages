## Context

`check` (`install/check.rs`) makes a list of packages, `packages_to_check`: each package whose archive the base does not have, and each package that directly requires a package that moved. It gives the list to `run_load_check`, and each failure that has no row in `check-exceptions.toml` stops the install. The list has no difference between the request of the user and a dependency of a dependency.

Measured on `snakemake` (linux-64, hosted runner): `check` loads 73 modules and starts 42 programs. Two modules (`git`, `slack`) and one program (`bin/pulptest`) fail. The imports take 2.3 s, the programs 30.1 s, because `pulptest` runs into the limit of 30 s.

## Goals / Non-Goals

**Goals:**

- `snakemake` installs, and the result names the dependencies that did not load.
- What the user asked for, what we built, and what worked before the install must still load, else the install stops.

**Non-Goals:**

- A new option, and a change of the time limits.
- The time of `materialize`. It is a proposal of its own.
- The rows of `check-exceptions.toml`. They go on as today.

## Decisions

**1. One table of targets decides, before the code of a package runs.** The search of `load-check` itself (`discover_targets`) finds the targets: each Python module, R namespace, and program. The table (`install/table.rs`) adds all owners of each target. `check` divides the targets into "must load" and "can fail", and gives them to `run_load_check`, which does not search again. A failure reads its owners in the same table. No other place decides.

- The owners come from the records of each package of the prefix, also the ones of the base, and from each file that another package replaced (`original_path`). A package with a file below a module is an owner of that module, because Python loads the parents first. Thus a request with its files below a module of a dependency (`pyqt6-webengine` in `PyQt6/`) is an owner of that module.
- A package has "something to load" when it owns a module, a namespace, or a program that the check starts. A text file in `bin/`, a link script of conda, and a `DESCRIPTION` without a `NAMESPACE` do not count.
- The code of a package cannot change the targets, because the search is complete before the first run.
- The table has a target when a package of the list of `check` owns it. It must load when one of its owners is no dependency (decision 2). Thus a target that the base also owns must load.
- The table also has the files, for a failure of the search itself: a file that the check cannot read belongs to the packages of the file, or of each file below the folder.
- The table also has the name of each record. A package of the list of `check` without a record stops the install, because nothing would load it. An example is a wheel whose `.dist-info` folder has another name than the project.
- The table takes the place of `select_packages` and of `LoadCheckRequest.packages`. Only `install check` used them. The standalone `load-check` gives no table: it searches all targets of a prefix before it loads the first one, and gives the same results as before.

**2. A package must load when one of these is true.** Else it is a dependency.

- The request: `project.toml` of the new generation names it in the section of this environment, by its conda name or a PyPI name. A request of an earlier install counts too, because it is in this file.
- The content of a request in another package: the package has the program `bin/<name>` or the top-level module `<name>` of a request. `snakemake` of bioconda is an archive of 11 KB without a program, and its dependency `snakemake-minimal` has `bin/snakemake`. This is the content of the request only when `check` loads such a package. `jupyter_core` of the base has `bin/jupyter`, but the request `jupyter` adds `jupyter_console`, thus the next rule is for it.
- The content of a request with no name to find: when a request has no target and no package that `check` loads has its name, each package that it requires must load. When such a package has no target too, the packages that it requires must load, and so on: `tensorflow-gpu` requires `tensorflow`, which requires `tensorflow-base` with the module.
- We built it: the project built it (`is_own`), or it comes from the Inflexa channel (`r2_channel`), because each package of this channel passed our gate before its publication. `plan` writes the URL of the channel, without a credential, into `plan.json`, and `check` compares it with the start of the URL in the lock.
- The base has a package of this name. It worked before the install, thus a failure is damage that the install caused.

**3. A failure has one of these answers, in this order:**

1. It is a failure of the check itself: the install stops. `CheckFailure` has an internal field for this, which is not in the JSON. It is for a worker with no place to work, a pipe error, a process that the system cannot start for a lack of resources, and an interpreter that does not start. With a table, the check starts each interpreter that it needs one time without a module or a namespace, before the others. A program that does not start because of its own file (absent interpreter line, wrong format, no permission) is a failure of its package.
2. A row of the exceptions names the target, and its package is an owner, also a package of the base: the failure is accepted. The row comes before "must load", because the catalog has accepted this failure before the install.
3. The target has no owner, or it must load: the install stops.
4. Else it is a warning.

There are two runs of `run_load_check` in one environment: first the targets that must load, then the others. An R crash ends the batch of its package. With two runs, the crash of a dependency cannot hide the result of the requested package, and the code of a dependency cannot break the prefix before the first run. When the first run stops the install, the second one does not start, and the result has no warnings.

One function owns the prefix, from before `materialize_prefix` until it is empty. Thus each exit clears it. Between the two runs, it makes sure that the prefix is still a folder, and `clear` gives the error. An error of `clear` after another error goes to stderr.

**4. The cause is one line.** Only an exit code needs the output of the process as its explanation. A signal and a time limit explain themselves.

- An error of the loader comes first, because it names the library that is absent.
- Else it is the error after the last Python traceback that ended the process: not the one of `Exception ignored` or `Exception in thread`. When the message starts on a later line, as in numpy, the cause has that line. On the two real failures this gives `ImportError: Failed to initialize: Bad git executable.` and `ModuleNotFoundError: No module named 'aiohttp'`.
- Else it is the first line of the detail.

The text comes from the code of strangers, thus it goes through `sanitize_single_line` and has a limit of 300 characters. That function now also escapes the Unicode format characters, which can change the order of a line on a terminal.

**5. `activate` gives the warnings again.** `project-install.sh --json` prints only the result of the last step. `activate` already reads the result of `check`, thus it copies the field `warnings` into its own result. The script does not change.

Not chosen: to load no dependency at all. It is faster, but the user would not hear about a problem before the analysis stops. Not chosen: to add rows to `check-exceptions.toml`. The list would never end, because it depends on what users install.

## Risks / Trade-offs

- A requested package can load, and one of its functions can need a dependency that does not. The warning names this dependency, and the install ends. This is the decision of the user.
- A dependency of an earlier install that this install breaks gives only a warning. Only the base and the requests are the promise of "what worked before". A generation does not keep the warnings of its check, thus nobody can know if the dependency loaded before.
- `load-check` starts no console script of a wheel, as today. A wheel with the program of a request must load its modules, and a console script imports one of them.
- A crash of one dependency of R ends its batch, thus the warning names each package of this batch, and the others of the batch have no result of their own.
- A dependency that hangs still costs 30 s.

## Responsibility map

`check.rs`, `activate.rs`, and `load_check.rs` are in `crates/inflexa-pkg/src/`. The tests go into `crates/inflexa-pkg/tests/install.rs`, if the table names no other place.

`table.rs` and `check.rs` are in `install/`.

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| R1 | A failure of a target that can fail gives one warning, and `check` passes. This is also true for a file that the check cannot read | `check.rs:323`, `table.rs:194` | `scenario_a_dependency_that_nobody_asked_for_does_not_load`, `a_file_of_a_dependency_that_the_check_cannot_read_gives_one_warning` | K1, T3 |
| R2 | A failure of a requested package stops the install, for each kind of request and in each environment, also when an earlier install requested it, and when its files are below a module of a dependency | `check.rs:352`, `check.rs:369`, `table.rs:55` | `scenario_a_package_that_does_not_load`, `a_tool_or_a_wheel_that_does_not_load_stops_the_install`, `a_request_of_an_earlier_install_must_still_load`, `a_request_below_the_module_of_a_dependency_must_load`, `a_request_must_load_also_when_its_program_is_in_a_dependency` | K17 |
| R3 | A failure of a package with the content of a request stops the install: the program or the module with its name, or, for a request without a target, the first packages with a target that it requires | `check.rs:402` | `scenario_the_program_of_a_request_is_in_a_dependency`, `a_module_with_the_name_of_a_request_must_load`, `scenario_a_request_with_nothing_to_load`, `a_package_that_the_request_requires_next_to_its_program_can_fail`, `a_package_of_the_base_with_the_name_of_a_request_is_not_its_content` | K3, K19, C3, C6, K26, T4 |
| R4 | A failure of a package that we built stops the install, also when it is a dependency: a build of the project in each environment and of each generation, and a package of the Inflexa channel | `check.rs:383` | `a_dependency_that_the_project_built_must_load`, `a_package_that_an_earlier_install_built_must_still_load`, `a_dependency_of_the_inflexa_channel_must_load`, `the_input_of_the_build_has_no_credential` | K12, K16 |
| R5 | A failure of a package whose name the base has stops the install | `check.rs:369` | `a_moved_package_of_the_base_must_load`, `a_package_with_the_pypi_name_of_a_package_of_the_base_must_load`, `scenario_a_moved_package_breaks_a_package_of_the_base` | K12 |
| R6 | A failure without an owner stops the install | `check.rs:320` | `scenario_a_failure_that_belongs_to_no_package` | K13 |
| R7 | An R crash in a dependency does not stop the install, and does not hide a failure of the request | `check.rs:276` | `scenario_a_dependency_stops_r` | |
| R8 | A run without a target starts nothing. `run_load_check` without a table loads everything | `load_check.rs:543` | `an_install_can_add_only_a_dependency`, `only_an_environment_with_a_new_lock_is_checked`, `tests/load_check.rs` | |
| R9 | A warning is one line with the environment, the packages, the target, and the cause that explains the failure, without a traceback, a control character, and a format character | `load_check.rs:2031`, `error.rs:192` | `the_cause_is_the_line_that_explains_the_failure`, `a_warning_has_the_last_error_of_a_traceback_in_one_line` | K4, K5, K6, K7, K10, K11, K21, K25, C8, S1, S3, S4 |
| R10 | The results of `check` and `activate` have the same `warnings`. Without a warning, the list is empty | `activate.rs:80` | `scenario_a_dependency_that_nobody_asked_for_does_not_load`, `an_install_can_add_only_a_dependency` | K8 |
| R11 | An install that stops leaves the project as it was | `activate.rs:55` | `scenario_a_package_that_does_not_load`, `scripts/project-install/test.sh` ("a failed check left") | |
| R12 | A row of the exceptions accepts a failure when its package owns the target, also a package of the base, and before "must load" | `check.rs:313` | `the_rows_of_the_base_do_not_stop_an_install`, `a_row_accepts_no_failure_of_another_package`, `a_row_of_the_base_accepts_a_target_that_a_dependency_also_has` | C2, K18, S5, T9 |
| R13 | A failure of the check itself stops the install. A program that the system refuses for its own file, and a time limit, are failures of the package | `check.rs:311`, `load_check.rs:490`, `load_check.rs:1754` | `a_check_that_has_no_place_to_work_stops_the_install`, `a_lack_of_resources_is_no_failure_of_a_program`, `a_process_that_reaches_the_time_limit_is_a_failure_of_its_package`, `a_program_that_the_system_cannot_start_is_a_failure_of_its_package` | C1, C5 |
| R14 | A new request for a dependency that gave a warning loads the environment again | `check.rs:186` | `scenario_a_later_request_names_a_dependency_that_gave_a_warning` | |
| R15 | A target that a package of the base also owns must load, also when a dependency replaced the file | `table.rs:91`, `check.rs:320` | `a_dependency_that_replaces_a_program_of_the_base_must_load`, `a_wheel_that_replaces_a_module_of_the_base_must_load` | K2 |
| R16 | After each exit, the prefix is an empty folder, and the result has the first error. When the code replaced the prefix, `check` exits `1` and deletes nothing | `check.rs:218`, `check.rs:278` | `a_file_of_the_base_that_nobody_can_read_leaves_an_empty_prefix`, `an_error_before_the_check_of_the_dependencies_stops_the_install`, `the_check_deletes_nothing_when_the_code_replaces_the_prefix` | C4, C7, K22, K23, S6 |
| R17 | An interpreter that does not start stops the install, for Python and R, also when R is a dependency | `load_check.rs:1201`, `load_check.rs:1472` | `scenario_an_interpreter_does_not_start`, `an_interpreter_that_is_a_dependency_must_start` | K20 |
| R18 | A package of the list of `check`, also a dependency, that has no record in the prefix stops the install | `check.rs:266` | `scenario_a_package_that_the_check_does_not_find` | T1 |

### Access

`check` reads the project and writes nothing in it. Only `activate` makes a generation. This change adds two reads of `check`: `project.toml` of the new generation and of the active one, for the names of the requests. It adds no writer.

| Caller | Action | Owner of the data | Answer |
| --- | --- | --- | --- |
| The code of a package, in `check` | change the prefix | `check` | Yes, as today. The prefix is deleted after each environment |
| The code of a package, in `check` | write the project | the user | No: the mount is read-only |
| The code of a package, in `check` | forge a result, for example hide a failure or make a false warning | `check` | Possible, as today: the check is no security gate |

### Copies

| Copy | Key | Writer | Invalidation | Maximum staleness |
| --- | --- | --- | --- | --- |
| The URL of the Inflexa channel in `plan.json` | the install (`--id`) | `plan`, without a credential | the install folder goes away at the end | none: a package of an earlier install from another `r2_channel` counts as a dependency |
| `warnings` in the result of `activate` | the sha256 of the generation (`content`) | `activate`, from the result file of `check` | `activate` refuses a result for other bytes | none |

A generation does not keep its warnings. An install that changes no archive and no requested name in an environment does not load it again, thus it gives no warning for it. A new request can name a dependency that gave a warning. Then the archives are the same, but the package must now load, thus `check` loads the environment again (R14).

### Concurrency

| Pair | Result |
| --- | --- |
| The first run and the second run in one prefix | One after the other, the packages that must load first |
| Two dependencies in the second run | At the same time, as today. Each one has its own home and temporary folder |
| Two installs of one project | As today: `activate` refuses the second one |

### Decisions about the open questions

- A package that the base has, and that the install moves or breaks, stops the install (R5). It worked before, and other analyses of the project use it.
- The time limit of a dependency stays at 30 s. A shorter limit could give a false warning for a slow and healthy program.
