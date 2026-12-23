# pkg-elf-audit Specification

## Purpose
Defines `inflexa-pkg elf-audit`, which inspects every ELF executable and shared library in one or more materialized prefixes in safe Rust (`unsafe_code = "forbid"`) and verifies that every `DT_NEEDED` entry resolves through `RPATH` or `RUNPATH` strictly inside that prefix or through the explicit runtime glibc ABI floor, without ever reading `LD_LIBRARY_PATH`.

## Requirements

### Requirement: Safe-Rust ELF inspection with bounded reads
`inflexa-pkg elf-audit` SHALL walk each requested prefix (`--prefix`, repeatable), inspect every dynamically linked ELF executable (`ET_EXEC`) and shared object (`ET_DYN`) in safe Rust (`unsafe_code = "forbid"`) using `goblin`, skip non-ELF files and non-dynamic ELF types (such as `ET_REL` object files), skip the directories `x86_64-conda-linux-gnu/sysroot` and `aarch64-conda-linux-gnu/sysroot` of the prefix (the root directory of the target system of a conda compiler, which only its linker reads), read only bounded ELF header/program-header/`PT_DYNAMIC`/`DT_STRTAB` ranges, and report truncated or malformed ELF files as audit failures.

#### Scenario: Valid prefix with ELF binaries, shared libraries, and non-ELF files passes
- **WHEN** `inflexa-pkg elf-audit --prefix <prefix>` runs on a prefix containing dynamically linked ELF executables and shared libraries whose `DT_NEEDED` entries resolve inside the prefix or in the glibc floor, alongside scripts, text files, and `ET_REL` object files
- **THEN** `inflexa-pkg elf-audit` skips non-ELF and `ET_REL` files, audits each dynamic ELF, prints a summary, and exits with code `0`

#### Scenario: Corrupt ELF file fails the audit
- **WHEN** a file in the prefix begins with the ELF magic `\x7fELF` but has a truncated or malformed header, program header table, dynamic section, or string table
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and names the corrupt file in stderr

#### Scenario: The sysroot of a compiler is not audited and resolves nothing
- **WHEN** `<prefix>/aarch64-conda-linux-gnu/sysroot/usr/bin/makedb` needs the absent `libselinux.so.1`, and `<prefix>/bin/tool` needs `libsys.so.1`, which is only in `<prefix>/x86_64-conda-linux-gnu/sysroot/lib64`, a directory of its `DT_RPATH`
- **THEN** `inflexa-pkg elf-audit` does not report `makedb` and does not count it, reports `libsys.so.1` as unresolved for `bin/tool`, and still audits each other directory (such as `<prefix>/sysroot` or `<prefix>/x86_64-conda-linux-gnu/lib`)

### Requirement: `DT_NEEDED` resolution obeys `RUNPATH`/`RPATH` precedence, `$ORIGIN`, and prefix boundaries
`inflexa-pkg elf-audit` SHALL resolve each `DT_NEEDED` entry using Linux `ld.so` search rules (`DT_RUNPATH` supersedes both own and inherited `DT_RPATH` for the object that has it and is never inherited by dependencies; `DT_RPATH` propagates transitively along `DT_NEEDED` edges, also past an object with `DT_RUNPATH`, to each dependency that has no `DT_RUNPATH`; for an object without `DT_RUNPATH` the `DT_RPATH` of the main program comes last, where the main program of a library in `<prefix>/lib/pythonX.Y/site-packages` is `<prefix>/bin/pythonX.Y`, and the main program of each other library that no program of the prefix links is not known; a non-ELF or corrupt name match stops immediately with an error while a wrong-ABI valid ELF continues searching later search directories per glibc `open_verify`), expand `$ORIGIN` and `${ORIGIN}` relative to the canonical directory of each ELF file of the prefix, and for an ELF file that a symlink reaches in the `--pkg-cache` root as `ld.so` does (a program, `ET_EXEC`, `DF_1_PIE`, or `PT_INTERP` without `DT_SONAME`, against the directory of its canonical path, and a library against the directory of the path that loads it), reject unsafe active `DT_RPATH`/`DT_RUNPATH` entries (empty colon-separated tokens, CWD-relative entries, escaping directory symlinks, or paths resolving outside the audited prefix and outside the `--pkg-cache` root), reject ELF file symlinks whose canonical target escapes the audited prefix root and the `--pkg-cache` root, verify that every resolved library is an ABI-compatible ELF regular file inside the prefix or the `--pkg-cache` root, fail with a named error when the inherited `DT_RPATH` search list of an ELF passes 256 unique directories, and ignore `LD_LIBRARY_PATH` completely.

