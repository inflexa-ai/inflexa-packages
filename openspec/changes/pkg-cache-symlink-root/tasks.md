# Tasks

## 1. Option and containment

- [x] 1.1 Add `--pkg-cache` to `LoadCheckArgs` and `ElfAuditArgs`, carry it in the requests, make it canonical at the entry with the rule of `--prefix`, and refuse a cache root that overlaps a prefix (M1, M11).
- [x] 1.2 Add one containment function for the prefix and the cache root, and use it at each containment site of `elf_audit.rs` and in `PrefixReader::resolve` (M2, M3, M4).

## 2. `elf-audit`

- [x] 2.1 Index a file symlink into the cache at its path in the prefix (M5).
- [x] 2.2 Expand `$ORIGIN` against the canonical directory for an executable and against the load path for a library (M6).
- [x] 2.3 Index a cache candidate on its first lookup with the function of the walk, and remember an absent candidate (M7).
- [x] 2.4 Take the roots and the count from the prefix paths only (M8).

## 3. Tests and documents

- [x] 3.1 Move the ELF fixture builder to `tests/elf_fixture/mod.rs`.
- [x] 3.2 Write the tests of the scenarios in `tests/elf_audit.rs` and `tests/load_check.rs` (M1, M4 to M8, M11, the alias of a cache file in M8).
- [x] 3.3 Write the done-condition test in `tests/materialize.rs` with `CrossFsReadOnlyCache` (M9).
- [x] 3.4 Update `README.md`, and run `openspec validate pkg-cache-symlink-root --strict` (M10).
