## Why

The first dry run of the R2 cost guard on `main` failed: `operation type 'GetBucketNotificationConfiguration' has no price class` (run 49297570107, issue #24). The pricing page does not list this type, and the guard refuses an unknown type. Each hourly run fails until the lists know each type of the live usage. The guard names only the first unknown type, so each new type costs one more run.

## What Changes

- Add `GetBucketNotificationConfiguration` to Class B.
- Name all unknown operation types of one run in one error.
- The strict rule stays: an unknown type fails the run, with no default price.

## Capabilities

### Modified Capabilities

- `r2-cost-guard`: the Class B list, and the message for unknown operation types.

## Impact

`scripts/r2-cost-guard/r2_cost_guard.py`, its tests, and `openspec/specs/r2-cost-guard/spec.md`. The limit, the prices, and the shutdown logic do not change.
