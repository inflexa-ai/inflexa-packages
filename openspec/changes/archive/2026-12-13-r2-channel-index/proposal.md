# Proposal

## Why

Issue #7 publishes compiled R conda packages to the public Inflexa channel, so the channel index must exist before the DAG builder runs. The public channel address also moved from `packages.inflexa.ai` to `packages.inflexa.dev` because a dedicated Cloudflare domain costs less than a partial setup of `inflexa.ai`.

## What Changes

- Add a GitHub Actions workflow (`.github/workflows/channel-index.yml`) that installs a SHA-256-locked `rattler-index==0.34.12` binary in a credential-free step (`scripts/channel-index/pixi.toml`, `scripts/channel-index/pixi.lock`, `scripts/install-rattler-index.sh`) and runs `rattler-index s3` on `main` (via `push` on channel-index paths or `workflow_dispatch`) inside the `r2-publish` environment using `secrets.*` for all R2 settings (`R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`, `R2_BUCKET`, `R2_ACCOUNT_ID`) to write empty repodata (`repodata.json`, `repodata.json.zst`, and CEP-16 `repodata_shards.msgpack.zst`) for `noarch`, `linux-64`, and `linux-aarch64` with ETag precondition checks enabled.
- Add reusable channel indexing and unauthenticated smoke-test scripts (`scripts/index-channel.sh` and `scripts/smoke-channel.sh`). On pull requests, the secret-free `dry-check` job runs `scripts/index-channel.sh fs` against a temporary local directory and runs `scripts/smoke-channel.sh` against that directory via a `file://` manifest with `pixi lock`.
- Run the unauthenticated smoke test against `https://packages.inflexa.dev` after indexing on `main` to confirm HTTP 200 repodata reads, anonymous write rejection, and `pixi lock` resolution with `https://packages.inflexa.dev` and `conda-forge`.
- Replace `packages.inflexa.ai` with `packages.inflexa.dev` in `ARCHITECTURE.md`, `pixi.toml`, and `r-sources.toml` (touching only the URL lines in `ARCHITECTURE.md` and `r-sources.toml` to minimize conflict with parallel work), leaving archived OpenSpec changes untouched, and add automated verification in `crates/inflexa-catalog/tests/catalog_integration.rs`.
- Document `scripts/` in `README.md`.

## Capabilities

### New Capabilities

- `public-channel-index`: Cloudflare R2 channel indexing on `main` via SHA-256-locked `rattler-index s3` with ETag preconditions and `secrets.*` isolation, unauthenticated `pixi` and HTTP smoke verification against `https://packages.inflexa.dev`, secret-free PR local folder dry-check verification, and canonical `packages.inflexa.dev` channel URL enforcement across current repository files.

### Modified Capabilities

## Impact

- New files: `.github/workflows/channel-index.yml`, `scripts/channel-index/pixi.toml`, `scripts/channel-index/pixi.lock`, `scripts/install-rattler-index.sh`, `scripts/index-channel.sh`, `scripts/smoke-channel.sh`.
- Modified files: `ARCHITECTURE.md` (URL lines only), `pixi.toml` (URL comment line only), `r-sources.toml` (URL comment line only), `README.md` (repository layout bullet), `crates/inflexa-catalog/tests/catalog_integration.rs`.
- No new Rust third-party dependencies (`rattler-index==0.34.12` and its `conda-forge` runtime libraries are SHA-256-locked in `scripts/channel-index/pixi.lock`).
- Out of scope: Cloudflare account/bucket/token changes (already completed), DAG builder, package builds, and package publication (#7).
- The first real write to R2 executes after merge to `main` via the `r2-publish` environment (`push` to `main` or `workflow_dispatch`).