One predicate exemption SHALL apply to active `DT_RPATH`/`DT_RUNPATH` entries, and it SHALL not know a package: a search path outside the roots that does not exist in the image is inert when only root can make it. The answer SHALL come from the place of the audited prefix, never from the text of the entry alone. The entry is a literal absolute path, or `$ORIGIN` (or `${ORIGIN}`) with the `..` components that leave the prefix directly after it. It contains no other `$` dynamic string token (such as `$LIB`, `${LIB}`, `$PLATFORM`, or `${PLATFORM}`) and no other `..` component. It is not located under `/opt/env`, `/opt/tools`, `/opt/build`, or another audited `--prefix`. Its path does not exist (with no dangling symlink on the path), and every existing canonical ancestor directory up to `/` is owned by `uid 0` with neither group-write nor world-write permission (`mode & 0o022 == 0`). A path that the user of the audit cannot look up, because it is below a directory that this user cannot search (such as `/root`), is not inert: the audit SHALL report `failed to resolve` with the error of the system. Thus the result depends on the user, and the audit of the catalog SHALL run as the user of the `runtime` image (`uid 1000`). An inert entry SHALL be skipped without failing the audit and without being added to the search directory list. Any absent path under a writable directory (such as `/tmp`, `/var/tmp`, `/dev/shm`, `/home/sandbox`, or a non-root-owned directory), any existing path outside the roots, and any path under `/opt/env`, `/opt/tools`, `/opt/build`, or another audited `--prefix` SHALL fail the audit. Thus the same package can pass in `/opt/env` and fail in an environment whose parent directory a user can write.

#### Scenario: Shared library linking an absent SONAME is rejected with file and SONAME
- **WHEN** a shared library in `<prefix>/lib/libbroken.so` lists `DT_NEEDED` `libmissing.so.9` that does not exist in its `RPATH`/`RUNPATH` inside `<prefix>` and is not in the glibc floor
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and prints both the offending file path (`lib/libbroken.so`) and the absent SONAME (`libmissing.so.9`) to stderr

#### Scenario: `DT_RUNPATH` supersedes `DT_RPATH`
- **WHEN** an ELF binary defines both `DT_RPATH` pointing to a directory that contains `libfoo.so.1` and `DT_RUNPATH` pointing only to a directory that lacks `libfoo.so.1`
- **THEN** `inflexa-pkg elf-audit` ignores `DT_RPATH`, rejects `libfoo.so.1` as unresolved, and exits with code `1`

#### Scenario: Transitive `DT_RPATH` is inherited across `DT_NEEDED` while `DT_RUNPATH` is not
- **WHEN** `<prefix>/bin/tool_rpath` sets `DT_RPATH` `$ORIGIN/../lib` and links `libmid.so.1`, which has no `RPATH`/`RUNPATH` and links `libleaf.so.1` present in `<prefix>/lib/libleaf.so.1`
- **THEN** `inflexa-pkg elf-audit` resolves `libleaf.so.1` through the inherited `DT_RPATH` and exits with code `0`; if `<prefix>/bin/tool_runpath` instead uses `DT_RUNPATH` `$ORIGIN/../lib` to link `libmid.so.1`, `inflexa-pkg elf-audit` does not inherit `DT_RUNPATH`, rejects `libleaf.so.1`, and exits with code `1`

