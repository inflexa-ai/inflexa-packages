## ADDED Requirements

### Requirement: The channel marks a defective build
A row of `corrections.toml` with `defective = true` SHALL mark each archive of the package and the version of the row that has a lower build number than the row. A mark is the file name of the archive in `removed` of the index of its subdir. An archive gets a mark only when the channel has a build of this version with the number of the row or a higher one for each platform of the archive, because without it a project has no build to go to. A `noarch` build is for each platform, thus a correction can change the package from `noarch` to compiled, and back.

- The marks of a publication SHALL be the `removed` of the index in the store and the ones that the rows add. A mark SHALL NOT go away: not with its row, and not in a publication without a new package.
- `publish.sh` SHALL publish the correction and its index first. For a new mark, it SHALL then write `<subdir>/<stem>.defective.txt` beside the archive, with the `reason` of the row in one line, after it `noarch/patches/inflexa.conda` with the complete list of the marks, and at the end the index again.
- A marked archive and its source SHALL stay in the channel with the same bytes.
- `scripts/dag-ci/channel-manifest.sh` SHALL give no marked archive, thus a promotion takes none.
- `publish.sh` SHALL require `--corrections` for a publication, and `packages.yml` and `promote.yml` SHALL give it the file of the repository.

#### Scenario: A correction of a defective build
- **WHEN** the channel has the build number 0 of a version, and a publication has the build number 1 and a row with `defective = true`
- **THEN** the index has the file with the number 0 in `removed`, the reason is beside the archive, and the order of the writes is the index, the reason, the patch, the index

#### Scenario: A solve and an old lock
- **WHEN** the build number 0 has a mark
- **THEN** a solve that permits only the build number 0 fails, and an install from a lock of the build number 0 installs it

#### Scenario: The correction is not in the channel
- **WHEN** a row has `defective = true`, and the channel has no build with the number of the row or a higher one for a platform of an older build
- **THEN** this older build gets no mark

#### Scenario: A correction of another kind
- **WHEN** the older builds are compiled and the correction is `noarch`, or the older build is `noarch` and the correction is compiled for `linux-64` and `linux-aarch64`
- **THEN** the older builds get the mark

#### Scenario: A stop between the reason and the mark
- **WHEN** the store refuses the patch
- **THEN** `publish.sh` exits non-zero, the index has no new mark, and the same publication again writes the mark

#### Scenario: A mark without its row
- **WHEN** a build has a mark, and a later publication has no row for its package
- **THEN** the build has the mark after the publication

#### Scenario: A promotion of a prefix with a marked build
- **WHEN** the test prefix has a marked build and its correction
- **THEN** the manifest of the prefix has only the correction

## MODIFIED Requirements

### Requirement: Absent-package DAG planning compares recipes and lockfile against live R2 repodata only
`inflexa-catalog dag-plan` (`C294` Rule 5) SHALL parse recipes with `yaml_serde` and `pixi.lock` with `rattler_lock::LockFile` (zero PyYAML), validate strict `file://` URLs and ports via `dag_common.rs`, validate `package.name` and conda versions via `rattler_conda_types`, preserve self-dependencies so cycles fail closed, fetch `repodata.json` for `noarch`, `linux-64`, and `linux-aarch64` from the target channel URL (with bounded reads, parsed via `rattler_conda_types::RepoData`, treating HTTP 404 or missing local file as an empty subdir, failing closed on any HTTP or transport error without echoing URL credentials or query tokens), take each row of `--r-lock` that has no recipe as a published package with the version and the dependencies of the row, fail when the target channel has this version neither in `noarch` nor in each of `linux-64` and `linux-aarch64`, fail when a recipe and its row have different versions, compare every recipe in `--recipes-dir` against ONLY that target channel's repodata using conda version equality (`-` normalized to `_`, rejecting unrecognized characters), and when `--lock` is passed also compare every conda record whose URL points to the target channel against live repodata and the computed absent sets. A `noarch` recipe SHALL be planned for `linux-64` only when `(name, version)` with the build number of the recipe is absent from `noarch/repodata.json`. A compiled recipe SHALL be planned for `linux-64` only when `(name, version)` with this build number is absent from both `linux-64/repodata.json` and `noarch/repodata.json`, and for `linux-aarch64` only when it is absent from both `linux-aarch64/repodata.json` and `noarch/repodata.json`. A recipe without a build number has the number 0. When one of the three subdirs has a higher build number of `(name, version)` than the recipe, `dag-plan` SHALL fail and name the package, the version, the subdir, and the two numbers. A published package without a recipe keeps each build number that the channel has. `plan.json` SHALL have the build number of each planned recipe, and `check-plan-dir` SHALL refuse a recipe with another one. A locked record that is absent from the channel SHALL have the build number of its recipe. No `noarch` recipe SHALL ever be placed in `recipes-linux-aarch64/`. The planner SHALL build the dependency DAG across absent recipes, fail closed on any dependency cycle (including self-cycles), fail when an absent recipe needs, directly or through other packages, an `r-*` package other than `r-base` that has no recipe and no row of `--r-lock`, compute topological orders for `linux-64` and `linux-aarch64`, fail closed if a locked channel record exists in live repodata with a different `sha256` or is absent from live repodata, has no mark in `removed` of its subdir, and is not scheduled in the corresponding computed absent target set, record every absent planned locked archive `(subdir, filename, sha256)` in `plan.json` (`planned_locked_archives`) so `publish.sh` Phase 1 verifies exact reconstruction before any write, and emit `plan.json` plus clean per-target recipe directories.

