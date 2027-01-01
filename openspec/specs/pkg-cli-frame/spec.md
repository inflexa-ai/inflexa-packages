# pkg-cli-frame Specification

## Purpose
Defines the static `inflexa-pkg` command-line frame, unified error and exit-code contract, channel configuration with environment isolation and optional R2 channel handling, and `rustls`-only TLS networking shared by all subcommands.

## Requirements

### Requirement: Documented exit codes and sanitized diagnostics
`inflexa-pkg` SHALL map every failure mode through one error type to documented exit codes (`0` success, `1` general error, `2` usage or validation error, `3` unsatisfiable dependency conflict, `4` network or channel error, `5` not implemented, `6` a license that a person must attest, `7` a failed build that `install plan --after` can repair) and SHALL escape terminal control characters (other than newline and tab) in external parse and network error diagnostics.

#### Scenario: Control characters in invalid input are escaped
- **WHEN** a malformed TOML or lockfile containing ANSI escape bytes is passed to `inflexa-pkg`
- **THEN** `inflexa-pkg` exits with code `2` and stderr contains no raw escape byte

#### Scenario: Each exit code has one meaning
- **WHEN** a test reads the list of the exit codes of `inflexa-pkg` and `inflexa-r-recipes`
- **THEN** no two outcomes have the same code

### Requirement: Channel configuration enforces `default`/`tools` isolation and optional R2 semantics
`inflexa-pkg` SHALL accept an optional TOML channel configuration file (falling back to built-in defaults when omitted) that configures `default` and `tools` channels separately, rejects `bioconda` in `default`, rejects unknown fields, and treats the R2 channel URL as optional configuration.

#### Scenario: `bioconda` in `default` channel config is rejected
- **WHEN** a channel configuration lists a `bioconda` channel under `[default]`
- **THEN** `inflexa-pkg` fails before network access with exit code `2` and explains that `bioconda` is restricted to `tools`

#### Scenario: Omitted or empty R2 channel URL adds no R2 channel
- **WHEN** `[default].r2_channel` is omitted or empty in the channel configuration
- **THEN** `solve` does not query any R2 channel and resolves against the remaining configured channels

#### Scenario: R2 channel HTTP 404 for a subdir is treated as an empty subdir
- **WHEN** `[default].r2_channel` is configured and returns HTTP 404 (or missing `repodata.json` on a `file://` test channel) for a queried subdir, including `noarch`
- **THEN** `solve` treats that subdir as empty and continues resolving from the remaining channels

#### Scenario: Non-404 network error on the R2 channel fails the solve
- **WHEN** `[default].r2_channel` returns a non-404 error (such as HTTP 500, connection refused, or DNS failure)
- **THEN** `solve` fails with exit code `4` and names the failing channel

### Requirement: Static-friendly TLS with no OpenSSL dependency
All network clients in the workspace SHALL use `rustls` exclusively and SHALL disable OpenSSL and `native-tls` features so static Linux `musl` release builds have zero `openssl-sys` dependency.

#### Scenario: Dependency graph contains no OpenSSL crate
- **WHEN** `cargo tree --target all -i openssl-sys` runs across the workspace
- **THEN** no `openssl-sys` package appears in the dependency graph

### Requirement: Subcommand frame with implemented subcommands
`inflexa-pkg` SHALL expose a static command-line interface with `--version`, `--help`, and the implemented `solve`, `fetch`, `materialize`, `extract`, `load-check`, `elf-audit`, `sbom`, and `install` subcommands.

#### Scenario: Version and help succeed
- **WHEN** `inflexa-pkg --version` or `inflexa-pkg --help` runs
- **THEN** it prints version or usage output to stdout and exits with code `0`

#### Scenario: Invalid CLI usage fails with usage status
- **WHEN** an unknown subcommand, unknown flag, or missing required argument is passed
- **THEN** `inflexa-pkg` prints usage diagnostics to stderr and exits with code `2`