#### Scenario: An object with `DT_RUNPATH` ignores the `DT_RPATH` chain of its loaders
- **WHEN** `<prefix>/bin/tool_rpath` with `DT_RPATH` `$ORIGIN/../lib` links a `libmid.so.1` that has `DT_RUNPATH` `$ORIGIN/../rlib`, where `rlib` is empty, and `libmid.so.1` links `libleaf.so.1` present only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit` searches only the `DT_RUNPATH` of `libmid.so.1` for `libleaf.so.1`, reports `libleaf.so.1` as unresolved against `libmid.so.1`, and exits with code `1`, as glibc `ld.so` does

#### Scenario: An object with `DT_RUNPATH` does not hide the `DT_RPATH` of its loaders from its dependencies
- **WHEN** a program with `DT_RPATH` `$ORIGIN/../lib` loads a library that has a `DT_RUNPATH`, and that library links `liblow.so.1`, which has no `DT_RUNPATH` and links `libleaf.so.1` present only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit` resolves `libleaf.so.1` for `liblow.so.1`, as glibc `ld.so` does

#### Scenario: A library of `site-packages` searches the `DT_RPATH` of its Python
- **WHEN** `<prefix>/bin/python3.12` has `DT_RPATH` `$ORIGIN/../lib`, and a library in `<prefix>/lib/python3.12/site-packages` without `DT_RUNPATH` links `libz.so.1` present only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit` resolves `libz.so.1` and exits with code `0`; AND when the library has a `DT_RUNPATH` without that directory, when `bin/python3.12` is absent or has a `DT_RUNPATH` in the place of its `DT_RPATH`, when the library is in the `site-packages` of another Python version or outside `site-packages`, or when the file is a program in `site-packages`, `inflexa-pkg elf-audit` reports `libz.so.1` as unresolved and exits with code `1`

#### Scenario: `$ORIGIN` and `${ORIGIN}` expand relative to the audited ELF directory
- **WHEN** an ELF binary in `<prefix>/bin/tool` sets `DT_RPATH` `$ORIGIN/../lib` (or `${ORIGIN}/../lib`) and links `libfoo.so.1` present in `<prefix>/lib/libfoo.so.1`
- **THEN** `inflexa-pkg elf-audit` resolves `libfoo.so.1` inside `<prefix>` and exits with code `0`

#### Scenario: Unsafe `RPATH`/`RUNPATH` entries and `LD_LIBRARY_PATH` fail the audit
- **WHEN** an ELF binary defines an empty colon-separated token, a CWD-relative entry, or a path outside the prefix and outside the `--pkg-cache` root in its active `DT_RPATH`/`DT_RUNPATH` (even if a later token resolves `DT_NEEDED`), or relies on `LD_LIBRARY_PATH` in the environment
- **THEN** `inflexa-pkg elf-audit` ignores `LD_LIBRARY_PATH`, rejects the unsafe search path or unresolved SONAME, and exits with code `1`

#### Scenario: Inert absent build-host absolute RPATH is skipped while writable or existing outside paths fail
- **WHEN** an ELF shared library or executable defines `DT_RPATH` `/home/conda/feedstock_root/build_artifacts/perl_1790377356518/_build_env/lib:$ORIGIN/../lib` where `/home/conda` does not exist and `/home` is root-owned without group/world write bits, and its `DT_NEEDED` resolves in `$ORIGIN/../lib`
- **THEN** `inflexa-pkg elf-audit` skips the inert absent build-host entry without adding it to search directories and exits with code `0`; AND when an ELF instead defines an absent path under a writable directory (such as `/tmp/nonexistent/lib` or a user-owned directory), an absent path under `/opt/env`, `/opt/tools`, `/opt/build`, or another audited `--prefix`, a path below a directory that the user of the audit cannot search, or an existing outside path (such as `/usr/lib`), `inflexa-pkg elf-audit` rejects the entry and exits with code `1`

#### Scenario: An absent path above `$ORIGIN` passes only where root alone can make it
- **WHEN** `lib/libcairo-gobject.so.2` of the conda-forge package `cairo` has the `DT_RPATH` entry `$ORIGIN/../../src`, and the prefix is `/opt/env` with a root-owned `/opt` that has no `src`
- **THEN** `inflexa-pkg elf-audit` skips the entry (`/opt/src`) and exits with code `0`; AND when the prefix is a project environment whose parent directory its user can write (such as `/home/sandbox/project/gen-1/env`), the user can make `src` in that directory, thus `inflexa-pkg elf-audit` rejects the entry with `points outside prefix` and exits with code `1`

#### Scenario: Transitively inherited `DT_RPATH` past 64 directories resolves without truncation
- **WHEN** an executable sets more than 64 `DT_RPATH` directories and links a library without `RPATH`/`RUNPATH` that needs a SONAME present only in the last of those directories
- **THEN** `inflexa-pkg elf-audit` resolves the SONAME through the full inherited list and exits with code `0`

#### Scenario: Inherited `DT_RPATH` list past 256 unique directories fails with a named error
- **WHEN** the merged own and inherited `DT_RPATH` list of an ELF holds more than 256 unique directories
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and names the ELF and the limit of 256 unique directories, and it does not truncate the list silently

#### Scenario: A library that one executable resolves through the glibc floor fails under an executable whose `RPATH` holds a corrupt file with a floor SONAME name
- **WHEN** `lib/libshared.so.1` needs `libc.so.6` with no `RPATH`, `bin/a_clean` links `lib/libshared.so.1` with `RPATH` `$ORIGIN/../lib`, and `bin/b_corrupt_rpath` links the same library with `RPATH` `$ORIGIN/../badlib:$ORIGIN/../lib` where `badlib/libc.so.6` is not an ELF file
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and names `badlib/libc.so.6`, although `bin/a_clean` audits the library first

#### Scenario: A floor SONAME that matches only a wrong-ABI file resolves through the floor
- **WHEN** the `RPATH` of an ELF holds a valid ELF with a mismatched ABI whose name is a glibc floor SONAME (such as `libc.so.6`) and no compatible in-prefix copy exists
- **THEN** `inflexa-pkg elf-audit` resolves the SONAME through the glibc floor and does not report a failure for it, as `ld.so` loads the system copy

#### Scenario: A newline in a file name or an ELF string cannot forge a finding line
- **WHEN** a truncated ELF file name or a `DT_NEEDED` string in a prefix holds a newline followed by the text of a finding line
- **THEN** `inflexa-pkg elf-audit` reports the file on one line with the newline escaped, and stderr holds no line that starts with the forged finding text

### Requirement: Explicit runtime glibc ABI floor
`inflexa-pkg elf-audit` SHALL maintain the runtime glibc ABI floor (`GLIBC_FLOOR_SONAMES`) as an explicit SONAME list in source code covering the 64-bit little-endian (`ELFCLASS64`, `ELFDATA2LSB`, `EM_X86_64` or `EM_AARCH64`) barebone runtime glibc libraries, architecture-matched dynamic linkers (`ld-linux-x86-64.so.2` for `EM_X86_64`, `ld-linux-aarch64.so.1` for `EM_AARCH64`), and barebone Debian GCC runtime libraries (`libgcc_s.so.1`, `libstdc++.so.6`) required by `manylinux` wheels, while excluding conda-managed libraries such as `libz.so.1`, `libssl.so.3`, and `libsqlite3.so.0`.

#### Scenario: Glibc floor SONAMEs resolve without in-prefix RPATH
- **WHEN** an ELF shared library (such as a `manylinux` Python extension) has empty `RPATH` and `RUNPATH` and links only `libc.so.6`, `libm.so.6`, `libgcc_s.so.1`, `libstdc++.so.6`, and its architecture dynamic linker
- **THEN** `inflexa-pkg elf-audit` accepts the library and exits with code `0`

#### Scenario: Non-floor system library without in-prefix RPATH fails
- **WHEN** an ELF binary has empty `RPATH` and `RUNPATH` and links `libz.so.1` or `libssl.so.3`
- **THEN** `inflexa-pkg elf-audit` rejects the SONAME as unresolved and exits with code `1`

### Requirement: Separate prefix auditing enforces `/opt/env` and `/opt/tools` isolation
`inflexa-pkg elf-audit` SHALL audit each `--prefix` independently so that a binary in one prefix (such as `/opt/tools`) cannot resolve a `DT_NEEDED` entry through an `RPATH` or `RUNPATH` pointing into another prefix (such as `/opt/env`) or outside its own prefix root and the `--pkg-cache` root. The `--pkg-cache` root never holds a prefix.

#### Scenario: Cross-prefix RPATH from `/opt/tools` into `/opt/env` is rejected
- **WHEN** `inflexa-pkg elf-audit --prefix <env_prefix> --prefix <tools_prefix>` runs and an ELF binary in `<tools_prefix>` has `RPATH` pointing into `<env_prefix>/lib` where `libshared.so.1` exists (but `<tools_prefix>/lib` lacks `libshared.so.1`)
- **THEN** `inflexa-pkg elf-audit` rejects the binary in `<tools_prefix>`, names the file and `libshared.so.1`, and exits with code `1`

#### Scenario: File symlink escaping the audited prefix is rejected
- **WHEN** `inflexa-pkg elf-audit --prefix <tools_prefix>` runs (alone or alongside `<env_prefix>`) and `<tools_prefix>/lib/libshared.so.1` is a symlink whose canonical target lies outside `<tools_prefix>` and outside the `--pkg-cache` root when one is given (such as `<env_prefix>/lib/libshared.so.1` or a host library directory)
- **THEN** `inflexa-pkg elf-audit` rejects the escaping symlink and exits with code `1`

### Requirement: Package cache root of a symlink-mode prefix
`inflexa-pkg elf-audit` SHALL take one optional `--pkg-cache <path>`, the read-only package cache that `inflexa-pkg materialize --pkg-cache` linked the prefix to in symlink mode, make it canonical one time before the audit, and exit with an error before the audit when the path is missing or is not a directory, and SHALL exit with code `2` before it reads a prefix when the cache root is a prefix, holds a prefix, or is inside a prefix. A path whose canonical form is inside the prefix or inside the cache root SHALL be permitted. An ELF file that a symlink of the prefix reaches in the cache root SHALL be audited at its path in the prefix, and a library in an `RPATH`/`RUNPATH` directory of the cache root SHALL be read when a lookup first names it and audited as a dependency. Without `--pkg-cache`, the audit and its messages SHALL not change.

#### Scenario: A prefix that materialize links into a read-only cache passes with the cache root
- **WHEN** `inflexa-pkg materialize` makes a prefix in symlink mode from a read-only `pkg-cache/` on another mount, and `inflexa-pkg elf-audit --prefix <prefix> --pkg-cache <pkg-cache>` runs
- **THEN** `inflexa-pkg elf-audit` audits each ELF file that a symlink reaches in the cache and exits with code `0`

#### Scenario: Without the cache root, a symlink into the cache still fails
- **WHEN** `inflexa-pkg elf-audit --prefix <prefix>` runs without `--pkg-cache` on the same prefix
- **THEN** `inflexa-pkg elf-audit` reports each ELF file symlink into the cache as escaping the prefix and exits with code `1`

#### Scenario: A symlink that escapes the prefix and the cache root fails
- **WHEN** `inflexa-pkg elf-audit --prefix <prefix> --pkg-cache <pkg-cache>` runs and an ELF file symlink of the prefix, or an `RPATH`/`RUNPATH` directory, resolves outside both roots
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and names the symlink or the ELF file with its canonical target

#### Scenario: An executable in the cache searches its own cache directory
- **WHEN** `<prefix>/bin/tool` is a symlink to `<pkg-cache>/a/bin/tool` with `DT_RPATH` `$ORIGIN/../lib`, `libown.so.1` is in `<pkg-cache>/a/lib` with `DT_RPATH` `$ORIGIN` and the absent `DT_NEEDED` `libgone.so.1`, `<prefix>/lib/libown.so.1` is a symlink to it, and `libother.so.1` is only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` resolves `libown.so.1` in the cache, reports `libother.so.1` as unresolved for `bin/tool`, reports `libgone.so.1` as unresolved for the cache path of `libown.so.1` and for `lib/libown.so.1`, and exits with code `1`, as `ld.so` sets `$ORIGIN` of a program from its canonical path