#### Scenario: Cold bootstrap plans every recipe with noarch on linux-64 only
- **WHEN** `inflexa-catalog dag-plan` runs against an empty channel (or a channel returning HTTP 404 for every subdir) with a recipe DAG containing `noarch` and compiled recipes
- **THEN** `recipes-linux-64/` receives all `noarch` and compiled recipes, `recipes-linux-aarch64/` receives only the compiled recipes (zero `noarch` recipes), each `build-order.json` gives a valid topological order, and exit code is `0`

#### Scenario: Incremental run skips unchanged packages and builds only absent packages
- **WHEN** `inflexa-catalog dag-plan` runs against a channel whose repodata already holds unchanged `noarch` and per-arch compiled packages, and a new package (or a new version of an existing package) is present in `--recipes-dir`
- **THEN** unchanged packages are omitted from both target recipe directories, only the absent package is planned, and exit code is `0`

#### Scenario: Partial-architecture presence plans only the missing architecture
- **WHEN** a compiled recipe's `(name, version)` is present in `linux-64/repodata.json` and absent from `linux-aarch64/repodata.json`
- **THEN** `recipes-linux-64/` omits that recipe, `recipes-linux-aarch64/` includes it, and `recipes-linux-aarch64/` still contains zero `noarch` recipes

#### Scenario: Lockfile R2 record mismatch or cycle fails closed
- **WHEN** `--lock` contains a channel URL whose live repodata record has a different `sha256`, or `--lock` references a missing channel package with no recipe, or the absent recipe graph contains a cycle
- **THEN** `inflexa-catalog dag-plan` exits non-zero naming the defect and writes no ready plan

#### Scenario: Channel transport error fails closed without leaking credentials
- **WHEN** the channel URL returns HTTP 500 or fails to connect
- **THEN** `inflexa-catalog dag-plan` exits non-zero naming the channel origin without any credentials, path tokens, or query parameters

#### Scenario: The plan is the same without the recipes of the published packages
- **WHEN** `generate` runs with `--channel` and writes no recipe for the packages that the channel has, `dag-plan` gets `--r-lock`, and no published version changed its kind
- **THEN** `plan.json` and the `recipes-<target>/` directories are the same as with the recipe of each package

#### Scenario: A published version keeps its kind
- **WHEN** the channel has a version of a package in `linux-64` and `linux-aarch64`, and the package is `noarch` now, or the channel has it in `noarch`, and the package is compiled now, and its build number is the one of the channel
- **THEN** the run does not build this version again

#### Scenario: A package without a recipe is not in the channel
- **WHEN** a row of `--r-lock` has no recipe, and the channel does not have the package, has a different version, or has it for one architecture only
- **THEN** `dag-plan` exits non-zero, names the package and its version, and writes no plan

#### Scenario: A recipe and the lock have different versions
- **WHEN** a recipe has a version that is not the version of its row of `--r-lock`
- **THEN** `dag-plan` exits non-zero, names the package and the two versions, and writes no plan

#### Scenario: An R package that the plan does not know
- **WHEN** a package that the run builds needs, directly or through other packages, an `r-*` package other than `r-base` that has no recipe and no row of `--r-lock`, for example because `--r-lock` is absent
- **THEN** `dag-plan` exits non-zero, names the package that the run builds and the unknown package, and writes no plan

