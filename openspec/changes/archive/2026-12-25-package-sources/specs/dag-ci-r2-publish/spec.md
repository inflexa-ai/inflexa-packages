## ADDED Requirements

### Requirement: Each published package has its source next to it
The object `<subdir>/<stem>.source.tar.gz` SHALL hold the source of the package `<subdir>/<stem>.conda`. For a source with a URL, it SHALL be the archive with the `sha256` of the recipe. For a git source, it SHALL be a gzip tar archive of each file of the pinned commit, and its bytes SHALL depend only on the package name, the commit, and `Cargo.lock`, not on the version of `git`, the time, the attributes of the repository, or the size of the parts in which `git` gives a file.

- `inflexa-catalog fetch-sources` SHALL write `<name>-<version>.source.tar.gz` for each recipe of the `--recipes-dir` directories, and a manifest with the sha256 of each one. A recipe SHALL have one source. No source, a second source, a conditional source, an unknown key of the source, an archive that is not `.tar.gz`, a commit with a submodule, with a link target of more than 100 bytes, or with files of more than 1 GiB, and two directories with different sources for one package SHALL each stop the command and name the package.
- `fetch-sources` SHALL accept only `https://` URLs, and SHALL obey a redirect only to `https://`. `git` SHALL use no other protocol, and SHALL ignore each `GIT_*` variable of the environment. A git transfer below 1000 bytes a second for 60 seconds SHALL stop the command.
- `publish.sh` SHALL connect a source to a package by the name and the version.
- The job `sources` SHALL run it on a GitHub-hosted runner without secrets, after `plan` and beside the builds. No build job SHALL need it. `publish` SHALL need it.
- `publish.sh` SHALL upload each source with `If-None-Match: *` and with the signed sha256 of its bytes. When the object exists, `publish.sh` SHALL compare the sha256 of the stored bytes: equal bytes are correct, and other bytes SHALL stop the run and name the key of the object in the bucket. An upload that gets no answer or a transient HTTP status, for example 503, SHALL start again, 3 times at most.
- No `.conda` archive SHALL start its upload before each source of the run is in the bucket. `rattler-build publish` indexes the channel by itself, thus a package is never visible without its source.
- `README.txt` at the root of the channel, or of the test prefix, SHALL tell where the source, the recipe, and the license texts of a package are. Each publication SHALL write it.

#### Scenario: A package of CRAN has the archive of the lock
- **WHEN** `fetch-sources` runs on a recipe with a URL and a `sha256`
- **THEN** `<name>-<version>.source.tar.gz` has this `sha256`, a URL that is absent or gives other bytes is followed by the next URL of the recipe, and the command stops when no URL gives these bytes

#### Scenario: A git source gives the same bytes two times
- **WHEN** `fetch-sources` runs two times on a recipe with a `git` URL and a `rev`, and the branch of the repository moves between the runs
- **THEN** the two archives are equal byte for byte and hold the files of the pinned commit, also when `git` gives the files in parts of a different size

#### Scenario: Each file of the commit is in the archive
- **WHEN** the commit has an executable, a symbolic link with the target `./a//b`, a path of more than 100 bytes, a path that is not UTF-8, and a `.gitattributes` with `export-ignore`, `export-subst`, and `eol=crlf`
- **THEN** the archive has each file with the path, the bytes, and the mode of the commit, and each link with the target of the commit

#### Scenario: A source that cannot be complete stops the command
- **WHEN** a recipe has no source, two sources, a conditional source, or an archive that is not `.tar.gz`, or the commit has a submodule
- **THEN** `fetch-sources` exits non-zero and names the package and the cause

#### Scenario: The URL of a source is `https`
- **WHEN** the URL of a source has the scheme `http`, `file`, `ssh`, or `ext`, or is a path of the machine, or a server sends a redirect to such a URL
- **THEN** `fetch-sources` exits non-zero, names the URL, and gets nothing

#### Scenario: A package without a source stops the publication
- **WHEN** `publish.sh` gets a package whose source is absent or has another version, a source that is not in the manifest, or a source with other bytes than the manifest
- **THEN** it exits non-zero in phase 1 and sends zero `PUT` requests