#### Scenario: A library in the cache searches the directory of its symlink
- **WHEN** `<prefix>/lib/libtop.so.1` is a symlink to `<pkg-cache>/b/lib/libtop.so.1` with `DT_RPATH` `$ORIGIN`, and its `DT_NEEDED` `libdep.so.1` is only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` resolves `libdep.so.1` in `<prefix>/lib` and exits with code `0`

#### Scenario: A position-independent executable in the cache searches its own cache directory
- **WHEN** `<prefix>/bin/pie-flag` and `<prefix>/bin/pie-old` are symlinks to `ET_DYN` files with `PT_INTERP` in `<pkg-cache>/a/bin` with `DT_RPATH` `$ORIGIN/../lib`, `pie-flag` has `DF_1_PIE` and a `DT_SONAME`, `pie-old` has neither, and their `DT_NEEDED` `libother.so.1` is only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` reports `libother.so.1` as unresolved for each of the two files and exits with code `1`, as each one is a program

#### Scenario: A shared library with `PT_INTERP` in the cache searches the directory of its symlink
- **WHEN** `<prefix>/lib/libq.so.5` is a symlink to an `ET_DYN` file with `PT_INTERP`, `DT_SONAME`, no `DF_1_PIE`, and `DT_RPATH` `$ORIGIN` in `<pkg-cache>/q/lib`, and its `DT_NEEDED` `libdep.so.1` is only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` resolves `libdep.so.1` in `<prefix>/lib` and exits with code `0`, as the file is a library

#### Scenario: A library that a root reaches in the cache is not a root again through its symlink
- **WHEN** `<prefix>/bin/tool` is a symlink to a cache executable with `DT_RPATH` `$ORIGIN/../lib`, and `libmid.so.1` without `RPATH` finds `libleaf.so.1` only through that inherited `DT_RPATH`, and each library also has a symlink in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` audits `libmid.so.1` one time with the inherited `DT_RPATH` and exits with code `0`