#### Scenario: A lock with an absent build
- **WHEN** `--lock` names the build number 0 of a package, the channel does not have it, and the recipe has the build number 1
- **THEN** `dag-plan` exits non-zero and names the archive and the two numbers

#### Scenario: A recipe that changed its build number after the plan
- **WHEN** `plan.json` has the build number 0 of a package, and its planned recipe has the build number 1
- **THEN** `check-plan-dir` exits non-zero, and names the package and the two numbers

#### Scenario: A correction of a Python package
- **WHEN** a recipe has a higher build number than the channel has for this version on one platform, and the same number on the other platform
- **THEN** the run builds the recipe only for the first platform

#### Scenario: A lock with a marked build
- **WHEN** `--lock` names the build number 0 of a package, the index has this file only in `removed`, and the recipe has the build number 1
- **THEN** `dag-plan` accepts the lock, and does not plan the locked archive

### Requirement: Two-phase digest-verified R2 publication without shards, with conditional ETag checks and test-prefix isolation
`scripts/dag-ci/publish.sh` SHALL execute in two strict phases:
- **Phase 1 (collect and verify, zero writes):** validate `--publish-mode` (`dry-run`, `test-prefix`, or `production`), `R2_BUCKET`, 32-char lowercase hex `R2_ACCOUNT_ID`, `S3_REGION=auto`, whitespace/control-free `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`, and absolute executable `--inflexa-catalog` and `--rattler-index` paths. When `--publish-mode test-prefix`, `--prefix` SHALL be required and non-empty (validated via `inflexa-catalog validate-prefix`: strictly `[a-z0-9][a-z0-9._/-]*`, no `.` or `..` segments, no `//`, no leading/trailing `/`, never starting with `noarch`, `linux-64`, `linux-aarch64`, or `_smoke-write-probe`). When `--publish-mode production`, `--prefix` SHALL be omitted or empty (passing a non-empty prefix fails closed). In `r2` mode, reject ambient `S3_ENDPOINT_URL` and derive `https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com`. Delegate to `inflexa-catalog verify-manifest` to verify each `--manifest <sha256>:<path>` and optional `--reconciled-manifest <sha256>:<path>` (`CF55`) digest BEFORE parsing it (blocking simultaneous archive+manifest substitution), parse every verified manifest, reject invalid paths/subdirs/duplicates, verify a 1-to-1 match between manifest entries and `.conda` files under `--packages-dir` (no missing file and no extra unverified file), verify the SHA-256 of every `.conda` file, confirm every reconciled entry against live `--channel` repodata, reconcile against optional `--channel <url>` live repodata so any already-published `(name, version, file name)` with a different `sha256` reports a reproducibility finding and is excluded from upload (never overwritten, `C295`), emit a reconciled effective manifest (`--effective-manifest-out`, holding `.conda` entries only, `KF61`) for `smoke-live` (`KF45`/`CF49`/`CF55`), and when `--plan <plan.json>` is given require `"planned_locked_archives"` and verify every `.conda` filename and effective SHA-256 (consulting live repodata for `C295`-reconciled archives absent from `manifest.sha256`, `KF45`/`CF48`) before writing any byte to object storage. It SHALL also verify `--sources-manifest <sha256>:<path>` against each file of `--sources-dir`, and SHALL require the source of each archive that it will upload. With `--publish-mode dry-run`, `publish.sh` SHALL need no credentials, no bucket, and no `--rattler-index`, SHALL print each source, the note, and each package that a publication writes, and SHALL exit after phase 1.
- **Phase 2 (publish and index):** clear ambient `AWS_*`, `R2_*`, and `S3_*`, write a `0600` temporary `curl` configuration with the credentials, which the `EXIT` trap deletes, refuse a channel with an index of the shards (`scripts/index-channel.sh s3-check`), upload each source archive and then the note of the channel root, upload ONLY the verified newly built `.conda` archives, each one with the upload of the sources (see "A publication continues after a network fault"), and run `scripts/index-channel.sh s3-uri s3://<bucket>[/<prefix>]`, which runs `rattler-index s3` without shards for `noarch`, `linux-64`, and `linux-aarch64` with `S3_ADDRESSING_STYLE=path` and conditional ETag checks enabled (NEVER `--disable-precondition-checks`), and write the new marks (see "The channel marks a defective build"). A run without a new archive SHALL also write the note and run the index, because a stopped index can leave an old `repodata.json` next to a new `repodata.json.zst`.

