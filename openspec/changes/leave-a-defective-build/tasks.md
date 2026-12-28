# Tasks

## 1. The solve

- [x] 1.1 A defective build is no preferred candidate: `scenario_the_base_has_a_defective_build`.
- [x] 1.2 The record of the base counts when only the one of the project is defective.
- [x] 1.3 Another channel marks nothing.
- [x] 1.4 A correction that cannot install stops.

## 2. The report

- [x] 2.1 `corrected` in the result of `solve` and `lock`, one time for each defect.
- [x] 2.2 The reason: bounds, escape, and an error that stops nothing.
- [x] 2.3 No mark, no new request.

## 3. Install and the real base

- [x] 3.1 An install takes the correction, loads it, and keeps its archive.
- [x] 3.2 The comparison with `main`.
- [x] 3.3 `README.md`.

## 4. One owner for each question

- [x] 4.1 A loss compares with the version of the base: `scenario_the_corrections_change_the_version_of_a_request`.
- [x] 4.2 `install lock` alone decides `corrected`: `scenario_a_removal_and_a_second_defect`, `scenario_a_new_base_and_a_defect`.
- [x] 4.3 A message advises only an install that a solve proved.
- [x] 4.4 The comparison with `main`.

## 5. One reference

- [x] 5.1 The solve with the defective archives comes first and gives the order: `scenario_a_request_moves_a_defective_package`.
- [x] 5.2 Two defective archives give no hint.
- [x] 5.3 The comparison with `main`, and the time before and after.

## 6. A reference for each input

- [x] 6.1 The project has the correction already: `scenario_a_request_excludes_the_correction_that_the_project_has`.
- [x] 6.2 The solve with the defective archives fails: the base is the reference.
- [x] 6.3 A defect in the solve of the removals does not decide.
- [x] 6.4 Random channels against a brute force: earlier installs, wheels, and no reference.
- [x] 6.5 The comparison with `main`.
