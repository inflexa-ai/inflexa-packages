## MODIFIED Requirements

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