#### Scenario: Phase 1 checksum mismatch, manifest substitution, or extra file writes nothing to S3
- **WHEN** `publish.sh` runs with a modified `.conda` file, a simultaneously replaced `.conda` file and `manifest.sha256` whose manifest digest does not match `--manifest <expected-sha256>:<path>`, or an unmanifested extra `.conda` file in `--packages-dir`
- **THEN** `publish.sh` exits non-zero in Phase 1 and sends zero `PUT` requests to S3

#### Scenario: Phase 2 publishes write-once archives and updates repodata with ETag preconditions
- **WHEN** `publish.sh` runs against a strict local S3 server enforcing `If-None-Match` and `If-Match` preconditions and path-style addressing
- **THEN** every `PUT` of a `.conda` package carries `If-None-Match: *`, every repodata update carries `If-None-Match: *` or `If-Match: "<etag>"`, `noarch`, `linux-64`, and `linux-aarch64` each hold `repodata.json` and `repodata.json.zst`, no `PUT` writes a shard or an index of the shards, publishing an existing archive with other bytes stops the run and does not change the stored bytes, and a second incremental publish preserves existing packages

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
`publish.sh` SHALL upload each source and each `.conda` archive in one way: one `PUT` with `If-None-Match: *` and with the signed sha256 of the bytes from the verified manifest. The digest SHALL come from `inflexa-catalog verify-manifest`, which compared it with the bytes. Only `README.txt`, the index, its patch, and the reason of a new mark SHALL be written again.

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

### Requirement: A correction of a public package has a higher build number
`corrections.toml` SHALL be the only source of the build number of a package. Each row SHALL give the conda name in `package`, the `version`, the `build` number, which is 1 or higher, and a `reason` that is not empty. The `reason` SHALL be one line of 500 characters at most, without a control character, a format character, or a separator of lines. A row can name in `dependents` the packages that compile the code of this package and build again. It can have `defective = true` (see "The channel marks a defective build"). A package without a row for its version SHALL have the build number 0. A package SHALL have one row at most.

`inflexa-catalog check-corrections` SHALL compare the rows with `r-lock.json` and `python-recipes/`, with no network. It SHALL fail and name the package when:

- the catalog does not have the package, or has another version of it
- an R package has the corrected package in `LinkingTo`, and the row of the corrected package has no `dependents`. A row of the R package is not sufficient, because it can be from an earlier correction
- `dependents` names a package without a row, or a package that does not have the corrected one in `LinkingTo`
- a recipe of `python-recipes/` has another build number than `corrections.toml` gives

The test suite SHALL run `check-corrections` on the files of the repository, and `packages.yml` SHALL run it before `generate`. A correction SHALL go beside the published archive, SHALL change no published file, and SHALL build no package without a row. When a build has the file name of a published archive with another build number, `verify-built-conda` SHALL fail, because the published archive must not take the place of the correction.

`scripts/acceptance/base.sh` SHALL give pixi no locked archive of the channel that the suite examines. Then the suite examines the correction and not the old build.

#### Scenario: A correction goes beside the published archive
- **WHEN** a package is public with the build number 0, and its recipe gets the build number 1 with the same version
- **THEN** the run builds only this package, the index has the two archives, and the stored bytes of the first archive and of its source do not change

#### Scenario: A new solve takes the correction, and an old lock does not
- **WHEN** the channel has the build numbers 0 and 1 of one version, and the dependencies of the correction solve
- **THEN** a solve without a base and without a lock installs the build number 1, an update of the package in an old lock gives the build number 1, and an install from a lock of the build number 0 installs the build number 0

#### Scenario: A row that does not fit the catalog
- **WHEN** `corrections.toml` has a row for an unknown package, for a version that the catalog does not have, with the build number 0, or without a reason, or with a reason of more than one line or of more than 500 characters, or with a malformed version, or two rows for one package
- **THEN** `check-corrections` exits non-zero and names the package or the absent field

#### Scenario: A package that others compile into their code
- **WHEN** a row corrects a package that is in `LinkingTo` of two R packages, and the row has no `dependents`
- **THEN** `check-corrections` exits non-zero and names the two packages, also when one of them has a row

#### Scenario: A dependent that builds again has a row
- **WHEN** `dependents` names a package that has no row, or a package that does not compile the code of the corrected one
- **THEN** `check-corrections` exits non-zero and names the two packages

