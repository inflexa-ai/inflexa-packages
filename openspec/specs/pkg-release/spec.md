# pkg-release Specification

## Purpose
Defines static `inflexa-pkg` release binary builds for `linux-amd64`, `linux-arm64`, `darwin-arm64`, and `darwin-x64`, binary linking verification, and version-triggered GitHub release automation workflows.

## Requirements

### Requirement: Static Linux `musl` and system-library-only macOS release binaries
Release builds of `inflexa-pkg` SHALL target `x86_64-unknown-linux-musl` (`linux-amd64`), `aarch64-unknown-linux-musl` (`linux-arm64`), `aarch64-apple-darwin` (`darwin-arm64`), and `x86_64-apple-darwin` (`darwin-x64`) with `rustls` TLS only and zero `openssl-sys` dependency, and each built binary SHALL pass target linking verification and execute `inflexa-pkg --version` on its target architecture.

#### Scenario: Linux release binaries are statically linked `musl` executables
- **WHEN** `inflexa-pkg` is built for `x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl` and verified with `scripts/verify-release-binary.sh linux`
- **THEN** `file` reports a statically linked or static-pie linked executable with no dynamic loader, `readelf -l` reports no `INTERP` program header, and `<binary> --version` prints `inflexa-pkg <version>` and exits with code `0`

#### Scenario: macOS release binaries link only macOS system libraries
- **WHEN** `inflexa-pkg` is built for `aarch64-apple-darwin` or `x86_64-apple-darwin` and verified with `scripts/verify-release-binary.sh darwin`
- **THEN** every shared library listed by `otool -L` resides under `/usr/lib/` or `/System/Library/Frameworks/`, and `<binary> --version` prints `inflexa-pkg <version>` and exits with code `0`

### Requirement: Version-triggered release, guard, and bump workflows
The repository SHALL define `crates/inflexa-pkg/Cargo.toml`'s explicit `version` field as the release trigger source and SHALL provide `.github/workflows/release.yml`, `.github/workflows/version-guard.yml`, and `.github/workflows/release-bump.yml` with SHA-pinned actions and least-privilege permissions.

#### Scenario: Release workflow gates on `inflexa-pkg-v<version>` tag existence and publishes draft-first
- **WHEN** a commit updating `crates/inflexa-pkg/Cargo.toml` lands on `main` (or `release.yml` runs via `workflow_dispatch`)
- **THEN** `release.yml` checks whether `refs/tags/inflexa-pkg-v<version>` already exists on `origin`; if it exists the run is a no-op, and if absent it builds and verifies all target binaries from `$GITHUB_SHA` on native runners, signs them (requirement "Build attestation of each release binary"), waits for `main` CI checks to pass on that same `$GITHUB_SHA`, makes `inflexa-pkg-licenses.txt` for all targets (spec `license-texts`) in a job with a read-only token, computes `SHA256SUMS`, examines the attestation of each binary, creates a draft GitHub release pinned to `--target "$GITHUB_SHA"` at `inflexa-pkg-v<version>` in environment `release` (the sole job with `contents: write`), uploads every binary, `inflexa-pkg-licenses.txt`, and `SHA256SUMS`, and flips the draft live

#### Scenario: Version guard blocks unauthorized version changes on pull requests
- **WHEN** a pull request targeting `main` runs `version-guard.yml`
- **THEN** pull requests that keep `inflexa-pkg`'s effective version unchanged pass, pull requests that change `crates/inflexa-pkg/Cargo.toml`'s version pass only when the head repository is `inflexa-ai/inflexa-packages` or `author_association` is `OWNER` or `MEMBER`, and pull requests that remove the explicit string `version` field from `crates/inflexa-pkg/Cargo.toml` fail

#### Scenario: Dispatchable bump workflow updates manifest and lockfile via the release App
- **WHEN** a maintainer dispatches `release-bump.yml` with `bump` set to `patch`, `minor`, or `major`
- **THEN** the job runs in environment `release-app`, mints a repository-scoped token for the release GitHub App, computes the next `MAJOR.MINOR.PATCH` version, verifies that `inflexa-pkg-v<next>` is not already published, updates `crates/inflexa-pkg/Cargo.toml` and `Cargo.lock`, commits with DCO sign-off attributed to the App bot user, pushes to `main`, and waits for `release.yml` to publish `inflexa-pkg-v<next>`

#### Scenario: A crate without a license text stops the release
- **WHEN** a crate of `inflexa-pkg` has no license text for one of the targets
- **THEN** the job of the file fails and names the crate, and the job that publishes does not start

### Requirement: Build attestation of each release binary
`release.yml` SHALL sign a build provenance attestation for each binary of a release before the release is public. One job SHALL sign. It SHALL be the only job of the workflow with `id-token: write` or `attestations: write`, and it SHALL run no code of the build or of the repository. The job that publishes SHALL examine the attestation of its own copy of each binary with the identity of `release.yml` on `refs/heads/main` and the commit of its run. `README.md` SHALL give the command for a person who downloads a binary. `CONTRIBUTING.md` SHALL ask for its output in a pull request that changes the pinned release in `images/Dockerfile`.

#### Scenario: The attestation names the workflow and the commit
- **WHEN** a person runs the command of `README.md` for a binary of a release after 0.5.0
- **THEN** `gh attestation verify` accepts the binary, and gives `release.yml` on `refs/heads/main` and the commit of the release

#### Scenario: A binary without the correct attestation is refused
- **WHEN** a binary has one changed byte, a different workflow or a different branch signed it, or it is from a different release
- **THEN** the command of `README.md` fails

#### Scenario: A failed signature stops the release
- **WHEN** the job that signs fails, or the attestation of a binary does not have `release.yml` on `refs/heads/main` or the commit of the run
- **THEN** the workflow makes no draft, no tag, and no release
