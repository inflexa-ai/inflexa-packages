# Design: Offline PyPI Wheel License Resolution in `inflexa-pkg sbom`

## Context

`inflexa-pkg sbom` resolves Conda package licenses directly from the lockfile (`CondaBinaryData.package_record.license`), and resolves PyPI package licenses over HTTP via `fetch_pypi_licenses` in `crates/inflexa-pkg/src/sbom/pypi.rs` when `--pkg-cache` is omitted. In `scripts/base-catalog/build.sh`, every locked wheel has already been downloaded, verified against its lockfile SHA-256, and unpacked into `/pkg-cache/wheels/<wheel-stem>/` before `inflexa-pkg sbom` runs.

## Threat Model (C286)

`pkg-cache/` is made by the same stage that reads it. `build.sh` downloads each wheel, checks it against the lock sha256, unzips it, deletes the archive, then runs `sbom`. No other process writes there, and the wheels are maintainer-reviewed lock records (C211, C239, C279). A zip cannot store a FIFO, and a symlink can only come from a wheel that passed the sha256 check.

## Decisions

### 1. CLI and Request Plumbing
Add `#[arg(long)] pub pkg_cache: Option<PathBuf>` to `SbomArgs` in `crates/inflexa-pkg/src/cli.rs`, pass it through `execute_sbom` in `lib.rs` into `SbomRequest.pkg_cache`, and pass `request.pkg_cache.as_deref()` to `render_sbom_json`. `SbomSummary` and `SbomResult` (and `--json-schema`) do not change.

### 2. Offline Dispatch with Zero Network Client Construction
In `render_sbom_json`, branch on `pkg_cache`:
- `Some(dir)` -> call `read_pypi_licenses_from_pkg_cache(&pypi_queries, dir)?` (synchronous local filesystem reads, no `reqwest::Client` constructed, zero network sockets opened).
- `None` -> call `fetch_pypi_licenses(&pypi_queries).await?` (existing behavior).

### 3. Shared Folder, Shared Identity (Rule 1)
Two lock records that map to one `pkg-cache/wheels/<wheel>/` folder are the same artifact only when their lock `sha256` is identical; otherwise refuse it as `PkgError::Lock` (exit code `2`, matching the online lockfile conflict error). Never hash the folder. In `collect_pypi_dist`, distinct raw URLs (such as `?build=a` vs `?build=b`) without identical `sha256` are also refused as `PkgError::Lock` before query stripping deduplicates them.

### 4. One Name Rule (Rule 2)
`lockfile::wheel_cache_dir_name(url)` defines the unpacked wheel directory name: the percent-encoded last path segment without `.whl`, never decoded, and accepted only when it is a single normal path component (`Component::Normal`); any other segment is refused as non-wheel, matching `scripts/base-catalog/lock-packages.py:43`. Both `sbom/pypi.rs` and `materialize/pypi.rs` call this single function. `sbom/pypi.rs` probes `<pkg-cache>/<name>` (skipping reserved `"wheels"` case-insensitively) and `<pkg-cache>/wheels/<name>` (propagating non-`NotFound`/`NotADirectory` I/O errors as `PkgError::Io`), finds the single non-empty-prefix `*.dist-info` regular directory (matched on native encoded bytes, failing on the second match without buffering), checks `METADATA` is a regular file, reads bounded bytes up to `MAX_PEP658_BYTES` (2 MiB) via shared `error::read_bytes_bounded`, parses with `Metadata23::parse`, and verifies `Name` and `Version` with `verify_metadata_identity` returning `PkgError::Lock` (exit code `2`) for every failure where `--pkg-cache` does not satisfy the lockfile.

### 5. `scripts/base-catalog/build.sh` (Deferred to #50)
Passing `--pkg-cache /pkg-cache` in `scripts/base-catalog/build.sh` moves to #50, which releases the new `inflexa-pkg` binary and updates the pin in `images/Dockerfile`.

## Responsibility Map

