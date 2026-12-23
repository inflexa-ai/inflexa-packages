# Tasks

## 1. Rust crate updates (`inflexa-pkg` and `inflexa-catalog`)

- [x] 1.1 Update `crates/inflexa-pkg/src/load_check.rs` CLI checks to skip non-executable regular `bin/*` files inside allowed roots (excluding them from `cli_binaries_checked`) and fail executed binaries only on spawn failure, timeout, signal termination, or dynamic-loader errors (`error while loading shared libraries` or `symbol lookup error`), with failing-first tests in `crates/inflexa-pkg/tests/load_check.rs`.
- [x] 1.2 Extend `place_cache_file` and `MaterializeSummary` in `crates/inflexa-pkg/src/materialize/` (`conda.rs`, `pypi.rs`, `mod.rs`) to report additive `copied_executable_bytes` (strictly `#33` copies) and `prefix_bytes` under JSON `schema: 1`, with unit/integration and JSON schema validation tests in `crates/inflexa-pkg/tests/materialize.rs`.
- [x] 1.3 Activate `R2_CHANNEL_URL` (`https://packages.inflexa.dev`) in `crates/inflexa-catalog/src/lock.rs` for `default` conda package URLs only (`noarch`, `linux-64`, `linux-aarch64`), with positive and negative tests in `crates/inflexa-catalog/tests/catalog_integration.rs`.
- [x] 1.4 Add the single predicate exemption in `crates/inflexa-pkg/src/elf_audit.rs` for inert absent build-host absolute `DT_RPATH`/`DT_RUNPATH` entries outside managed roots that nothing under our control can create (never a package list), with failing-first positive and negative tests in `crates/inflexa-pkg/tests/elf_audit.rs`.
- [x] 1.5 Add `inflexa-pkg extract` (`crates/inflexa-pkg/src/extract.rs`, `cli.rs`, `lib.rs`) as a thin CLI shell over existing `rattler_package_streaming`, `zip`, and `materialize/conda.rs` SHA-256 checks plus lock SHA-256 checks, obeying `pkg-json-results` (`--json`, `--json-schema`), with tests in `crates/inflexa-pkg/tests/extract.rs` (`C293` Rule 1).
- [x] 1.6 Move all package-format parsing, DAG planning, R2 repodata diffing, channel readiness probing, verified archive pre-caching, build-output validation, `.conda` reproducibility reconciliation, and publish-manifest validation into `crates/inflexa-catalog` subcommands (`dag_common.rs`, `repodata.rs`, `dag_plan.rs`, `manifest.rs`, `cache_prep.rs`), with full unit/integration tests in `crates/inflexa-catalog/tests/dag_ci.rs` (`C294` Rule 5, `C295`).

## 2. Incremental DAG CI scripts (`scripts/dag-ci/`)

- [x] 2.1 Delete `plan.py`, `verify_manifest.py`, `stage_pkg_cache.py`, `dag_common.py`, `probe_channel.py`, and their Python tests; delete `run_yaml_python` from `common.sh`; drop persistent `built-wheels/` and `built-conda/` build-output caches unconditionally (`C294`, `C295`).
- [x] 2.2 Refactor `scripts/dag-ci/build.sh` as thin bash glue over `inflexa-catalog`, `inflexa-pkg extract`, `scripts/index-channel.sh fs`, and per-recipe ephemeral `provisioner` containers in topological waves (private `/out:rw`, archive-only `:ro` cache, `C295` reproducibility finding without overwrite).
- [x] 2.3 Implement `scripts/dag-ci/compare-ldd.py` (including `parse-stream`) and unit test suite `scripts/dag-ci/test_compare_ldd.py` covering agreement, executable-inherited `DT_RPATH` (`inherited-rpath`), `system-dir-floor`, `rpath-hygiene`, `elf-audit` misses, in-prefix false positives, and `CF18` unreadable-ELF failure.
- [x] 2.4 Refactor `scripts/dag-ci/gate.sh`, `publish.sh`, and `smoke-install.sh` as thin bash glue over `inflexa-catalog`, `inflexa-pkg extract`, `scripts/dag-ci/check-links.py`, and `scripts/dag-ci/compare-ldd.py` (fresh throwaway sdist builds with zero `built-wheels/`, `CF16` built `.conda` handoff, `KF35` `${prefix}/bin` on sdist `PATH`, `KF37` Linux `--network host`, `KF39` no dead `--manifest-path`, `C295` reproducibility reconciliation in `publish.sh --channel`).
- [x] 2.5 Update `scripts/dag-ci/test.sh` end-to-end fixture suite (fixing `tf12`, asserting archive-only cache with zero `built-conda/`/`built-wheels/`, proving `C295` reproducibility finding + non-overwrite on both `build.sh` and `publish.sh --channel`, plus existing positive/negative gates and strict S3 tests).

