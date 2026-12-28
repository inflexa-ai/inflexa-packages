## ADDED Requirements

### Requirement: The threads of preprocessCore start and give the correct result
The generator SHALL patch the source of `preprocessCore`, so that no function asks for a thread stack of a fixed size, and so that the threads of `subColSummarizeMedianpolish` compute the median polish. The patch SHALL be in the table of overrides, and the generator SHALL write it into the recipe directory as `threads.patch`. The rules for a patch that does not apply SHALL be the same as for `compute-at-first-use.patch`, and the report of an ad hoc package SHALL name the effects of this patch.

#### Scenario: The patch of preprocessCore
- **WHEN** the catalog has `preprocessCore`
- **THEN** the recipe lists `threads.patch`, and the recipe directory has the file

#### Scenario: The patch of preprocessCore does not apply
- **WHEN** the source of `preprocessCore` has other text where the patch changes it
- **THEN** a run of the catalog fails and names `preprocessCore` and `threads.patch`, and an ad hoc run leaves the patch out and names its effects
