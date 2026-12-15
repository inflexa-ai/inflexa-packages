# Proposal

## Why

`materialize` in symlink mode (#13, the cloud mode) links each file of the prefix to the read-only `pkg-cache/` on another mount. `load-check` and `elf-audit` refuse each such symlink as "escapes prefix", so they can never pass on a cloud prefix (#30, found by the lane of #5: 55 findings for python, pyyaml, and zstd).

## What Changes

- `load-check` and `elf-audit` take one optional `--pkg-cache <path>`, with the name and the meaning of the `materialize` option: the read-only package cache that the prefix links to.
- A symlink, a read path, or an `RPATH`/`RUNPATH` directory whose canonical form is in the prefix or in the cache root is permitted. Each other path fails as before, with a finding that names it.
- `elf-audit` audits an ELF file that a cache symlink reaches as `ld.so` loads it. A library expands `$ORIGIN` against the directory of the path that loads it, and an executable expands `$ORIGIN` against its canonical directory (`/proc/self/exe`). A library that such an executable finds in the cache is read on demand and audited.
- Without `--pkg-cache`, the behavior and the messages do not change.

## Capabilities

### New Capabilities

### Modified Capabilities

- `pkg-elf-audit`: the cache root, and the `$ORIGIN` rule for an ELF file that a cache symlink reaches.
- `pkg-load-check`: the cache root.

## Impact

- `crates/inflexa-pkg/src/{cli.rs,lib.rs,elf_audit.rs,load_check.rs}`.
- Tests in `crates/inflexa-pkg/tests/{elf_audit.rs,load_check.rs,materialize.rs}`. The ELF fixture builder moves to `tests/elf_fixture/mod.rs`.
- `README.md`: the option in the `load-check` and `elf-audit` section.
- No new dependency.
