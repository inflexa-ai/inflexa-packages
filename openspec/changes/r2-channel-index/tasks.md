# Tasks

## 1. Locked Tooling, Channel Indexing, and Smoke Scripts

- [x] 1.1 Add `scripts/channel-index/pixi.toml`, SHA-256-locked `scripts/channel-index/pixi.lock` (`rattler-index==0.34.12` for `linux-64` and `linux-aarch64`), and credential-free installer `scripts/install-rattler-index.sh` using `pixi install --locked --no-config`; verify with `bash -n`, `shellcheck`, and a Linux container run
- [x] 1.2 Write `scripts/index-channel.sh` supporting `s3` (Cloudflare R2 via `secrets.*`) and `fs <dir>` (PR local dry check), requiring an absolute executable `RATTLER_INDEX_BIN`, validating `R2_BUCKET`, 32-hex `R2_ACCOUNT_ID`, `S3_REGION`, and whitespace-free credentials under `LC_ALL=C`, rejecting ambient `S3_ENDPOINT_URL` in `s3` mode, dynamically unsetting `AWS_*`/`R2_*`/`S3_SESSION_TOKEN`, enforcing `S3_ADDRESSING_STYLE=path`, and indexing `noarch`, `linux-64`, and `linux-aarch64` with ETag precondition checks on; verify with `bash -n` and `shellcheck`
- [x] 1.3 Write `scripts/smoke-channel.sh` supporting `https://packages.inflexa.dev` and `file://<absolute-dir>` under `LC_ALL=C`, dynamically scrubbing ambient credential variables and isolating `HOME`/XDG/`curl -q`/`pixi` config/auth/cache, verifying repodata JSON and compressed/sharded artifacts across `noarch`, `linux-64`, and `linux-aarch64`, verifying anonymous `PUT` returns HTTP 401 or 403 in `https` mode, and verifying `pixi lock`; verify with `bash -n`, `shellcheck`, and 3 consecutive local `fs` + `file://` runs in a Linux container

## 2. GitHub Actions Workflow and Repository Documentation

- [x] 2.1 Add `.github/workflows/channel-index.yml` with top-level `permissions: contents: read`, non-canceling `main` concurrency, SHA-pinned `actions/checkout` (`persist-credentials: false`) and `prefix-dev/setup-pixi` (`v0.86.0`) in every job, `timeout-minutes`, secret-free `dry-check` job (`index-channel.sh fs` + `smoke-channel.sh file://`), `main`-only `index` job in `environment: r2-publish` installing locked `rattler-index` before invoking `scripts/index-channel.sh s3` with `secrets.R2_*`, and `main`-only unauthenticated `smoke-live` job targeting `https://packages.inflexa.dev`; verify with YAML parser and `actionlint`
- [x] 2.2 Document `scripts/` in `README.md` under `## Repository layout` in Simplified Technical English; verify `README.md` matches the committed script paths

## 3. Channel URL Rename and Hygiene Verification

- [x] 3.1 Replace `packages.inflexa.ai` with `packages.inflexa.dev` on the URL lines of `ARCHITECTURE.md`, `pixi.toml`, and `r-sources.toml` (leaving `openspec/changes/archive/` untouched); verify `pixi lock --check` and `inflexa-catalog check-r-sources` pass
- [x] 3.2 Add an integration test in `crates/inflexa-catalog/tests/catalog_integration.rs` verifying zero occurrences of the retired legacy `.ai` channel hostname outside `openspec/changes/`, intact archived OpenSpec changes, `rattler_lock::LockFile` SHA-256 and URL hygiene on `scripts/channel-index/pixi.lock`, per-job/per-step workflow invariants on `.github/workflows/channel-index.yml`, and negative input guards on `index-channel.sh` and `smoke-channel.sh`; verify `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `cargo test --locked --workspace` pass
