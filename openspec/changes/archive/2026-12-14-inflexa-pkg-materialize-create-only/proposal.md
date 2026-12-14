## Why

Issue #13 asks `materialize` to assemble one prefix. It never asks to update a prefix. `ARCHITECTURE.md` builds each generation fresh (`gen-<N>`, promoted by an atomic pointer swap). The archived change `inflexa-pkg-materialize` also reconciled an existing prefix: it read `conda-meta`, uninstalled managed wheels, unlinked removed conda packages, and validated the records of an earlier run. That path held most of the review findings of rounds 7 to 11 (map rows O4, O8, O9), and no caller needs it.

## What Changes

- `materialize` only creates a prefix. If `--prefix` exists and is not an empty directory (a file, a symlink, or a directory with an entry), `materialize` exits with code `2` before it reads the lockfile or writes a file.
- Delete the reconcile path: the read of installed `conda-meta` records, `validate_existing_prefix_records`, `uninstall_managed_wheels` and its `RECORD` validation, the unlink of removed conda packages, `remove_empty_directories`, the removal of an installed `RECORD` before `uv` writes it, and the O7 refusal of a conda `__pycache__/` next to a wheel file, which only the wheel uninstall needed.
- The report mode `unchanged` becomes `none`, because a run never finds an unchanged prefix.
- Delete the spec scenarios and tests of the reconcile path.

## Capabilities

### Modified Capabilities

- `pkg-materialize`: a new requirement for the create-only prefix. The scenarios of the reconcile path leave. OpenSpec cannot drop a scenario from a MODIFIED requirement, so the two requirements that held them are REMOVED and ADDED again under a new name, with the other scenarios (two of them lose a reference to an existing prefix): "Strict offline cache validation fails before the prefix exists" and "Same-filesystem linking uses hardlinks or reflinks".

## Impact

`crates/inflexa-pkg/src/materialize/{mod,conda,pypi}.rs`, `crates/inflexa-pkg/tests/materialize.rs`, `README.md`, and `openspec/specs/pkg-materialize/spec.md`. No CLI flag changes. No dependency changes.
