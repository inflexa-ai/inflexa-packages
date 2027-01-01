# Design

| Rule | Place | Test |
| --- | --- | --- |
| L1. Only a conda package that the project has in another archive is hidden. Each other change gives the complete environment | `layer.rs`, `split` | `scenario_a_package_of_the_base_that_leaves_gives_the_complete_environment`, `scenario_a_move_that_changes_another_package_gives_the_complete_environment` |
| L2. The mount shows exactly the complete environment: no old file, and no folder that only the old package had (Python imports such a folder as a namespace) | `layer.rs`, `paths_of` and `hide` | `scenario_a_package_of_the_base_moves` (Linux), and `diff -r` of the two trees on a real mount in `scripts/project-install/test.sh packages` |
| L3. A place that refuses the whiteout gives the complete environment, and the prefix is empty before | `layer.rs`, `can_hide` | `scenario_a_place_without_whiteouts_gives_the_complete_environment` (macOS) |
| L4. The check compares the prefix with the lockfile before it loads a package, and after each result but "passed" the complete check decides | `install/check.rs`, `project-install.sh` | as before |
| L5. A script of a moved package of `tools` gets the interpreter that its new archive requires | `scripts.rs`, `set_interpreters` | `scenario_a_tool_that_moves_gets_the_interpreter_of_its_new_archive` (Linux) |

`gone` is the one set of the hidden paths. `has_room_for` reads it to let a new package take such a path, and `hide` writes it.

## Not done

Wheels, packages that leave, `default` beside a named environment, and the work folder of a Mac outside of a volume. A script of a package of `tools` that stays keeps its first line, also when a package that it requires moves and now requires another interpreter. No real package is known for it.