### Requirement: A refused or lost request gets another attempt
Each request of `solve`, `install`, and `fetch` to a conda channel, to a package index, and for an archive of the lock, and each HTTP request of `inflexa-r-recipes`, SHALL get another attempt after HTTP `408`, `429`, an HTTP `5xx` but `501`, and a connection that fails or ends before the answer is complete. One request SHALL have at most 4 attempts. Before each attempt the program SHALL wait for the seconds of `Retry-After`, and at least for 1, 2, and 4 seconds. One second and up to a quarter SHALL come on top, because a server can round `Retry-After` down. A `Retry-After` of more than 60 seconds SHALL end the request at once. Each other HTTP status, and a request whose method has an effect, SHALL lead to no other attempt.

The libraries of the two solvers have a loop of their own around these attempts for a connection that ends in the body of an answer, uv also for `501`. The program does not see the turns of these loops, thus the lines and the count do not have them. The downloads of `rattler-build` are not part of this requirement. A `git` command of `inflexa-r-recipes` that asks a host SHALL get the same number of attempts after the same failures, with the pauses of 1, 2, and 4 seconds: `git` does not tell `Retry-After`. Each other HTTP status, also `403`, SHALL lead to no other attempt.

Each wait SHALL give one line on stderr that names the host, the cause, and the seconds of the complete pause. The host SHALL be the one that refused, also after a redirect. Requests to one host that wait at the same time SHALL share a line. `install plan` SHALL show the line of a wait of `inflexa-r-recipes` when the wait starts, and not in the error message. When no attempt is left, or when `Retry-After` is too long, the last error SHALL have exit code `4` and SHALL name the host, the cause, and the number of attempts. No line SHALL hold a credential.

#### Scenario: A channel at its limit does not stop an install
- **WHEN** a channel answers `429` with `Retry-After: 1` to requests of one solve that run at the same time, and then answers them
- **THEN** `solve` waits at least one second, prints one line that names the host and `429`, and exits `0`

#### Scenario: A connection that ends in an answer
- **WHEN** the connection ends in the middle of a shard or of an archive, and the next attempt gets the complete answer
- **THEN** `solve` and `fetch` exit `0`, and the archive has the sha256 of the lock

#### Scenario: A server that stays at its limit
- **WHEN** a server answers each request for an archive with `429`
- **THEN** `fetch` sends 4 requests for the archive, exits `4`, names the host, `429`, and the 4 attempts, and `--out` does not exist

#### Scenario: A wait that is too long
- **WHEN** a server answers `503` with `Retry-After: 3600`
- **THEN** `fetch` sends one request, exits `4` without a wait, and names the 3600 seconds and the 1 attempt

#### Scenario: Another status gets one request
- **WHEN** a server answers `404` for an archive
- **THEN** `fetch` sends one request for it and exits `4`

#### Scenario: A channel without shards
- **WHEN** a channel answers `501` for the index of its shards and has `repodata.json`
- **THEN** `solve` sends one request for the index, waits for nothing, and exits `0`

#### Scenario: A package index at its limit
- **WHEN** a package index answers `429` with `Retry-After: 6` one time
- **THEN** `solve` waits at least 7 seconds, prints one line that names the host and the seconds, and exits `0`

#### Scenario: A package index that stays at its limit
- **WHEN** a package index answers each request with `429`
- **THEN** `solve` sends 4 requests for the list of a package, and not more through the retry of uv, and exits `4`

#### Scenario: Two hosts at their limit
- **WHEN** two channels on different hosts answer `429` at the same time
- **THEN** `solve` prints one line for each host

#### Scenario: A wait of the recipe generator
- **WHEN** `inflexa-r-recipes` waits for a channel, and then fails
- **THEN** `install plan` shows the line of the wait before the generator ends, and its error has only the error of the generator

#### Scenario: The recipe generator loses a connection
- **WHEN** CRAN ends the connection of `inflexa-r-recipes` before the answer or in the middle of it, and the next attempt gets the complete answer
- **THEN** the generator goes on, and its file has the bytes of the complete answer only

#### Scenario: A git host at its limit
- **WHEN** a git host answers `429` or `503` to each request of `inflexa-r-recipes`
- **THEN** the generator exits `4` after 4 attempts, and names the host and the status

#### Scenario: A git host refuses a request
- **WHEN** a git host answers `403`
- **THEN** the generator exits `4` after one request, and names the status

#### Scenario: A shard that is too large
- **WHEN** a channel gives more than 64 MiB for one shard
- **THEN** `solve` sends no other request for it and exits `4`
