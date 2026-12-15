# Proposal

## Why

Tier 1 of `solve` moves base packages in silence (#43). Each base package is only a soft preference, thus a new request can take an older or newer version of a base package, and the result is `solved` with an empty `dropped`. In #42 case E, a request for `mdvtools` with no pin takes `mdvtools 1.4.0`, whose pin `anndata ==0.12.2` moves `anndata`, `scanpy`, `numpy`, and `pandas` off their base versions. A version of `mdvtools` that fits the base exists (`1.2.4`). The user decided a ladder of three levels for what a request does to the base: nothing, moved (reported), or dropped (reported).

## What Changes

- Each solve of the base packages has two passes, for conda and for PyPI:
  - Pass 1: each base package is pinned to its base version. If pass 1 solves, no base package changes.
  - Pass 2, only when pass 1 has no solution: the base versions are preferences, as before. Then each base package that pass 2 moved is pinned again when the solve permits it. Each base package that stays off its base version is a move.
- The two passes apply to Tier 1, and to the final solve of Tier 2 over the kept catalog packages. Thus no tier moves a base package in silence.
- The `solved` result gets `moved[]`: one entry for each move, with `name`, `from`, `to`, `ecosystem`, `environment`, `platform`, `reason`, `needed_by`, `suggestion`, and `pin`. `needed_by` is a minimal set of requirements that cannot solve with the base version, found as for `dropped[]`.
- A requested base package whose request excludes its base version moves by the request: no pass pins it, and its move names the request, with no suggestion.
- A move gets the suggestion `pin-base` when exactly one project requirement is in `needed_by`, and the relaxed plan of that requirement accepts a version: the requirement without its version constraint, each kept base package pinned, and each move that the requirement forces pinned. `pin` is that requirement with `==<newest version that the plan accepts>`. It keeps the base version of the moves that the requirement forces.
- The text report gives one line for each move.
- The JSON schema change is additive. The `schema` number does not change.
- The tests of #42 cases E, E2, and F, on the fixture of the stack below.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pkg-solve`: Tier 1 pins the base versions first and reports each move. Tier 2 keeps its drops, and its final solve also reports each move. The regression of #42 gets cases E, E2, and F. The regression of #36 reports its move of `numpy`.
- `pkg-json-results`: the `solved` result gets `moved[]`.

## Impact

- Code: `crates/inflexa-pkg/src/solve/` (`pypi.rs`, `conda.rs`, `explain.rs`, `result.rs`, `mod.rs`).
- Public contract: the `solve --json` result and its schema get `moved[]`. Consumers that read the result (the harness of `inflexa-ai/inflexa` and the managed provisioner) can show the moves. No field changes or goes.
- Cost: a solve that pass 1 accepts costs the same count of solves as before. When pass 1 fails, the solve costs one more solve, one trial for each package that pass 2 moved, the search for `needed_by` of each move, and a pin search for each project requirement that forces a move: one more solve than the count of versions that it finds.
- Only a relaxed solve of conda queries each relaxable request without its version, so that the solve of `pin-base` has candidates.
- No change to `materialize` or to `elf-audit`.