#### Scenario: Each source is in the bucket before the first package
- **WHEN** `publish.sh` publishes packages
- **THEN** the last `PUT` of a source and the `PUT` of `README.txt` end before the first `PUT` of a `.conda` archive, and an anonymous `GET` of each source gives the bytes of the manifest

#### Scenario: A failed upload of a source publishes no package
- **WHEN** the upload of one source or of `README.txt` fails, or a stored source cannot be read for the comparison
- **THEN** `publish.sh` exits non-zero and sends no `PUT` of a `.conda` archive and no `PUT` of repodata

#### Scenario: A short fault of the store does not stop the publication
- **WHEN** the store gives HTTP 503 for one source, and the answer for another source is lost
- **THEN** `publish.sh` sends the two sources again and continues, and the source that the store has already is correct

#### Scenario: A run after a crash accepts the sources that are there
- **WHEN** the sources of a run are in the bucket and its packages are not, and `publish.sh` runs again
- **THEN** it publishes the packages. AND when a stored source has other bytes, it exits non-zero, names the object, and sends no `PUT` of a `.conda` archive

### Requirement: Each published package holds its recipe
The recipe and its patches in `info/recipe/` are a part of the corresponding source. No build script and no workflow SHALL pass `--no-include-recipe` to `rattler-build`, and `verify-built-conda` SHALL refuse an archive without `info/recipe/`.

#### Scenario: A build that leaves out the recipe fails a test
- **WHEN** a script of `scripts/` or a workflow has the text `--no-include-recipe`
- **THEN** a test of the workspace fails and names the file

## MODIFIED Requirements

### Requirement: Two-phase digest-verified R2 publication with conditional ETag checks and test-prefix isolation
`scripts/dag-ci/publish.sh` SHALL execute in two strict phases:
- **Phase 1 (collect and verify, zero writes):** validate `--publish-mode` (`dry-run`, `test-prefix`, or `production`), `R2_BUCKET`, 32-char lowercase hex `R2_ACCOUNT_ID`, `S3_REGION=auto`, whitespace/control-free `S3_ACCESS_KEY_ID` and `S3_SECRET_ACCESS_KEY`, and absolute executable `--inflexa-catalog`, `--rattler-build`, and `--rattler-index` paths. When `--publish-mode test-prefix`, `--prefix` SHALL be required and non-empty (validated via `inflexa-catalog validate-prefix`: strictly `[a-z0-9][a-z0-9._/-]*`, no `.` or `..` segments, no `//`, no leading/trailing `/`, never starting with `noarch`, `linux-64`, `linux-aarch64`, or `_smoke-write-probe`). When `--publish-mode production`, `--prefix` SHALL be omitted or empty (passing a non-empty prefix fails closed). In `r2` mode, reject ambient `S3_ENDPOINT_URL` and derive `https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com`. Delegate to `inflexa-catalog verify-manifest` to verify each `--manifest <sha256>:<path>` and optional `--reconciled-manifest <sha256>:<path>` (`CF55`) digest BEFORE parsing it (blocking simultaneous archive+manifest substitution), parse every verified manifest, reject invalid paths/subdirs/duplicates, verify a 1-to-1 match between manifest entries and `.conda` files under `--packages-dir` (no missing file and no extra unverified file), verify the SHA-256 of every `.conda` file, confirm every reconciled entry against live `--channel` repodata, reconcile against optional `--channel <url>` live repodata so any already-published `(name, version, file name)` with a different `sha256` reports a reproducibility finding and is excluded from upload (never overwritten, `C295`), emit a reconciled effective manifest (`--effective-manifest-out`, holding `.conda` entries only, `KF61`) for `smoke-live` (`KF45`/`CF49`/`CF55`), and when `--plan <plan.json>` is given require `"planned_locked_archives"` and verify every `.conda` filename and effective SHA-256 (consulting live repodata for `C295`-reconciled archives absent from `manifest.sha256`, `KF45`/`CF48`) before writing any byte to object storage. It SHALL also verify `--sources-manifest <sha256>:<path>` against each file of `--sources-dir`, and SHALL require the source of each archive that it will upload. If zero new archives remain to upload (and `planned_locked_archives` is satisfied), exit `0` with zero object-storage requests. With `--publish-mode dry-run`, `publish.sh` SHALL need no credentials, no bucket, and no `--rattler-build` or `--rattler-index`, SHALL print each object that a publication writes, and SHALL exit after phase 1.
- **Phase 2 (publish and index):** clear ambient `AWS_*`, `R2_*`, and `S3_*`, write `0600` temporary `config.toml` (`[s3-options.<bucket>]`, `addressing-style = "path"`, `region = "auto"`) and `RATTLER_AUTH_FILE` (via `inflexa-catalog write-s3-auth`) cleaned on `EXIT`, upload each source archive and then the note of the channel root, upload ONLY the verified newly built `.conda` archives through `rattler-build publish --config-file <cfg> --to s3://<bucket>[/<prefix>]` WITHOUT `--force` (enforcing `If-None-Match: *` write-once archives), and run `rattler-index s3 --target-platform <subdir> -- s3://<bucket>[/<prefix>]` for `noarch`, `linux-64`, and `linux-aarch64` with `S3_ADDRESSING_STYLE=path` and conditional ETag checks enabled (NEVER `--disable-precondition-checks`). If an upload succeeds and indexing later fails, the operator verifies the uploaded archive digest and re-indexes without `--force` (via `channel-index.yml` for production or `rattler-index s3` for a test prefix).

