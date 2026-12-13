# Proposal

## Why

Previous runtime images failed late in sandboxes because of SONAME mismatches across shared libraries (#5). Before CI publishes packages (#7) or ships a materialized prefix, `inflexa-pkg` needs offline verification subcommands (`load-check` and `elf-audit`) that fail immediately with the exact absent SONAME, respect R's DLL cap through batched `Rscript` loading, read installed CLI executable paths from conda metadata rather than guessing from package names, and audit `/opt/env` and `/opt/tools` separately without `LD_LIBRARY_PATH`.

## What Changes

- Implement `inflexa-pkg elf-audit` in `crates/inflexa-pkg/src/elf_audit.rs`:
  - Audit each requested prefix (`--prefix`, repeatable) completely in isolation with zero reliance on `LD_LIBRARY_PATH`.
  - Parse ELF headers, program headers, `PT_DYNAMIC`, and `DT_STRTAB` in safe Rust (`unsafe_code = "forbid"`) using `goblin` (already locked in `Cargo.lock`) with bounded segment reads, avoiding full-file buffering on large shared libraries.
  - Resolve every `DT_NEEDED` entry using Linux `ld.so` semantics (`DT_RUNPATH` supersedes `DT_RPATH`; `DT_RPATH` propagates transitively across `DT_NEEDED` edges while `DT_RUNPATH` does not; non-ELF name matches fail immediately like glibc `ld.so` while wrong-ABI valid ELFs continue searching later search dirs), expanding `$ORIGIN` / `${ORIGIN}` relative to each ELF file's canonical directory and rejecting escaping ELF file symlinks, unsafe `RPATH`/`RUNPATH` tokens, or paths outside the audited prefix.
  - Permit unresolved `DT_NEEDED` entries only when listed in an explicit runtime glibc ABI floor constant (`GLIBC_FLOOR_SONAMES`), and fail with exit code `1` naming the prefix, offending ELF path, and exact absent SONAME on any unresolved dependency or corrupt ELF.
- Implement `inflexa-pkg load-check` in `crates/inflexa-pkg/src/load_check.rs`:
  - Perform zero network I/O across each requested prefix (`--prefix`, repeatable) without setting `LD_LIBRARY_PATH` (explicitly removing `LD_LIBRARY_PATH` and `LD_PRELOAD` from child environments; subprocess network isolation is provided by the caller's container environment).
  - Discover Python top-level modules from `$PREFIX/lib/python*/site-packages` (and `*.dist-info/top_level.txt`) and import them in parallel using bounded worker processes (`--jobs`), reporting exact `ImportError` / absent SONAME diagnostics on failure.
  - Discover loadable R namespaces from `$PREFIX/lib/R/library` (requiring `DESCRIPTION` and `NAMESPACE`, plus `base`, while excluding non-namespace message catalogs such as `translations`), batch them at `--r-batch-size` (default `48`) per `Rscript` process with `R_MAX_NUM_DLLS=1000`, feed package names on stdin (never `-e`), and execute `tryCatch(loadNamespace(p), error = conditionMessage)` without `quietly = TRUE` so exact absent SONAMEs print.
  - Discover installed CLI executables from `$PREFIX/conda-meta/*.json` (`rattler_conda_types::PrefixRecord` `paths_data` / `files` `bin/*` entries, so packages such as `eagle2` check `bin/eagle` without guessing from package names) and verify each executable exists, is executable, and starts without dynamic linker, import, crash, or timeout errors.
- Wire `load-check` and `elf-audit` into `crates/inflexa-pkg/src/{cli.rs,lib.rs,error.rs}` next to `materialize` (#13) and `sbom` (#15). Remove the reserved-subcommand test of `crates/inflexa-pkg/tests/cli_and_config.rs`, because no subcommand stays reserved.
- Add direct workspace dependencies on `goblin` and `walkdir` (both already locked in `Cargo.lock`) and enable already-locked `tokio` `process`, `time`, and `io-util` features for `inflexa-pkg`, adding zero new crates and preserving `cargo tree --target all -i openssl-sys` empty.
- Add offline fixture-prefix test suites in `crates/inflexa-pkg/tests/elf_audit.rs` and `crates/inflexa-pkg/tests/load_check.rs` that run in CI without requiring R or Python to be installed.

## Capabilities

### New Capabilities

- `pkg-elf-audit`: `inflexa-pkg elf-audit` subcommand for safe-Rust ELF `DT_NEEDED` resolution against in-prefix `RPATH`/`RUNPATH` and the explicit runtime glibc ABI floor, auditing prefixes separately without `LD_LIBRARY_PATH`.
- `pkg-load-check`: `inflexa-pkg load-check` subcommand for offline parallel Python imports, batched R namespace loading (`R_MAX_NUM_DLLS=1000`, stdin, ~48 per `Rscript`), and conda-metadata-driven CLI binary checks.

### Modified Capabilities

- `pkg-cli-frame`: Move `load-check` and `elf-audit` from reserved placeholder subcommands to implemented subcommands with CLI flags and failure reporting via `PkgError`. No reserved subcommand stays.
- `workspace-layout`: Update the `inflexa-pkg` implementation status to reflect `load-check` and `elf-audit` (#14) alongside `solve` (#12).

## Impact

- Affected crate: `crates/inflexa-pkg` (new `src/elf_audit.rs`, `src/load_check.rs`, minimal arms in `src/{cli.rs,lib.rs,error.rs}`, new integration tests `tests/elf_audit.rs` and `tests/load_check.rs`, reserved-subcommand update in `tests/cli_and_config.rs`).
- Affected root files: `Cargo.toml`, `Cargo.lock` (updated only if needed via `cargo update -w`, zero new third-party crates), `README.md`.
- Out of scope: `solve` changes, `materialize` (#13), `sbom` and static release builds (#15), CI publication gate (#7), and installing R or Python in `.github/workflows/ci.yml`.
