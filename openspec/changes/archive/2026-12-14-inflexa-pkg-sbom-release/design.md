# Design

## Context

Live probing of `pixi.lock`, `Cargo.lock`, `crates/inflexa-pkg`, PyPI metadata endpoints, `cyclonedx-bom 0.9.0`, `ubuntu:24.04` static `musl` compilation, and GitHub Actions runner images established concrete facts that guide this design:

1. **License data in `pixi.lock` (`rattler_lock` V7):**
   - Conda packages: all 555 conda binary records in `pixi.lock` carry `package_record.license` directly in the lockfile (61 distinct strings spanning single SPDX IDs, compound SPDX expressions such as `GPL-3.0-only WITH GCC-exception-3.1`, `LicenseRef-*` IDs, and non-SPDX names such as `BSD`, `GPL`, and `LGPL-2.1-only or MPL-1.1`).
   - PyPI packages: `rattler_lock` V7 stores zero license fields on `PypiDistributionData`. `pixi.lock` holds 616 PyPI entries (589 wheels, 27 sdists; 510 unique `(name, version)` pairs).
2. **PyPI license metadata probe across all 616 entries in `pixi.lock`:**
   - **PEP 658 (`<wheel_url>.metadata`):** 589/589 wheels return HTTP 200. Crucially, all 12 `nvidia-*` CUDA wheels declare `License-Expression: LicenseRef-NVIDIA-Proprietary` in `<wheel_url>.metadata`, whereas PyPI's release-level JSON API (`https://pypi.org/pypi/<name>/<version>/json`) reports `license_expression: null`, `license: null`, and no `License ::` classifiers for them due to `Dynamic: license-expression` on the release.
   - **PyPI JSON API (`<index-origin>/pypi/<name>/<version>/json`):** 27/27 sdists return HTTP 404 on `<url>.metadata` (PEP 658 applies to wheels only), while 27/27 sdists resolve cleanly through the PyPI JSON API.
   - **Real missing-metadata packages in `pixi.lock`:** 6 of the 510 unique PyPI packages in `pixi.lock` (`celltypist 1.7.1`, `cuda-toolkit 13.2.2`, `kneed 0.9.0`, `mofax 0.3.7`, `rsrc 0.1.3` with `License: UNKNOWN`, and `sparsecca 0.3.1`) publish no valid `License-Expression`, `License`, or `License ::` classifier in either `.metadata` or the JSON API (`cuda-toolkit` also ships no `LICENSE` file in its wheel). `inflexa-pkg sbom` must reject such packages rather than guess licenses from prose.
   - **Existing parser in workspace:** `uv-pypi-types =0.0.107` (already a direct dependency of `inflexa-pkg`) provides `Metadata23::parse(&[u8])`, parsing `Metadata-Version` 1.0–2.5, `License-Expression`, folded multiline `License`, and `Classifier` headers without any hand-written RFC 822 parser.
3. **CycloneDX crate choice (`cyclonedx-bom 0.9.0`):**
   - `cyclonedx-bom 0.9.0` is the official OWASP CycloneDX Rust crate (`CycloneDX/cyclonedx-rust-cargo`, Apache-2.0, actively maintained). It natively supports `SpecVersion::V1_6`, `Bom::output_as_json(&mut out, SpecVersion::V1_6)`, and `Bom::validate_version(SpecVersion::V1_6)`.
   - Its dependencies are pure Rust and reuse `spdx 0.13.8`, `purl 0.1.6`, `serde`, `serde_json`, `thiserror 2.0`, `indexmap`, `base64`, `regex`, `time`, and `uuid` already present in `Cargo.lock`, adding zero C crates and zero OpenSSL.
   - Trap found in docs: `Bom::default()` populates `serial_number` with a random UUID and `Metadata::new()` populates `timestamp` from the system clock. Constructing `Bom` explicitly with `serial_number: None` and `Metadata { timestamp: None, .. }` eliminates all non-determinism.
4. **Static `musl` and macOS linking probe:**
   - `cargo tree --target all -i openssl-sys` is empty; the only C `-sys` crates on Linux `musl` are `aws-lc-sys 0.48.0` (has pregenerated `x86_64_unknown_linux_musl` and `aarch64_unknown_linux_musl` bindings) and `zstd-sys 2.2.0`.
   - Probing `cargo build --locked -p inflexa-pkg --target aarch64-unknown-linux-musl` inside `ubuntu:24.04` with `apt-get install musl-tools cmake`, `CC_aarch64_unknown_linux_musl=musl-gcc`, `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc`, and `AWS_LC_SYS_USE_SYSTEM=0` succeeded on the first attempt. `file` reported `ELF 64-bit LSB executable, ARM aarch64, version 1 (SYSV), statically linked`, `ldd` reported `not a dynamic executable`, and `./inflexa-pkg --version` printed `inflexa-pkg 0.1.0`.
   - On `aarch64-apple-darwin`, `otool -L` lists only `/System/Library/Frameworks/{Security,SystemConfiguration,CoreFoundation}.framework/...` and `/usr/lib/{libiconv.2.dylib,libSystem.B.dylib}`.
