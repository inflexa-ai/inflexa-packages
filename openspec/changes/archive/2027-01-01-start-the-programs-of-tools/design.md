# Design

Tried on the real `orthofinder` (2027-01-01): 1 of 11 programs start before the change, 11 of 11 after it.

| Rule | Place | Test |
| --- | --- | --- |
| T1. A script of `bin/` of `tools` whose interpreter is not in the prefix gets the environment of the tool in its first line. Each other script stays | `materialize/scripts.rs` | `a_script_that_finds_its_interpreter_outside_of_the_prefix_gets_the_environment`, `scenario_a_script_of_tools_gets_the_environment_of_its_tool` |
| T2. The file of `pkg-cache` never changes, because it can be a hard link | `materialize/scripts.rs`, a new file and a rename | the same scenario |
| T3. The check starts a program of `tools` with the `PATH` of a session and with `default` of the new generation at `/opt/env` | `install/check.rs`, `install/layer.rs`, `load_check.rs` (`default_prefix`) | `scenario_a_script_of_a_tool_finds_its_own_interpreter`, `scenario_a_tool_uses_an_interpreter_of_default` |
| T4. A program does not start when it ends with 126 or 127, or with an error and the message of its interpreter for an absent part. Each other error is a start | `load_check.rs`, `is_started` | `a_program_that_does_not_find_its_parts_is_not_started` |
| T5. An install stops when no main program of a requested tool starts. Each other one that does not start is a warning, because a tool with no program of its name (`entrez-direct`) has only main programs. A crash of a main program stops the install, as before. In `default`, nothing changes | `install/check.rs` | `scenario_only_the_main_program_of_a_tool_must_start`, `scenario_one_program_of_a_tool_without_its_name_does_not_start` |
| T6. An older base gets no layer after the next release | `FILES_SINCE` | `scenario_the_files_of_a_prefix_name_their_first_release` |

## Not done

- A program that is no script and starts `python` by its name gets the Python of `default`, as before.
- The variables that a package sets in `activate.d`.
- Accepted: a workflow manager that is a shell script (`nextflow`) gives its steps the `PATH` of the tool first.

## Concurrency and copies

No new shared state. The new lines are in the prefix of one install, and two installs of one project still meet only at the rename of `activate`.
