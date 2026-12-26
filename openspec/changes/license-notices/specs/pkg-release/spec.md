## MODIFIED Requirements

### Requirement: Version-triggered release, guard, and bump workflows
The repository SHALL define `crates/inflexa-pkg/Cargo.toml`'s explicit `version` field as the release trigger source and SHALL provide `.github/workflows/release.yml`, `.github/workflows/version-guard.yml`, and `.github/workflows/release-bump.yml` with SHA-pinned actions and least-privilege permissions.

#### Scenario: Release workflow gates on `inflexa-pkg-v<version>` tag existence and publishes draft-first
- **WHEN** a commit updating `crates/inflexa-pkg/Cargo.toml` lands on `main` (or `release.yml` runs via `workflow_dispatch`)
- **THEN** `release.yml` checks whether `refs/tags/inflexa-pkg-v<version>` already exists on `origin`; if it exists the run is a no-op, and if absent it builds and verifies all target binaries from `$GITHUB_SHA` on native runners, waits for `main` CI checks to pass on that same `$GITHUB_SHA`, makes `inflexa-pkg-licenses.txt` for all targets (spec `license-texts`) in a job with a read-only token, computes `SHA256SUMS`, creates a draft GitHub release pinned to `--target "$GITHUB_SHA"` at `inflexa-pkg-v<version>` in environment `release` (the sole job with `contents: write`), uploads every binary, `inflexa-pkg-licenses.txt`, and `SHA256SUMS`, and flips the draft live

#### Scenario: Version guard blocks unauthorized version changes on pull requests
- **WHEN** a pull request targeting `main` runs `version-guard.yml`
- **THEN** pull requests that keep `inflexa-pkg`'s effective version unchanged pass, pull requests that change `crates/inflexa-pkg/Cargo.toml`'s version pass only when the head repository is `inflexa-ai/inflexa-packages` or `author_association` is `OWNER` or `MEMBER`, and pull requests that remove the explicit string `version` field from `crates/inflexa-pkg/Cargo.toml` fail

#### Scenario: Dispatchable bump workflow updates manifest and lockfile via the release App
- **WHEN** a maintainer dispatches `release-bump.yml` with `bump` set to `patch`, `minor`, or `major`
- **THEN** the job runs in environment `release-app`, mints a repository-scoped token for the release GitHub App, computes the next `MAJOR.MINOR.PATCH` version, verifies that `inflexa-pkg-v<next>` is not already published, updates `crates/inflexa-pkg/Cargo.toml` and `Cargo.lock`, commits with DCO sign-off attributed to the App bot user, pushes to `main`, and waits for `release.yml` to publish `inflexa-pkg-v<next>`

#### Scenario: A crate without a license text stops the release
- **WHEN** a crate of `inflexa-pkg` has no license text for one of the targets
- **THEN** the job of the file fails and names the crate, and the job that publishes does not start
