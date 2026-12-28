# Design

## Context

`check` loads each module, namespace, and program of a package that must load. `claims_of` decides which packages these are. One failure stops the install, and the person has no way out.

These packages work without the check on `linux-64` and `linux-aarch64`, each with one real function, in plain Python and conda images:

| Package | Main part | Side parts that do not load |
| --- | --- | --- |
| `duckdb` | module `duckdb` | `adbc_driver_duckdb` |
| `mdanalysis` | module `MDAnalysis` | `doc.sphinx.source.conf` |
| `mdtraj` | module `mdtraj` | `examples.test_examples` |
| `meme` | program `meme` | 7 of 107 programs (`/bin/csh` and another interpreter are absent) |
| `bedops` | program `bedops` | 9 of 41 programs (`/bin/tcsh` is absent) |

## Goals / Non-Goals

**Goals:** a side part does not stop an install, and the person sees its name. A package whose main part is broken still stops.

**Non-Goals:** the check of the public packages, and which packages must load (`claims_of`).

## Decisions

### 1. The name decides

The main parts are the ones with a name of the package. The rule reads only names, before any code of a package runs, and it names no package.

Each R namespace is a main part, also without the name. An R package has one namespace, thus nothing changes for R. R loads many namespaces in one process, and a crash of it does not show which one is broken. With a namespace as a side part, such a crash of a dependency gave a warning about the requested package.

| Alternative | Why not |
| --- | --- |
| The kind of the part: a folder name, an optional requirement, an absent interpreter | Three rules, and a look at the text of an error |
| One part loads | A suite passes with 1 of 43 programs |
| A share of the programs | `bedops` fails at 90 %, and the number has no reason |

The price: a broken second program, for example `bowtie2-build` of `bowtie2`, is only a warning. The owner of the project gets this price as a decision with the merge. The price is also there when a dependency replaces a side part of a package of the base: this stopped the install before, and it is a warning now.

### 2. No part has the name

Then each part must load, as before. Of the 1,370 frequent PyPI packages with a module, 71 have more than one part, and 12 of these have no part with the name. Some of the 12 have a top-level `docs`, `examples`, or `tests` by mistake, thus these names are side parts there, as a folder and as a file. When a package has only such parts, each part must load.

### 3. The name of a request only adds a main part

A request can have its content in another package: the request `x` with the program `bin/x` in `x-core`. `claims_of` already makes `x-core` a package that must load, thus `bin/x` is a main part of it.

The name of a request never decides about the other parts. With a request that selects the main parts, an unrelated request changes the rule for another package: with the request `parallel` of conda, the namespace `parallel` of `r-base` was its only main part, and each other part of `r-base` was a side part. A condition for the package of the request does not repair this: a file `bin/x` with only data also counted as the content of the request.

The price: when `x-core` has no part with its own name, a broken second program of `x-core` stops the install, as before this change. The five packages above have a part with their own name.

A regular file that is no program is no part, and not a side part. `main_parts` gives it to the first run, which passes over it or stops the install. A helper that is a link with no target is a broken helper, thus a side part, and the warning names it.

### 4. One line for each package

`meme` has 7 side parts that do not load. One line names all of them with the first cause, and the JSON has each part with its cause. The line does not say that the package loads: a side part can also belong to a dependency that does not load, and a main part can have a row in the exceptions. The line has no limit for the number of parts, because #158 wants each one in the message. The programs of the package are the limit.

## Responsibility map

| Id | Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- | --- |
| S1 | Only `claims_of` decides which packages must load. | `check.rs` `claims_of` | `scenario_a_dependency_that_nobody_asked_for_does_not_load` | |
| S2 | Only `main_parts` decides which parts of these packages must load, before the code of a package runs. | `table.rs` `main_parts` | `scenario_no_part_has_the_name_of_the_request` | |
| S3 | A main part that does not load stops the install. | `check.rs` `load_in` | `scenario_the_main_part_of_a_request_does_not_load`, `an_r_namespace_of_a_request_is_a_main_part` | K2, C17 |
| S4 | Each package that must load and has a part has a main part. | `table.rs` `main_parts` | `scenario_no_part_has_the_name_of_the_request`, `a_file_with_the_name_of_the_request_that_nothing_starts_is_not_its_main_part` | K5, T15 |
| S5 | Each side part that does not load is in the message and in the JSON. | `check.rs` `load_in`, `lines_of_side_parts` | `scenario_a_side_part_of_a_request_does_not_load`, `a_dependency_replaces_a_side_part_of_the_base` | K3, K4, K8, K9, T17 |
| S6 | A file that the check cannot read, and that is no target, is no side part. | `check.rs` `load_in` | `a_file_of_a_request_that_the_check_cannot_read_stops_the_install` | C15 |
| S7 | The name of a request only adds main parts. It makes no main part of a package a side part. | `table.rs` `main_parts` | `the_name_of_another_request_makes_no_side_part`, `the_name_of_a_request_shows_a_main_part_in_each_package`, `a_file_of_a_request_hides_no_main_part_of_another_package` | K1, K7, T16, C18 |
| S8 | A regular file of `bin/` that is no program is no part and no side part. The check passes over it, or the install stops. A link with no target, or to a folder, is a broken part. | `table.rs` `main_parts`, `load_check.rs` `is_no_program` | `a_file_with_the_name_of_the_request_that_nothing_starts_is_not_its_main_part`, `a_link_out_of_a_ready_prefix_to_a_file_that_nothing_starts_is_a_failure`, `a_side_part_that_is_a_link_with_no_target_is_a_warning` | K5, T15, T18, T20 |
| S9 | An interpreter that does not start stops the install, also when only a side part needs it. This is the rule of before. | `check.rs` `load_in` | `scenario_an_interpreter_does_not_start` | K6 |

`main_parts` keeps no copy of state, and `check` has no operation that runs at the same time as another one of its environment.