#### Scenario: Cache library symlinks in two directories each expand their own `$ORIGIN`
- **WHEN** `<prefix>/lib/liba.so.1` and `<prefix>/lib/other/liba.so` are symlinks to one cache library with `DT_RPATH` `$ORIGIN`, and its `DT_NEEDED` `libdep.so.1` is only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` reports `libdep.so.1` as unresolved for `lib/other/liba.so` only and exits with code `1`

#### Scenario: A cache lookup that escapes both roots fails, and a slash `DT_NEEDED` into the cache passes
- **WHEN** a cache executable finds `libesc.so.1` in its cache search directory as a symlink to a path outside both roots, and `<prefix>/lib/libuser.so.1` has a `DT_NEEDED` with a slash that names a library in the cache root
- **THEN** `inflexa-pkg elf-audit --pkg-cache <pkg-cache>` reports the escaping cache symlink and the `DT_NEEDED` of the executable that resolves to it, resolves the slash `DT_NEEDED` in the cache, and exits with code `1`

#### Scenario: An invalid cache root is an error before the audit
- **WHEN** `inflexa-pkg elf-audit --prefix <prefix> --pkg-cache <path>` runs and `<path>` is missing or is a regular file
- **THEN** `inflexa-pkg elf-audit` exits with a non-zero code before the audit and names `<path>`

#### Scenario: A cache root that overlaps a prefix is a usage error
- **WHEN** `inflexa-pkg elf-audit --prefix <prefix> --pkg-cache <path>` runs and `<path>` is `<prefix>`, a parent directory of `<prefix>`, or a directory inside `<prefix>`
- **THEN** `inflexa-pkg elf-audit` exits with code `2` before it reads the prefix and names `<path>` and `<prefix>`

### Requirement: The exceptions file has one row for each accepted failure
`inflexa-pkg elf-audit` SHALL take one optional `--exceptions <file>`, the committed `check-exceptions.toml` that `load-check` also reads. The file is the decision of the maintainers for failures of the packages that others build, such as a plugin for hardware that the image does not have: it holds the failures that a person examined and accepted, and it makes the audit stop on each new one. Each `[[exception]]` row SHALL have `check` (`elf-audit` or `load-check`), `platform`, `prefix`, `package`, `file` (relative to the prefix), `failure`, and `reason`, and no other key. A row SHALL be for one failure of one file, with no wildcard. For `elf-audit`, `failure` is the complete `detail` of the failure.

A failure whose prefix, platform, package, file, and text match a row SHALL be accepted: it is not in `failures`, and it is in `accepted` of its prefix. Each other failure SHALL stay. A row whose package is in the prefix and whose failure does not occur SHALL be a failure itself, also when the file has a different failure. The only exception is a row of `load-check` for the time limit (specification `pkg-load-check`). A row SHALL be refused, and the failure of its file SHALL stay, when the package does not have the file, when a conda package that has the file does not come from `conda-forge` or `bioconda` (that is a package that we build, and it gets a fix), or when no conda record names the platform of the prefix. The owner of a file is the conda package whose record lists it, whatever package the row names, and then the wheel whose `RECORD` lists it. A row for another check, prefix, or platform, or for a package that the prefix does not have, SHALL have no effect. A `conda-meta` record or a `RECORD` that the check cannot read SHALL be a failure beside the other failures. A wheel that `materialize` builds from a source archive has the same files as a wheel of its authors, thus the check does not know it: the tests of `inflexa-catalog` refuse its `elf-audit` row in the committed file (specification `catalog-lockfile`). An invalid file (an unknown key, a platform that is not supported, a relative prefix, a file outside the prefix, an empty failure or reason, or two rows for one failure) SHALL be an error with exit code `2` before the audit. Without `--exceptions`, the audit SHALL accept no failure.

#### Scenario: A row for each failure passes the two checks with one file
- **WHEN** a prefix has a conda library and a library of a wheel that need the absent `libgone.so.1`, a program that stops with a signal, and a Python module that does not import, and `elf-audit` and `load-check` run with one file that has a row for each of these failures
- **THEN** each of the two checks exits with code `0`, gives its failures in `accepted`, and prints their count

#### Scenario: A failure without a row and a row without a failure stop the check
- **WHEN** one of the rows is absent, or the `failure` of one row has another text than the failure of its file
- **THEN** the check exits with code `1`. In the first case it reports the failure. In the second case it reports the failure and also the row that has none

#### Scenario: A row for another platform or prefix or an absent package covers nothing
- **WHEN** a row has the other platform, another prefix, or a package that the prefix does not have
- **THEN** the failure of the file stays, and the row adds no failure

#### Scenario: A row never covers a package that we build or a file of another package
- **WHEN** a row names a package that does not have the file, or a conda package that has the file comes from `https://packages.inflexa.dev` or from a local channel, also when a wheel of the row lists the file too
- **THEN** the check exits with code `1`, reports the failure of the file, and reports the refused row with the reason

#### Scenario: An unreadable record is a failure beside the other failures
- **WHEN** a file of `conda-meta` is not a valid record, and a failure of the prefix has no row
- **THEN** the check exits with code `1`, and reports the record and the failure

#### Scenario: An invalid exceptions file is an error before the result
- **WHEN** the file has two rows for one failure, an empty reason, a path outside the prefix, a platform that is not supported, an unknown key, or does not exist
- **THEN** the check gives the outcome `error` and names the problem
