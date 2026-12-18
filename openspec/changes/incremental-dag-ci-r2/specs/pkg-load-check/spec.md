# Spec Delta: pkg-load-check

## MODIFIED Requirements

### Requirement: CLI binary checks driven by conda `paths.json` metadata (`PrefixRecord`)
`inflexa-pkg load-check` SHALL read installed package metadata from `$PREFIX/conda-meta/*.json` using `rattler_conda_types::PrefixRecord`, collect every direct `bin/*` file entry except the conda lifecycle hook scripts (`bin/.*-pre-link.sh`, `bin/.*-post-link.sh`, `bin/.*-pre-unlink.sh`, and `bin/.*-post-unlink.sh`) from `paths_data` (falling back to `files` when `paths_data` is empty) without guessing executable names from package names, verify each entry exists as a regular file inside the audited prefix (or `--pkg-cache` root when given), skip regular files inside the allowed roots that have no execute bit (excluding skipped files from `cli_binaries_checked`), and run each executable with `--help`, null stdin, a cleared allowlisted environment whose `PATH` is the `runtime` `PATH` of `ARCHITECTURE.md` with the prefixes of the run (`<first prefix>/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:<each later prefix>/bin`), an isolated working directory, streaming dynamic-loader diagnostic detection with bounded head+tail output retention (64 KiB head + 64 KiB tail), and a per-process timeout. Because the CLI check proves only that a binary starts and the dynamic loader resolves it, an executed binary SHALL fail only on spawn failure, timeout, signal termination, or a dynamic-loader error (`error while loading shared libraries` or `symbol lookup error`) anywhere in stdout or stderr on any exit status. Non-zero exit codes (such as `1`, `2`, `127`, or `255`) without a dynamic-loader error or signal SHALL pass.

#### Scenario: Package whose executable name differs from package name is checked via `paths.json` metadata
- **WHEN** `conda-meta/eagle2-*.json` records `bin/eagle` in `paths_data` and `<prefix>/bin/eagle` is installed and runs cleanly (with no `bin/eagle2`)
- **THEN** `inflexa-pkg load-check` checks `<prefix>/bin/eagle` without looking for `bin/eagle2` and exits with code `0`

#### Scenario: Missing or broken CLI executable fails with package name and exact SONAME
- **WHEN** a `bin/*` entry listed in `conda-meta/*.json` is missing, is not a regular file, escapes the prefix (and `--pkg-cache` when given) via symlink, fails to spawn, times out, is killed by a signal, or fails with a dynamic linker error (`error while loading shared libraries` or `symbol lookup error`) on stdout or stderr on any exit status (even after emitting more than 128 KiB of prior output)
- **THEN** `inflexa-pkg load-check` exits with code `1` and prints the package name, executable path, and exact absent SONAME, symbol, or failure detail to stderr

#### Scenario: CLI executable returning usage exit code 1 without linker error passes
- **WHEN** a `bin/*` executable (such as `wgsim`, `tabix`, `pngfix`, `RRA`, `c89`, `c99`, or `zstdless`) links cleanly and exits with a non-zero status (such as `1`, `2`, `127`, or `255`) without a dynamic-loader error or signal
- **THEN** `inflexa-pkg load-check` accepts the executable and exits with code `0`

#### Scenario: Non-executable regular file under bin is skipped
- **WHEN** `conda-meta/*.json` records a regular file inside the prefix under `bin/*` that has no execute bit (such as `bin/ksu` of `krb5` with mode `0644`)
- **THEN** `inflexa-pkg load-check` skips running it, excludes it from `cli_binaries_checked`, and exits with code `0`

#### Scenario: A newline in a file name or a recorded path cannot forge a finding line
- **WHEN** a file name in a prefix (such as a `conda-meta/*.json` file, a `*.dist-info` directory, or a `lib/python*` directory), a path that a `conda-meta` record lists, or a value inside a `conda-meta` record holds a newline followed by the text of a finding line, or a directory on the path of such an entry cannot be read
- **THEN** `inflexa-pkg load-check` reports the entry with each newline escaped, except a newline before a line of indented child output, and stderr holds no line that starts with the forged finding text
