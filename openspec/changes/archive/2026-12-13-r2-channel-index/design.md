# Design

## Context

See `proposal.md` for motivation and scope. The Cloudflare R2 bucket (ENAM), custom domain `https://packages.inflexa.dev` (HTTPS, anonymous read, DNSSEC, `r2.dev` off), and GitHub Actions environment `r2-publish` (restricted to `main`, holding secrets `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, `R2_BUCKET`, and `R2_ACCOUNT_ID`) are provisioned.

Direct probes against the real tools and endpoint established key constraints:
1. `https://packages.inflexa.dev` currently returns HTTP 404 for `noarch/repodata.json`, `linux-64/repodata.json`, and `linux-aarch64/repodata.json`, and rejects anonymous `PUT` with HTTP 401/403 (401 with body, 403 with empty body).
2. `pixi lock` against an unindexed channel fails immediately with HTTP 404 on `noarch/repodata.json`. Because the first real write to R2 cannot run until merge to `main`, pull-request CI tests the indexing and smoke scripts against a temporary local directory channel (`rattler-index fs` + `file://` manifest), and the real R2 path is proven after merge by the `main` workflow run and live URL checks.
3. `rattler-index 0.34.12` (confirmed from `conda/rattler` tag `rattler_index-v0.34.12` and runtime probes):
   - Without `--target-platform`, an empty channel only initializes `noarch`. Explicitly invoking `--target-platform` for `noarch`, `linux-64`, and `linux-aarch64` creates `repodata.json`, `repodata.json.zst`, and CEP-16 `repodata_shards.msgpack.zst` for each platform.
   - Defaults to `--addressing-style virtual-host`, whereas Cloudflare R2 requires `path` style addressing (`S3_ADDRESSING_STYLE=path`, matching `rattler`'s own R2 test suite).
   - Enables ETag precondition checks by default (`If-None-Match: *` when creating absent files; `If-Match: "<etag>"` when updating existing files). Without `--force`, re-indexing preserves existing packages.
4. Parallel lane #12 modifies `r-sources.toml` and `ARCHITECTURE.md`. Limiting edits in those files to the exact URL lines minimizes rebase friction.

## Goals / Non-Goals

**Goals:**
- Pin `rattler-index==0.34.12` and its `conda-forge` runtime libraries by SHA-256 in `scripts/channel-index/pixi.lock`, installing with `pixi install --locked` in a credential-free step before R2 credentials enter the environment.
- Provide one indexing script (`scripts/index-channel.sh` supporting `s3` on `main` and `fs <dir>` on PR dry checks) and one unauthenticated smoke-test script (`scripts/smoke-channel.sh` supporting `https://packages.inflexa.dev` on `main` and `file://<dir>` on PR dry checks).
- Enforce strict public-repository secret hygiene: read all four R2 settings from GitHub environment `secrets.*` (never `vars.*`), validate inputs under `LC_ALL=C`, reject ambient `S3_ENDPOINT_URL` in `s3` mode, and dynamically unset all ambient `AWS_*`, `R2_*`, and `S3_SESSION_TOKEN` variables.
- Update current references from `packages.inflexa.ai` to `packages.inflexa.dev` while leaving archived OpenSpec changes untouched.

**Non-Goals:**
- Building a custom fake S3 server or custom log redactor (GitHub Actions masks `secrets.*` natively, and the live R2 path is proven after merge on `main`).
- Building or publishing R packages (#7) or altering Cloudflare R2 settings.
- Adding new Rust third-party dependencies.

## Decisions

### 1. SHA-256-locked `rattler-index` installed in a credential-free step
`scripts/channel-index/pixi.toml` and `scripts/channel-index/pixi.lock` lock `rattler-index==0.34.12` and its `conda-forge` shared-library dependencies with exact SHA-256 hashes for `linux-64` and `linux-aarch64`. `scripts/install-rattler-index.sh <dest-dir>` copies both files to a temporary directory and runs `pixi install --locked --no-config --pypi-keyring-provider disabled --no-progress` (verifying both manifest-vs-lockfile consistency and every archive SHA-256, with post-link scripts disabled). In `.github/workflows/channel-index.yml`, this runs in a credential-free step before the credentialed step invokes `${RATTLER_INDEX_BIN}` directly.

### 2. Read all four R2 settings from `secrets.*` and validate once in `scripts/index-channel.sh`
`ARCHITECTURE.md` ("Public repository hygiene") and Issue #16 forbid exposing cloud account IDs, bucket names, or credentials in public repository files or logs. GitHub Actions prints non-secret `vars.*` step `env:` values in plaintext before any shell command runs, so `R2_ACCOUNT_ID`, `R2_BUCKET`, `R2_ACCESS_KEY_ID`, and `R2_SECRET_ACCESS_KEY` are all stored as `r2-publish` environment secrets.
- `scripts/index-channel.sh` requires an absolute executable `RATTLER_INDEX_BIN` (`/*`).
- In `s3` mode, it rejects ambient `S3_ENDPOINT_URL` (preventing override of the secret-derived R2 endpoint), validates `R2_ACCOUNT_ID` (`^[0-9a-f]{32}$`), `R2_BUCKET` (`^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$`), `S3_REGION`, and whitespace/control-char-free credentials under `LC_ALL=C`, derives `https://${R2_ACCOUNT_ID}.r2.cloudflarestorage.com`, unsets all `AWS_*` via `${!AWS_@}` plus `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, and `S3_SESSION_TOKEN`, enforces `S3_ADDRESSING_STYLE=path`, and streams `rattler-index s3 "s3://${R2_BUCKET}" --target-platform "${subdir}"` directly (relying on GitHub Actions secret masking).
- In `fs <dir>` mode, it clears all `AWS_*`, `S3_*`, and `R2_*` variables and runs `rattler-index fs --target-platform "${subdir}" "${dir}"`.

### 3. Single workflow with separated `dry-check`, `index`, and `smoke-live` jobs
`.github/workflows/channel-index.yml` triggers on `pull_request` (`branches: [main]`), `push` (`branches: [main]` scoped to channel-index workflow/script paths), and `workflow_dispatch`, with top-level `permissions: contents: read` and `concurrency` (`cancel-in-progress: ${{ github.event_name == 'pull_request' }}`). Every job uses the same SHA-pinned `actions/checkout` (`persist-credentials: false`) and `prefix-dev/setup-pixi` (`pixi-version: v0.86.0`, `run-install: false`, `cache: false`) as `.github/workflows/ci.yml`.
- `dry-check` runs with no `environment` and no secrets, installs locked `rattler-index`, runs `scripts/index-channel.sh fs "${channel_dir}"`, and runs `scripts/smoke-channel.sh "file://${channel_dir}"`.
- `index` requires `needs: dry-check`, `if: github.ref == 'refs/heads/main' && (github.event_name == 'push' || github.event_name == 'workflow_dispatch')`, and `environment: r2-publish`, installing locked `rattler-index` in a credential-free step before invoking `scripts/index-channel.sh s3` with `secrets.*`.
- `smoke-live` requires `needs: index` and the same `main` guard, with **no** `environment` and **no** secrets, running `scripts/smoke-channel.sh https://packages.inflexa.dev`.

### 4. Strict URL allowlist and full credential isolation in `scripts/smoke-channel.sh`
`scripts/smoke-channel.sh` runs under `LC_ALL=C`, distinguishes omitted args (defaults to `https://packages.inflexa.dev`) from an explicit empty string (rejected), and allows only `https://packages.inflexa.dev` or a traversal-free local `file://<absolute-dir>`. It dynamically unsets `${!AWS_@}`, `${!S3_@}`, `${!R2_@}`, `${!PIXI_@}`, `${!RATTLER_@}`, `${!CONDA_@}`, `NETRC`, `CURL_HOME`, `BINSTAR_TOKEN`, and `ANACONDA_TOKEN`, creates isolated `HOME` and XDG directories, uses leading `curl -q` with `--proto =https --proto-redir =https` and `--max-filesize 67108864` in `https` mode, probes anonymous `PUT` against a unique `_smoke-write-probe/<hex>.txt` key (accepting 401 or 403 and printing the probe key on failure), and runs `pixi lock` with `--no-config --auth-file <empty> --pypi-keyring-provider disabled` in both `https` and `file` modes.

### 5. Automated hygiene, lockfile, workflow, and script-guard checks in `crates/inflexa-catalog/tests/catalog_integration.rs`
- Scans `git ls-files --cached --others --exclude-standard -z` outside `openspec/changes/` for zero occurrences of the retired legacy `.ai` channel hostname and verifies archived OpenSpec changes stay intact.
- Parses `scripts/channel-index/pixi.lock` with `rattler_lock::LockFile` and asserts zero PyPI records, binary conda packages only, 64-hex SHA-256 on every record, strict `https://conda.anaconda.org/conda-forge/(linux-64|linux-aarch64|noarch)/<name>.conda` URLs, and `rattler-index 0.34.12` on both Linux arches.
- Strips YAML comments from `.github/workflows/channel-index.yml` and checks top-level `permissions` and `concurrency`, 40-hex SHA pins on all `- uses:` and bare `uses:` lines, per-job step blocks (checkout `persist-credentials: false`, credential-free install step preceding secret step in `index`), exact `needs:` and `if:` guards, and absence of `vars.`, `vars[`, `::add-mask::`, `pixi exec`, and `--disable-precondition-checks`.
- Runs negative input unit checks against `scripts/index-channel.sh s3` and `scripts/smoke-channel.sh`.

## Risks / Trade-offs

- **[First real R2 write happens after merge]** → Mitigation: PR CI exercises the locked `rattler-index` binary, subdir loop, repodata validation, and `pixi lock` via `fs`/`file://`, and the `main` merge run (`index` + `smoke-live`) proves the live R2 S3 write and the 3 public URLs immediately after merge.
- **[Cloudflare R2 response code difference on anonymous PUT]** → Mitigation: Live probes showed HTTP 401 for non-empty `PUT` and HTTP 403 for empty `PUT`; `smoke-channel.sh` sends a small probe payload to `_smoke-write-probe/<hex>.txt`, accepts HTTP 401 or 403, and fails loudly reporting the probe key on any other status.
- **[Parallel lane #12 edits `r-sources.toml` and `ARCHITECTURE.md`]** → Mitigation: Only the single URL line in `r-sources.toml` and the exact URL lines in `ARCHITECTURE.md` are modified, keeping rebase merges trivial.