## 3. GitHub Actions workflows, static checks, and docs

- [x] 3.1 Update `.github/workflows/packages.yml` (remove `python3-yaml`, build and verify static musl `inflexa-catalog` alongside `inflexa-pkg`, pass `--channel` to `publish.sh`) and add `scripts/check-python-imports.py` to `.github/workflows/ci.yml` rejecting `yaml` and `ctypes` imports across `.py` files except `scripts/base-catalog/lock-packages.py` (`C294`).
- [x] 3.2 Update static security, language-boundary, and `publish.sh` tests in `crates/inflexa-catalog/tests/catalog_integration.rs`.
- [x] 3.3 Update `ARCHITECTURE.md` (`Language and crate boundaries` + builder cache/reproducibility invariants) and `README.md`.

## 4. Verification and builder execution

- [x] 4.1 Run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, and `scripts/dag-ci/test.sh` via `bell-labs permit --`.
- [ ] 4.2 Open draft PR, verify hosted CI green, run full review panel, and resolve all findings.
- [ ] 4.3 Pause at `waiting-user: the builder machines` when only self-hosted builder runs remain; after builders are registered, run `test-prefix` cold bootstrap and real-catalog gate, record acceptance metrics, and finalize proof.

## 5. Published recipes as the source of the build facts (Decision 9, B11-B20)

- [x] 5.1 Write the tests of B11-B19 first in `crates/inflexa-r-recipes/tests/published.rs`, with a `.conda` that the test makes in memory.
- [x] 5.2 Add `crates/inflexa-r-recipes/src/published.rs` (pins, archive, render, patch check), `generate --published` and `--update-published`, and the file script and the patches of `recipe.rs`.
- [x] 5.3 Delete the overrides of `arrow`, `systemfonts`, and `hdf5r`, and add `patch` to the fixed build set.
- [x] 5.4 Read a pin of `run` in `crates/inflexa-catalog/src/precheck.rs`, with a pin in the fixture of `scripts/dag-ci/test.sh`.
- [x] 5.5 Write `r-published.json` with `--update-published`, pass `--published` in `packages.yml`, and add the guard test.
- [x] 5.6 Compare the requirements with the prototype, build `r-glmmtmb`, `r-signac`, `r-azimuth`, and `r-diffbind` on `linux-aarch64`, and run the pre-check of the closure on both arches.

## 6. Failures of the first dry run on the builders

- [x] 6.1 Give each container that compiles a hard stack limit of 64 MiB (`COMPILER_DOCKER_ARGS`), with a check in the fixtures `dag-base` and `fixcsdist` (B23).
- [x] 6.2 Exclude `*.bak` from the package of a recipe whose copied script uses `sed -i.bak`, with a generator test that fails first (B24).

## 7. Failures of the second dry run on the builders

- [x] 7.1 Keep the packages of a dry run whose package gate fails, and start the later jobs, with a test that runs the shell of the job (B29).
- [x] 7.2 Run the catalog gate of `linux-64` beside `build-arm64` (B29).
- [x] 7.3 Add `recipes_from_run` for a dry run (B30).
- [x] 7.4 Add the rows of `checksum-profile`, and let a row for the time limit have no failure (B31).
