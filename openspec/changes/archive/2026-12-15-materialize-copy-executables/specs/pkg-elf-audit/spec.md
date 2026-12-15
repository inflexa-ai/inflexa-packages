## REMOVED Requirements

### Requirement: Read-only package cache root
**Reason**: The `#33` note scenarios go away, because `materialize` now copies each executable in symlink mode (#33). OpenSpec cannot drop a scenario through a MODIFIED requirement.
**Migration**: The requirement continues as "Package cache root of a symlink-mode prefix", with the same text and each other scenario.

## ADDED Requirements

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
