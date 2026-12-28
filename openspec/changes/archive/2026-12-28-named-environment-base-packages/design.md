# Design

## Context

`packages_that_must_load` has the rule "a package of the base must load, because it worked before the install". A named environment is a copy of the base. A request there moves many packages that nobody asked for, thus this reason is not one for a named environment.

## Goals / Non-Goals

**Goals:** a request in a named environment installs when its own packages load.

**Non-Goals:** a smaller named environment, a change of the solver, the repair of a failed install.

## Decisions

### 1. The base has no promise in a named environment

One function, `claims_of`, decides for each package, and the text uses the same answer. The base has a package when a package of the base has one of its names, in any version and from any source. `msgpack-python` of conda in place of the wheel `msgpack` is thus the package of the base. Such a package is a dependency in a named environment, unless a request names it, it is the content of a request, or the project built it. Many packages of the base come from the Inflexa channel, thus the channel alone is no reason to stop. A package of the Inflexa channel that the base does not have must still load. When a later install requests a package that gave a warning, `check` loads it again, and a failure then stops the install.

Not chosen: `solve` drops each package that nobody asked for from a named environment. It gives no warning, but it changes the order of the tiers, in which a move comes before a drop.

### 2. One line of text

About 30 lines are no message for a person. The line has the count and the names, and says that no request of this environment names them. It says nothing about another environment, because the same install can change that one too. These warnings keep a line of their own:

- a target with an owner that is not in the base, because it has another reason
- a batch of R packages, because one of them ended the process and the other ones can load

Each entry with its cause stays in the JSON result. A package of the base that a request requires is in the one line too: the request itself loaded.

## Responsibility map

| # | Rule | Enforced by | Test | Findings |
| --- | --- | --- | --- | --- |
| N1 | One decision for each package, by all its names. It must load when the project built it, a request names it, or it is the content of a request. Else, when the base has it, it must load only in `default` and `tools`. Else it must load only when it comes from the Inflexa channel | `claims_of` in `install/check.rs` | `scenario_a_request_of_a_named_environment_breaks_a_package_of_the_base`, `a_package_of_the_inflexa_channel_can_fail_only_when_the_base_has_it`, `a_package_with_another_conda_name_is_the_one_of_the_base`, `a_package_of_the_base_that_the_project_built_must_load_in_a_named_environment`, `the_content_of_a_request_that_the_base_has_must_load_in_a_named_environment` | K1, C2, S3, C12, K14, K15, K16 |
| N2 | A request of the named environment must load, also when the base has it | `claims_of` | the second part of the first test of N1 | |
| N3 | In `default` and `tools`, a package of the base must load | `claims_of` | `scenario_a_moved_package_breaks_a_package_of_the_base`, `a_moved_package_of_the_base_must_load` | K8 |
| N4 | The text has one line for the packages of the base, by the decision of N1, and one for each other warning | `load_in`, `line_of_base` | the first test of N1, `a_package_with_another_conda_name_is_the_one_of_the_base` | K5, K7, C12 |
| N5 | The JSON result of `check` and `activate` has each failure | `load_in`, `activate` | the first test of N1 | |
| N6 | A package of the Inflexa channel that the base does not have must load, in each environment | `claims_of` | `a_package_of_the_inflexa_channel_can_fail_only_when_the_base_has_it` | K1, S3 |
| N7 | A target that a dependency outside the base shares with a package of the base stops an install in `default` and `tools`, and gives a line of its own in a named environment | `claims_of`, `load_in` | `scenario_a_dependency_replaces_a_file_of_the_base` | K3, C1, S2 |
| N8 | A package is not in the line of the base only because its batch crashed | `load_in` | `a_batch_of_r_packages_of_the_base_is_not_in_the_line_of_the_base` | K4, K17 |
| N9 | No warning says anything about another environment | `line_of_base` | the first test of N1 | K6, S4, K12 |
| N10 | A name with a control character stays in its line | `sanitize_single_line` in each line of `install/check.rs` with names | `a_name_with_control_characters_stays_in_its_line` | S5 |

No cache, no access rule, and no concurrent operation changes.
