## MODIFIED Requirements

### Requirement: Anonymous pixi and rattler clients install published packages
`scripts/dag-ci/smoke-install.sh` SHALL accept `https://packages.inflexa.dev`, `https://packages.inflexa.dev/<valid-prefix>` (validated via `inflexa-catalog validate-smoke-url`, rejecting double trailing slashes and `.` segments), a local `file://<absolute-dir>`, or an explicit loopback/local test HTTP URL in local test mode (using `--network host` on Linux and rewriting `127.0.0.1`, `localhost`, and `[::1]` to `host.docker.internal` on non-Linux only), clear all ambient `AWS_*`, `S3_*`, `R2_*`, `PIXI_*`, `RATTLER_*`, `CONDA_*`, `NETRC`, `CURL_HOME`, `BINSTAR_TOKEN`, and `ANACONDA_TOKEN` variables, restrict host `pixi` strictly to `RUNNER_ENVIRONMENT == github-hosted` on Linux (`TF11`), validate every `--manifest` and `--expect-archive` entry and select the install target via `inflexa-catalog select-smoke-target` (giving compatible explicit `--expect-archive` priority over manifest entries, `CF20`), trap transient `curl` failures while polling `repodata.json` and `repodata.json.zst` across `noarch`, `linux-64`, and `linux-aarch64` (validated via `inflexa-catalog check-repodata`), refuse a channel with `repodata_shards.msgpack.zst` in a subdir, verify anonymous `PUT` returns HTTP 401 or 403 on `https://packages.inflexa.dev`, fail closed if explicit `--expect-archive` flags include no archive matching `--platform` or `noarch`, and run an unauthenticated `pixi install` (retrying within `--retry-seconds` with a fresh cache to survive Cloudflare's 60 s cache TTL of the index) of a published package from the channel. When `--expect-archive <subdir>/<filename>.conda` (or `--manifest <path>`) is given, `smoke-install.sh` SHALL poll repodata with bounded retries until every expected archive appears in `repodata.json` and SHALL verify generated `pixi.lock` via `inflexa-catalog check-smoke-lock` (`rattler_lock`, zero PyYAML) that `pixi install` resolves and installs the exact expected package version, build, and (when from manifest) SHA-256 from that channel.

#### Scenario: Unauthenticated pixi install succeeds against published channel for exact newly published build
- **WHEN** `smoke-install.sh` runs with all credentials cleared and `--expect-archive <subdir>/<filename>.conda` against a channel containing that newly published `.conda` package
- **THEN** `smoke-install.sh` confirms the archive is present in `repodata.json`, `pixi install` resolves and installs that exact package version and build anonymously from that channel, and exits `0`

#### Scenario: A smoke test of a channel with an index of the shards
- **WHEN** `smoke-install.sh` runs against a channel that has `linux-64/repodata_shards.msgpack.zst` until the end of its retries
- **THEN** it exits non-zero and names the object

## REMOVED Requirements

### Requirement: Two-phase digest-verified R2 publication with conditional ETag checks and test-prefix isolation
**Reason**: The channel has no shards, and one scenario named them.
**Migration**: "Two-phase digest-verified R2 publication without shards, with conditional ETag checks and test-prefix isolation" has the same rules without the shards.

### Requirement: The upload of a publication survives a network fault
**Reason**: The channel has no shards, and one scenario named them.
**Migration**: "A publication continues after a network fault" has the same rules without the shards.

## ADDED Requirements

### Requirement: Two-phase digest-verified R2 publication without shards, with conditional ETag checks and test-prefix isolation
`scripts/dag-ci/publish.sh` SHALL execute in two strict phases:
- **Phase 1 (collect and verify, zero writes):** validate `--publish-mode` (`dry-run`, `test-prefix`, or `production`), `R2_BUCKET`, 32-char lowercase hex `R2_ACCOUNT_ID`, `S3_REGION=auto`, whitespace/control-free `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`, and absolute executable `--inflexa-catalog` and `--rattler-index` paths. When `--publish-mode test-prefix`, `--prefix` SHALL be required and non-empty (validated via `inflexa-catalog validate-prefix`: strictly `[a-z0-9][a-z0-9._/-]*`, no `.` or `..` segments, no `//`, no leading/trailing `/`, never starting with `noarch`, `linux-64`, `linux-aarch64`, or `_smoke-write-probe`). When `--publish-mode production`, `--prefix` SHALL be omitted or empty (passing a non-empty prefix fails closed). In `r2` mode, reject ambient `S3_ENDPOINT_URL` and derive `https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com`. Delegate to `inflexa-catalog verify-manifest` to verify each `--manifest <sha256>:<path>` and optional `--reconciled-manifest <sha256>:<path>` (`CF55`) digest BEFORE parsing it (blocking simultaneous archive+manifest substitution), parse every verified manifest, reject invalid paths/subdirs/duplicates, verify a 1-to-1 match between manifest entries and `.conda` files under `--packages-dir` (no missing file and no extra unverified file), verify the SHA-256 of every `.conda` file, confirm every reconciled entry against live `--channel` repodata, reconcile against optional `--channel <url>` live repodata so any already-published `(name, version, file name)` with a different `sha256` reports a reproducibility finding and is excluded from upload (never overwritten, `C295`), emit a reconciled effective manifest (`--effective-manifest-out`, holding `.conda` entries only, `KF61`) for `smoke-live` (`KF45`/`CF49`/`CF55`), and when `--plan <plan.json>` is given require `"planned_locked_archives"` and verify every `.conda` filename and effective SHA-256 (consulting live repodata for `C295`-reconciled archives absent from `manifest.sha256`, `KF45`/`CF48`) before writing any byte to object storage. It SHALL also verify `--sources-manifest <sha256>:<path>` against each file of `--sources-dir`, and SHALL require the source of each archive that it will upload. With `--publish-mode dry-run`, `publish.sh` SHALL need no credentials, no bucket, and no `--rattler-index`, SHALL print each object that a publication writes, and SHALL exit after phase 1.
- **Phase 2 (publish and index):** clear ambient `AWS_*`, `R2_*`, and `S3_*`, write a `0600` temporary `curl` configuration with the credentials, which the `EXIT` trap deletes, refuse a channel with an index of the shards (`scripts/index-channel.sh s3-check`), upload each source archive and then the note of the channel root, upload ONLY the verified newly built `.conda` archives, each one with the upload of the sources (see "A publication continues after a network fault"), and run `scripts/index-channel.sh s3-uri s3://<bucket>[/<prefix>]`, which runs `rattler-index s3` without shards for `noarch`, `linux-64`, and `linux-aarch64` with `S3_ADDRESSING_STYLE=path` and conditional ETag checks enabled (NEVER `--disable-precondition-checks`). A run without a new archive SHALL also write the note and run the index, because a stopped index can leave an old `repodata.json` next to a new `repodata.json.zst`.

#### Scenario: Phase 1 checksum mismatch, manifest substitution, or extra file writes nothing to S3
- **WHEN** `publish.sh` runs with a modified `.conda` file, a simultaneously replaced `.conda` file and `manifest.sha256` whose manifest digest does not match `--manifest <expected-sha256>:<path>`, or an unmanifested extra `.conda` file in `--packages-dir`
- **THEN** `publish.sh` exits non-zero in Phase 1 and sends zero `PUT` requests to S3

#### Scenario: Phase 2 publishes write-once archives and updates repodata with ETag preconditions
- **WHEN** `publish.sh` runs against a strict local S3 server enforcing `If-None-Match` and `If-Match` preconditions and path-style addressing
- **THEN** every `.conda` `PUT` carries `If-None-Match: *`, every repodata update carries `If-None-Match: *` or `If-Match: "<etag>"`, `noarch`, `linux-64`, and `linux-aarch64` each hold `repodata.json` and `repodata.json.zst`, no `PUT` writes a shard or an index of the shards, publishing an existing archive with other bytes stops the run and does not change the stored bytes, and a second incremental publish preserves existing packages

#### Scenario: Invalid R2 inputs or unsafe test-prefix/production mode mismatch fail closed without printing secrets
- **WHEN** `publish.sh r2` receives ambient `S3_ENDPOINT_URL`, an invalid `R2_ACCOUNT_ID` or `R2_BUCKET`, whitespace-bearing credentials, `--publish-mode test-prefix` with missing or empty `--prefix`, `--publish-mode production` with a non-empty `--prefix`, or `--prefix ../escape` or `--prefix noarch/x`
- **THEN** `publish.sh` exits non-zero naming the invalid parameter without echoing any secret, account ID, or bucket value, and writes nothing

#### Scenario: A dry run of the publication writes nothing
- **WHEN** `publish.sh` runs with `--publish-mode dry-run` and no credentials on verified packages and sources
- **THEN** it prints the key of the source and the key of the archive for each package, exits `0`, and sends no request to S3

#### Scenario: A publication into a channel with an index of the shards
- **WHEN** the target channel has `<subdir>/repodata_shards.msgpack.zst`, or the store answers the question about it with a status other than 200 and 404
- **THEN** `publish.sh` exits non-zero before its first `PUT` and names the object or the status. After the deletion of the object, the same publication succeeds

### Requirement: A publication continues after a network fault
`publish.sh` SHALL upload each source and each `.conda` archive in one way: one `PUT` with `If-None-Match: *` and with the signed sha256 of the bytes from the verified manifest. The digest SHALL come from `inflexa-catalog verify-manifest`, which compared it with the bytes. Only `README.txt` and the index SHALL be written again.

- An upload that gets no answer or a transient HTTP status, for example 503, SHALL start again after 10 seconds, or after the time that `Retry-After` of the store gives. An object SHALL get three attempts at most, and a failure more than 30 minutes after the start of the first attempt SHALL be the last one.
- When the object exists, `publish.sh` SHALL compare the sha256 of the stored bytes. Only a complete download with HTTP 200 gives the stored bytes. Each other answer, also a redirect, SHALL be a failed download. Equal bytes are correct. With other bytes, `publish.sh` SHALL name the key of the object in the bucket, start no other upload, wait for the uploads that run, and exit non-zero. Thus a new build adds as few objects as possible to the ones of a stopped run.
- A failed upload SHALL NOT stop the upload of the other objects of its list. After the list, `publish.sh` SHALL exit non-zero and name each failed object with the error code of the store.
- A run that stops after its first write SHALL tell how to continue, unless an object has other bytes, because then the same publication fails again.
- No index SHALL start before each source and each archive of the run is in the bucket. An index holds each archive of the bucket, also one of a stopped run.

#### Scenario: The same publication continues after a failed upload
- **WHEN** one archive gets HTTP 503 at each attempt, the answer for another archive is lost, and the same publication runs again without a fault
- **THEN** the first run uploads each other archive, sends no `PUT` of repodata, exits non-zero, and names the archive and "Re-run failed jobs". The second run uploads only the absent archive, and the index has each archive with the sha256 of its manifest

#### Scenario: A stored archive with other bytes
- **WHEN** the bucket has an archive of the run with other bytes
- **THEN** `publish.sh` exits non-zero, names the object, does not change the stored bytes, starts no other upload, ends after each upload that it started, does not advise to run the same publication again, and sends no `PUT` of repodata

#### Scenario: An index that stopped before its `repodata.json`
- **WHEN** the index of a subdir wrote a new archive into `repodata.json.zst` and stopped before `repodata.json`, which is there without the archive, and the same publication runs again
- **THEN** the second run changes no archive of the bucket, and the new `repodata.json` has the new archive

#### Scenario: A redirect for a stored object is no comparison
- **WHEN** the bucket has an object of the run, and the store answers its download with HTTP 302
- **THEN** `publish.sh` exits non-zero, reports a failed download with the status and not other bytes, and names "Re-run failed jobs"