5. **GitHub Actions runner availability (2026-12-13):**
   - `actions/runner-images` and GitHub's standard public-repo runner documentation show that `macos-13` and `macos-14` are retired and no longer exist.
   - The current free standard public-repo runners for the four targets are `ubuntu-24.04` (`linux-amd64`), `ubuntu-24.04-arm` (`linux-arm64`), `macos-15` (`darwin-arm64`), and `macos-15-intel` (`darwin-x64`), letting every target build, link-verify, and run `inflexa-pkg --version` natively.

## Goals / Non-Goals

**Goals:**
- Emit byte-deterministic, schema-validated CycloneDX 1.6 JSON from any solved `pixi.lock`-format lockfile via `inflexa-pkg sbom`.
- Resolve Conda licenses directly from `rattler_lock` and PyPI licenses from exact PEP 658 wheel Core Metadata with PyPI JSON API fallback for sdists and missing `.metadata`.
- Fail with exit code `2` before writing output when any package lacks a resolved license, naming every offending package in sorted order.
- Reuse existing `inflexa-pkg` primitives (`read_file_bounded`, `write_atomic`, `Sanitized`, `strip_url_credentials`, and a shared `read_lockfile` helper extracted from `solve/mod.rs`).
- Build and verify static Linux `musl` (`linux-amd64`, `linux-arm64`) and system-library-only macOS (`darwin-arm64`, `darwin-x64`) release binaries and provide `release.yml`, `version-guard.yml`, and `release-bump.yml` matching the `inflexa-ai/inflexa` pattern.

