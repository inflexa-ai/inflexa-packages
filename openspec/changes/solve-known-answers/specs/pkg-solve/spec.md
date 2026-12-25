## ADDED Requirements

### Requirement: A known answer replaces a solve
`inflexa-pkg solve` SHALL keep the answer of each solve of one environment, platform, and ecosystem, and SHALL not run a solve only to decide if a set of requirements solves when a kept answer decides it (a solve that gives the lock, a `reason`, or the names in a failure still runs):
- When a solution satisfies each requirement of a set, the set solves. A solution satisfies the project requirements of its own solve, each base package that it holds by name, and the pin of each base package that it holds at its base version.
- When each requirement of a set that cannot solve is in a larger set, the larger set cannot solve. The pin of a base package includes the requirement of that package by name.

An answer SHALL come only from a real solve. The text of a failure and the `needed_by` of an earlier move SHALL only select the set that `solve` tries next. An answer of a relaxed solve, and an answer of the solver that explains a Tier 4 conflict, SHALL not mix with the other answers, because those solves have other candidates.

`moved`, `dropped`, `needed_by`, `reason`, `suggestion`, `pin`, the lock, and the exit code SHALL be equal to the ones of a `solve` that runs each solve. The text of the solver in `reason` can list equal alternatives in another order in each run.

#### Scenario: The moves of one requirement share their cause
- **WHEN** one project requirement forces each of `N` moves alone, pass 2 moves only these packages, no other project requirement conflicts with the pin of a base package, and the failure of pass 1 names the requirement and the first of them
- **THEN** the trials and the explanations of the `N` moves cost exactly `N + 1` solves after pass 2, without the search of `pin`, and each move has its own `reason`

#### Scenario: A move with another cause does not get the cause of the move before it
- **WHEN** the request alone forces the move of one base package, and the request together with a kept base package forces the move of the next one
- **THEN** `needed_by` of the first move holds exactly the request, and `needed_by` of the second move holds the request and the pin of the kept base package

#### Scenario: The solver names no useful requirement
- **WHEN** the text of each failure names no requirement, or names wrong ones
- **THEN** the result is the same as with the correct names, and only the count of solves can grow

#### Scenario: A request that moves many native libraries
- **WHEN** a channel has the real records of the catalog and of the solution of `gdal 3.9.*`, and `[dependencies]` requests `gdal 3.9.*`
- **THEN** `solve` gives the drops and the moves of that request, each with its `needed_by`, and the count of solves is exactly the count that the test states

### Requirement: The trial of a hint explains nothing
The solve that proves a hint SHALL run no solve for a `needed_by`, a `reason`, a `pin`, or a minimal chain, because the hint reads only the packages and the outcome of that solve. Its packages and its outcome SHALL be equal to the ones of a solve with explanations, when no operational error stops an explanation.

#### Scenario: A solve without explanations gives the same packages
- **WHEN** the same request runs with and without explanations, for a request that moves a base package and for a request that drops some of them
- **THEN** the packages are equal, the solve without explanations gives no move and no drop, and the two counts of solves are exactly the counts that the test states
