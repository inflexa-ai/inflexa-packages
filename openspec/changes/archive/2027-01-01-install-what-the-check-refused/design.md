# Design

| Rule | Place | Test |
| --- | --- | --- |
| The check uses no option of Python but `-c`, and the driver reads no attribute that only Python 3 has | `load_check.rs` | `scenario_a_tool_with_python_2_7`, and the Python of `tests/load_check.rs` takes only `-c`. The driver ran by hand in Python 2.7.18 |
| A link to a folder in `bin/` is no program. A folder in the place of a program, and a link out of the prefix, stay failures | `load_check.rs`, `is_no_program`, also for `install/table.rs` | `scenario_a_link_to_a_folder_in_bin_is_no_program`, `a_file_with_the_name_of_the_request_that_nothing_starts_is_not_its_main_part` |
| No `src/*.o` and no `src/*.so` of a repository goes into a build | `builder.rs`, `build_script` | `a_github_source_pins_the_commit_and_enters_the_subdir` |

Not done: `pysb` (F13), and a compiled file in a folder below `src` or with another suffix.
