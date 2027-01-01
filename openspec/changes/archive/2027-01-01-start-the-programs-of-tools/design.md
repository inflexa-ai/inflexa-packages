# Design

| Rule | Place | Test |
| --- | --- | --- |
| T1. A script of `bin/` of `tools` gets the interpreter of `tools` in its first line when its package requires the package of this interpreter, directly or through others. Each other script stays, because `bcftools` requires no Python and its plot scripts need the matplotlib of `default` | `materialize/scripts.rs` | `a_script_gets_the_interpreter_that_its_package_brings`, `a_package_brings_the_programs_of_the_packages_that_it_requires`, `scenario_a_script_of_tools_gets_the_interpreter_that_its_package_brings`, `scenario_a_script_keeps_an_interpreter_that_its_package_does_not_name`, `check_modules_of_tools` in `check.sh` |
| T7. A shell script that names `CONDA_PREFIX` gets this variable and the `PATH` of its tool. Only this text counts, and only with `sh`, `bash`, `csh`, or `tcsh` in the first line | `materialize/scripts.rs`, `names_conda_prefix` | `only_a_shell_script_gets_the_environment_of_its_tool`, `scenario_a_script_of_tools_gets_the_interpreter_that_its_package_brings`, `scenario_a_shell_script_names_the_folder_of_its_tool` |
| T2. The file of `pkg-cache` never changes, because it can be a hard link | `materialize/scripts.rs`, a new file and a rename | `scenario_a_script_of_tools_gets_the_interpreter_that_its_package_brings` |
| T8. The record of a package in `conda-meta/` has the sha256 and the size of each script as it is in the prefix. Without this, the check of a base refuses the script, because it is not the file of `pkg-cache/` | `materialize/scripts.rs`, `record_changes`, and `check.sh` | `scenario_a_script_of_tools_gets_the_interpreter_that_its_package_brings`, `minimap2` in the fixture of `scripts/base-catalog/test.sh` |
| T3. The check starts a program of `tools` with the `PATH` of a session and with `default` of the new generation at `/opt/env` | `install/check.rs`, `install/layer.rs`, `load_check.rs` (`default_prefix`) | `scenario_a_script_of_a_tool_finds_its_own_interpreter`, `scenario_a_tool_uses_an_interpreter_of_default`, `scenario_the_ready_default_of_a_tool_is_another_environment`, `the_program_of_a_tool_replaces_the_ready_default` |
| T4. A program does not start when the system refuses it, when it is a link with no target, when it ends with 126 or 127, or with an error and the message of its interpreter for an absent part. Each other error is a start | `load_check.rs`, `is_started`, `CliCheckOutcome::NotStarted` | `a_program_that_does_not_find_its_parts_is_not_started`, `scenario_the_system_cannot_start_a_program_of_a_tool` |
| T5. An install stops when no main program of a requested tool starts. Each other one that does not start is a warning, because a tool with no program of its name (`entrez-direct`) has only main programs. The text of such a stop first gives the next step. A crash of a main program stops the install, as before. In `default`, nothing changes | `install/check.rs` | `scenario_only_the_main_program_of_a_tool_must_start`, `scenario_one_program_of_a_tool_without_its_name_does_not_start` |
| T6. An older base gets no layer after the next release | `FILES_SINCE` | `scenario_the_files_of_a_prefix_name_their_first_release` |

## Why only the interpreter

The first version of this change gave each script the `PATH` and the `CONDA_PREFIX` of the tool. `plot-vcfstats` of `bcftools` is a Perl script that starts `python3` by its name. With the `PATH` of the tool it got a Python without matplotlib, and it stopped. With only the interpreter, each program that a tool starts by its name is the one of the session, as before.

A shell script that names `CONDA_PREFIX` is the exception (T7): its author says that it means the folder of the tool. `sirius` and 10 programs of `orthofinder` are such scripts, and no script of `bcftools` is one.

## Not done

- A program that starts `python3` or `perl` by its name gets the one of `default`, as before, but for T7.
- The variables that a package sets in `activate.d`, and `CONDA_PREFIX` for a program that is no shell script. `mview` is a Perl script that needs it, thus its install stops.
- The check knows only the messages in the list of T4. A `SyntaxError` of Python and a module that Node does not find count as a start.
- A tool whose programs all fail gives only warnings when it also has a Python module with its name.

## Concurrency and copies

No new shared state. The new lines are in the prefix of one install, and two installs of one project still meet only at the rename of `activate`.
