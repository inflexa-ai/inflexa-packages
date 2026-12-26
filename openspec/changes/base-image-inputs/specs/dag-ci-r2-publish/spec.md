## ADDED Requirements

### Requirement: A lost connection does not stop a download
Each download of an archive by its SHA-256 in `inflexa-catalog` SHALL make three attempts at most, with a pause of 3 seconds after the first one and of 6 seconds after the second one. An attempt SHALL ask the URLs of the archive in their order until one gives the archive. Another attempt SHALL follow only when at least one URL of the attempt had a network error, an HTTP error status, or a redirect that is not permitted. A wrong SHA-256 is no such error. The error of the command SHALL name the cause of each URL in the last attempt. A connection SHALL have a limit of 15 seconds, and a server that sends no byte for 60 seconds SHALL count as a network error.

#### Scenario: A server closes the first connection
- **WHEN** the only URL of a source closes the first connection with no answer, and gives the archive on the second one
- **THEN** the command succeeds with two connections

#### Scenario: A server that never answers
- **WHEN** the only URL of a source closes each connection with no answer
- **THEN** the command fails after three connections, and its error names the network error

#### Scenario: An archive with a wrong SHA-256
- **WHEN** the only URL of a source gives an archive with a different SHA-256
- **THEN** the command fails after one connection

#### Scenario: An HTTP error status
- **WHEN** the only URL of a source answers with status 403, and gives the archive on the second connection
- **THEN** the command succeeds with two connections

#### Scenario: Each URL has a different cause
- **WHEN** the first URL of a source gives an archive with a different SHA-256, and the second URL answers with status 404 each time
- **THEN** the command fails after three attempts, and its error names the wrong SHA-256 and the status 404

#### Scenario: A server that takes the connection and is silent
- **WHEN** the only URL of a source takes each connection and sends no byte
- **THEN** the command fails with a network error after 235 seconds at most
