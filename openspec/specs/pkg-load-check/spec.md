# pkg-load-check Specification

## Purpose
Defines `inflexa-pkg load-check`, which verifies one or more materialized prefixes without performing network I/O of its own (subprocess network isolation is provided by the caller's container environment) by running parallel Python top-level module imports, batched R namespace loading (`R_MAX_NUM_DLLS=1000`, stdin, default 48 per `Rscript`), and conda-metadata-driven CLI executable checks without setting `LD_LIBRARY_PATH`.

## Requirements

### Requirement: Offline parallel Python top-level module imports
`inflexa-pkg load-check` SHALL discover Python top-level modules installed in `$PREFIX/lib/python*/site-packages` (including package directories, PEP 420 namespace packages, `.py` files, `.so` extension modules, and valid entries from `*.dist-info/top_level.txt`, without each name whose first component has no entry in `site-packages` and none in the `RECORD` of the distribution, unless no name of the distribution has an entry in `site-packages`) and import each module in parallel using isolated `<prefix>/bin/python` subprocesses without `-I` (Python 2.7 does not know it), each one with an empty `HOME` and an empty working directory, bounded by `--jobs`, performing zero network I/O of its own, clearing the inherited environment to a minimal allowlist (excluding ambient secrets, `LD_LIBRARY_PATH`, `LD_PRELOAD`, and `PYTHONPATH`), using an empty writable working directory and cache directories of its own for each process, and verifying that the interpreter and package paths remain inside the audited prefix.

#### Scenario: Parallel Python imports succeed across discovered modules
- **WHEN** `inflexa-pkg load-check --prefix <prefix>` runs on a prefix with multiple top-level Python packages, PEP 420 namespace packages, single-file `.py` modules, and `.so` extensions
- **THEN** it imports every discovered module in parallel through `<prefix>/bin/python` with a cleared allowlisted environment and exits with code `0`

#### Scenario: A process that writes into its working directory passes and leaves nothing
- **WHEN** Python modules, R packages, and programs that run in parallel each make a file with the same name in the working directory (such as the `requests_cache` database that `pybiomart` makes at its import)
- **THEN** each process starts in an empty working directory of its own, `inflexa-pkg load-check` exits with code `0`, and no working directory stays after the check

#### Scenario: A `top_level.txt` name without a file is no module unless no name has one
- **WHEN** `top_level.txt` of `biom_format` names `biom`, `build`, and `ci`, `site-packages` has only `biom/`, and `RECORD` lists only files of `biom/`
- **THEN** `inflexa-pkg load-check` imports `biom` only and exits with code `0`; AND when no name of a distribution has a file, when `RECORD` lists a file of an absent name (such as `_cffi_backend` of `cffi`), or when the first component of a name has a file and the rest of the name has none, it imports each of these names, reports the failure of each, and exits with code `1`; AND when a name is absent and the distribution has no `RECORD`, it reports the `RECORD`

A wheel whose build did not make its extension has no entry for the extension in `RECORD`, thus this check does not find it.

#### Scenario: A library that is not a Python module passes after the loader opened it
- **WHEN** the import of the discovered module `nvidia.cu13.lib.libcheckpoint` raises an `ImportError` whose `name` is that module, whose complete message is `dynamic module does not define module export function (PyInit_libcheckpoint)`, which CPython raises only after `dlopen` opened the file, and whose `path` is a file with the exact name `libcheckpoint.so`
- **THEN** `inflexa-pkg load-check` accepts the module; AND when the name of the file has an ABI tag (such as `libcheckpoint.abi3.so`), which says that the file is an extension, or when the message names an extension inside the imported package, has other text, or reports an absent SONAME, it reports the module and exits with code `1`

#### Scenario: A tool with Python 2.7
- **WHEN** the Python of a prefix is 2.7, as for `strelka`, one of its modules loads, and another one has an import that is absent
- **THEN** the first module passes, and the second one fails with the `ImportError` of Python

#### Scenario: Broken Python C extension prints the exact absent SONAME
- **WHEN** a Python module fails to import because a shared library links an absent SONAME (for example `ImportError: libmissing.so.9: cannot open shared object file: No such file or directory`)
- **THEN** `inflexa-pkg load-check` exits with code `1` and stderr prints the failing module name and the exact absent SONAME (`libmissing.so.9`)

### Requirement: Batched R namespace loading with `R_MAX_NUM_DLLS=1000` over stdin
`inflexa-pkg load-check` SHALL discover loadable R namespaces with valid R package names in `$PREFIX/lib/R/library` (directories containing `DESCRIPTION` and either `NAMESPACE` or the name `base`, excluding non-namespace directories such as `translations`), partition them into batches of `--r-batch-size` (default `48`), execute `<prefix>/bin/Rscript --vanilla <script_file>` (never `-e`) from a read-only phase-isolated driver script, with an empty writable working directory of its own for each process and a cleared environment setting `R_MAX_NUM_DLLS=1000`, `R_LIBS_SITE=<prefix>/lib/R/library`, `R_LIBS_USER` pointed at a nonexistent path, and `RGL_USE_NULL=TRUE`, pass batch package names on stdin, call `tryCatch(loadNamespace(p), error = conditionMessage)` without `quietly = TRUE`, and verify a completion sentinel count matching the batch size.

#### Scenario: Prefix with more than 48 R namespaces passes in batches without DLL cap crash
- **WHEN** `inflexa-pkg load-check --prefix <prefix>` runs on a prefix with more than 48 R namespaces (for example 100 namespaces)
- **THEN** it splits the namespaces into batches of at most 48 per `Rscript` process, passes `R_MAX_NUM_DLLS=1000`, feeds package names on stdin without `-e`, skips non-namespace `translations`, verifies every batch completion sentinel, and exits with code `0`

#### Scenario: Broken R package shared library prints the exact absent SONAME
- **WHEN** `loadNamespace(p)` fails during an R batch because a package shared library links an absent SONAME (for example `libbroken.so.4: cannot open shared object file`)
- **THEN** `inflexa-pkg load-check` exits with code `1` and stderr prints the failing R package name and the exact absent SONAME (`libbroken.so.4`)

### Requirement: CLI binary checks driven by conda `paths.json` metadata (`PrefixRecord`)
`inflexa-pkg load-check` SHALL read installed package metadata from `$PREFIX/conda-meta/*.json` using `rattler_conda_types::PrefixRecord`, collect every direct `bin/*` file entry except the conda lifecycle hook scripts (`bin/.*-pre-link.sh`, `bin/.*-post-link.sh`, `bin/.*-pre-unlink.sh`, and `bin/.*-post-unlink.sh`) from `paths_data` (falling back to `files` when `paths_data` is empty) without guessing executable names from package names, verify each entry exists as a regular file inside the audited prefix (or `--pkg-cache` root when given), skip a link to a folder inside the allowed roots, skip regular files inside the allowed roots that have no execute bit, or that have content and start with neither the ELF magic nor `#!` (excluding skipped files from `cli_binaries_checked`), and run each executable with `--help`, null stdin, a cleared allowlisted environment whose `PATH` is the `runtime` `PATH` of `ARCHITECTURE.md` with the prefixes of the run (`<first prefix>/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:<each later prefix>/bin`), an empty writable working directory of its own, streaming dynamic-loader diagnostic detection with bounded head+tail output retention (64 KiB head + 64 KiB tail), and a per-process timeout. Because the CLI check proves only that a binary starts and the dynamic loader resolves it, an empty file with an execute bit SHALL fail, and an executed binary SHALL fail only on spawn failure, timeout, signal termination, or a dynamic-loader error (`error while loading shared libraries` or `symbol lookup error`) anywhere in stdout or stderr on any exit status. Non-zero exit codes (such as `1`, `2`, `127`, or `255`) without a dynamic-loader error or signal SHALL pass.

#### Scenario: Package whose executable name differs from package name is checked via `paths.json` metadata
- **WHEN** `conda-meta/eagle2-*.json` records `bin/eagle` in `paths_data` and `<prefix>/bin/eagle` is installed and runs cleanly (with no `bin/eagle2`)
- **THEN** `inflexa-pkg load-check` checks `<prefix>/bin/eagle` without looking for `bin/eagle2` and exits with code `0`

#### Scenario: Missing or broken CLI executable fails with package name and exact SONAME
- **WHEN** a `bin/*` entry listed in `conda-meta/*.json` is missing, is not a regular file and no link to a folder inside the prefix, escapes the prefix (and `--pkg-cache` when given) via symlink, fails to spawn, times out, is killed by a signal, or fails with a dynamic linker error (`error while loading shared libraries` or `symbol lookup error`) on stdout or stderr on any exit status (even after emitting more than 128 KiB of prior output)
- **THEN** `inflexa-pkg load-check` exits with code `1` and prints the package name, executable path, and exact absent SONAME, symbol, or failure detail to stderr

#### Scenario: CLI executable returning usage exit code 1 without linker error passes
- **WHEN** a `bin/*` executable (such as `wgsim`, `tabix`, `pngfix`, `RRA`, `c89`, `c99`, or `zstdless`) links cleanly and exits with a non-zero status (such as `1`, `2`, `127`, or `255`) without a dynamic-loader error or signal
- **THEN** `inflexa-pkg load-check` accepts the executable and exits with code `0`

#### Scenario: Non-executable regular file under bin is skipped
- **WHEN** `conda-meta/*.json` records a regular file inside the prefix under `bin/*` that has no execute bit (such as `bin/ksu` of `krb5` with mode `0644`)
- **THEN** `inflexa-pkg load-check` skips running it, excludes it from `cli_binaries_checked`, and exits with code `0`

#### Scenario: A link to a folder in bin is skipped
- **WHEN** `conda-meta/*.json` records the link `bin/modules` of `ensembl-vep`, and its target is a folder inside the prefix
- **THEN** `inflexa-pkg load-check` skips it and excludes it from `cli_binaries_checked`; AND the link fails when its folder is outside the allowed roots

#### Scenario: Text file with an execute bit and no interpreter line is skipped
- **WHEN** `conda-meta/*.json` records `bin/aarch64-conda-linux-gnu.cfg` of `sysroot_linux-aarch64`, a text file with an execute bit that starts with neither the ELF magic nor `#!`
- **THEN** `inflexa-pkg load-check` skips it and excludes it from `cli_binaries_checked`; AND a file that starts with `#!` and names an absent interpreter, or an empty file with an execute bit, still fails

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

### Requirement: Read-only package cache root
`inflexa-pkg load-check` SHALL take one optional `--pkg-cache <path>`, the read-only package cache that `inflexa-pkg materialize --pkg-cache` linked the prefix to in symlink mode, make it canonical one time before the checks, and exit with an error before the checks when the path is missing or is not a directory, and SHALL exit with code `2` before it reads a prefix when the cache root is a prefix, holds a prefix, or is inside a prefix. Each path that the other requirements of `load-check` keep inside the audited prefix (a read file, a listed directory, an interpreter, and a `bin/*` entry) SHALL also be permitted when its canonical form is inside the cache root. Each check SHALL run the path in the prefix. Without `--pkg-cache`, the checks and their messages SHALL not change.

#### Scenario: A prefix that materialize links into a read-only cache passes with the cache root
- **WHEN** `inflexa-pkg materialize` makes a prefix in symlink mode from a read-only `pkg-cache/` on another mount, and `inflexa-pkg load-check --prefix <prefix> --pkg-cache <pkg-cache>` runs
- **THEN** `inflexa-pkg load-check` checks each module and each `bin/*` entry that resolves into the cache and exits with code `0`

#### Scenario: Without the cache root, a symlink into the cache still fails
- **WHEN** `inflexa-pkg load-check --prefix <prefix>` runs without `--pkg-cache` on the same prefix
- **THEN** `inflexa-pkg load-check` reports each `bin/*` entry that resolves into the cache with `resolve path: symlink escapes prefix` and exits with code `1`

#### Scenario: A symlink that escapes the prefix and the cache root fails
- **WHEN** `inflexa-pkg load-check --prefix <prefix> --pkg-cache <pkg-cache>` runs and a `bin/*` entry of a `conda-meta` record is a symlink whose canonical target is outside both roots
- **THEN** `inflexa-pkg load-check` exits with code `1` and names the entry, its package, and its canonical target

#### Scenario: A dangling symlink in a cache directory is a finding
- **WHEN** `<prefix>/lib/python3.13` is a symlink to a directory in the cache root whose `site-packages/ghost.py` is a dangling symlink
- **THEN** `inflexa-pkg load-check --pkg-cache <pkg-cache>` reports `ghost.py` with `dangling symlink on the path` and exits with code `1`

#### Scenario: An invalid cache root is an error before the checks
- **WHEN** `inflexa-pkg load-check --prefix <prefix> --pkg-cache <path>` runs and `<path>` is missing or is a regular file
- **THEN** `inflexa-pkg load-check` exits with a non-zero code before the checks and names `<path>`

#### Scenario: A cache root that overlaps a prefix is a usage error
- **WHEN** `inflexa-pkg load-check --prefix <prefix> --pkg-cache <path>` runs and `<path>` is `<prefix>`, a parent directory of `<prefix>`, or a directory inside `<prefix>`
- **THEN** `inflexa-pkg load-check` exits with code `2` before it reads the prefix and names `<path>` and `<prefix>`

### Requirement: `load-check` reads the exceptions file of `elf-audit`
`inflexa-pkg load-check` SHALL take one optional `--exceptions <file>` with the file, the reader, and the rules that the `pkg-elf-audit` specification defines. The `file` of a `load-check` row SHALL be a program in `bin/`, or a `.py` file or an extension of a Python module in `lib/pythonX.Y/site-packages`, and it names the program or the module that `load-check` runs. When Python can import the module from another file too (such as `docs/conf/__init__.py` beside `docs/conf.py`), the row SHALL be refused, because the failure can be of the other file.

The check SHALL compare the `detail` of the failure and the `failure` of the row without the frames of each Python traceback, without the indent of the output of the child process, and without empty lines. The path of the file in the last frame SHALL stay, without its line number, because CPython names the file of a `SyntaxError` only there. A frame is a line that starts with `  File "`, with four spaces, or with `  [Previous line repeated `, directly after a header or another frame. A header is the line `Traceback (most recent call last):`, also with a text before it that ends with `: `. Thus an exception line that has the form of a frame does not count. Each other line counts. Thus a person can copy the `detail` of the JSON result into `failure`, a change of a line number in a traceback does not change the row, and a new line of the output does, such as an error of the dynamic loader or a different exception.

The `detail` SHALL have each fact that a row must compare. It SHALL keep the indent of the first line of the output, because an indented traceback has its exception in an indented line. When `load-check` does not keep the complete output (a timeout, a read error, or an output longer than the head and the tail), the `detail` SHALL have the first dynamic-loader error of each stream, from `error while loading shared libraries` or `symbol lookup error` to the end of its line (4096 bytes at most). No other line of the part that is not kept counts, such as a second loader error or an error of `dlopen` (`ImportError: libx.so.1: cannot open shared object file`). A timeout SHALL give no other line of the output, because a program that waits for input can print the same prompt until the timeout.

A row whose `failure` is the complete text of the time limit of the check (`process timed out after 30s` for a program) SHALL not need its failure, because the time of a program depends on the machine. A program or a module that reaches the time limit without such a row SHALL be a failure, because nobody examined it.

#### Scenario: A row for the time limit does not need its failure
- **WHEN** a program has a row `process timed out after 30s` and ends before the limit
- **THEN** the check exits with code `0` and accepts no failure; AND when the program stops with a signal, the check reports that failure

#### Scenario: Each other row needs its failure, and each other timeout is a failure
- **WHEN** a program that ends correctly has a row with a different text, such as a signal or another time than the limit of the check, or a program without a row reaches the limit
- **THEN** the check exits with code `1` and reports the row or the timeout

#### Scenario: A copy of the detail is the failure of a row
- **WHEN** the `failure` of a row is the complete `detail` that `load-check --json` printed for a program that stops with a signal, or for a module that stops with a traceback
- **THEN** the row accepts the failure

#### Scenario: A new line in the output is a changed failure
- **WHEN** a program that has a row prints `error while loading shared libraries: libssl.so.3` before the lines of the row, in the middle of an output that is longer than the head and the tail, or before it reaches the time limit of a row `process timed out after 30s`
- **THEN** the row does not accept the failure, and the check exits with code `1`

#### Scenario: A row does not cover the same output with another library
- **WHEN** a row is a copy of a `detail` with `ImportError: liba.so.1` in an indented traceback, or with a `SyntaxError` in the file `a.py`, and the program or the module then fails for `libssl.so.3` or in the file `b.py`
- **THEN** the row does not accept the failure, and the check exits with code `1`

### Requirement: The record of a package with very many files
`inflexa-pkg load-check` SHALL read a `conda-meta` record of 256 MiB at most, and a larger one SHALL be a failure with its name and this limit. This is four times the limit of `materialize` for the `paths.json` of a package, because the record has each path two times and an indent.

#### Scenario: A package with very many files has its record read
- **WHEN** a package has 80000 files, and its record has more than 20 MiB
- **THEN** `load-check` reads the record and checks the programs of the package
