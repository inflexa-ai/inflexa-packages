# pkg-elf-audit Specification

## Purpose
Defines `inflexa-pkg elf-audit`, which inspects every ELF executable and shared library in one or more materialized prefixes in safe Rust (`unsafe_code = "forbid"`) and verifies that every `DT_NEEDED` entry resolves through `RPATH` or `RUNPATH` strictly inside that prefix or through the explicit runtime glibc ABI floor, without ever reading `LD_LIBRARY_PATH`.

## Requirements

### Requirement: Safe-Rust ELF inspection with bounded reads
`inflexa-pkg elf-audit` SHALL walk each requested prefix (`--prefix`, repeatable), inspect every dynamically linked ELF executable (`ET_EXEC`) and shared object (`ET_DYN`) in safe Rust (`unsafe_code = "forbid"`) using `goblin`, skip non-ELF files and non-dynamic ELF types (such as `ET_REL` object files), read only bounded ELF header/program-header/`PT_DYNAMIC`/`DT_STRTAB` ranges, and report truncated or malformed ELF files as audit failures.

#### Scenario: Valid prefix with ELF binaries, shared libraries, and non-ELF files passes
- **WHEN** `inflexa-pkg elf-audit --prefix <prefix>` runs on a prefix containing dynamically linked ELF executables and shared libraries whose `DT_NEEDED` entries resolve inside the prefix or in the glibc floor, alongside scripts, text files, and `ET_REL` object files
- **THEN** `inflexa-pkg elf-audit` skips non-ELF and `ET_REL` files, audits each dynamic ELF, prints a summary, and exits with code `0`

#### Scenario: Corrupt ELF file fails the audit
- **WHEN** a file in the prefix begins with the ELF magic `\x7fELF` but has a truncated or malformed header, program header table, dynamic section, or string table
- **THEN** `inflexa-pkg elf-audit` exits with code `1` and names the corrupt file in stderr

### Requirement: `DT_NEEDED` resolution obeys `RUNPATH`/`RPATH` precedence, `$ORIGIN`, and prefix boundaries
`inflexa-pkg elf-audit` SHALL resolve each `DT_NEEDED` entry using Linux `ld.so` search rules (`DT_RUNPATH` supersedes both own and inherited `DT_RPATH` and is never inherited by dependencies; `DT_RPATH` propagates transitively along `DT_NEEDED` edges when the dependency has no `DT_RUNPATH`; a non-ELF or corrupt name match stops immediately with an error while a wrong-ABI valid ELF continues searching later search directories per glibc `open_verify`), expand `$ORIGIN` and `${ORIGIN}` relative to each ELF file's canonical directory, reject unsafe active `DT_RPATH`/`DT_RUNPATH` entries (empty colon-separated tokens, CWD-relative entries, escaping directory symlinks, or paths resolving outside the audited prefix), reject ELF file symlinks whose canonical target escapes the audited prefix root, verify that every resolved library is an ABI-compatible ELF regular file inside the prefix, fail with a named error when the inherited `DT_RPATH` search list of an ELF passes 256 unique directories, and ignore `LD_LIBRARY_PATH` completely.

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
- **WHEN** an ELF binary defines an empty colon-separated token, a CWD-relative entry, or an out-of-prefix path in its active `DT_RPATH`/`DT_RUNPATH` (even if a later token resolves `DT_NEEDED`), or relies on `LD_LIBRARY_PATH` in the environment
- **THEN** `inflexa-pkg elf-audit` ignores `LD_LIBRARY_PATH`, rejects the unsafe search path or unresolved SONAME, and exits with code `1`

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
`inflexa-pkg elf-audit` SHALL audit each `--prefix` independently so that a binary in one prefix (such as `/opt/tools`) cannot resolve a `DT_NEEDED` entry through an `RPATH` or `RUNPATH` pointing into another prefix (such as `/opt/env`) or outside its own prefix root.

#### Scenario: Cross-prefix RPATH from `/opt/tools` into `/opt/env` is rejected
- **WHEN** `inflexa-pkg elf-audit --prefix <env_prefix> --prefix <tools_prefix>` runs and an ELF binary in `<tools_prefix>` has `RPATH` pointing into `<env_prefix>/lib` where `libshared.so.1` exists (but `<tools_prefix>/lib` lacks `libshared.so.1`)
- **THEN** `inflexa-pkg elf-audit` rejects the binary in `<tools_prefix>`, names the file and `libshared.so.1`, and exits with code `1`

#### Scenario: File symlink escaping the audited prefix is rejected
- **WHEN** `inflexa-pkg elf-audit --prefix <tools_prefix>` runs (alone or alongside `<env_prefix>`) and `<tools_prefix>/lib/libshared.so.1` is a symlink whose canonical target lies outside `<tools_prefix>` (such as `<env_prefix>/lib/libshared.so.1` or a host library directory)
- **THEN** `inflexa-pkg elf-audit` rejects the escaping symlink and exits with code `1`
