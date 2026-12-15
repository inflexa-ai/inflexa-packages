## ADDED Requirements

### Requirement: Read-only package cache root
`inflexa-pkg load-check` SHALL take one optional `--pkg-cache <path>`, the read-only package cache that `inflexa-pkg materialize --pkg-cache` linked the prefix to in symlink mode, make it canonical one time before the checks, and exit with an error before the checks when the path is missing or is not a directory, and SHALL exit with code `2` before it reads a prefix when the cache root is a prefix, holds a prefix, or is inside a prefix. Each path that the other requirements of `load-check` keep inside the audited prefix (a read file, a listed directory, an interpreter, and a `bin/*` entry) SHALL also be permitted when its canonical form is inside the cache root. Each check SHALL run the path in the prefix. Without `--pkg-cache`, the checks and their messages SHALL not change.

#### Scenario: A prefix that materialize links into a read-only cache passes with the cache root
- **WHEN** `inflexa-pkg materialize` makes a prefix in symlink mode from a read-only `pkg-cache/` on another mount, and `inflexa-pkg load-check --prefix <prefix> --pkg-cache <pkg-cache>` runs
- **THEN** `inflexa-pkg load-check` checks each module and each `bin/*` entry that resolves into the cache and exits with code `0`

#### Scenario: Without the cache root, a symlink into the cache still fails
- **WHEN** `inflexa-pkg load-check --prefix <prefix>` runs without `--pkg-cache` on the same prefix
- **THEN** `inflexa-pkg load-check` reports each `bin/*` entry that resolves into the cache with `resolve path: symlink escapes prefix` and exits with code `1`

#### Scenario: A symlink that escapes the prefix and the cache root fails
- **WHEN** `inflexa-pkg load-check --prefix <prefix> --pkg-cache <pkg-cache>` runs and a `bin/*` entry of a `conda-meta` record is a symlink whose canonical target is outside both roots
- **THEN** `inflexa-pkg load-check` exits with code `1` and names the entry, its package, and its canonical target

#### Scenario: A dangling symlink in a cache directory is a finding
- **WHEN** `<prefix>/lib/python3.13` is a symlink to a directory in the cache root whose `site-packages/ghost.py` is a dangling symlink
- **THEN** `inflexa-pkg load-check --pkg-cache <pkg-cache>` reports `ghost.py` with `dangling symlink on the path` and exits with code `1`

#### Scenario: An invalid cache root is an error before the checks
- **WHEN** `inflexa-pkg load-check --prefix <prefix> --pkg-cache <path>` runs and `<path>` is missing or is a regular file
- **THEN** `inflexa-pkg load-check` exits with a non-zero code before the checks and names `<path>`

#### Scenario: A cache root that overlaps a prefix is a usage error
- **WHEN** `inflexa-pkg load-check --prefix <prefix> --pkg-cache <path>` runs and `<path>` is `<prefix>`, a parent directory of `<prefix>`, or a directory inside `<prefix>`
- **THEN** `inflexa-pkg load-check` exits with code `2` before it reads the prefix and names `<path>` and `<prefix>`
