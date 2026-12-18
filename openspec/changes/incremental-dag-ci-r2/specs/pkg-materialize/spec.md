# Spec Delta: pkg-materialize

## ADDED Requirements

### Requirement: Materialize reports symlink-mode executable copy bytes and total prefix bytes
`inflexa-pkg materialize` SHALL measure and report in `MaterializeSummary`:
- `copied_executable_bytes`: the exact sum in bytes of files copied strictly by the symlink-mode executable/script copy rule (`place_cache_file` for unpatched regular cache files of conda packages and cached PyPI wheels that match `PT_INTERP`, `ET_EXEC`, or `#!` with an execute bit). Prefix-placeholder copies, `no_link` copies, generated entry points, `.dist-info` metadata, custom archives, and non-symlink modes SHALL contribute `0` to `copied_executable_bytes`.
- `prefix_bytes`: the total logical size in bytes of the unique regular files reachable in the materialized prefix (counting each regular file and each cache-symlink target once per unique `(dev, ino)` so intra-prefix alias symlinks do not double-count).

#### Scenario: Symlink mode reports only executable-rule copies in copied_executable_bytes
- **WHEN** `inflexa-pkg materialize` runs in symlink mode on a cache containing a large prefix-placeholder file, a symlinked shared library, and an executable copied by the `#33` rule
- **THEN** `copied_executable_bytes` equals the byte size of the `#33`-copied executable alone (excluding the prefix-placeholder file and the symlinked library), and `prefix_bytes` equals the total unique logical bytes of all installed files in the prefix

#### Scenario: Same-filesystem mode reports zero copied_executable_bytes
- **WHEN** `inflexa-pkg materialize` runs in same-filesystem hardlink/reflink mode
- **THEN** `copied_executable_bytes` is `0` and `prefix_bytes` equals the total unique logical bytes of all installed files in the prefix
