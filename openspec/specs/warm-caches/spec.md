# warm-caches Specification

## Purpose
Defines the warm caches of Numba and Matplotlib in the base catalog image: the workloads that make them, the record of the entries that a later run loads, and the replay in the `runtime` image that proves each recorded entry. With these caches, the first analysis of a user does not wait for the compiler of Numba.

## Requirements

### Requirement: Warm workloads
The directory `warm/` beside the lockfile SHALL hold one script `<package>.py` for each package with a warm workload. A workload SHALL use no network and SHALL write no file. The repository SHALL hold the workloads of `matplotlib`, `scanpy`, `scvi-tools`, `pertpy`, and `cell2location`.

#### Scenario: A workload whose package is not in the catalog does not run
- **WHEN** `warm/` holds a script and its package is not installed in `/opt/env`
- **THEN** the build prints the name of the script and does not run it, and the record has no row for it

### Requirement: The build makes the caches and their record
`scripts/base-catalog/build.sh` SHALL run each workload with the Python of the catalog at `/opt/env`, as uid 1000 that cannot write to `/opt/env`, with `NUMBA_CPU_NAME=generic`, and SHALL stop when this variable has another value or is absent. It SHALL pack the caches into `warm-cache/numba-cache/` and `warm-cache/matplotlib_config/`. Then it SHALL replay each workload on a new copy of the caches, and `warm-cache/record.json` SHALL hold for each workload the SHA-256 of its script and the entries that the replay loaded and did not compile again. A workload that fails SHALL stop the build. A workload that compiled entries and loads none of them SHALL stop the build.

#### Scenario: The record holds only entries that a later run loads
- **WHEN** a workload calls a function that Numba compiles again on each run
- **THEN** the build prints the entry and the record does not hold it

#### Scenario: A workload with no entry that a later run loads stops the build
- **WHEN** a workload compiles entries and its replay loads none of them
- **THEN** the build exits with a non-zero code and names the workload

#### Scenario: A directory without a workload stops the build
- **WHEN** `warm/` is absent, or holds no script of an installed package
- **THEN** the build exits with a non-zero code and names the directory

#### Scenario: A font list without the fonts of the catalog stops the build
- **WHEN** the workload of `matplotlib` finds no font of `/opt/env/fonts` in its font list
- **THEN** the build exits with a non-zero code

#### Scenario: A build without the CPU of the contract stops
- **WHEN** `NUMBA_CPU_NAME` is absent or is not `generic` in the builder image
- **THEN** the build exits with a non-zero code and names the variable

### Requirement: The check replays each workload in the runtime image
`scripts/base-catalog/check.sh` SHALL run each workload in the `runtime` image as uid 1000 with no network and no Linux capability, with `base-env/` read-only at `/opt/env`, on a new writable copy of the caches for each workload. The check SHALL fail when a recorded entry does not load or compiles again, and SHALL name at most 10 of these entries and give the count of the others. The check SHALL fail when the workloads of the record are not the workloads of `warm/` whose packages are installed, or when a script has another SHA-256 than its record. The check SHALL print, for each workload, the count of the recorded entries, of the entries that compiled again, and of the entries that did not load.

#### Scenario: The caches of a build pass
- **WHEN** `check.sh` runs on the image of a build
- **THEN** each workload reports `0 compiled again, 0 not loaded`

#### Scenario: A link below the caches stops the check
- **WHEN** the image holds a link below `warm-cache/`
- **THEN** `check.sh` exits with code `1`, names the link, and opens no file of the image

#### Scenario: A recorded entry that no run loads fails the check
- **WHEN** the record names an entry that the workload does not load
- **THEN** `check.sh` exits with code `1` and names the entry

#### Scenario: An absent entry fails the check
- **WHEN** the image does not hold the file of a recorded entry
- **THEN** `check.sh` exits with code `1` and names the entry

#### Scenario: An index that Numba ignores fails the check
- **WHEN** the index of a recorded entry names another version of Numba
- **THEN** `check.sh` exits with code `1` and names the entry

#### Scenario: A record without a workload fails the check
- **WHEN** the record has no row for a script of `warm/` whose package is installed
- **THEN** `check.sh` exits with code `1` and names the script

#### Scenario: Another script than the recorded one fails the check
- **WHEN** a script of `warm/` has other bytes than the script of the build
- **THEN** `check.sh` exits with code `1` and names the script