#### Scenario: Phase 1 checksum mismatch, manifest substitution, or extra file writes nothing to S3
- **WHEN** `publish.sh` runs with a modified `.conda` file, a simultaneously replaced `.conda` file and `manifest.sha256` whose manifest digest does not match `--manifest <expected-sha256>:<path>`, or an unmanifested extra `.conda` file in `--packages-dir`
- **THEN** `publish.sh` exits non-zero in Phase 1 and sends zero `PUT` requests to S3

#### Scenario: Phase 2 publishes write-once archives and updates sharded repodata with ETag preconditions
- **WHEN** `publish.sh` runs against a strict local S3 server enforcing `If-None-Match` and `If-Match` preconditions and path-style addressing
- **THEN** every `.conda` `PUT` carries `If-None-Match: *`, every repodata update carries `If-None-Match: *` or `If-Match: "<etag>"`, `noarch`, `linux-64`, and `linux-aarch64` each hold `repodata.json`, `repodata.json.zst`, and `repodata_shards.msgpack.zst`, re-publishing an existing archive without `--force` fails with HTTP 412, and a second incremental publish preserves existing packages

#### Scenario: Invalid R2 inputs or unsafe test-prefix/production mode mismatch fail closed without printing secrets
- **WHEN** `publish.sh r2` receives ambient `S3_ENDPOINT_URL`, an invalid `R2_ACCOUNT_ID` or `R2_BUCKET`, whitespace-bearing credentials, `--publish-mode test-prefix` with missing or empty `--prefix`, `--publish-mode production` with a non-empty `--prefix`, or `--prefix ../escape` or `--prefix noarch/x`
- **THEN** `publish.sh` exits non-zero naming the invalid parameter without echoing any secret, account ID, or bucket value, and writes nothing

#### Scenario: A dry run of the publication writes nothing
- **WHEN** `publish.sh` runs with `--publish-mode dry-run` and no credentials on verified packages and sources
- **THEN** it prints the key of the source and the key of the archive for each package, exits `0`, and sends no request to S3

