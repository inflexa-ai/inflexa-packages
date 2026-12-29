# public-channel-index Specification

## Purpose

Defines Cloudflare R2 channel indexing for `https://packages.inflexa.dev` with SHA-256-locked `rattler-index s3` and ETag preconditions, unauthenticated client smoke testing, secret-free pull-request local dry checks, and canonical channel URL hygiene.

## Requirements

### Requirement: Main workflow indexes R2 repodata with ETag preconditions enabled
The channel indexing workflow SHALL run R2 writes only on `main` (`push` on channel-index paths or `workflow_dispatch`) inside the `r2-publish` environment, with `permissions: contents: read`, pinned action SHAs, `persist-credentials: false`, `timeout-minutes`, and non-canceling concurrency on `main`. It MUST install SHA-256-locked `rattler-index` (`pixi install --locked`) in a credential-free step before invoking `rattler-index s3` for `noarch`, `linux-64`, and `linux-aarch64` with path-style addressing, region `auto`, and ETag precondition checks enabled, never passing `--disable-precondition-checks`. The job that writes to R2 and the job `publish` of `packages.yml` SHALL share one concurrency group, which runs one job at a time and keeps the jobs that wait (`queue: max`).

#### Scenario: Empty R2 channel is initialized across target subdirs
- **WHEN** the indexing workflow runs on `main` against an empty R2 bucket
- **THEN** `rattler-index s3` writes `repodata.json` and `repodata.json.zst` for `noarch`, `linux-64`, and `linux-aarch64` with ETag preconditions enabled

#### Scenario: Already-indexed channel re-indexes idempotently without dropping packages
- **WHEN** the indexing workflow runs again against a channel whose subdirs already contain repodata and published packages
- **THEN** `rattler-index s3` runs without `--force`, reads existing repodata, preserves existing package records, and updates repodata using ETag preconditions with exit code 0

#### Scenario: Pull requests and non-main dispatches cannot reach R2 credentials
- **WHEN** the workflow runs for a `pull_request` event or a `workflow_dispatch` on a non-`main` ref
- **THEN** the R2 write job is skipped and no `r2-publish` environment or credential is accessed

#### Scenario: An index run starts during a publication
- **WHEN** the job `publish` of `packages.yml` runs or waits, and the indexing workflow starts on `main`
- **THEN** the index job waits until the publication ends, and the publication is not canceled

### Requirement: R2 configuration and credentials are secret-backed and strictly validated
The indexing workflow MUST read `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, `R2_BUCKET`, and `R2_ACCOUNT_ID` exclusively from `secrets.*` in environment `r2-publish` (never `vars.*`) so GitHub Actions masks all four values before step headers render. In `s3` mode, the indexing script MUST require an absolute executable `RATTLER_INDEX_BIN`, reject ambient `S3_ENDPOINT_URL`, derive `https://<R2_ACCOUNT_ID>.r2.cloudflarestorage.com` from a validated 32-char lowercase hex `R2_ACCOUNT_ID`, validate `R2_BUCKET`, `S3_REGION`, and whitespace-free credentials under `LC_ALL=C`, and unset all ambient `AWS_*`, `R2_*`, and `S3_SESSION_TOKEN` variables before invoking `rattler-index s3`.

#### Scenario: Valid secret-backed R2 inputs derive the R2 endpoint and pass env credentials
- **WHEN** the `main` indexing job runs `scripts/index-channel.sh s3` with `secrets.R2_ACCOUNT_ID`, `secrets.R2_BUCKET`, `secrets.R2_ACCESS_KEY_ID`, and `secrets.R2_SECRET_ACCESS_KEY`
- **THEN** GitHub Actions masks all four values before job start, ambient `AWS_*` and `R2_*` variables are cleared, `S3_ADDRESSING_STYLE=path` is enforced, and `rattler-index s3` runs with `s3://<R2_BUCKET>`

#### Scenario: Missing or malformed R2 inputs fail closed without printing values
- **WHEN** `scripts/index-channel.sh s3` receives a relative `RATTLER_INDEX_BIN`, an ambient `S3_ENDPOINT_URL`, an invalid bucket or 32-hex account ID, an invalid region, or missing/whitespace-bearing credentials
- **THEN** the script exits non-zero with a diagnostic naming the invalid parameter without printing the secret, account ID, endpoint, or bucket value

### Requirement: Unauthenticated smoke test verifies public read, write rejection, and pixi lock
The channel smoke test SHALL accept only `https://packages.inflexa.dev` or a local `file://<absolute-dir>` path, clear ambient `AWS_*`, `S3_*`, `R2_*`, `PIXI_*`, `RATTLER_*`, `CONDA_*`, `NETRC`, and `CURL_HOME` variables, isolate `HOME`, XDG directories, `curl -q`, and `pixi` config/auth/cache, verify repodata (`repodata.json`, `repodata.json.zst`) and the absence of `repodata_shards.msgpack.zst` for `noarch`, `linux-64`, and `linux-aarch64`, verify anonymous `PUT` returns HTTP 401 or 403 in `https` mode, and verify `pixi lock` succeeds across `linux-64` and `linux-aarch64`.

