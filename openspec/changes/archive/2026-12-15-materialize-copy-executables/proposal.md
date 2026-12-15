# Proposal

## Why

In symlink mode, `materialize` links each file of the prefix to the read-only `pkg-cache/`. `ld.so` sets `$ORIGIN` of an executable from its canonical path (`/proc/self/exe`). Thus a symlinked executable searches its own cache package with `$ORIGIN/../lib`, not the flat prefix. Its dependencies in other packages are not found, or `ld.so` loads them from the host (#33, found by the probe of #30: `bin/zstd` loads the host `libz.so.1`). Symlink mode is the cloud mode, and the SquashFS image (#9) bakes `/base-env/` in that mode.

## What Changes

- In symlink mode, `materialize` copies each file that executes and links each other file, for conda packages and for PyPI wheels:
  - Copy an ELF file that can be `/proc/self/exe`: it has `PT_INTERP`, or it is `ET_EXEC` (C267, option C).
  - Copy a script with a shebang and an execute bit.
  - Link each other file. The execute bit of an `ET_DYN` file without `PT_INTERP` does not count.
  - A copy is a new file with the content or a reflink, never a hardlink. It keeps the mode bits of the cache file.
- After `uv` installs a cached wheel in symlink mode, each link of its `RECORD` into the cache goes through the same rule. Thus `bin/<x>` of `.data/scripts` is a copy when it executes.
- The conda prefix record gives a copied file as `hardlink`, as for a copy on one filesystem.
- `elf-audit` loses the run-level `#33` note: the `note:` line and the `notes` field of the JSON result.
- One predicate in `elf_audit.rs`, `can_be_proc_self_exe`, decides if an ELF file can be a program. `materialize` and the graph roots of `elf-audit` use it.
- Prefix-placeholder files, `no_link` files, softlinks, and same-filesystem mode do not change.

## Capabilities

### New Capabilities

### Modified Capabilities

- `pkg-materialize`: the copy rule of symlink mode.
- `pkg-elf-audit`: the `#33` note is removed.
- `pkg-json-results`: the `notes` field of `elf-audit` is removed.

## Impact

- `crates/inflexa-pkg/src/{elf_audit.rs,materialize/conda.rs,materialize/pypi.rs}`.
- Tests in `crates/inflexa-pkg/tests/{materialize.rs,elf_audit.rs}`.
- `README.md` and `ARCHITECTURE.md`: the symlink-mode sentence of `materialize`.
- No new dependency.