| Rule | Enforced at | Test | Findings |
| --- | --- | --- | --- |
| `--pkg-cache` is validated, canonicalized, and probed for readability upfront via shared `error::canonical_dir` and `fs::read_dir`, even on Conda-only lockfiles; non-`NotFound`/`NotADirectory` I/O errors in wheel lookup propagate as `PkgError::Io` (exit `1`) | `sbom::pypi::read_pypi_licenses_from_pkg_cache`, `sbom::pypi::probe_existing_dir`, `error::canonical_dir` | `tests/sbom.rs::scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata` | K-F4, K-F8, K-F9, K-F42, C-51-42, T-F5 |
| Offline mode makes zero network requests and never builds a `reqwest::Client` | `sbom::render_sbom_json` | `tests/sbom.rs::scenario_offline_pkg_cache_resolves_local_wheels_deterministically_with_zero_network_requests` | — |
| One name rule: wheel folder is URL basename without `.whl` (`lockfile::wheel_cache_dir_name`), shared with `materialize/pypi.rs` and parity-tested against `lock-packages.py` | `lockfile::wheel_cache_dir_name`, `sbom::pypi::locate_cached_wheel_dir`, `materialize::pypi::resolve_single_locked_pypi` | `lockfile::tests::wheel_cache_dir_name_handles_plain_build_tag_local_version_and_second_index`, `lockfile::tests::wheel_cache_dir_name_matches_lock_packages_py_on_same_inputs`, `tests/sbom.rs::scenario_offline_pkg_cache_resolves_local_wheels_deterministically_with_zero_network_requests`, `tests/materialize.rs::scenario_url_wheel_dir_name_takes_precedence_for_non_normalized_wheels` | K-F1, K-F3, K-F14, K-F16, K-F26, K-F27, K-F28, K-F43, T-20 |
| Shared folder, shared identity: two lock records mapping to one wheel folder (or differing by raw URL in offline mode) are the same artifact only when their lock `sha256` is identical; otherwise `PkgError::Lock` before reading metadata. Online mode preserves query-stripped deduplication. | `sbom::collect_pypi_dist`, `sbom::pypi::read_pypi_licenses_from_pkg_cache`, `sbom::pypi::artifacts_prove_same_sha256` | `tests/sbom.rs::scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata`, `tests/sbom.rs::scenario_online_hashless_query_urls_still_deduplicate_into_one_component` | C-51-2, C-51-11, C-51-23, C-51-24, C-51-25, K-F17, K-F24, K-F37, T-21, T-31 |
| Unpacked wheel must have exactly one non-empty-prefix `*.dist-info` regular directory (native encoded bytes, failing on second match) | `sbom::pypi::find_single_dist_info_dir` | `tests/sbom.rs::scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata` | C-51-4, C-51-15, K-F6, K-F15 |
| `METADATA` is a regular file read bounded to `MAX_PEP658_BYTES` via shared `error::read_bytes_bounded` | `sbom::pypi::parse_wheel_metadata`, `error::read_bytes_bounded` | `tests/sbom.rs::scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata` | K-F5, K-F9, K-F13, K-F25 |
| `METADATA` `Name` and `Version` must match locked values (`PkgError::Lock` offline, `PkgError::Network` online); diagnostics sanitize control chars | `sbom::pypi::verify_metadata_identity`, `error::sanitize_single_line` | `tests/sbom.rs::scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata` | C-51-14, C-51-26, C-51-43, K-F43, T-F6, T-24 |
| Absent or placeholder licenses fail with `PkgError::MissingLicense` (exit code 2) and write no output | `sbom::render_sbom_json` | `tests/sbom.rs::scenario_offline_pkg_cache_absent_or_placeholder_license_fails_with_usage_code` | — |
| `--json` offline success and failure outputs conform to `SbomResult` schema; `README.md` documents `--pkg-cache` | `lib::run_args`, `README.md` | `tests/sbom.rs::scenario_offline_pkg_cache_resolves_local_wheels_deterministically_with_zero_network_requests`, `tests/sbom.rs::scenario_offline_pkg_cache_fails_closed_on_invalid_cache_missing_wheel_sdist_and_corrupt_metadata` | K-F9, K-F10, K-F29 |
| `scripts/base-catalog/build.sh` `--pkg-cache /pkg-cache` flag is deferred to #50 | Out of scope (#50) | n/a (#50) | K-F2, C-51-1, T-F8 |

### Access
Not applicable (local CLI reading local lockfile and `--pkg-cache` directory).

### Copies
No cache or copy of state is written by `inflexa-pkg sbom`.

### Concurrency
Not applicable under the C286 threat model (`pkg-cache/` is built and read sequentially by the same stage; no other process writes there).

### Questions for the user
None (C286 settled path 1, the threat model, and the three rules).
