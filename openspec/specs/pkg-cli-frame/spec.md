# pkg-cli-frame Specification

## Purpose
Defines the static `inflexa-pkg` command-line frame, unified error and exit-code contract, channel configuration with environment isolation and optional R2 channel handling, and `rustls`-only TLS networking shared by all subcommands.

## Requirements

### Requirement: Subcommand frame and version reporting
`inflexa-pkg` SHALL expose a static command-line interface with `--version`, `--help`, the implemented `solve` subcommand, and reserved placeholder subcommands (`materialize`, `load-check`, `elf-audit`, `sbom`) that report their tracking issue and exit with the not-implemented exit code.

#### Scenario: Version and help succeed
- **WHEN** `inflexa-pkg --version` or `inflexa-pkg --help` runs
- **THEN** it prints version or usage output to stdout and exits with code `0`

#### Scenario: Reserved subcommand exits cleanly with not-implemented status
- **WHEN** `inflexa-pkg materialize`, `load-check`, `elf-audit`, or `sbom` runs
- **THEN** it prints a clear message naming the subcommand and tracking issue to stderr and exits with code `5`

#### Scenario: Invalid CLI usage fails with usage status
- **WHEN** an unknown subcommand, unknown flag, or missing required argument is passed
- **THEN** `inflexa-pkg` prints usage diagnostics to stderr and exits with code `2`

### Requirement: Documented exit codes and sanitized diagnostics
`inflexa-pkg` SHALL map every failure mode through one error type to documented exit codes (`0` success, `1` general error, `2` usage or validation error, `3` unsatisfiable dependency conflict, `4` network or channel error, `5` not implemented) and SHALL escape terminal control characters (other than newline and tab) in external parse and network error diagnostics.

#### Scenario: Control characters in invalid input are escaped
- **WHEN** a malformed TOML or lockfile containing ANSI escape bytes is passed to `inflexa-pkg`
- **THEN** `inflexa-pkg` exits with code `2` and stderr contains no raw escape byte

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
