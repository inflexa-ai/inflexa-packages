# Proposal

## Why

`solve` names the cause of each base package that it moves or drops. Each cause costs a search of about 10 solves, and most searches find the same cause again (#47). A real request that moves many packages takes minutes. Measured on the `pixi.lock` of the catalog, `linux-aarch64`, on a loaded Mac:

| Request | Conda solves | PyPI solves | Seconds |
| --- | --- | --- | --- |
| conda `gdal 3.9.*` | 1008 | 1 | 279 |
| conda `pandas ==1.5.3` in `default` | 183 | 390 | 119 |
| conda `pandas ==1.5.3` in the named environment `legacy` | 183 | 390 | 94 |
| conda `numpy <2` in `default` | 105 | 234 | 40 |
| PyPI `pandas ==1.5.3` with `numpy >=2.4` (impossible) | 183 | 12 | 74 |

Three parts cost the solves, not one:

- The search of `needed_by` for each move: about 10 solves for each one. 76 of the 78 moves of `gdal` have the same `needed_by`.
- The search of the packages that Tier 2 drops, and the `needed_by` of each drop. For `pandas` it is 50 of 183 conda solves, and most of the time, because each of these solves holds the complete catalog. For PyPI it is 203 of 390.
- The hint of an impossible request runs a complete trial solve with all of the above.

A named environment starts from `default` of the base with each catalog package. Thus it moves and drops the same packages as `default`, and it costs the same.

## What Changes

- `solve` keeps the answer of each solve, and does not run a solve whose answer follows from an earlier one. A solution answers for each weaker set of requirements. A set that cannot solve answers for each stronger set.
- Before it searches the cause of a move, `solve` tries the cause of the move before it. One solve proves it, and its derivation is the `reason`.
- The trial solve of a hint explains no move, no drop, and no conflict, because the hint reads only its packages and its outcome.
- After a large set fails, `solve` solves the few requirements that the solver names in its failure. When they fail alone, they answer for each larger set.
- The output does not change: `moved[]`, `dropped[]`, `needed_by`, `reason`, `pin`, the lock, and the exit codes are the same.
- The JSON Schema of `moved[].pin` states that `pin` is not always the newest version: for a PyPI package, the search skips a post-release and a local version (`+label`) of a version that it found.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-solve`: an answer can come from an earlier solve, and the count of solves has a bound.
- `pkg-json-results`: the JSON Schema states the limit of `pin`.

## Impact

- Code: `crates/inflexa-pkg/src/solve/` (`explain.rs`, `conda.rs`, `pypi.rs`, `hint.rs`, `mod.rs`, and the doc of `pin` in `result.rs`). `host.rs` gets the binary split that only it uses, with no change of its behavior.
- No new dependency, no new flag, no new field.
