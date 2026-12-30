## ADDED Requirements

### Requirement: The disk has room for a large source before a build
When a source archive of a recipe unpacks to more than 1 GiB, `install build` SHALL compare the free disk of its work folder with one sum: 3 times the unpacked size of the source archives of all its recipes together, plus 4 times the size of the largest one. When the free disk is smaller, it SHALL exit `1`, SHALL name the two numbers, and SHALL start no build. The two numbers SHALL never be equal in the message. A git source has no known size and SHALL add nothing. An install without such a source archive SHALL not read the free disk.

#### Scenario: The disk is too small for the sources
- **WHEN** two sources unpack to 1 PiB each, and a third one comes from git
- **THEN** `build` exits `1`, says that the builds can use 10 PiB (in GiB), names the free disk, runs no build, and leaves no archive

#### Scenario: The disk is exactly large enough
- **WHEN** one source unpacks to 2 GiB, and the free disk is 14 GiB
- **THEN** the builds start

#### Scenario: Many small sources
- **WHEN** 20 sources unpack to 1 GiB each
- **THEN** the builds start with each free disk
