# Proposal

## Why

When a conda package takes the place of a wheel of the base, `solve` compares no version. The user gets another version, and no report names it. Measured on the real `pixi.lock`, equal on `linux-64` and `linux-aarch64`:

| Request | Package | Base (PyPI) | After (conda) |
| --- | --- | --- | --- |
| `s3fs ==2022.11.0` | `s3fs` | 2026.9.0 | 2022.11.0 |
| | `fsspec` | 2026.9.0 | 2022.11.0 |
| | `aiobotocore` | 3.10.0 | 2.4.0 |
| | `botocore` | 1.43.117 | 1.27.59 |
| | `multidict` | 7.2.1 | 7.3.0 |
| `louvain` | `igraph` | 1.0.0 | 0.11.9 (`python-igraph`) |
| | `texttable` | 1.7.5 | 1.7.6 |

The same border hides the cause. A wheel that must move or go because conda changed `fsspec`, `numpy`, or `python` is in the report, but its `needed_by` is empty, and the text says "the base version does not solve alone". `pandas ==1.5.3` from conda gives 77 such entries on `linux-64`, and none names the request.

## What Changes

- `moved` names each base package whose version changes, also when its source changes. Each entry gives the two versions, the two sources with the name of the package in each, and the requests that cause the change.
- A replacement with the same version is no move.
- `needed_by` of a wheel that moves or goes because of a conda package names the conda request.
- A move to a lower major version has a warning, on stderr and in the JSON result. It is no stop.
- `install` prints the same line for a move as `solve`, and the warning.

The packages that `solve` selects do not change. No solve is added, except a limited count to find the request that holds a version down.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-solve`: the moves across the two sources, the cause of a change across them, and the warning.
- `pkg-json-results`: the new fields of `moved`.
- `pkg-install`: the text of a move and the warning.

## Impact

- Code: `crates/inflexa-pkg/src/solve/` (a new `replaced.rs`, `mod.rs`, `explain.rs`, `pypi.rs`, `conda.rs`, `result.rs`), `output.rs`, and the text report in `install/lock.rs`.
- The fields `to_ecosystem`, `to_package`, and `warning` of `moved` are additive. The `schema` number does not change.
- No new crate, no new flag, no new host.