#### Scenario: The acceptance suite after a promotion
- **WHEN** `pixi.lock` names the build number 0 of a package from the production channel, and the channel has the build number 1 too
- **THEN** the lock that `base.sh` gives to pixi names no archive of the production channel, and each other archive of `pixi.lock`

#### Scenario: A build with the file name of a published archive
- **WHEN** the channel has an archive with the build number 0, and a build of a recipe with the build number 1 has the same file name, also when the channel has another archive of this version with the build number 1
- **THEN** `verify-built-conda` exits non-zero, and names the file and the two numbers

#### Scenario: A Python recipe and its row have different numbers
- **WHEN** the recipe of a Python package has the build number 1 and no row, or a row with 1 and the build number 0
- **THEN** `check-corrections` exits non-zero, and names the package and the two numbers

#### Scenario: A build number that goes down
- **WHEN** a recipe has a lower build number than the channel has for this version in one of the subdirs
- **THEN** the run stops before a build, and names the package, the version, and the two numbers

### Requirement: Tested packages go into the channel without a new build
`.github/workflows/promote.yml` SHALL publish the packages of a test prefix, and their sources, into production or into another test prefix. It SHALL run only by hand, SHALL build no package, and SHALL use no self-hosted builder.

- The person SHALL give the test prefix, the sha256 of the manifest of its packages, and the sha256 of the manifest of its sources. A manifest SHALL have the line `<sha256>  <path>` for each file, sorted by the bytes of the path. The path of a package is `<subdir>/<file name>`, and the path of a source is `<name>-<version>.source.tar.gz`.
- `scripts/dag-ci/promote.sh` SHALL need no credentials. It SHALL make the manifest of the packages from the index of the test prefix (`scripts/dag-ci/channel-manifest.sh`), SHALL refuse an entry that is not the plain name of a `.conda` file in `noarch`, `linux-64`, or `linux-aarch64`, and SHALL compare the sha256 of the manifest before it gets a package. It SHALL get each package and the source beside it, SHALL refuse two different sources of one name and version, and SHALL compare the sha256 of the manifest of the sources.
- `promote.sh` SHALL run phase 1 of `publish.sh` on these files with the index of the target. When the index of the target has a package of the manifest with other bytes, it SHALL exit non-zero.
- Only the step that runs `publish.sh r2` SHALL read the credentials of the channel, after `promote.sh`. Its job SHALL run on `main` only, in the environment `r2-publish`, and in the concurrency group of the other jobs that write the channel.
- This step SHALL give no `--channel` to `publish.sh`, thus the store compares each object, and no old index hides one with other bytes.
- One input SHALL select the target: `production`, or the test prefix.
- After the publication, the job SHALL run `smoke-install.sh` with the manifest of the packages, SHALL wait 90 seconds, SHALL fail when the public index without its marked builds is not equal to this manifest, and the workflow SHALL call `acceptance.yml` on the target.

#### Scenario: The tested files go out
- **WHEN** a promotion gets the two digests of a test prefix, and the target has none of its packages
- **THEN** the target has each package and each source with the bytes of the test prefix, and its index has each package

#### Scenario: The test prefix has other packages than the digest
- **WHEN** the index of the test prefix does not give the sha256 of the packages
- **THEN** `promote.sh` exits non-zero, gives the two digests, and gets no package

#### Scenario: A source has other bytes
- **WHEN** the sources of the test prefix do not give the sha256 of the sources
- **THEN** `promote.sh` exits non-zero and gives the two digests

#### Scenario: The index has an entry that is no package
- **WHEN** a file name of the index of the test prefix has a `/`, a quote, or a line break, or is not a `.conda` file, or its record has no sha256
- **THEN** `promote.sh` exits non-zero, names the entry, and writes no file for it

#### Scenario: The two platforms have different sources for one version
- **WHEN** two packages of the test prefix have one name and version, and their sources have different bytes
- **THEN** `promote.sh` exits non-zero and names the source

#### Scenario: A package is absent or has other bytes than the index
- **WHEN** a package or a source of the test prefix is absent, or a package has other bytes than its record
- **THEN** `promote.sh` exits non-zero and names the file

#### Scenario: The target has other bytes
- **WHEN** the index of the target has a package of the manifest with another sha256
- **THEN** `promote.sh` exits non-zero and names the package, and the step with the credentials does not run

#### Scenario: The next release
- **WHEN** the target has a part of the packages with the same bytes
- **THEN** the promotion writes only the absent packages and their sources, the note, the index, and each new mark
