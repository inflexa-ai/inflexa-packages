## MODIFIED Requirements

### Requirement: Main workflow indexes R2 repodata with ETag preconditions enabled
The channel indexing workflow SHALL run R2 writes only on `main` (`push` on channel-index paths or `workflow_dispatch`) inside the `r2-publish` environment, with `permissions: contents: read`, pinned action SHAs, `persist-credentials: false`, `timeout-minutes`, and non-canceling concurrency on `main`. It MUST install SHA-256-locked `rattler-index` (`pixi install --locked`) in a credential-free step before invoking `rattler-index s3` for `noarch`, `linux-64`, and `linux-aarch64` with path-style addressing, region `auto`, and ETag precondition checks enabled, never passing `--disable-precondition-checks`. The job that writes to R2 and the job `publish` of `packages.yml` SHALL share one concurrency group, which runs one job at a time and keeps the jobs that wait (`queue: max`).

#### Scenario: Empty R2 channel is initialized across target subdirs
- **WHEN** the indexing workflow runs on `main` against an empty R2 bucket
- **THEN** `rattler-index s3` writes `repodata.json`, `repodata.json.zst`, and `repodata_shards.msgpack.zst` for `noarch`, `linux-64`, and `linux-aarch64` with ETag preconditions enabled

#### Scenario: Already-indexed channel re-indexes idempotently without dropping packages
- **WHEN** the indexing workflow runs again against a channel whose subdirs already contain repodata and published packages
- **THEN** `rattler-index s3` runs without `--force`, reads existing repodata, preserves existing package records, and updates repodata using ETag preconditions with exit code 0

#### Scenario: Pull requests and non-main dispatches cannot reach R2 credentials
- **WHEN** the workflow runs for a `pull_request` event or a `workflow_dispatch` on a non-`main` ref
- **THEN** the R2 write job is skipped and no `r2-publish` environment or credential is accessed

#### Scenario: An index run starts during a publication
- **WHEN** the job `publish` of `packages.yml` runs or waits, and the indexing workflow starts on `main`
- **THEN** the index job waits until the publication ends, and the publication is not canceled