**Non-Goals:**
- Guessing licenses from raw `LICENSE` file prose inside wheels or adding a `--license-overrides` bypass flag (not requested by #15).
- Publishing container images, SquashFS archives, or Sigstore attestations (#5, #9).
- Adding network policy, SSRF filtering, or path-root restrictions (per `ARCHITECTURE.md`, lockfiles and CLI inputs are operator-controlled).
- Modifying `solve`, `materialize`, `load-check`, or `elf-audit` behavior.

## Decisions

### 1. CycloneDX 1.6 generation via `cyclonedx-bom 0.9.0`

**Decision:** Add `cyclonedx-bom = "0.9"` (alongside direct workspace dependencies on `spdx`, `purl`, `serde_json`, and `futures-util`, which are already locked in `Cargo.lock`) and construct `Bom` explicitly with:
- `spec_version: SpecVersion::V1_6`
- `version: 1`
- `serial_number: None`
- `metadata: Some(Metadata { timestamp: None, tools: Some(Tools::Object { components: Some(Components(vec![inflexa_pkg_tool])), services: None }), ..Default::default() })`
- `components`: deduplicated by credential-stripped artifact location (`UrlOrPath`) across the selected `(environment, platform)` scope, sorted strictly by `(ecosystem, name, version, purl, location, sha256)`.

Each component carries:
- `component_type: Classification::Library`
- `bom_ref`: deterministic unique identifier (`conda/<subdir>/<filename>` for Conda; `pypi/<filename>` for PyPI, appending `#<sha256(canonical_location)[..12]>` whenever two distinct artifact locations share the same base ref so same-filename/same-digest artifacts from distinct URLs never collide)
- `name`, `version`
- `purl`: built via the `purl` crate (`pkg:conda/<name>@<version>?build=<build>&channel=<channel>&subdir=<subdir>&type=<ext>` for Conda; `pkg:pypi/<normalized-name>@<version>` for PyPI)
- `hashes`: deterministic order (`SHA-256`, then `MD5` if present)
- `licenses`: validated `Licenses` resolved per Decision 2
- `external_references`: `ExternalReferenceType::Distribution` pointing to the credential-stripped package URL
- `properties`: sorted `inflexa:ecosystem`, `inflexa:environment` (one per environment containing the artifact, sorted), `inflexa:platform` (one per platform containing the artifact, sorted), plus `inflexa:subdir` and `inflexa:build` for Conda.

Before writing, run `bom.validate_version(SpecVersion::V1_6)` and fail with `PkgError::Sbom` (exit code `1`) if validation ever reports an issue. Serialize with `bom.output_as_json(&mut buf, SpecVersion::V1_6)` and write atomically via `write_atomic`.

**Alternatives considered:** Hand-typed `serde` CycloneDX 1.6 structs (rejected because `cyclonedx-bom 0.9.0` is an official, actively maintained OWASP crate with built-in 1.6 schema validation and zero C/OpenSSL dependencies).

### 2. PyPI license source and license normalization

**Decision:**
- **Conda:** Read `CondaBinaryData.package_record.license`. Reject `CondaPackageData::Source` and `PypiPackageData::Source` entries with `PkgError::Lock` (exit code `2`), consistent with `solve`.
- **PyPI:**
  1. Deduplicate unique locked PyPI artifacts before fetching and fetch concurrently with a fixed concurrency bound of 16 (`futures_util::stream::buffer_unordered(16)`), using `reqwest` (`rustls`-only) with `CONNECT_TIMEOUT` (15 s) and `READ_TIMEOUT` (60 s) and bounded response reads (2 MiB for `.metadata`, 4 MiB for JSON API).
  2. For `.whl` HTTP(S) URLs, fetch `<wheel_url>.metadata` and parse with `uv_pypi_types::Metadata23::parse`. When `.metadata` returns HTTP 200, treat it as authoritative for that exact wheel artifact and do **not** fall back to the release-level JSON API (preventing a different upload's release metadata from mislabeling a wheel whose own Core Metadata omits license headers).
  3. If the artifact is not a `.whl` (e.g., `.tar.gz`/`.zip` sdist, where PEP 658 does not apply) or `.metadata` returns HTTP 404 (indexes without PEP 658 support), query `<index-origin>/pypi/<name>/<version>/json` (deriving `<index-origin>` as `{scheme}://{authority}` from the package's `index_url`, else the environment's first `pypi_indexes` entry, else `https://pypi.org`), deduplicated by `(origin, name, version)`. (Trade-off: for sdists without PEP 658 `.metadata`, PyPI's release JSON API reflects the release metadata without downloading multi-megabyte source tarballs.)
  4. Non-404 HTTP errors, transport errors, or response-size/parse errors on fetched metadata fail with `PkgError::Network` (exit code `4`). HTTP 404 on the JSON API fallback records the package as unresolved license rather than masking missing metadata.
- **License classification into CycloneDX 1.6:**
  - Treat empty, whitespace-only, or case-insensitive placeholder values (`UNKNOWN`, `NONE`, `N/A`, `NOASSERTION`, `NULL`) as absent. Ignore bare `License :: OSI Approved` umbrella classifiers.
  - Priority order for PyPI metadata:
    1. `license_expression` (PEP 639)
    2. Single-line `license` field: if valid SPDX ID or expression, use it; otherwise if specific `License :: ...` classifiers map to canonical SPDX ID(s), prefer those canonical SPDX ID(s); otherwise use `License::named_license`.
    3. Specific `License :: ...` classifiers (mapping unambiguous OSI Trove classifiers to canonical SPDX IDs and keeping ambiguous ones such as `BSD License` or `Apache Software License` as named licenses) — also preferred when `license` is multiline license prose.
    4. Multiline or long (>120-character, e.g., RFC 822-unfolded) `license` prose with no specific classifiers: use the trimmed first non-empty line (capped at 120 characters) as `License::named_license` and preserve the full text in `license.text` (`content_type = "text/plain"`).
  - For any SPDX candidate string (Conda or PyPI):
    - If `spdx::license_id(s)` matches the exact string `s` (so non-GNU `+` strings such as `Apache-2.0+` become SPDX expressions while deprecated GNU `+` strings such as `GPL-2.0+` stay literal named licenses without losing `+`) AND `cyclonedx-bom`'s `SpdxIdentifier` accepts it -> `LicenseChoice::License(License::license_id(id.name))`.
    - Else if `SpdxExpression::try_from(s)` succeeds -> `LicenseChoice::Expression(expression)`.
    - Else -> `LicenseChoice::License(License::named_license(s))`.
  - Collect every package with no resolved license across the entire selected scope before failing; sanitize control characters (including newlines and tabs) inside each individual item, sort offending entries deterministically (`<ecosystem> <name> <version> (<location>)`), and return `PkgError::MissingLicense` (exit code `2`).

### 3. CLI surface and shared helpers

**Decision:**
- Extend `Commands::Sbom(SbomArgs)` in `crates/inflexa-pkg/src/cli.rs` with minimal flags:
  - `--lockfile <PATH>` (default `pixi.lock`)
  - `--output <PATH>` (default `sbom.cdx.json`)
  - `--platform <PLATFORM>` (optional, repeatable; validated with `parse_supported_platform`)
  - `--environment <ENV>` (optional, repeatable)
- Extract `pub fn read_lockfile(path: &Path) -> Result<LockFile>` and `pub(crate) fn strip_url_credentials(url: &Url) -> Url` in `crates/inflexa-pkg/src/solve/mod.rs` so `solve` and `sbom` share one lockfile reader without duplication.
- Add `PkgError::MissingLicense(Vec<String>)` (mapped to `EXIT_USAGE`, code `2`) and `PkgError::Sbom(String)` (mapped to `EXIT_ERROR`, code `1`) in `crates/inflexa-pkg/src/error.rs`.
- Touch only the `Sbom` arm in `src/lib.rs`, `src/cli.rs`, and `tests/cli_and_config.rs` so parallel lanes #13 and #14 rebase cleanly.

### 4. Static release builds and workflows

**Decision:**
- Set explicit `version = "0.1.0"` in `crates/inflexa-pkg/Cargo.toml` so `inflexa-pkg` versions independently as the release trigger.
- Add `scripts/verify-release-binary.sh <linux|darwin> <binary> <expected-version>`:
  - `linux`: asserts `file` output contains `statically linked` or `static-pie linked` and neither `dynamically linked` nor `interpreter`, asserts `readelf -l` has no `INTERP` header, and runs `<binary> --version` asserting `inflexa-pkg <expected-version>`.
  - `darwin`: parses `otool -L` lines after line 1, asserts every linked library begins with `/usr/lib/` or `/System/Library/Frameworks/`, and runs `<binary> --version` asserting `inflexa-pkg <expected-version>`.
- Add three SHA-pinned workflows modeled on `inflexa-ai/inflexa`:
  - `.github/workflows/release.yml`: triggers on `push` to `main` (`paths: [crates/inflexa-pkg/Cargo.toml]`) and `workflow_dispatch`; `concurrency: { group: release-inflexa-pkg, cancel-in-progress: false }`; top-level `permissions: contents: read`; `gate` checks `git ls-remote --exit-code --tags origin "refs/tags/inflexa-pkg-v$version"`; `build` matrix builds and verifies all 4 targets from `$GITHUB_SHA` natively (`ubuntu-24.04` / `x86_64-unknown-linux-musl`, `ubuntu-24.04-arm` / `aarch64-unknown-linux-musl`, `macos-15` / `aarch64-apple-darwin`, `macos-15-intel` / `x86_64-apple-darwin`); `publish` runs in `environment: release` with `permissions: contents: write`, waits for `CI` checks (`Format, lint, test, and validate catalog` and `Check multi-arch pixi.lock freshness`) to succeed on that exact `$GITHUB_SHA`, generates deterministic `SHA256SUMS` covering all 4 binaries, cleans stale drafts for `inflexa-pkg-v$version`, creates draft release pinned to `--target "$GITHUB_SHA"`, uploads all 4 binaries + `SHA256SUMS`, and publishes the draft.
  - `.github/workflows/version-guard.yml`: runs on every `pull_request` targeting `main` (no `paths` filter); enforces that `crates/inflexa-pkg/Cargo.toml` defines an explicit string `package.version` and allows effective version changes only when `HEAD_REPO == GITHUB_REPOSITORY` or `AUTHOR_ASSOCIATION` is `OWNER` or `MEMBER`.
  - `.github/workflows/release-bump.yml`: `workflow_dispatch` with `bump` choice (`patch`, `minor`, `major`), `concurrency: { group: release-bump-inflexa-pkg, cancel-in-progress: false }`, `environment: release-app`, mints token via `actions/create-github-app-token` (`vars.TAP_APP_ID`, `secrets.TAP_APP_PRIVATE_KEY`), computes next version, verifies `inflexa-pkg-v<next>` is not published, updates `crates/inflexa-pkg/Cargo.toml` and `Cargo.lock` (`cargo update --workspace`), commits with `-s` as `${APP_SLUG}[bot]`, rebases/pushes to `main`, and waits for `release.yml` to publish the live release.

## Risks / Trade-offs

- **[Retired `macos-13` / `macos-14` runner labels]** The brief cited `macos-14` and `macos-13`, which GitHub has retired from `actions/runner-images`. Using their direct standard public-repo successors (`macos-15` and `macos-15-intel`) plus `ubuntu-24.04` and `ubuntu-24.04-arm` keeps all four builds native and free on public repos.
- **[Unlicensed PyPI packages in current `pixi.lock`]** Six PyPI packages in the repository's current `pixi.lock` lack upstream Core Metadata license headers. `inflexa-pkg sbom` deliberately fails and reports all six; resolving those catalog entries is left to catalog maintenance / #9 rather than weakening the license gate.
- **[`musl` C crate toolchain sensitivity]** Setting `AWS_LC_SYS_USE_SYSTEM=0`, `CC_<target>=musl-gcc`, and `CARGO_TARGET_<TARGET>_LINKER=musl-gcc` prevents `aws-lc-sys` from probing host glibc OpenSSL/AWS-LC installs and guarantees a pure static musl link.