#### Scenario: Live public channel passes unauthenticated smoke verification after indexing
- **WHEN** the unauthenticated `smoke-live` job runs after the `index` job on `main` against `https://packages.inflexa.dev` with no `environment` and no credentials
- **THEN** `repodata.json` returns HTTP 200 with valid JSON matching each subdir, `.json.zst` returns HTTP 200, `repodata_shards.msgpack.zst` returns HTTP 404, anonymous `PUT` to a unique probe key outside indexed subdirs returns HTTP 401 or 403, and `pixi lock` succeeds and records `https://packages.inflexa.dev/` in `pixi.lock`

#### Scenario: Missing repodata, invalid JSON, disallowed URL, or writable anonymous PUT fails smoke verification
- **WHEN** the smoke script receives an empty or disallowed URL, a target subdir lacks valid repodata or has `repodata_shards.msgpack.zst`, or anonymous `PUT` returns HTTP 200
- **THEN** the smoke script exits non-zero with an error identifying the failed check and reporting the probe key if an anonymous write succeeded

### Requirement: Pull-request dry check tests locked indexing and smoke scripts against a local folder channel
The workflow SHALL run a secret-free `dry-check` job on `pull_request` (and before R2 writes on `main`) that installs the SHA-256-locked `rattler-index` binary, runs `scripts/index-channel.sh fs` against a temporary local directory, and runs `scripts/smoke-channel.sh` against that directory via `file://` to verify `repodata.json`, `.json.zst`, the absence of `repodata_shards.msgpack.zst`, and `pixi lock` without secrets.

#### Scenario: PR dry check verifies locked install, local indexing, and file:// pixi lock
- **WHEN** the `dry-check` job runs on a pull request with no secrets
- **THEN** `install-rattler-index.sh` installs the locked binary with `--locked`, `index-channel.sh fs` writes repodata for `noarch`, `linux-64`, and `linux-aarch64`, and `smoke-channel.sh file://<dir>` verifies the JSON schema, the compressed repodata, the absence of shards, and `pixi lock`

### Requirement: Current repository files use packages.inflexa.dev as the canonical channel address
Current repository files (`ARCHITECTURE.md`, `pixi.toml`, and `r-sources.toml`) MUST reference `https://packages.inflexa.dev` and MUST NOT reference the retired legacy `.ai` channel hostname. Historical archived changes under `openspec/changes/archive/` SHALL remain unmodified.

#### Scenario: Current repository files contain no retired legacy channel hostname
- **WHEN** the repository hygiene test scans repository files outside `openspec/changes/`
- **THEN** zero files contain the retired legacy `.ai` channel hostname, archived OpenSpec changes remain intact, `scripts/channel-index/pixi.lock` contains only SHA-256-pinned `conda-forge` `.conda` packages with zero PyPI records, and per-job workflow invariants hold for `channel-index.yml`

### Requirement: The channel has no shards
`scripts/index-channel.sh` SHALL be the only script that writes an index of the channel, and SHALL write each index with `write-shards = false`. A client then gets the complete index of a subdir in one file, and does not send one request for each package name.

A client takes `<subdir>/repodata_shards.msgpack.zst` when it is there, and `rattler-index` does not delete it. Thus `index-channel.sh` SHALL refuse a channel that has this object in `noarch`, `linux-64`, or `linux-aarch64`: in `fs` mode before it writes, in `s3` mode before the index, and for `publish.sh` before the first upload. For R2, it SHALL ask the store, and only HTTP 404 for each one permits a write. The script SHALL NOT delete an object.

#### Scenario: An index run writes no shards
- **WHEN** `index-channel.sh` indexes a channel with packages in `fs` or `s3` mode
- **THEN** each subdir has `repodata.json` and `repodata.json.zst`, and no shard and no `repodata_shards.msgpack.zst`

#### Scenario: The channel has an index of the shards
- **WHEN** `index-channel.sh` runs in `fs` or `s3` mode, and the channel has `linux-64/repodata_shards.msgpack.zst`
- **THEN** it exits non-zero, writes nothing, and names the object, for R2 without the name of the bucket

#### Scenario: The store gives no clear answer
- **WHEN** the store answers the question with HTTP 403
- **THEN** `index-channel.sh s3` exits non-zero, writes nothing, and names the object and the status

### Requirement: An index run keeps the marks of the defective builds
`rattler-index` deletes each entry of `removed` when it runs without a patch. Thus `scripts/index-channel.sh` SHALL give `--repodata-patch patches/inflexa.conda` to each run when the channel has `noarch/patches/inflexa.conda`. When the channel does not have the patch, and the index of a subdir has an entry in `removed`, the script SHALL exit non-zero before it writes, and SHALL name the subdir and the patch. In `fs` mode, a channel has no marks. It SHALL ask the store, and `publish.sh` SHALL ask before the first upload. An answer other than HTTP 200 and 404 SHALL stop the run.

#### Scenario: The channel has the patch
- **WHEN** `index-channel.sh` runs in `s3` or `s3-uri` mode, and the channel has `noarch/patches/inflexa.conda`
- **THEN** each run of `rattler-index` gets the patch, and `removed` of the new index has each mark

#### Scenario: The patch is absent
- **WHEN** the index of a subdir has a mark, and the channel does not have the patch
- **THEN** `index-channel.sh` and `publish.sh` exit non-zero, write nothing, and name the subdir and `noarch/patches/inflexa.conda`

#### Scenario: The store gives no clear answer about the marks
- **WHEN** the store answers the question about the patch with HTTP 403, or the question about an index with HTTP 503
- **THEN** `index-channel.sh s3` exits non-zero, writes nothing, and names the object and the status
