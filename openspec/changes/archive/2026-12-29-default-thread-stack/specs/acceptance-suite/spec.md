## ADDED Requirements

### Requirement: The suite starts the threads of preprocessCore
A load of `preprocessCore` does not show a thread that cannot start. The suite SHALL call each function of `preprocessCore` that starts a thread, with one thread and with more than one, and SHALL compare the result with known values.

#### Scenario: A thread runs the wrong function
- **WHEN** `subColSummarizeMedianpolish` gives the medians in place of the median polish
- **THEN** the test of `preprocessCore` fails
