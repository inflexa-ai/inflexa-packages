# Spec Delta: pkg-elf-audit

## MODIFIED Requirements

### Requirement: `DT_NEEDED` resolution obeys `RUNPATH`/`RPATH` precedence, `$ORIGIN`, and prefix boundaries
`inflexa-pkg elf-audit` SHALL resolve each `DT_NEEDED` entry using Linux `ld.so` search rules (`DT_RUNPATH` supersedes both own and inherited `DT_RPATH` and is never inherited by dependencies; `DT_RPATH` propagates transitively along `DT_NEEDED` edges when the dependency has no `DT_RUNPATH`; a non-ELF or corrupt name match stops immediately with an error while a wrong-ABI valid ELF continues searching later search directories per glibc `open_verify`), expand `$ORIGIN` and `${ORIGIN}` relative to the canonical directory of each ELF file of the prefix, and for an ELF file that a symlink reaches in the `--pkg-cache` root as `ld.so` does (a program, `ET_EXEC`, `DF_1_PIE`, or `PT_INTERP` without `DT_SONAME`, against the directory of its canonical path, and a library against the directory of the path that loads it), reject unsafe active `DT_RPATH`/`DT_RUNPATH` entries (empty colon-separated tokens, CWD-relative entries, escaping directory symlinks, or paths resolving outside the audited prefix and outside the `--pkg-cache` root), reject ELF file symlinks whose canonical target escapes the audited prefix root and the `--pkg-cache` root, verify that every resolved library is an ABI-compatible ELF regular file inside the prefix or the `--pkg-cache` root, fail with a named error when the inherited `DT_RPATH` search list of an ELF passes 256 unique directories, and ignore `LD_LIBRARY_PATH` completely.

One predicate exemption SHALL apply to active `DT_RPATH`/`DT_RUNPATH` entries (never a package list): an absolute RPATH outside the roots whose path does not exist in the image is inert; nothing under our control can create it. Specifically, a literal absolute search path (starting with `/`, containing no `$` dynamic string token such as `$ORIGIN`, `${ORIGIN}`, `$LIB`, `${LIB}`, `$PLATFORM`, or `${PLATFORM}` and no `..` component, and not located under `/opt/env`, `/opt/tools`, `/opt/build`, or another audited `--prefix`) whose path does not exist (with no dangling symlink on the path) and where every existing canonical ancestor directory up to `/` is owned by `uid 0` with neither group-write nor world-write permission (`mode & 0o022 == 0`) SHALL be skipped as inert without failing the audit and without being added to the search directory list. Any absent path under a writable directory (such as `/tmp`, `/var/tmp`, `/dev/shm`, `/home/sandbox`, or a non-root-owned directory), any existing path outside the roots, any path containing a `$` dynamic string token or `..` escaping the roots, and any path under `/opt/env`, `/opt/tools`, `/opt/build`, or another audited `--prefix` SHALL fail the audit.

#### Scenario: Shared library linking an absent SONAME is rejected with file and SONAME
- **WHEN** a shared library in `<prefix>/lib/libbroken.so` lists `DT_NEEDED` `libmissing.so.9` that does not exist in its `RPATH`/`RUNPATH` inside `<prefix>` and is not in the glibc floor
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and prints both the offending file path (`lib/libbroken.so`) and the absent SONAME (`libmissing.so.9`) to stderr

#### Scenario: `DT_RUNPATH` supersedes `DT_RPATH`
- **WHEN** an ELF binary defines both `DT_RPATH` pointing to a directory that contains `libfoo.so.1` and `DT_RUNPATH` pointing only to a directory that lacks `libfoo.so.1`
- **THEN** `inflexa-pkg elf-audit` ignores `DT_RPATH`, rejects `libfoo.so.1` as unresolved, and exits with code `1`

#### Scenario: Transitive `DT_RPATH` is inherited across `DT_NEEDED` while `DT_RUNPATH` is not
- **WHEN** `<prefix>/bin/tool_rpath` sets `DT_RPATH` `$ORIGIN/../lib` and links `libmid.so.1`, which has no `RPATH`/`RUNPATH` and links `libleaf.so.1` present in `<prefix>/lib/libleaf.so.1`
- **THEN** `inflexa-pkg elf-audit` resolves `libleaf.so.1` through the inherited `DT_RPATH` and exits with code `0`; if `<prefix>/bin/tool_runpath` instead uses `DT_RUNPATH` `$ORIGIN/../lib` to link `libmid.so.1`, `inflexa-pkg elf-audit` does not inherit `DT_RUNPATH`, rejects `libleaf.so.1`, and exits with code `1`

#### Scenario: An object with `DT_RUNPATH` stops the `DT_RPATH` chain of its loaders
- **WHEN** `<prefix>/bin/tool_rpath` with `DT_RPATH` `$ORIGIN/../lib` links a `libmid.so.1` that has `DT_RUNPATH` `$ORIGIN/../rlib`, where `rlib` is empty, and `libmid.so.1` links `libleaf.so.1` present only in `<prefix>/lib`
- **THEN** `inflexa-pkg elf-audit` searches only the `DT_RUNPATH` of `libmid.so.1` for `libleaf.so.1`, reports `libleaf.so.1` as unresolved against `libmid.so.1`, and exits with code `1`, as glibc `ld.so` does

#### Scenario: `$ORIGIN` and `${ORIGIN}` expand relative to the audited ELF directory
- **WHEN** an ELF binary in `<prefix>/bin/tool` sets `DT_RPATH` `$ORIGIN/../lib` (or `${ORIGIN}/../lib`) and links `libfoo.so.1` present in `<prefix>/lib/libfoo.so.1`
- **THEN** `inflexa-pkg elf-audit` resolves `libfoo.so.1` inside `<prefix>` and exits with code `0`

#### Scenario: Unsafe `RPATH`/`RUNPATH` entries and `LD_LIBRARY_PATH` fail the audit
- **WHEN** an ELF binary defines an empty colon-separated token, a CWD-relative entry, or a path outside the prefix and outside the `--pkg-cache` root in its active `DT_RPATH`/`DT_RUNPATH` (even if a later token resolves `DT_NEEDED`), or relies on `LD_LIBRARY_PATH` in the environment
- **THEN** `inflexa-pkg elf-audit` ignores `LD_LIBRARY_PATH`, rejects the unsafe search path or unresolved SONAME, and exits with code `1`

#### Scenario: Inert absent build-host absolute RPATH is skipped while writable or existing outside paths fail
- **WHEN** an ELF shared library or executable defines `DT_RPATH` `/home/conda/feedstock_root/build_artifacts/perl_1790377356518/_build_env/lib:$ORIGIN/../lib` where `/home/conda` does not exist and `/home` is root-owned without group/world write bits, and its `DT_NEEDED` resolves in `$ORIGIN/../lib`
- **THEN** `inflexa-pkg elf-audit` skips the inert absent build-host entry without adding it to search directories and exits with code `0`; AND when an ELF instead defines an absent path under a writable directory (such as `/tmp/nonexistent/lib` or a user-owned directory), an absent path under `/opt/env`, `/opt/tools`, `/opt/build`, or another audited `--prefix`, an escaping `$ORIGIN/..` path, or an existing outside path (such as `/usr/lib`), `inflexa-pkg elf-audit` rejects the entry and exits with code `1`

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
