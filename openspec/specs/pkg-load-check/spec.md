# pkg-load-check Specification

## Purpose
Defines `inflexa-pkg load-check`, which verifies one or more materialized prefixes without performing network I/O of its own (subprocess network isolation is provided by the caller's container environment) by running parallel Python top-level module imports, batched R namespace loading (`R_MAX_NUM_DLLS=1000`, stdin, default 48 per `Rscript`), and conda-metadata-driven CLI executable checks without setting `LD_LIBRARY_PATH`.

## Requirements

### Requirement: Offline parallel Python top-level module imports
`inflexa-pkg load-check` SHALL discover Python top-level modules installed in `$PREFIX/lib/python*/site-packages` (including package directories, PEP 420 namespace packages, `.py` files, `.so` extension modules, and valid entries from `*.dist-info/top_level.txt`) and import each module in parallel using isolated `<prefix>/bin/python -I` subprocesses bounded by `--jobs`, performing zero network I/O of its own, clearing the inherited environment to a minimal allowlist (excluding ambient secrets, `LD_LIBRARY_PATH`, `LD_PRELOAD`, and `PYTHONPATH`), using a read-only isolated working directory and per-worker cache directories, and verifying that the interpreter and package paths remain inside the audited prefix.

#### Scenario: Parallel Python imports succeed across discovered modules
- **WHEN** `inflexa-pkg load-check --prefix <prefix>` runs on a prefix with multiple top-level Python packages, PEP 420 namespace packages, single-file `.py` modules, and `.so` extensions
- **THEN** it imports every discovered module in parallel through `<prefix>/bin/python -I` with a cleared allowlisted environment and exits with code `0`

#### Scenario: Broken Python C extension prints the exact absent SONAME
- **WHEN** a Python module fails to import because a shared library links an absent SONAME (for example `ImportError: libmissing.so.9: cannot open shared object file: No such file or directory`)
- **THEN** `inflexa-pkg load-check` exits with code `1` and stderr prints the failing module name and the exact absent SONAME (`libmissing.so.9`)

### Requirement: Batched R namespace loading with `R_MAX_NUM_DLLS=1000` over stdin
`inflexa-pkg load-check` SHALL discover loadable R namespaces with valid R package names in `$PREFIX/lib/R/library` (directories containing `DESCRIPTION` and either `NAMESPACE` or the name `base`, excluding non-namespace directories such as `translations`), partition them into batches of `--r-batch-size` (default `48`), execute `<prefix>/bin/Rscript --vanilla <script_file>` (never `-e`) from a read-only phase-isolated driver script with a cleared environment setting `R_MAX_NUM_DLLS=1000`, `R_LIBS_SITE=<prefix>/lib/R/library`, `R_LIBS_USER` pointed at a nonexistent path, and `RGL_USE_NULL=TRUE`, pass batch package names on stdin, call `tryCatch(loadNamespace(p), error = conditionMessage)` without `quietly = TRUE`, and verify a completion sentinel count matching the batch size.

#### Scenario: Prefix with more than 48 R namespaces passes in batches without DLL cap crash
- **WHEN** `inflexa-pkg load-check --prefix <prefix>` runs on a prefix with more than 48 R namespaces (for example 100 namespaces)
- **THEN** it splits the namespaces into batches of at most 48 per `Rscript` process, passes `R_MAX_NUM_DLLS=1000`, feeds package names on stdin without `-e`, skips non-namespace `translations`, verifies every batch completion sentinel, and exits with code `0`

#### Scenario: Broken R package shared library prints the exact absent SONAME
- **WHEN** `loadNamespace(p)` fails during an R batch because a package shared library links an absent SONAME (for example `libbroken.so.4: cannot open shared object file`)
- **THEN** `inflexa-pkg load-check` exits with code `1` and stderr prints the failing R package name and the exact absent SONAME (`libbroken.so.4`)

### Requirement: CLI binary checks driven by conda `paths.json` metadata (`PrefixRecord`)
`inflexa-pkg load-check` SHALL read installed package metadata from `$PREFIX/conda-meta/*.json` using `rattler_conda_types::PrefixRecord`, collect every direct `bin/*` file entry except the conda lifecycle hook scripts (`bin/.*-pre-link.sh`, `bin/.*-post-link.sh`, `bin/.*-pre-unlink.sh`, and `bin/.*-post-unlink.sh`) from `paths_data` (falling back to `files` when `paths_data` is empty) without guessing executable names from package names, verify each entry exists inside the audited prefix and is executable, and run each executable with `--help`, null stdin, a cleared allowlisted environment whose `PATH` is the `runtime` `PATH` of `ARCHITECTURE.md` with the prefixes of the run (`<first prefix>/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:<each later prefix>/bin`), an isolated working directory, streaming loader/`dlopen`/import diagnostic detection with bounded head+tail output retention (64 KiB head + 64 KiB tail), and a per-process timeout.

#### Scenario: Package whose executable name differs from package name is checked via `paths.json` metadata
- **WHEN** `conda-meta/eagle2-*.json` records `bin/eagle` in `paths_data` and `<prefix>/bin/eagle` is installed and runs cleanly (with no `bin/eagle2`)
- **THEN** `inflexa-pkg load-check` checks `<prefix>/bin/eagle` without looking for `bin/eagle2` and exits with code `0`

#### Scenario: Missing or broken CLI executable fails with package name and exact SONAME
- **WHEN** a `bin/*` executable listed in `conda-meta/*.json` is missing, escapes the prefix via symlink, is non-executable, killed by a signal, exits with code `127`, or fails with a dynamic linker, `dlopen`, or import error naming an absent SONAME (even after emitting more than 128 KiB of prior output or a huge traceback)
- **THEN** `inflexa-pkg load-check` exits with code `1` and prints the package name, executable path, and exact absent SONAME or failure detail to stderr

#### Scenario: CLI executable returning usage exit code 1 without linker error passes
- **WHEN** a `bin/*` executable (such as `wgsim` or `tabix`) links cleanly, prints usage text on `--help`, and exits with code `1` or `2` without dynamic linker or Python traceback errors
- **THEN** `inflexa-pkg load-check` accepts the executable and exits with code `0`

#### Scenario: A newline in a file name or a recorded path cannot forge a finding line
- **WHEN** a file name in a prefix (such as a `conda-meta/*.json` file, a `*.dist-info` directory, or a `lib/python*` directory), a path that a `conda-meta` record lists, or a value inside a `conda-meta` record holds a newline followed by the text of a finding line, or a directory on the path of such an entry cannot be read
- **THEN** `inflexa-pkg load-check` reports the entry with each newline escaped, except a newline before a line of indented child output, and stderr holds no line that starts with the forged finding text

### Requirement: Multi-prefix isolation and argument validation
`inflexa-pkg load-check` SHALL reject invalid CLI options (`--r-batch-size 0`, `--jobs 0`, `--jobs > 1024`, missing `--prefix`, a non-directory `--prefix`, or a `--prefix` path that holds `:`) with exit code `2`, and when given multiple `--prefix` arguments (such as `/opt/env` and `/opt/tools`) SHALL check each prefix separately without setting `LD_LIBRARY_PATH` across them.

#### Scenario: An unreadable directory of one prefix is a finding and the other prefixes still run
- **WHEN** `inflexa-pkg load-check --prefix <a> --prefix <b>` runs and a directory of `<a>` (such as `lib`, `lib/R/library`, or `conda-meta`) cannot be read or inspected
- **THEN** `inflexa-pkg load-check` reports one finding in each category that reads the directory, for the path that the category reads (`python` reads `lib`, `r` reads `lib/R/library`, and `cli` reads `conda-meta`), still checks `<b>`, and exits with code `1`

#### Scenario: A dangling symlink is a finding and not a silent skip
- **WHEN** a symlink in a prefix whose target does not exist is a directory that the discovery reads (`lib`, `lib/R/library`, `conda-meta`, or `site-packages`), a listed entry of `site-packages`, `lib/R/library`, or `conda-meta`, the interpreter that a category runs when it has a module or a namespace to check (`bin/python`, `bin/python3` when `bin/python` is not a regular file inside the prefix, or `bin/Rscript`), a `top_level.txt` file, or the `DESCRIPTION` or `NAMESPACE` file of an R package
- **THEN** `inflexa-pkg load-check` reports one finding in each category that reads a path on or below the symlink, for the path that the category reads, with the detail `read metadata: dangling symlink on the path`, and exits with code `1`

#### Scenario: Invalid `load-check` CLI arguments exit with usage code
- **WHEN** `inflexa-pkg load-check` runs with `--r-batch-size 0`, `--jobs 0`, `--jobs 999999`, or without `--prefix`
- **THEN** it exits with code `2` and prints usage diagnostics to stderr
