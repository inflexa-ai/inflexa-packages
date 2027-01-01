# Design

`lock` has the base of its solve, the active generation, and the final locks of the new generation. Thus `lock` calculates `removed`, `left`, and `changed` one time, and it writes them into `plan.json`, as it does for `left_out`. `activate` only reports them. A second reader of the base would need a proof that it reads the base of the solve.

| Rule | Place | Test |
| --- | --- | --- |
| C1. `lock` calculates the three lists with the base of its solve | `lock.rs`, the end of `lock` | the tests of `changed`, `left`, and `removed` |
| C2. `activate` reads no base | `activate.rs`, `activate` | each test that activates: the step has no argument for a base |
| C3. An active generation that changes after `plan` stops `activate` | `activate.rs`, `ProjectChanged` | `scenario_two_installs_from_one_generation` |
| C4. An environment that the active generation has is compared with this one only. A new one is compared with the base: `tools` with `tools`, each other one with `default` | `removed.rs`, `changes`, and `channels.rs`, `start_in_base` | `a_new_environment_names_what_changed_from_the_base`, `a_first_install_names_the_wheel_of_the_base_that_moved`, `a_first_install_names_the_package_of_the_base_that_left` |
| C5. For a new environment, a package of `left_out` is not in `left` too. An environment that was there names it in both, because it had the package | `removed.rs`, `changes` | `scenario_a_named_environment_leaves_out_what_no_request_needs`, `an_environment_that_was_there_names_what_left_it` |
| C6. `left_out` and `left` compare the names of conda without the case. A request needs no such rule: the solver finds no package whose name has a capital letter | `licenses.rs`, `LeftOut::is` | `a_conda_name_with_a_capital_letter_is_the_same_package` |
| C7. The script test asserts the move of `numpy` only on its own base. The base of the acceptance run can have the version already | `scripts/project-install/test.sh`, `case_packages` | the job of the pull request |