### Requirement: Workflow security, fork isolation, language-boundary CI check, and secret-free PR CI
`.github/workflows/packages.yml` SHALL declare top-level `permissions: contents: read`, pin every `uses:` action to a 40-character lowercase hex SHA, pin container images by `@sha256:` digest, set `persist-credentials: false` on every checkout, set `timeout-minutes` on every job, install zero `python3-yaml` packages (`C294`), and never read `vars.*` for R2 configuration or use `::add-mask::`. Pull requests and pushes to `main` SHALL run ONLY the GitHub-hosted `test`, `changes`, and `project-install` jobs (`ubuntu-24.04` and `ubuntu-24.04-arm`) with zero repository secrets and zero access to self-hosted builders. The `test` job SHALL do zero live CRAN/Bioconductor/GitHub fetches (`plan`, `sources`, hosted musl `build-inflexa-pkg-*`, builders, `publish`, and `publish-dry-run` run on `workflow_dispatch` only per Q3). Self-hosted builder jobs (`["self-hosted", "inflexa-builder"]` and `["self-hosted", "inflexa-builder-arm64"]`) SHALL run ONLY on `workflow_dispatch`, share per-builder non-canceling concurrency groups (`inflexa-builder-amd64`, `inflexa-builder-arm64`) across `build-*` and `catalog-gate-*`, consume SHA-256-verified static musl `inflexa-pkg` and `inflexa-catalog` artifacts built on GitHub-hosted runners, use branch-scoped archive-only cache directories (`/var/cache/inflexa-builder/<branch-slug>/archives`), and hold zero R2 credentials and no `environment: r2-publish`. Only the GitHub-hosted `publish` job SHALL bind `environment: r2-publish` and read `secrets.R2_BUCKET`, `secrets.R2_ACCOUNT_ID`, `secrets.R2_ACCESS_KEY_ID`, and `secrets.R2_SECRET_ACCESS_KEY`, moving (never copying) downloaded `.conda` archives into staging, gated on `github.ref == 'refs/heads/main'`, `inputs.publish_mode != 'dry-run'`, and the result `success` of `plan`, `sources`, `build-inflexa-pkg-amd64`, `build-amd64`, one of `build-arm64` and `build-arm64-now`, `catalog-gate-amd64`, and `catalog-gate-arm64`, with non-canceling concurrency. Its `if` SHALL name each of these results, because one of the two `linux-aarch64` jobs is always skipped, and GitHub evaluates an `if` without a status function as false after a skipped job. In `dry-run` mode, the GitHub-hosted job `publish-dry-run` SHALL run the script of `publish` with no `environment` and no secret. It SHALL run when `sources` succeeds and the build jobs of the two platforms gave their manifests, also when a build job or a catalog gate fails. `smoke-live` SHALL run as a matrix across `amd64` (`linux-64`) and `arm64` (`linux-aarch64`) only after a successful `publish` with no `environment` and zero secrets, downloading only manifest and `inflexa-catalog` artifacts (never `.conda` payloads), and skipping empty `test-prefix` dispatches (`has_work != 'true'`). `.github/workflows/ci.yml` SHALL run `scripts/check-python-imports.py` to reject `yaml` and `ctypes` imports in every tracked `.py` file except `scripts/base-catalog/lock-packages.py` (`C294`). The `plan` job SHALL pass `--sources r-sources.toml --lock r-lock.json` to `inflexa-r-recipes generate`, so that the committed lock decides each R package.

#### Scenario: Pull request runs hosted fixture tests without secrets or self-hosted builders
- **WHEN** a pull request (including a fork PR) targets `main`
- **THEN** only the GitHub-hosted `test`, `changes`, and `project-install` jobs run, with zero secrets, zero `environment`, and zero self-hosted runner labels

#### Scenario: Dispatch in dry-run or test-prefix mode protects production bucket paths
- **WHEN** `packages.yml` is dispatched with `publish_mode=dry-run`
- **THEN** `publish` is skipped, `publish-dry-run` prints each object that a publication writes, and nothing writes to R2; AND when dispatched on `main` with `publish_mode=test-prefix` and `test_prefix=<prefix>`, `publish` writes ONLY under `s3://<R2_BUCKET>/<prefix>` and never to production root subdirs

#### Scenario: A needed job without success stops the publication
- **WHEN** a dispatch on `main` with `publish_mode=production` has the result failed, cancelled, or skipped for `plan`, `sources`, `build-inflexa-pkg-amd64`, `build-amd64`, the selected `linux-aarch64` build, or one catalog gate
- **THEN** `publish` and `smoke-live` do not run

#### Scenario: The skipped linux-aarch64 job does not stop the publication
- **WHEN** each job of such a dispatch succeeds and one of `build-arm64` and `build-arm64-now` is skipped
- **THEN** `publish` and `smoke-live` run

#### Scenario: A run without new packages
- **WHEN** the plan has no package to build, and the artifact of `sources` holds only its empty manifest, because an artifact drops an empty folder
- **THEN** the script of `publish` and `publish-dry-run` exits `0` with zero object-storage writes
